// `_pickle` module — 100% native Rust port of CPython 3.12.3's
// `Modules/_pickle.c` (the accelerator `pickle` re-exports) and
// `Objects/picklebufobject.c` (`pickle.PickleBuffer`), issue #3671.
//
// * `Pickler` / `Unpickler` keep their state in an invisible native slot;
//   Python subclasses override `persistent_id`, `reducer_override`,
//   `dispatch_table`, `find_class` and `persistent_load` exactly as with the
//   C types (`_pickle/methods.rs`).
// * The pickler (`_pickle/pickler.rs`) writes the same bytes as CPython for
//   protocols 0-5: framing, memoization, batching, `save_global`
//   (`STACK_GLOBAL`, `EXT1/2/4`, the Python 2 name mapping), the full
//   reduction protocol and out-of-band buffers.
// * The unpickler (`_pickle/unpickler.rs`) runs every opcode with C's stack /
//   mark / memo model and error messages, reading from memory or a file.
//
// Per-interpreter state lives in `gil_local!` slots (`_pickle/support.rs`).
//
// Reference: <https://docs.python.org/3.12/library/pickle.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexSet;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

#[path = "_pickle/args.rs"]
mod args;
#[path = "_pickle/buffer.rs"]
pub(crate) mod buffer;
#[path = "_pickle/docs.rs"]
pub(crate) mod docs;
#[path = "_pickle/methods.rs"]
mod methods;
#[path = "_pickle/opcodes.rs"]
pub(crate) mod opcodes;
#[path = "_pickle/pickler.rs"]
pub(crate) mod pickler;
#[path = "_pickle/support.rs"]
pub(crate) mod support;
#[path = "_pickle/unpickler.rs"]
mod unpickler;

/// The `__doc__` of a native `_pickle` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("_pickle.")?;
    Some(match name {
        "dump" => Some(docs::DUMP_DOC),
        "dumps" => Some(docs::DUMPS_DOC),
        "load" => Some(docs::LOAD_DOC),
        "loads" => Some(docs::LOADS_DOC),
        "Pickler.dump" => Some(docs::PICKLER_DUMP_DOC),
        "Pickler.clear_memo" => Some(docs::PICKLER_CLEAR_MEMO_DOC),
        "Unpickler.load" => Some(docs::UNPICKLER_LOAD_DOC),
        "Unpickler.find_class" => Some(docs::UNPICKLER_FIND_CLASS_DOC),
        "PickleBuffer.raw" => Some(docs::PICKLE_BUFFER_RAW_DOC),
        "PickleBuffer.release" => Some(docs::PICKLE_BUFFER_RELEASE_DOC),
        "PicklerMemoProxy.copy" => Some(docs::MEMO_PROXY_COPY_DOC),
        "PicklerMemoProxy.clear" => Some(docs::MEMO_PROXY_CLEAR_DOC),
        "PicklerMemoProxy.__reduce__" => Some(docs::MEMO_PROXY_REDUCE_DOC),
        "UnpicklerMemoProxy.copy" => Some(docs::UMEMO_PROXY_COPY_DOC),
        "UnpicklerMemoProxy.clear" => Some(docs::UMEMO_PROXY_CLEAR_DOC),
        "UnpicklerMemoProxy.__reduce__" => Some(docs::UMEMO_PROXY_REDUCE_DOC),
        _ => return None,
    })
}

/// `(attribute, tp_name, subclassable, vars() order)` of each native type.
const TYPES: &[(&str, &str, bool, &[&str])] = &[
    (
        "Pickler",
        "_pickle.Pickler",
        true,
        &[
            "__init__",
            "dump",
            "clear_memo",
            "__sizeof__",
            "bin",
            "fast",
            "dispatch_table",
            "memo",
            "persistent_id",
            "__doc__",
        ],
    ),
    (
        "Unpickler",
        "_pickle.Unpickler",
        true,
        &[
            "__init__",
            "load",
            "find_class",
            "__sizeof__",
            "memo",
            "persistent_load",
            "__doc__",
        ],
    ),
    (
        "PickleBuffer",
        "pickle.PickleBuffer",
        false,
        &[
            "__init__",
            "raw",
            "release",
            "__buffer__",
            "__release_buffer__",
            "__doc__",
        ],
    ),
    (
        "PicklerMemoProxy",
        "_pickle.PicklerMemoProxy",
        false,
        &["clear", "copy", "__reduce__", "__doc__"],
    ),
    (
        "UnpicklerMemoProxy",
        "_pickle.UnpicklerMemoProxy",
        false,
        &["clear", "copy", "__reduce__", "__doc__"],
    ),
];

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<support::ClassRc> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("_pickle: missing {name}"))),
    }
}

/// Give the classes CPython's `tp_name`s, no instance `__dict__`, and the C
/// types' `vars()` order; keep the first generation's classes across
/// re-imports (`except pickle.PicklingError` then matches every raise).
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    for (name, tp_name, subclassable, order) in TYPES {
        let class = module_class(module, name)?;
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        if !subclassable {
            class.non_subclassable_name = Some(tp_name);
        }
        class.slots = Some(IndexSet::new());
        if *name == "PickleBuffer" {
            class
                .attrs
                .insert("__module__".to_string(), Value::string("pickle"));
        }
        if name.ends_with("MemoProxy") {
            class.attrs.insert("__doc__".to_string(), Value::none());
        }
        for key in *order {
            if let Some(value) = class.attrs.shift_remove(*key) {
                class.attrs.insert((*key).to_string(), value);
            }
        }
        class.bump_mutation_version();
    }
    for (name, tp_name) in [
        ("PickleError", "_pickle.PickleError"),
        ("PicklingError", "_pickle.PicklingError"),
        ("UnpicklingError", "_pickle.UnpicklingError"),
    ] {
        let class = module_class(module, name)?;
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        class.attrs.insert("__doc__".to_string(), Value::none());
        class.bump_mutation_version();
    }

    let fresh = support::Classes {
        pickle_error: Some(module_class(module, "PickleError")?),
        pickling_error: Some(module_class(module, "PicklingError")?),
        unpickling_error: Some(module_class(module, "UnpicklingError")?),
        pickler: Some(module_class(module, "Pickler")?),
        unpickler: Some(module_class(module, "Unpickler")?),
        pickle_buffer: Some(module_class(module, "PickleBuffer")?),
        pickler_memo_proxy: Some(module_class(module, "PicklerMemoProxy")?),
        unpickler_memo_proxy: Some(module_class(module, "UnpicklerMemoProxy")?),
    };
    let shared = support::register_classes(fresh);

    let mut m = module.borrow_mut();
    for (name, class) in [
        ("PickleError", &shared.pickle_error),
        ("PicklingError", &shared.pickling_error),
        ("UnpicklingError", &shared.unpickling_error),
        ("Pickler", &shared.pickler),
        ("Unpickler", &shared.unpickler),
        ("PickleBuffer", &shared.pickle_buffer),
    ] {
        if let Some(class) = class {
            m.insert_attr(name.to_string(), Value::py_class(Rc::clone(class)));
        }
    }
    // `vars(_pickle)`: the module dunders, the classes, the exceptions, then
    // the functions; the memo proxy types are not module attributes.
    m.remove_attr("PicklerMemoProxy");
    m.remove_attr("UnpicklerMemoProxy");
    for name in [
        "PickleBuffer",
        "PickleError",
        "Pickler",
        "PicklingError",
        "Unpickler",
        "UnpicklingError",
        "dump",
        "dumps",
        "load",
        "loads",
    ] {
        if let Some(value) = m.remove_attr(name) {
            m.insert_attr(name.to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    exception PickleError;

    exception PicklingError(PickleError);

    exception UnpicklingError(PickleError);

    class PickleBuffer {
        constants {
            "__doc__" => Value::string(docs::PICKLE_BUFFER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            buffer::init(_interp, args)
        }

        fn raw(args) -> Result<Value> {
            buffer::raw(_interp, args)
        }

        fn release(args) -> Result<Value> {
            buffer::release(args)
        }

        fn __buffer__(args) -> Result<Value> {
            buffer::buffer(_interp, args)
        }

        fn __release_buffer__(args) -> Result<Value> {
            buffer::release_buffer(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            buffer::reduce(args)
        }

        fn __reduce__(args) -> Result<Value> {
            buffer::reduce(args)
        }
    }

    class Pickler {
        constants {
            "__doc__" => Value::string(docs::PICKLER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::pickler_init(_interp, args)
        }

        fn dump(args) -> Result<Value> {
            methods::pickler_dump(_interp, args)
        }

        fn clear_memo(args) -> Result<Value> {
            methods::pickler_clear_memo(args)
        }

        #[getter]
        fn memo(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::pickler_get_memo(this.0)
        }

        #[setter("memo")]
        fn set_memo(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::pickler_set_memo(_interp, this.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn persistent_id(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::pickler_get_persid(this.0)
        }

        #[setter("persistent_id")]
        fn set_persistent_id(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::pickler_set_persid(_interp, this.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn dispatch_table(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::pickler_get_dispatch_table(this.0)
        }

        #[setter("dispatch_table")]
        fn set_dispatch_table(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::pickler_set_dispatch_table(this.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn bin(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::pickler_get_int(this.0, "bin")
        }

        #[setter("bin")]
        fn set_bin(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::pickler_set_int(_interp, this.0, "bin", &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn fast(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::pickler_get_int(this.0, "fast")
        }

        #[setter("fast")]
        fn set_fast(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::pickler_set_int(_interp, this.0, "fast", &value.0)?;
            Ok(Value::none())
        }
    }

    class Unpickler {
        constants {
            "__doc__" => Value::string(docs::UNPICKLER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::unpickler_init(_interp, args)
        }

        fn load(args) -> Result<Value> {
            methods::unpickler_load(_interp, args)
        }

        fn find_class(args) -> Result<Value> {
            methods::unpickler_find_class(_interp, args)
        }

        #[getter]
        fn memo(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::unpickler_get_memo(this.0)
        }

        #[setter("memo")]
        fn set_memo(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::unpickler_set_memo(_interp, this.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn persistent_load(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            methods::unpickler_get_persload(this.0)
        }

        #[setter("persistent_load")]
        fn set_persistent_load(
            #[positional_only] this: PyValueRef<'_>,
            #[positional_only] value: PyValue,
        ) -> Result<Value> {
            methods::unpickler_set_persload(_interp, this.0, &value.0)?;
            Ok(Value::none())
        }
    }

    class PicklerMemoProxy {
        fn clear(args) -> Result<Value> {
            methods::pickler_memo_clear(args)
        }

        fn copy(args) -> Result<Value> {
            methods::pickler_memo_copy(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::memo_reduce(_interp, args, false)
        }
    }

    class UnpicklerMemoProxy {
        fn clear(args) -> Result<Value> {
            methods::unpickler_memo_clear(args)
        }

        fn copy(args) -> Result<Value> {
            methods::unpickler_memo_copy(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::memo_reduce(_interp, args, true)
        }
    }

    fn dump(args) -> Result<Value> {
        methods::dump(_interp, args)
    }

    fn dumps(args) -> Result<Value> {
        methods::dumps(_interp, args)
    }

    fn load(args) -> Result<Value> {
        methods::load(_interp, args)
    }

    fn loads(args) -> Result<Value> {
        methods::loads(_interp, args)
    }
}
