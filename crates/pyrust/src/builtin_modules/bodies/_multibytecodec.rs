// `_multibytecodec` module — 100% native Rust port of CPython 3.12.3's
// `Modules/cjkcodecs/multibytecodec.c` (issue #3912).
//
// The classes here are thin shells: the encode / decode loops, the error
// callbacks and the stateful contexts live in `codecs/cjk.rs` (next to the
// `codecs` helpers they share), and the codecs themselves in
// `pyrust_builtins::cjk`.  As in CPython, `MultibyteCodec` is not a module
// attribute: its objects come from `_codecs_<xx>.getcodec(name)`, and
// `MultibyteIncrementalEncoder` & co. read the codec from the `codec`
// attribute of the subclass `encodings.<codec>` defines.
//
// Reference: CPython 3.12 `Modules/cjkcodecs/multibytecodec.c`

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::codecs::cjk::{self as mb, CtxKind};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pyrust_core::gil_local! {
    static CODEC_CLASS: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
}

/// A new `MultibyteCodec` object for codec `idx` of `pyrust_builtins::cjk`
/// (`_getcodec` of `cjkcodecs.h`).
pub(crate) fn new_codec(interp: &mut Interpreter, idx: usize) -> Result<Value> {
    if CODEC_CLASS.with(|slot| slot.borrow().is_none()) {
        interp.load_module("_multibytecodec")?;
    }
    let class = CODEC_CLASS
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("_multibytecodec: module is not initialised".into()))?;
    mb::new_codec_object(&class, idx)
}

/// Hide `MultibyteCodec` (CPython creates the type but does not add it to the
/// module) and give the classes their C `tp_name`.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let codec = module.borrow_mut().attrs.shift_remove("MultibyteCodec");
    let Some(ValueKind::PyClass(codec)) = codec.as_ref().map(Value::kind) else {
        return Err(PyError::runtime(
            "_multibytecodec: MultibyteCodec is missing".into(),
        ));
    };
    {
        let mut class = codec.borrow_mut();
        class.error_name = Some(mb::CODEC_TP);
        class.slots = Some(indexmap::IndexSet::new());
        class.bump_mutation_version();
    }
    CODEC_CLASS.with(|slot| *slot.borrow_mut() = Some(Rc::clone(codec)));
    for kind in [
        CtxKind::Encoder,
        CtxKind::Decoder,
        CtxKind::Reader,
        CtxKind::Writer,
    ] {
        let tp = kind.tp_name();
        let name = tp.rsplit('.').next().unwrap_or(tp);
        let value = module.borrow().get_attr_value(name);
        if let Some(ValueKind::PyClass(class)) = value.as_ref().map(Value::kind) {
            let mut class = class.borrow_mut();
            class.error_name = Some(tp);
            class.bump_mutation_version();
        }
    }
    Ok(())
}

fn no_instances(args: &[ExpandedCallArg]) -> PyError {
    let _ = args;
    PyError::named(
        "TypeError",
        format!("cannot create '{}' instances", mb::CODEC_TP),
    )
}

fn readonly_attribute() -> PyError {
    PyError::named("AttributeError", "readonly attribute")
}

pyrust_module! {
    class MultibyteCodec {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            Err(no_instances(args))
        }

        fn encode(args) -> Result<Value> {
            mb::codec_encode(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            mb::codec_decode(_interp, args)
        }
    }

    class MultibyteIncrementalEncoder {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            mb::ctx_new(_interp, CtxKind::Encoder, args)
        }

        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }

        fn encode(args) -> Result<Value> {
            mb::encoder_encode(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            let _ = _interp;
            mb::encoder_getstate(args)
        }

        fn setstate(args) -> Result<Value> {
            mb::encoder_setstate(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            let _ = _interp;
            mb::encoder_reset(args)
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_errors_get(self_val.0, CtxKind::Encoder)
        }

        #[setter("errors")]
        fn set_errors(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            mb::ctx_errors_set(self_val.0, CtxKind::Encoder, &value.0)?;
            Ok(Value::none())
        }
    }

    class MultibyteIncrementalDecoder {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            mb::ctx_new(_interp, CtxKind::Decoder, args)
        }

        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }

        fn decode(args) -> Result<Value> {
            mb::decoder_decode(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            let _ = _interp;
            mb::decoder_getstate(args)
        }

        fn setstate(args) -> Result<Value> {
            let _ = _interp;
            mb::decoder_setstate(args)
        }

        fn reset(args) -> Result<Value> {
            let _ = _interp;
            mb::decoder_reset(args, CtxKind::Decoder)
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_errors_get(self_val.0, CtxKind::Decoder)
        }

        #[setter("errors")]
        fn set_errors(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            mb::ctx_errors_set(self_val.0, CtxKind::Decoder, &value.0)?;
            Ok(Value::none())
        }
    }

    class MultibyteStreamReader {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            mb::ctx_new(_interp, CtxKind::Reader, args)
        }

        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }

        fn read(args) -> Result<Value> {
            mb::reader_read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            mb::reader_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            mb::reader_readlines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            let _ = _interp;
            mb::decoder_reset(args, CtxKind::Reader)
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_errors_get(self_val.0, CtxKind::Reader)
        }

        #[setter("errors")]
        fn set_errors(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            mb::ctx_errors_set(self_val.0, CtxKind::Reader, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn stream(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_stream_get(self_val.0, CtxKind::Reader)
        }

        #[setter("stream")]
        fn set_stream(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }
    }

    class MultibyteStreamWriter {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            mb::ctx_new(_interp, CtxKind::Writer, args)
        }

        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }

        fn write(args) -> Result<Value> {
            mb::writer_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            mb::writer_writelines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            mb::writer_reset(_interp, args)
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_errors_get(self_val.0, CtxKind::Writer)
        }

        #[setter("errors")]
        fn set_errors(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            mb::ctx_errors_set(self_val.0, CtxKind::Writer, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn stream(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mb::ctx_stream_get(self_val.0, CtxKind::Writer)
        }

        #[setter("stream")]
        fn set_stream(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }
    }

    fn __create_codec(arg: PyValueRef<'_>) -> Result<Value> {
        let _ = (_interp, arg);
        Err(PyError::named("ValueError", "argument type invalid"))
    }
}
