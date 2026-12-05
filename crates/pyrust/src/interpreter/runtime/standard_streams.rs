// Access to process-visible Python standard streams is a runtime service.
// Builtins such as `print` and `contextlib` use this boundary instead of
// reaching through the generic call implementation.

impl Interpreter {
    /// `input([prompt])` on redirected standard streams, CPython's
    /// non-console fallback: the prompt is written with `sys.stdout.write`
    /// (then `sys.stdout.flush()`, whose errors are ignored) and the line is
    /// read with `sys.stdin.readline()`; an empty line raises `EOFError` and a
    /// trailing newline is stripped.
    pub(crate) fn input_via_streams(&mut self, prompt: Option<&Value>) -> Result<Value> {
        let call = |interp: &mut Interpreter, callee: Value, args: &[Value]| {
            let expanded: Vec<crate::interpreter::ExpandedCallArg> = args
                .iter()
                .cloned()
                .map(|value| crate::interpreter::ExpandedCallArg { name: None, value })
                .collect();
            interp.call_function_expanded(callee, &expanded)
        };
        let fin = self.current_std_stream("stdin")?;
        if fin.is_none() {
            return Err(PyError::named(
                "RuntimeError",
                "input(): lost sys.stdin".to_string(),
            ));
        }
        let fout = self.current_std_stream("stdout")?;
        if fout.is_none() {
            return Err(PyError::named(
                "RuntimeError",
                "input(): lost sys.stdout".to_string(),
            ));
        }
        if let Some(prompt) = prompt {
            let text = call(
                self,
                Value::builtin_function("str"),
                std::slice::from_ref(prompt),
            )?;
            let write = self.get_attr(&fout, "write")?;
            call(self, write, &[text])?;
        }
        if let Ok(flush) = self.get_attr(&fout, "flush") {
            // CPython clears an error from this flush and goes on to read.
            let _ = call(self, flush, &[]);
        }
        let readline = self.get_attr(&fin, "readline")?;
        let line = call(self, readline, &[])?;
        let Some(text) = line.as_str() else {
            return Err(PyError::named(
                "TypeError",
                "object.readline() returned non-string".to_string(),
            ));
        };
        if text.is_empty() {
            return Err(PyError::named(
                "EOFError",
                "EOF when reading a line".to_string(),
            ));
        }
        Ok(Value::string(
            text.strip_suffix(char::from(10u8)).unwrap_or(text),
        ))
    }

    /// Return a reassigned `sys.stdout`/`sys.stderr`, or `None` when the stream
    /// still uses the native console fast path.
    pub(crate) fn redirected_std_stream(&self, name: &str) -> Option<Value> {
        let module_val = self.cold.module_cache.borrow().get("sys").cloned()?;
        let ValueKind::PyModule(module) = module_val.kind() else {
            return None;
        };
        let stream = module.borrow().get_attr_value(name)?;
        // `sys.stdout = sys.stderr` (and the reverse) keeps a native stream,
        // but not the one this name normally owns, so output must follow the
        // reassignment instead of the console fast path.
        let is_own_default = matches!(
            (name, pyrust_builtins::file::default_stdio_kind(&stream)),
            ("stdin", Some(pyrust_builtins::file::StdioKind::Stdin))
                | ("stdout", Some(pyrust_builtins::file::StdioKind::Stdout))
                | ("stderr", Some(pyrust_builtins::file::StdioKind::Stderr))
        );
        if is_own_default {
            return None;
        }
        Some(stream)
    }

    /// Read `sys.<name>`, importing `sys` on demand.
    pub(crate) fn current_std_stream(&mut self, name: &str) -> Result<Value> {
        let module_val = self.load_module("sys")?;
        let ValueKind::PyModule(module) = module_val.kind() else {
            return Err(PyError::runtime(
                "internal: sys is not a module".to_string(),
            ));
        };
        let stream = module.borrow().get_attr_value(name);
        Ok(stream.unwrap_or_else(Value::none))
    }

    /// Assign `sys.<name>`, importing `sys` on demand.
    pub(crate) fn set_std_stream(&mut self, name: &str, value: Value) -> Result<()> {
        let module_val = self.load_module("sys")?;
        let ValueKind::PyModule(module) = module_val.kind() else {
            return Err(PyError::runtime(
                "internal: sys is not a module".to_string(),
            ));
        };
        module.borrow_mut().insert_attr(name.to_string(), value);
        Ok(())
    }

    /// `sys.<name>` when `sys` has been imported, without importing it.
    /// `None` means `sys` is not loaded (or has no such attribute).
    pub(crate) fn loaded_std_stream(&self, name: &str) -> Option<Value> {
        let module_val = self.cold.module_cache.borrow().get("sys").cloned()?;
        let ValueKind::PyModule(module) = module_val.kind() else {
            return None;
        };
        module.borrow().get_attr_value(name)
    }

    /// Call `method` on a native standard-stream layer (`sys.stdout`,
    /// `sys.stdout.buffer`, `sys.stdout.buffer.raw`, ...), with this
    /// interpreter's codec registry and Python protocols behind it.
    pub(crate) fn call_std_stream_method(
        &mut self,
        receiver: &Value,
        method: &str,
        args: Vec<Value>,
        kwargs: &indexmap::IndexMap<String, Value>,
    ) -> Result<Value> {
        pyrust_builtins::file::call_stdio_method(
            receiver,
            method,
            args,
            kwargs,
            &mut InterpStdioHost { interp: self },
        )
    }

    /// `print()`'s writes to a native standard stream: `pieces` in order,
    /// then a flush when `flush` (or the stream's `write_through`) asks.
    pub(crate) fn write_std_stream_text(
        &mut self,
        stream: &Value,
        pieces: &[&str],
        flush: bool,
    ) -> Result<()> {
        pyrust_builtins::file::write_std_text(
            stream,
            pieces,
            flush,
            &mut InterpStdioHost { interp: self },
        )
    }

    /// `input([prompt])` on the native `sys.stdin` and `sys.stdout`: the
    /// prompt is written and flushed through `stdout`, and the line is read
    /// and decoded through `stdin`, so `input()` shares the streams'
    /// encodings and read-ahead.
    pub(crate) fn input_via_native_streams(
        &mut self,
        stdin: &Value,
        stdout: &Value,
        prompt: Option<&str>,
    ) -> Result<Value> {
        if let Some(prompt) = prompt {
            self.write_std_stream_text(stdout, &[prompt], true)?;
        } else {
            // CPython flushes `sys.stdout` before reading and ignores errors.
            let _ = pyrust_builtins::file::flush_std_text(stdout);
        }
        let line =
            pyrust_builtins::file::readline_std_text(stdin, &mut InterpStdioHost { interp: self })?;
        let text = line.as_str().unwrap_or_default();
        if text.is_empty() {
            return Err(PyError::named(
                "EOFError",
                "EOF when reading a line".to_string(),
            ));
        }
        Ok(Value::string(
            text.strip_suffix(char::from(10u8)).unwrap_or(text),
        ))
    }

    /// `init_stdio_encoding` and `create_stdio` for an encoding chosen with
    /// `PYTHONIOENCODING`: resolve the codec name the streams report, and
    /// stop with CPython's fatal startup error for an unknown or non-text
    /// codec.
    pub(crate) fn initialize_std_stream_encodings(&mut self) {
        let Some(encoding) = self.cold.runtime_config.stdio_encoding.clone() else {
            return;
        };
        let mut host = InterpStdioHost { interp: self };
        let codec = match pyrust_builtins::file::NativeHost.lookup_text_encoding(&encoding) {
            Ok(codec) => Ok(codec),
            Err(_) => host.registry_codec_name(&encoding),
        };
        let codec = match codec {
            Ok(codec) => codec,
            Err(err) => {
                let not_text = err.to_string().contains("is not a text encoding");
                let context = if not_text {
                    "init_sys_streams: can't initialize sys standard streams"
                } else {
                    "init_stdio_encoding: failed to get the Python codec name of the stdio encoding"
                };
                let text = err.to_string();
                let detail = if text.starts_with("LookupError") {
                    text
                } else {
                    format!("LookupError: {text}")
                };
                let _ = std::io::Write::flush(&mut std::io::stdout());
                eprintln!(
                    "Fatal Python error: {context}\nPython runtime state: core initialized\n{detail}\n"
                );
                std::process::exit(1);
            }
        };
        for name in [
            "stdin",
            "stdout",
            "stderr",
            "__stdin__",
            "__stdout__",
            "__stderr__",
        ] {
            if let Some(stream) = self.loaded_std_stream(name) {
                pyrust_builtins::file::set_std_stream_encoding(&stream, &codec);
            }
        }
    }
}

/// The interpreter's codec registry and Python protocols behind the native
/// standard streams (`pyrust_builtins::file::StdioHost`).
struct InterpStdioHost<'a> {
    interp: &'a mut Interpreter,
}

impl InterpStdioHost<'_> {
    /// `codecs.lookup(encoding).name`, rejecting non-text codecs the way
    /// `_PyCodec_LookupTextEncoding(encoding, "codecs.open()")` does.
    fn registry_codec_name(&mut self, encoding: &str) -> Result<String> {
        let info = self.interp.lookup_text_codec(encoding, "codecs.open()")?;
        if matches!(info.kind(), ValueKind::Tuple(_)) {
            return Ok(encoding.to_string());
        }
        let name = self.interp.get_attr(&info, "name")?;
        Ok(name
            .as_str()
            .map_or_else(|| encoding.to_string(), str::to_string))
    }
}

impl pyrust_builtins::file::StdioHost for InterpStdioHost<'_> {
    fn encode(&mut self, text: &str, encoding: &str, errors: &str) -> Result<Vec<u8>> {
        let encoded = self.interp.encode_str_via_codecs(text, encoding, errors)?;
        match encoded.kind() {
            ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
            _ => Err(PyError::runtime("stdio: encoder returned no bytes".into())),
        }
    }

    fn decode(&mut self, data: &[u8], encoding: &str, errors: &str) -> Result<String> {
        let decoded = self
            .interp
            .decode_bytes_via_codecs(data, encoding, errors)?;
        decoded
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| PyError::runtime("stdio: decoder returned no str".into()))
    }

    fn lookup_text_encoding(&mut self, encoding: &str) -> Result<String> {
        match pyrust_builtins::file::NativeHost.lookup_text_encoding(encoding) {
            Ok(codec) => Ok(codec),
            Err(_) => self.registry_codec_name(encoding),
        }
    }

    fn locale_encoding(&mut self) -> Result<String> {
        let locale = self.interp.load_module("_locale")?;
        let getencoding = self.interp.get_attr(&locale, "getencoding")?;
        let encoding = self.interp.call_function_expanded(getencoding, &[])?;
        Ok(encoding.as_str().unwrap_or("utf-8").to_string())
    }

    fn index(&mut self, value: &Value) -> Result<Option<i64>> {
        let Some(index) = self.interp.try_value_to_index(value)? else {
            return Ok(None);
        };
        match index.kind() {
            ValueKind::Int(n) => Ok(Some(n)),
            ValueKind::Bool(b) => Ok(Some(i64::from(b))),
            _ => Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C ssize_t".to_string(),
            )),
        }
    }

    fn iterate(&mut self, value: &Value) -> Result<Vec<Value>> {
        self.interp.collect_iterable(value)
    }

    fn bytes_like(&mut self, value: &Value) -> Result<Option<Vec<u8>>> {
        try_extract_buffer_bytes(self.interp, value)
    }

    fn readinto(
        &mut self,
        target: &Value,
        fill: &mut dyn FnMut(&mut [u8]) -> Result<usize>,
    ) -> Result<Option<usize>> {
        let handle = match acquire_writable_buffer(self.interp, target) {
            Ok(handle) => handle,
            // Not a writable buffer: the caller names the argument.
            Err(err) if err.class_name_is("TypeError") => return Ok(None),
            Err(err) => return Err(err),
        };
        let filled = {
            let mut data = handle.data.borrow_mut();
            fill(&mut data[handle.offset..handle.offset + handle.len])
        };
        handle.release(self.interp)?;
        filled.map(Some)
    }
}
