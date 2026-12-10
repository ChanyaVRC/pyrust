//! The services a standard stream borrows from its caller.
//!
//! A `TextIOWrapper` looks codecs up in the codec registry, encodes and
//! decodes through them, and converts some arguments with Python protocols
//! (`__index__`, iteration, the buffer protocol).  The interpreter implements
//! [`StdioHost`] with those Python semantics.  [`NativeHost`] covers the
//! built-in codecs and plain argument types for callers that have no
//! interpreter (the receiver-only `BuiltinTypeOps` entry points).

use pyrust_core::{PyError, Result, Value, ValueKind};

/// Codec and conversion services for a standard stream.
pub trait StdioHost {
    /// `text.encode(encoding, errors)`.
    fn encode(&mut self, text: &str, encoding: &str, errors: &str) -> Result<Vec<u8>>;

    /// `data.decode(encoding, errors)`.
    fn decode(&mut self, data: &[u8], encoding: &str, errors: &str) -> Result<String>;

    /// `_PyCodec_LookupTextEncoding(encoding, "codecs.open()")`: the codec's
    /// `CodecInfo.name`, or `LookupError` for an unknown or non-text codec.
    fn lookup_text_encoding(&mut self, encoding: &str) -> Result<String>;

    /// The locale encoding (what `encoding="locale"` selects).
    fn locale_encoding(&mut self) -> Result<String>;

    /// `value` through the index protocol, or `None` when it has none.
    fn index(&mut self, value: &Value) -> Result<Option<i64>>;

    /// The items of an iterable (`writelines`).
    fn iterate(&mut self, value: &Value) -> Result<Vec<Value>>;

    /// The bytes of a bytes-like object, or `None` when `value` does not
    /// export a buffer.
    fn bytes_like(&mut self, value: &Value) -> Result<Option<Vec<u8>>>;

    /// Let `fill` write into the writable buffer `target` and return the
    /// count it reports, or `None` when `target` is not a writable buffer.
    fn readinto(
        &mut self,
        target: &Value,
        fill: &mut dyn FnMut(&mut [u8]) -> Result<usize>,
    ) -> Result<Option<usize>>;
}

/// The codec names a `TextIOWrapper` resolves without the codec registry
/// (CPython's `encodefuncs` table), as `CodecInfo.name`.
pub(super) fn builtin_codec_name(encoding: &str) -> Option<&'static str> {
    let normalized: String = encoding
        .bytes()
        .map(|b| match b {
            b'-' | b' ' => '_',
            b => char::from(b.to_ascii_lowercase()),
        })
        .collect();
    Some(match normalized.as_str() {
        "utf_8" | "utf8" | "u8" | "utf" | "cp65001" => "utf-8",
        "latin_1" | "latin1" | "latin" | "l1" | "iso8859_1" | "iso_8859_1" | "8859" | "cp819"
        | "ibm819" | "iso_ir_100" | "csisolatin1" => "iso8859-1",
        "ascii" | "us_ascii" | "646" | "us" | "cp367" | "csascii" | "ibm367" | "iso646_us"
        | "iso_ir_6" | "ansi_x3.4_1968" | "ansi_x3_4_1968" => "ascii",
        "utf_16" | "utf16" => "utf-16",
        "utf_16_le" | "utf_16le" => "utf-16-le",
        "utf_16_be" | "utf_16be" => "utf-16-be",
        "utf_32" | "utf32" => "utf-32",
        "utf_32_le" | "utf_32le" => "utf-32-le",
        "utf_32_be" | "utf_32be" => "utf-32-be",
        _ => return None,
    })
}

/// Whether `codec` (a normalized `CodecInfo.name`) maps ASCII bytes
/// `0x00..=0x7F` 1:1 to Unicode code points `U+0000..=U+007F` in both
/// directions without shift state, so pure-ASCII stdio reads and writes can
/// avoid importing Python's codec registry.
pub(super) fn is_ascii_compatible_codec(codec: &str) -> bool {
    matches!(
        codec,
        "utf-8"
            | "ascii"
            | "iso8859-1"
            | "cp437"
            | "cp720"
            | "cp737"
            | "cp775"
            | "cp850"
            | "cp852"
            | "cp855"
            | "cp857"
            | "cp858"
            | "cp860"
            | "cp861"
            | "cp862"
            | "cp863"
            | "cp865"
            | "cp866"
            | "cp869"
            | "cp874"
            | "cp932"
            | "cp936"
            | "cp949"
            | "cp950"
            | "cp1250"
            | "cp1251"
            | "cp1252"
            | "cp1253"
            | "cp1254"
            | "cp1255"
            | "cp1256"
            | "cp1257"
            | "cp1258"
    )
}

/// A host with only the built-in codecs and error handlers.
pub struct NativeHost;

impl StdioHost for NativeHost {
    fn encode(&mut self, text: &str, encoding: &str, errors: &str) -> Result<Vec<u8>> {
        let encoded = crate::string::encode_str_to_bytes(text, encoding, errors)?;
        match encoded.kind() {
            ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
            _ => Err(PyError::runtime("stdio: encoder returned no bytes".into())),
        }
    }

    fn decode(&mut self, data: &[u8], encoding: &str, errors: &str) -> Result<String> {
        let decoded = crate::bytes::decode_bytes(data, encoding, errors)?;
        decoded
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| PyError::runtime("stdio: decoder returned no str".into()))
    }

    fn lookup_text_encoding(&mut self, encoding: &str) -> Result<String> {
        if let Some(name) = builtin_codec_name(encoding) {
            return Ok(name.to_string());
        }
        // Any other codec the native decoder knows is accepted under its
        // normalized spelling.
        crate::bytes::decode_bytes(b"", encoding, "strict")?;
        Ok(encoding.to_ascii_lowercase().replace('_', "-"))
    }

    fn locale_encoding(&mut self) -> Result<String> {
        Ok(super::windows_ansi_encoding().unwrap_or_else(|| "utf-8".to_string()))
    }

    fn index(&mut self, value: &Value) -> Result<Option<i64>> {
        Ok(match value.kind() {
            ValueKind::Int(n) => Some(n),
            ValueKind::Bool(b) => Some(i64::from(b)),
            _ => None,
        })
    }

    fn iterate(&mut self, value: &Value) -> Result<Vec<Value>> {
        match value.kind() {
            ValueKind::List(items) => Ok(items.to_vec()),
            ValueKind::Tuple(items) => Ok(items.to_vec()),
            _ => Err(PyError::named(
                "TypeError",
                format!(
                    "'{}' object is not iterable",
                    pyrust_core::builtin_type_name(value)
                ),
            )),
        }
    }

    fn bytes_like(&mut self, value: &Value) -> Result<Option<Vec<u8>>> {
        if let ValueKind::Bytes(bytes) = value.kind() {
            return Ok(Some(bytes.as_slice().to_vec()));
        }
        if let Some(bytes) = crate::bytearray::as_bytearray_snapshot(value) {
            return Ok(Some(bytes));
        }
        if crate::memoryview::is_memoryview(value) {
            return crate::memoryview::to_bytes_checked(value).map(Some);
        }
        Ok(None)
    }

    fn readinto(
        &mut self,
        target: &Value,
        fill: &mut dyn FnMut(&mut [u8]) -> Result<usize>,
    ) -> Result<Option<usize>> {
        if let Some(data) = crate::bytearray::as_bytearray_rc(target) {
            let mut data = data.borrow_mut();
            return fill(&mut data[..]).map(Some);
        }
        if crate::memoryview::is_memoryview(target) {
            let (data, offset, len) = crate::memoryview::writable_contiguous_range(target)?;
            let mut data = data.borrow_mut();
            return fill(&mut data[offset..offset + len]).map(Some);
        }
        Ok(None)
    }
}
