// `codecs`-registry dispatch for `str.encode`, `bytes.decode`,
// `bytearray.decode`, `str(bytes, enc)`, `bytes(str, enc)` and
// `bytearray(str, enc)`.
//
// The interpreter-free tables in `pyrust-builtins` implement the common text
// encodings natively (UTF-8/16/32, ASCII, Latin-1, CP1252, the escape codecs
// and UTF-7).  Every other name reaches CPython's codec registry
// (`PyCodec_Encoder`/`_PyCodec_LookupTextEncoding`): `idna`, `punycode`,
// codecs added through `codecs.register`, and the non-text codecs
// (`rot13`, `base64`, `hex`, `zlib`, ...), which `str.encode` and
// `bytes.decode` reject with a `LookupError` that points at
// `codecs.encode()` / `codecs.decode()`.  Only names the native tables do not
// know ever get here, so the common encodings keep their fast path.
impl Interpreter {
    /// `source.encode(encoding, errors)`: the native table first, then the
    /// codec registry for names or error handlers it does not know.
    pub(crate) fn encode_str_via_codecs(
        &mut self,
        source: &str,
        encoding: &str,
        errors: &str,
    ) -> Result<Value> {
        match pyrust_builtins::string::encode_str_to_bytes(source, encoding, errors) {
            Err(e)
                if pyrust_builtins::bytes::is_unknown_encoding_error(&e, encoding)
                    || pyrust_builtins::bytes::is_unknown_error_handler_error(&e, errors) =>
            {
                self.encode_text_via_registry(Value::string(source), encoding, errors)
            }
            other => other,
        }
    }

    /// `data.decode(encoding, errors)`: the native table first, then the
    /// codec registry for names or error handlers it does not know.
    pub(crate) fn decode_bytes_via_codecs(
        &mut self,
        data: &[u8],
        encoding: &str,
        errors: &str,
    ) -> Result<Value> {
        match pyrust_builtins::bytes::decode_bytes(data, encoding, errors) {
            Err(e)
                if pyrust_builtins::bytes::is_unknown_encoding_error(&e, encoding)
                    || pyrust_builtins::bytes::is_unknown_error_handler_error(&e, errors) =>
            {
                self.decode_bytes_via_registry(data, encoding, errors)
            }
            other => other,
        }
    }

    /// `str.encode()` for an encoding or error handler the native table rejected.
    pub(crate) fn str_encode_registry_fallback(
        &mut self,
        err: PyError,
        receiver: &Value,
        args: &[Value],
    ) -> Result<Value> {
        let encoding = match args.first().map(Value::kind) {
            None => "utf-8",
            Some(ValueKind::Str(s)) => s,
            Some(_) => return Err(err),
        };
        let errors = match args.get(1).map(Value::kind) {
            None => "strict",
            Some(ValueKind::Str(s)) => s,
            Some(_) => return Err(err),
        };
        if !pyrust_builtins::bytes::is_unknown_encoding_error(&err, encoding)
            && !pyrust_builtins::bytes::is_unknown_error_handler_error(&err, errors)
        {
            return Err(err);
        }
        self.encode_text_via_registry(receiver.clone(), encoding, errors)
    }

    /// `bytes.decode()` / `bytearray.decode()` for an encoding or error handler
    /// the native table rejected.  `data` is the receiver's byte content.
    pub(crate) fn bytes_decode_registry_fallback(
        &mut self,
        err: PyError,
        data: &[u8],
        args: &[Value],
        kw: &PyDict,
    ) -> Result<Value> {
        let (encoding, errors) = pyrust_builtins::bytes::decode_call_codec_names(args, kw);
        if !pyrust_builtins::bytes::is_unknown_encoding_error(&err, encoding)
            && !pyrust_builtins::bytes::is_unknown_error_handler_error(&err, errors)
        {
            return Err(err);
        }
        self.decode_bytes_via_registry(data, encoding, errors)
    }

    /// `PyUnicode_AsEncodedString` through the codec registry.
    fn encode_text_via_registry(
        &mut self,
        source: Value,
        encoding: &str,
        errors: &str,
    ) -> Result<Value> {
        let info = self.lookup_text_codec(encoding, "codecs.encode()")?;
        let encoder = self.eval_index(&info, Value::int(0))?;
        let result = self.codec_call(encoder, source, errors)?;
        let encoded = codec_result_item(&result, "encoder must return a tuple (object, integer)")?;
        if matches!(encoded.kind(), ValueKind::Bytes(_)) {
            return Ok(encoded);
        }
        if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(&encoded) {
            self.warn_runtime(&format!(
                "encoder {encoding} returned bytearray instead of bytes; \
                 use codecs.encode() to encode to arbitrary types"
            ))?;
            return Ok(Value::bytes(data));
        }
        Err(PyError::named(
            "TypeError",
            format!(
                "'{encoding}' encoder returned '{}' instead of 'bytes'; \
                 use codecs.encode() to encode to arbitrary types",
                value_type_name_str(&encoded)
            ),
        ))
    }

    /// `PyUnicode_Decode` through the codec registry.  CPython hands the
    /// decoder a `memoryview` of the input, not the `bytes` object itself.
    fn decode_bytes_via_registry(
        &mut self,
        data: &[u8],
        encoding: &str,
        errors: &str,
    ) -> Result<Value> {
        reject_embedded_nul(encoding)?;
        // `PyUnicode_Decode` returns `''` for empty input before it ever
        // consults the registry, so even an unknown encoding succeeds.
        if data.is_empty() {
            return Ok(Value::string(""));
        }
        let info = self.lookup_text_codec(encoding, "codecs.decode()")?;
        let decoder = self.eval_index(&info, Value::int(1))?;
        let owner = Value::bytes(data.to_vec());
        let view = match owner.kind() {
            ValueKind::Bytes(rc) => {
                pyrust_builtins::memoryview::from_bytes(rc.clone(), owner.clone())
            }
            _ => unreachable!("Value::bytes builds a bytes value"),
        };
        let result = self.codec_call(decoder, view, errors)?;
        let decoded = codec_result_item(&result, "decoder must return a tuple (object,integer)")?;
        if matches!(decoded.kind(), ValueKind::Str(_))
            || crate::interpreter::is_str_or_str_subclass(&decoded)
        {
            return Ok(decoded);
        }
        Err(PyError::named(
            "TypeError",
            format!(
                "'{encoding}' decoder returned '{}' instead of 'str'; \
                 use codecs.decode() to decode to arbitrary types",
                value_type_name_str(&decoded)
            ),
        ))
    }

    /// `_PyCodec_LookupTextEncoding`: `codecs.lookup(encoding)`, rejecting a
    /// codec whose `CodecInfo._is_text_encoding` is false.  A raw tuple, or
    /// an object without the private attribute, counts as a text encoding.
    pub(crate) fn lookup_text_codec(&mut self, encoding: &str, alternate: &str) -> Result<Value> {
        reject_embedded_nul(encoding)?;
        let codecs = self.load_module("codecs")?;
        let lookup = self.get_attr(&codecs, "lookup")?;
        let info = self.call_function_expanded(
            lookup,
            &[ExpandedCallArg {
                name: None,
                value: Value::string(encoding),
            }],
        )?;
        if matches!(info.kind(), ValueKind::Tuple(_)) {
            return Ok(info);
        }
        let is_text = match self.get_attr(&info, "_is_text_encoding") {
            Ok(flag) => self.truthy_value(&flag)?,
            Err(e) if e.class_name_is("AttributeError") => true,
            Err(e) => return Err(e),
        };
        if !is_text {
            return Err(PyError::named(
                "LookupError",
                format!(
                    "'{encoding}' is not a text encoding; use {alternate} to handle arbitrary codecs"
                ),
            ));
        }
        Ok(info)
    }

    /// Call a registry encoder/decoder as `func(obj, errors)`.
    fn codec_call(&mut self, func: Value, obj: Value, errors: &str) -> Result<Value> {
        self.call_function_expanded(
            func,
            &[
                ExpandedCallArg {
                    name: None,
                    value: obj,
                },
                ExpandedCallArg {
                    name: None,
                    value: Value::string(errors),
                },
            ],
        )
    }

    /// `warnings.warn(message, RuntimeWarning)` attributed to the caller.
    fn warn_runtime(&mut self, message: &str) -> Result<()> {
        let warnings = self.load_module("warnings")?;
        let warn = self.get_attr(&warnings, "warn")?;
        let category = crate::interpreter::lookup_exc_class("RuntimeWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        self.call_function_expanded(
            warn,
            &[
                ExpandedCallArg {
                    name: None,
                    value: Value::string(message),
                },
                ExpandedCallArg {
                    name: None,
                    value: category,
                },
            ],
        )?;
        Ok(())
    }
}

/// The `str` argument converter rejects an encoding name with a NUL.
fn reject_embedded_nul(encoding: &str) -> Result<()> {
    if encoding.bytes().any(|b| b == 0) {
        return Err(PyError::named("ValueError", "embedded null character"));
    }
    Ok(())
}

/// First element of a codec's `(object, length)` result, or the given
/// `TypeError` when it is not a 2-tuple.
fn codec_result_item(result: &Value, message: &'static str) -> Result<Value> {
    let backing = builtin_data_backing(result);
    match backing.as_ref().unwrap_or(result).kind() {
        ValueKind::Tuple(items) if items.len() == 2 => Ok(items[0].clone()),
        _ => Err(PyError::named("TypeError", message)),
    }
}

impl Interpreter {
    /// `bytearray.decode()` — decode a snapshot of the buffer exactly like
    /// `bytes.decode()`, so registry codecs apply to both.
    pub(crate) fn call_bytearray_decode(
        &mut self,
        receiver: &Value,
        args: &[Value],
        kw: &PyDict,
    ) -> Result<Value> {
        let data = pyrust_builtins::bytearray::as_bytearray_snapshot(receiver).unwrap_or_default();
        self.call_bytes_decode(&Value::bytes(data), args, kw)
    }
}
