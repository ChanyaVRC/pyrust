// `importlib._abc` module — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/_abc.py` (issue #3964).
//
// Defines the root `Loader` ABC (metaclass `abc.ABCMeta`) shared by
// `importlib.abc.Loader` and `importlib.util.Loader` without pulling in the
// rest of `importlib.abc`.
//
// Reference: <https://docs.python.org/3.12/library/importlib.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, PySet, Value, ValueKind};

/// Wire `Loader`'s metaclass (`abc.ABCMeta`), `__abstractmethods__`,
/// `_abc_impl`, and bind `_bootstrap` and `abc` onto `importlib._abc`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let abc_mod = interp.load_module("abc")?;
    let abc_meta_val = interp.get_attr(&abc_mod, "ABCMeta")?;
    if let ValueKind::PyClass(abc_meta) = abc_meta_val.kind()
        && let Some(loader_val) = module.borrow().attrs.get("Loader").cloned()
        && let ValueKind::PyClass(loader_cls) = loader_val.kind()
    {
        let mut cls = loader_cls.borrow_mut();
        cls.metatype = Some(Rc::clone(abc_meta));
        cls.attrs
            .insert("__module__".to_string(), Value::string("importlib._abc"));
        cls.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        cls.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
    }

    let bootstrap = interp.load_module("importlib._bootstrap")?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("_bootstrap".to_string(), bootstrap);
        m.insert_attr("abc".to_string(), abc_mod);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("Subset of importlib.abc used to reduce importlib.util imports."),
    }

    /// Abstract base class for import loaders.
    class Loader {
        /// Return a module to initialize and into which to load.
        ///
        /// This method should raise ImportError if anything prevents it
        /// from creating a new module.  It may return None to indicate
        /// that the spec should create the new module.
        fn create_module(
            #[positional_only] _self: PyValueRef<'_>,
            _spec: PyValue,
        ) -> Result<Value> {
            Ok(Value::none())
        }

        /// Return the loaded module.
        ///
        /// The module must be added to sys.modules and have import-related
        /// attributes set properly.  The fullname is a str.
        ///
        /// ImportError is raised on failure.
        ///
        /// This method is deprecated in favor of loader.exec_module(). If
        /// exec_module() exists then it is used to provide a backwards-compatible
        /// functionality for this method.
        fn load_module(
            #[positional_only] self_val: PyValueRef<'_>,
            fullname: PyValue,
        ) -> Result<Value> {
            if _interp.get_attr(self_val.0, "exec_module").is_err() {
                return Err(PyError::import_error(
                    "ImportError",
                    String::new(),
                    None,
                ));
            }
            let bootstrap = _interp.load_module("importlib._bootstrap")?;
            let shim = _interp.get_attr(&bootstrap, "_load_module_shim")?;
            _interp.call_function_expanded(
                shim,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: self_val.0.clone(),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: fullname.0,
                    },
                ],
            )
        }
    }
}
