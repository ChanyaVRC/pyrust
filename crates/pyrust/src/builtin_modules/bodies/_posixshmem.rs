// `_posixshmem` module — 100% native Rust implementation of Python 3.12.3's
// POSIX shared memory primitives (`shm_open`, `shm_unlink`) (issue #3982).
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs` (raises
// `ModuleNotFoundError` on Windows, matching CPython 3.12.3).
// Reference: CPython 3.12.3 `Modules/_multiprocessing/posixshmem.c`.

use std::ffi::CString;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::{PyIndex, PyStr};
use crate::value::Value;

fn to_cstring(path: &str) -> Result<CString> {
    CString::new(path).map_err(|_| PyError::named("ValueError", "embedded null character"))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("POSIX shared memory module"),
    }

    /// Open a shared memory object.  Wrapper around shm_open(3).
    fn shm_open(
        path: PyStr<'_>,
        flags: PyIndex,
        #[default(0o777i64.into())] mode: PyIndex,
    ) -> Result<Value> {
        let _ = _interp;
        let c_path = to_cstring(&path)?;
        let flags_i64 = flags.expect_i64(FN_NAME, "flags")?;
        let flags_c = libc::c_int::try_from(flags_i64).map_err(|_| {
            PyError::named("OverflowError", "Python int too large to convert to C int")
        })?;
        let mode_i64 = mode.expect_i64(FN_NAME, "mode")?;
        let mode_c = libc::c_int::try_from(mode_i64).map_err(|_| {
            PyError::named("OverflowError", "Python int too large to convert to C int")
        })?;

        loop {
            // SAFETY: `c_path` is a valid NUL-terminated C string. On macOS/iOS
            // `libc::shm_open` is variadic so default argument promotion requires
            // `c_uint`, whereas Linux declares a fixed `mode_t` third parameter.
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let fd = unsafe { libc::shm_open(c_path.as_ptr(), flags_c, mode_c as libc::c_uint) };
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let fd = unsafe { libc::shm_open(c_path.as_ptr(), flags_c, mode_c as libc::mode_t) };

            if fd >= 0 {
                return Ok(Value::int(i64::from(fd)));
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(PyError::from_io_error(&err, Some(&path)));
        }
    }

    /// Remove a shared memory object (similar to unlink()).
    ///
    /// Remove a shared memory object name, and, once all processes  have  unmapped
    /// the object, de-allocates and destroys the contents of the associated memory
    /// region.
    fn shm_unlink(path: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        let c_path = to_cstring(&path)?;

        loop {
            // SAFETY: `c_path` is a valid NUL-terminated C string.
            let rc = unsafe { libc::shm_unlink(c_path.as_ptr()) };
            if rc >= 0 {
                return Ok(Value::none());
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(PyError::from_io_error(&err, Some(&path)));
        }
    }
}
