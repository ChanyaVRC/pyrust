// `_frozen_importlib_external` module — 100% native-Rust implementation of
// CPython 3.12's external/filesystem import machinery (`PathFinder`,
// `FileFinder`, `SourceFileLoader`, `SourcelessFileLoader`,
// `ExtensionFileLoader`, `NamespaceLoader`, `_NamespacePath`,
// `spec_from_file_location`, `cache_from_source`, `source_from_cache`,
// `decode_source`, `MAGIC_NUMBER`, `_pack_uint32`, `_unpack_uint32`, and
// suffix constants).
//
// Aliased as `importlib._bootstrap_external` once `importlib` is imported.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBytesLike, PyIndex};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let machinery = crate::builtin_modules::importlib_machinery::bootstrap_machinery(interp)?;
    for name in [
        "PathFinder",
        "FileFinder",
        "SourceFileLoader",
        "SourcelessFileLoader",
        "ExtensionFileLoader",
        "NamespaceLoader",
        "SOURCE_SUFFIXES",
        "BYTECODE_SUFFIXES",
        "DEBUG_BYTECODE_SUFFIXES",
        "OPTIMIZED_BYTECODE_SUFFIXES",
        "EXTENSION_SUFFIXES",
        "WindowsRegistryFinder",
    ] {
        if let Ok(val) = interp.get_attr(&machinery, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    // The `_bootstrap_external` internals `importlib.machinery` keeps private.
    for name in crate::builtin_modules::importlib_machinery::HIDDEN_CLASS_NAMES {
        if name.starts_with("_FileFinder") {
            continue;
        }
        let class = crate::builtin_modules::importlib_machinery::hidden_class(interp, name)?;
        module.borrow_mut().insert_attr((*name).to_string(), class);
    }
    // `_NamespaceLoader = NamespaceLoader`, kept for `module_from_spec()`.
    if let Ok(val) = interp.get_attr(&machinery, "NamespaceLoader") {
        module
            .borrow_mut()
            .insert_attr("_NamespaceLoader".to_string(), val);
    }
    let util = crate::builtin_modules::importlib_util::bootstrap_util(interp)?;
    for name in [
        "spec_from_file_location",
        "cache_from_source",
        "source_from_cache",
        "decode_source",
        "MAGIC_NUMBER",
    ] {
        if let Ok(val) = interp.get_attr(&util, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        #[cfg(windows)]
        "path_sep" => Value::string("\\"),
        #[cfg(not(windows))]
        "path_sep" => Value::string("/"),
        #[cfg(windows)]
        "path_separators" => Value::string("\\/"),
        #[cfg(not(windows))]
        "path_separators" => Value::string("/"),
    }

    /// Convert a 32-bit integer to little-endian.
    fn _pack_uint32(x: PyIndex) -> Result<Value> {
        let v = x.expect_i64("_pack_uint32", "x")?;
        let u = u32::try_from(v).map_err(|_| {
            PyError::named("OverflowError", "can't convert int to 32-bit unsigned bytes")
        })?;
        Ok(Value::bytes(u.to_le_bytes().to_vec()))
    }

    /// Convert 4 bytes in little-endian to an integer.
    fn _unpack_uint32(data: PyBytesLike<'_>) -> Result<Value> {
        let bytes = data.as_bytes();
        if bytes.len() != 4 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 4 bytes, got {}", bytes.len()),
            ));
        }
        let u = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        Ok(Value::int(i64::from(u)))
    }
}
