// `_crypt` module — 100% native-Rust POSIX `crypt(3)` implementation (PEP 594, #4000).
//
// Backed by `builtin_modules::crypt_engine` with zero external `-lcrypt` C linkage
// so Linux x86_64/aarch64 and macOS x86_64/aarch64 wheels compile cleanly everywhere.
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: <https://docs.python.org/3.12/library/crypt.html>

use pyrust_derive::pyrust_module;

use crate::builtin_modules::crypt_engine::{CryptError, crypt_hash};
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::PyStr;
use crate::value::Value;

pyrust_module! {
    /// Hash a *word* with the given *salt* and return the hashed password.
    fn crypt(#[positional_only] word: PyStr<'_>, #[positional_only] salt: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        if word.as_bytes().contains(&0) || salt.as_bytes().contains(&0) {
            return Err(PyError::named(
                "ValueError",
                "embedded null character".to_string(),
            ));
        }
        match crypt_hash(word.as_bytes(), salt.as_bytes()) {
            Ok(hashed) => Ok(Value::string(hashed)),
            Err(CryptError::InvalidSalt) => Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(libc::EINVAL),
                None,
            )),
        }
    }
}
