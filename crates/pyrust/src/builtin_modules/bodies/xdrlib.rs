// `xdrlib` — 100% native-Rust port of CPython 3.12.3's `Lib/xdrlib.py`
// (PEP 594 legacy module, issue #3996).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyIndex, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, render_value_repr};
use crate::value::{PyModule, Value, ValueKind};

const MODULE_DOC: &str = "Implements (a subset of) Sun XDR -- eXternal Data Representation.\n\n\
See: RFC 1014\n\n";

const DEPRECATION_MSG: &str = "'xdrlib' is deprecated and slated for removal in Python 3.13";

const ERROR_DOC: &str = "Exception class for this module. Use:\n\n\
    except xdrlib.Error as var:\n\
        # var has the Error instance for the exception\n\n\
    Public ivars:\n\
        msg -- contains the message\n\n\
    ";

// Thread-local justification:
// (a) Why `gil_local!`: Holds the hidden `_ConversionErrorWrapper` `PyClass`
//     returned by `xdrlib.raise_conversion_error` so it is omitted from
//     `dir(xdrlib)` while remaining callable and bindable as a descriptor.
// (b) Multi-interpreter / multi-threaded impact: Re-populated on each module
//     import (`post_load_init`); isolated per thread.
pyrust_core::gil_local! {
    static CONVERSION_WRAPPER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn all_list() -> Value {
    Value::list(vec![
        Value::string("Error"),
        Value::string("Packer"),
        Value::string("Unpacker"),
        Value::string("ConversionError"),
    ])
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let f = interp.get_attr(obj, method)?;
    call_pos(interp, f, args)
}

fn get_self_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("xdrlib")
}

fn raise_xdr_error(interp: &mut Interpreter, msg: Value) -> PyError {
    if let Ok(m) = get_self_mod(interp)
        && let Ok(cls) = interp.get_attr(&m, "Error")
        && let Ok(inst) = call_pos(interp, cls, std::slice::from_ref(&msg))
    {
        return PyError::raised(inst);
    }
    let s = interp.render_value_as_str(&msg).unwrap_or_default();
    PyError::named("Exception", s)
}

fn raise_conversion_err(interp: &mut Interpreter, msg: Value, suppress_context: bool) -> PyError {
    if let Ok(m) = get_self_mod(interp)
        && let Ok(cls) = interp.get_attr(&m, "ConversionError")
        && let Ok(inst) = call_pos(interp, cls, std::slice::from_ref(&msg))
    {
        if suppress_context {
            let _ = interp.assign_attr(inst.clone(), "__cause__", Value::none());
            let _ = interp.assign_attr(inst.clone(), "__suppress_context__", Value::bool_(true));
        }
        return PyError::raised(inst);
    }
    let s = interp.render_value_as_str(&msg).unwrap_or_default();
    PyError::named("Exception", s)
}

fn is_struct_error(interp: &mut Interpreter, err: &PyError) -> bool {
    if let pyrust_core::PyErrorKind::Raised(exc_val) = err.kind()
        && let Ok(struct_mod) = interp.load_module("struct")
        && let Ok(err_cls) = interp.get_attr(&struct_mod, "error")
        && let Ok(res) = call_pos(
            interp,
            Value::builtin_function("isinstance"),
            &[exc_val.clone(), err_cls],
        )
    {
        return interp.truthy_value(&res).unwrap_or(false);
    }
    err.class_name_is("error")
}

fn first_exc_arg(interp: &mut Interpreter, err: &PyError) -> Value {
    match err.kind() {
        pyrust_core::PyErrorKind::Raised(exc_val) => {
            if let Ok(args_val) = interp.get_attr(exc_val, "args")
                && let Ok(items) = interp.collect_iterable(&args_val)
                && let Some(first) = items.into_iter().next()
            {
                return first;
            }
            Value::string(interp.render_value_as_str(exc_val).unwrap_or_default())
        }
        pyrust_core::PyErrorKind::Named(_, s)
        | pyrust_core::PyErrorKind::Class(_, s)
        | pyrust_core::PyErrorKind::Runtime(s) => Value::string(s.as_str()),
        _ => Value::string(err.to_string()),
    }
}

fn py_len(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    let n = call_pos(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(val),
    )?;
    n.as_int()
        .ok_or_else(|| PyError::named("TypeError", "len() did not return an int"))
}

fn py_slice(interp: &mut Interpreter, obj: &Value, start: Value, stop: Value) -> Result<Value> {
    let sl = call_pos(interp, Value::builtin_function("slice"), &[start, stop])?;
    call_method(interp, obj, "__getitem__", &[sl])
}

fn pack_struct_into_buf(
    interp: &mut Interpreter,
    self_val: &Value,
    fmt: &str,
    x: Value,
) -> Result<Value> {
    let struct_mod = interp.load_module("struct")?;
    let pack_fn = interp.get_attr(&struct_mod, "pack")?;
    let packed = match call_pos(interp, pack_fn, &[Value::string(fmt), x]) {
        Ok(b) => b,
        Err(e) if is_struct_error(interp, &e) => {
            let arg0 = first_exc_arg(interp, &e);
            return Err(raise_conversion_err(interp, arg0, true));
        }
        Err(e) => return Err(e),
    };
    let buf = interp.get_attr(self_val, "_Packer__buf")?;
    call_method(interp, &buf, "write", &[packed])?;
    Ok(Value::none())
}

fn unpack_struct_from_buf(
    interp: &mut Interpreter,
    self_val: &Value,
    fmt: &str,
    width: i64,
) -> Result<Value> {
    let pos_val = interp.get_attr(self_val, "_Unpacker__pos")?;
    let i = pos_val
        .as_int()
        .ok_or_else(|| PyError::named("TypeError", "position must be an int"))?;
    let j = i + width;
    interp.assign_attr(self_val.clone(), "_Unpacker__pos", Value::int(j))?;
    let buf = interp.get_attr(self_val, "_Unpacker__buf")?;
    let data = py_slice(interp, &buf, Value::int(i), Value::int(j))?;
    if py_len(interp, &data)? < width {
        return Err(PyError::named("EOFError", ""));
    }
    let struct_mod = interp.load_module("struct")?;
    let unpack_fn = interp.get_attr(&struct_mod, "unpack")?;
    let tup = call_pos(interp, unpack_fn, &[Value::string(fmt), data])?;
    call_method(interp, &tup, "__getitem__", &[Value::int(0)])
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let struct_mod = interp.load_module("struct")?;
    let io_mod = interp.load_module("io")?;
    let bytes_io = interp.get_attr(&io_mod, "BytesIO")?;
    let functools_mod = interp.load_module("functools")?;
    let wraps_fn = interp.get_attr(&functools_mod, "wraps")?;
    let warnings_mod = interp.load_module("warnings")?;

    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_cls = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[Value::string(DEPRECATION_MSG), dep_cls],
        &[("stacklevel", Value::int(1))],
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("struct".to_string(), struct_mod);
    m.insert_attr("BytesIO".to_string(), bytes_io);
    m.insert_attr("wraps".to_string(), wraps_fn);
    m.insert_attr("warnings".to_string(), warnings_mod);

    if let Some(wrapper_cls) = m.attrs.shift_remove("_ConversionErrorWrapper") {
        CONVERSION_WRAPPER_CLASS.with(|slot| {
            *slot.borrow_mut() = Some(wrapper_cls);
        });
    }

    // Wire exact CPython method aliases (`is`-identical function objects).
    if let Some(packer_val) = m.attrs.get("Packer").cloned()
        && let ValueKind::PyClass(cls) = packer_val.kind()
    {
        let mut c = cls.borrow_mut();
        for (alias, target) in [
            ("get_buf", "get_buffer"),
            ("pack_enum", "pack_int"),
            ("pack_hyper", "pack_uhyper"),
            ("pack_fopaque", "pack_fstring"),
            ("pack_opaque", "pack_string"),
            ("pack_bytes", "pack_string"),
        ] {
            if let Some(f) = c.attrs.get(target).cloned() {
                c.attrs.insert(alias.to_string(), f);
            }
        }
    }

    if let Some(unpacker_val) = m.attrs.get("Unpacker").cloned()
        && let ValueKind::PyClass(cls) = unpacker_val.kind()
    {
        let mut c = cls.borrow_mut();
        for (alias, target) in [
            ("unpack_enum", "unpack_int"),
            ("unpack_fopaque", "unpack_fstring"),
            ("unpack_opaque", "unpack_string"),
            ("unpack_bytes", "unpack_string"),
        ] {
            if let Some(f) = c.attrs.get(target).cloned() {
                c.attrs.insert(alias.to_string(), f);
            }
        }
    }

    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => all_list(),
    }

    class Error("Exception") {
        constants {
            "__doc__" => Value::string(ERROR_DOC),
        }

        fn __init__(#[positional_only] self_val: PyValueRef<'_>, msg: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "msg", msg.0)?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let msg = _interp.get_attr(self_val.0, "msg")?;
            Ok(Value::string(render_value_repr(_interp, &msg)?))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let msg = _interp.get_attr(self_val.0, "msg")?;
            Ok(Value::string(_interp.render_value_as_str(&msg)?))
        }
    }

    exception ConversionError(Error);

    class _ConversionErrorWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            func: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_func", func.0)?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            target_self: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            let func = _interp.get_attr(self_val.0, "_func")?;
            match call_pos(_interp, func, &[target_self.0, value.0]) {
                Ok(v) => Ok(v),
                Err(e) if is_struct_error(_interp, &e) => {
                    let arg0 = first_exc_arg(_interp, &e);
                    Err(raise_conversion_err(_interp, arg0, true))
                }
                Err(e) => Err(e),
            }
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] _objtype: OptValueRef<'_>,
        ) -> Result<Value> {
            if obj.0.is_none() {
                return Ok(self_val.0.clone());
            }
            let types_mod = _interp.load_module("types")?;
            let method_type = _interp.get_attr(&types_mod, "MethodType")?;
            call_pos(_interp, method_type, &[self_val.0.clone(), obj.0])
        }
    }

    /// Wrap any raised struct.errors in a ConversionError.
    fn raise_conversion_error(function: PyValue) -> Result<Value> {
        let wrapper_cls = CONVERSION_WRAPPER_CLASS
            .with(|slot| slot.borrow().clone())
            .ok_or_else(|| PyError::runtime("xdrlib: wrapper class not initialized".into()))?;
        let wrapper = call_pos(_interp, wrapper_cls, std::slice::from_ref(&function.0))?;
        let functools_mod = _interp.load_module("functools")?;
        let wraps_fn = _interp.get_attr(&functools_mod, "wraps")?;
        let decorator = call_pos(_interp, wraps_fn, &[function.0])?;
        call_pos(_interp, decorator, &[wrapper])
    }

    /// Pack various data representations into a buffer.
    class Packer {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "reset", &[])?;
            Ok(Value::none())
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let io_mod = _interp.load_module("io")?;
            let bytes_io = _interp.get_attr(&io_mod, "BytesIO")?;
            let buf = call_pos(_interp, bytes_io, &[])?;
            _interp.assign_attr(self_val.0.clone(), "_Packer__buf", buf)?;
            Ok(Value::none())
        }

        fn get_buffer(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let buf = _interp.get_attr(self_val.0, "_Packer__buf")?;
            call_method(_interp, &buf, "getvalue", &[])
        }

        fn pack_uint(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            pack_struct_into_buf(_interp, self_val.0, ">L", x.0)
        }

        fn pack_int(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            pack_struct_into_buf(_interp, self_val.0, ">l", x.0)
        }

        fn pack_bool(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            let buf = _interp.get_attr(self_val.0, "_Packer__buf")?;
            let bytes = if _interp.truthy_value(&x.0)? {
                b"\x00\x00\x00\x01".to_vec()
            } else {
                b"\x00\x00\x00\x00".to_vec()
            };
            call_method(_interp, &buf, "write", &[Value::bytes(bytes)])?;
            Ok(Value::none())
        }

        fn pack_uhyper(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            let op_mod = _interp.load_module("operator")?;
            let rshift = _interp.get_attr(&op_mod, "rshift")?;
            let and_fn = _interp.get_attr(&op_mod, "and_")?;
            let mask = Value::int(0xffff_ffff);

            let hi_res: Result<()> = (|| {
                let shifted = call_pos(_interp, rshift, &[x.0.clone(), Value::int(32)])?;
                let hi = call_pos(_interp, and_fn.clone(), &[shifted, mask.clone()])?;
                call_method(_interp, self_val.0, "pack_uint", &[hi])?;
                Ok(())
            })();
            match hi_res {
                Ok(()) => {}
                Err(e)
                    if e.class_name_is("TypeError") || is_struct_error(_interp, &e) =>
                {
                    let arg0 = first_exc_arg(_interp, &e);
                    return Err(raise_conversion_err(_interp, arg0, true));
                }
                Err(e) => return Err(e),
            }

            let lo_res: Result<()> = (|| {
                let lo = call_pos(_interp, and_fn, &[x.0, mask])?;
                call_method(_interp, self_val.0, "pack_uint", &[lo])?;
                Ok(())
            })();
            match lo_res {
                Ok(()) => Ok(Value::none()),
                Err(e)
                    if e.class_name_is("TypeError") || is_struct_error(_interp, &e) =>
                {
                    let arg0 = first_exc_arg(_interp, &e);
                    Err(raise_conversion_err(_interp, arg0, true))
                }
                Err(e) => Err(e),
            }
        }

        fn pack_float(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            pack_struct_into_buf(_interp, self_val.0, ">f", x.0)
        }

        fn pack_double(#[positional_only] self_val: PyValueRef<'_>, x: PyValue) -> Result<Value> {
            pack_struct_into_buf(_interp, self_val.0, ">d", x.0)
        }

        fn pack_fstring(
            #[positional_only] self_val: PyValueRef<'_>,
            n: PyIndex,
            s: PyValue,
        ) -> Result<Value> {
            let n_val = n.expect_i64("pack_fstring", "n")?;
            if n_val < 0 {
                return Err(PyError::named(
                    "ValueError",
                    "fstring size must be nonnegative",
                ));
            }
            let data = py_slice(_interp, &s.0, Value::none(), Value::int(n_val))?;
            let padded = ((n_val + 3) / 4) * 4;
            let data_len = py_len(_interp, &data)?;
            let pad_count = (padded - data_len).max(0) as usize;
            let pad = Value::bytes(vec![0u8; pad_count]);
            let op_mod = _interp.load_module("operator")?;
            let add_fn = _interp.get_attr(&op_mod, "add")?;
            let full = call_pos(_interp, add_fn, &[data, pad])?;
            let buf = _interp.get_attr(self_val.0, "_Packer__buf")?;
            call_method(_interp, &buf, "write", &[full])?;
            Ok(Value::none())
        }

        fn pack_string(#[positional_only] self_val: PyValueRef<'_>, s: PyValue) -> Result<Value> {
            let n = py_len(_interp, &s.0)?;
            call_method(_interp, self_val.0, "pack_uint", &[Value::int(n)])?;
            call_method(_interp, self_val.0, "pack_fstring", &[Value::int(n), s.0])?;
            Ok(Value::none())
        }

        fn pack_list(
            #[positional_only] self_val: PyValueRef<'_>,
            list: PyValue,
            pack_item: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&list.0)?;
            for item in items {
                call_method(_interp, self_val.0, "pack_uint", &[Value::int(1)])?;
                call_pos(_interp, pack_item.0.clone(), &[item])?;
            }
            call_method(_interp, self_val.0, "pack_uint", &[Value::int(0)])?;
            Ok(Value::none())
        }

        fn pack_farray(
            #[positional_only] _self_val: PyValueRef<'_>,
            n: PyIndex,
            list: PyValue,
            pack_item: PyValue,
        ) -> Result<Value> {
            let n_val = n.expect_i64("pack_farray", "n")?;
            if py_len(_interp, &list.0)? != n_val {
                return Err(PyError::named("ValueError", "wrong array size"));
            }
            let items = _interp.collect_iterable(&list.0)?;
            for item in items {
                call_pos(_interp, pack_item.0.clone(), &[item])?;
            }
            Ok(Value::none())
        }

        fn pack_array(
            #[positional_only] self_val: PyValueRef<'_>,
            list: PyValue,
            pack_item: PyValue,
        ) -> Result<Value> {
            let n = py_len(_interp, &list.0)?;
            call_method(_interp, self_val.0, "pack_uint", &[Value::int(n)])?;
            call_method(
                _interp,
                self_val.0,
                "pack_farray",
                &[Value::int(n), list.0, pack_item.0],
            )?;
            Ok(Value::none())
        }
    }

    /// Unpacks various data representations from the given buffer.
    class Unpacker {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            call_method(_interp, self_val.0, "reset", &[data.0])?;
            Ok(Value::none())
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_Unpacker__buf", data.0)?;
            _interp.assign_attr(self_val.0.clone(), "_Unpacker__pos", Value::int(0))?;
            Ok(Value::none())
        }

        fn get_position(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_Unpacker__pos")
        }

        fn set_position(
            #[positional_only] self_val: PyValueRef<'_>,
            position: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_Unpacker__pos", position.0)?;
            Ok(Value::none())
        }

        fn get_buffer(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_Unpacker__buf")
        }

        fn done(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let pos = _interp.get_attr(self_val.0, "_Unpacker__pos")?;
            let buf = _interp.get_attr(self_val.0, "_Unpacker__buf")?;
            let len = py_len(_interp, &buf)?;
            let pos_i = pos
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "position must be an int"))?;
            if pos_i < len {
                return Err(raise_xdr_error(
                    _interp,
                    Value::string("unextracted data remains"),
                ));
            }
            Ok(Value::none())
        }

        fn unpack_uint(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unpack_struct_from_buf(_interp, self_val.0, ">L", 4)
        }

        fn unpack_int(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unpack_struct_from_buf(_interp, self_val.0, ">l", 4)
        }

        fn unpack_bool(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let v = call_method(_interp, self_val.0, "unpack_int", &[])?;
            Ok(Value::bool_(_interp.truthy_value(&v)?))
        }

        fn unpack_uhyper(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let hi = call_method(_interp, self_val.0, "unpack_uint", &[])?;
            let lo = call_method(_interp, self_val.0, "unpack_uint", &[])?;
            let op_mod = _interp.load_module("operator")?;
            let lshift = _interp.get_attr(&op_mod, "lshift")?;
            let or_fn = _interp.get_attr(&op_mod, "or_")?;
            let hi_int = call_pos(_interp, Value::builtin_function("int"), &[hi])?;
            let hi_shifted = call_pos(_interp, lshift, &[hi_int, Value::int(32)])?;
            call_pos(_interp, or_fn, &[hi_shifted, lo])
        }

        fn unpack_hyper(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let x = call_method(_interp, self_val.0, "unpack_uhyper", &[])?;
            let limit = Value::bigint(num_bigint::BigInt::from(1u128 << 63));
            let op_mod = _interp.load_module("operator")?;
            let ge_fn = _interp.get_attr(&op_mod, "ge")?;
            let is_neg = call_pos(_interp, ge_fn, &[x.clone(), limit])?;
            if _interp.truthy_value(&is_neg)? {
                let sub_fn = _interp.get_attr(&op_mod, "sub")?;
                let span = Value::bigint(num_bigint::BigInt::from(1u128 << 64));
                call_pos(_interp, sub_fn, &[x, span])
            } else {
                Ok(x)
            }
        }

        fn unpack_float(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unpack_struct_from_buf(_interp, self_val.0, ">f", 4)
        }

        fn unpack_double(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unpack_struct_from_buf(_interp, self_val.0, ">d", 8)
        }

        fn unpack_fstring(
            #[positional_only] self_val: PyValueRef<'_>,
            n: PyIndex,
        ) -> Result<Value> {
            let n_val = n.expect_i64("unpack_fstring", "n")?;
            if n_val < 0 {
                return Err(PyError::named(
                    "ValueError",
                    "fstring size must be nonnegative",
                ));
            }
            let pos = _interp.get_attr(self_val.0, "_Unpacker__pos")?;
            let i = pos
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "position must be an int"))?;
            let j = i + ((n_val + 3) / 4) * 4;
            let buf = _interp.get_attr(self_val.0, "_Unpacker__buf")?;
            if j > py_len(_interp, &buf)? {
                return Err(PyError::named("EOFError", ""));
            }
            _interp.assign_attr(self_val.0.clone(), "_Unpacker__pos", Value::int(j))?;
            py_slice(_interp, &buf, Value::int(i), Value::int(i + n_val))
        }

        fn unpack_string(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let n = call_method(_interp, self_val.0, "unpack_uint", &[])?;
            call_method(_interp, self_val.0, "unpack_fstring", &[n])
        }

        fn unpack_list(
            #[positional_only] self_val: PyValueRef<'_>,
            unpack_item: PyValue,
        ) -> Result<Value> {
            let mut items: Vec<Value> = Vec::new();
            loop {
                let x = call_method(_interp, self_val.0, "unpack_uint", &[])?;
                if _interp.values_richcompare_eq(&x, &Value::int(0))? {
                    break;
                }
                if !_interp.values_richcompare_eq(&x, &Value::int(1))? {
                    let r = render_value_repr(_interp, &x)?;
                    return Err(raise_conversion_err(
                        _interp,
                        Value::string(format!("0 or 1 expected, got {r}")),
                        false,
                    ));
                }
                items.push(call_pos(_interp, unpack_item.0.clone(), &[])?);
            }
            Ok(Value::list(items))
        }

        fn unpack_farray(
            #[positional_only] _self_val: PyValueRef<'_>,
            n: PyIndex,
            unpack_item: PyValue,
        ) -> Result<Value> {
            let count = n.expect_i64("unpack_farray", "n")?.max(0) as usize;
            let mut items: Vec<Value> = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(call_pos(_interp, unpack_item.0.clone(), &[])?);
            }
            Ok(Value::list(items))
        }

        fn unpack_array(
            #[positional_only] self_val: PyValueRef<'_>,
            unpack_item: PyValue,
        ) -> Result<Value> {
            let n = call_method(_interp, self_val.0, "unpack_uint", &[])?;
            call_method(_interp, self_val.0, "unpack_farray", &[n, unpack_item.0])
        }
    }
}
