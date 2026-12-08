// `chunk` — 100% native-Rust port of CPython 3.12.3's `Lib/chunk.py`
// (PEP 594 legacy module, issue #3996).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyIndex, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "Simple class to read IFF chunks.";
const DEPRECATION_MSG: &str = "'chunk' is deprecated and slated for removal in Python 3.13";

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

fn py_len(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    let n = call_pos(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(val),
    )?;
    n.as_int()
        .ok_or_else(|| PyError::named("TypeError", "len() did not return an int"))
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

fn raise_eof_from_none(interp: &mut Interpreter) -> PyError {
    if let Some(cls) = lookup_exc_class("EOFError")
        && let Ok(inst) = call_pos(interp, Value::py_class(cls), &[])
    {
        let _ = interp.assign_attr(inst.clone(), "__cause__", Value::none());
        let _ = interp.assign_attr(inst.clone(), "__suppress_context__", Value::bool_(true));
        return PyError::raised(inst);
    }
    PyError::named("EOFError", "")
}

fn check_not_closed(interp: &mut Interpreter, self_val: &Value) -> Result<()> {
    let closed = interp.get_attr(self_val, "closed")?;
    if interp.truthy_value(&closed)? {
        return Err(PyError::named("ValueError", "I/O operation on closed file"));
    }
    Ok(())
}

fn get_int_attr(interp: &mut Interpreter, obj: &Value, attr: &str) -> Result<i64> {
    let v = interp.get_attr(obj, attr)?;
    v.as_int()
        .ok_or_else(|| PyError::named("TypeError", format!("chunk.{attr} must be an int")))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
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
    m.insert_attr("warnings".to_string(), warnings_mod);
    Ok(())
}

pyrust_module! {
    class Chunk {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            file: PyValue,
            #[default(OptionalArg::Omitted)] align: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] bigendian: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] inclheader: OptValueRef<'_>,
        ) -> Result<Value> {
            let align_val = align
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(true));
            let bigendian_bool = match bigendian.as_value() {
                Some(v) => _interp.truthy_value(v)?,
                None => true,
            };
            let inclheader_bool = match inclheader.as_value() {
                Some(v) => _interp.truthy_value(v)?,
                None => false,
            };

            _interp.assign_attr(self_val.0.clone(), "closed", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "align", align_val)?;
            let strflag = if bigendian_bool { ">L" } else { "<L" };

            _interp.assign_attr(self_val.0.clone(), "file", file.0.clone())?;
            let chunkname = call_method(_interp, &file.0, "read", &[Value::int(4)])?;
            if py_len(_interp, &chunkname)? < 4 {
                return Err(PyError::named("EOFError", ""));
            }
            _interp.assign_attr(self_val.0.clone(), "chunkname", chunkname)?;

            let size_bytes = call_method(_interp, &file.0, "read", &[Value::int(4)])?;
            let struct_mod = _interp.load_module("struct")?;
            let unpack_from = _interp.get_attr(&struct_mod, "unpack_from")?;
            let unpacked = match call_pos(_interp, unpack_from, &[Value::string(strflag), size_bytes]) {
                Ok(t) => t,
                Err(e) if is_struct_error(_interp, &e) => {
                    return Err(raise_eof_from_none(_interp));
                }
                Err(e) => return Err(e),
            };
            let size_val = call_method(_interp, &unpacked, "__getitem__", &[Value::int(0)])?;
            let mut chunksize = size_val
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "chunksize must be int"))?;
            if inclheader_bool {
                chunksize -= 8;
            }
            _interp.assign_attr(self_val.0.clone(), "chunksize", Value::int(chunksize))?;
            _interp.assign_attr(self_val.0.clone(), "size_read", Value::int(0))?;

            match call_method(_interp, &file.0, "tell", &[]) {
                Ok(offset) => {
                    _interp.assign_attr(self_val.0.clone(), "offset", offset)?;
                    _interp.assign_attr(self_val.0.clone(), "seekable", Value::bool_(true))?;
                }
                Err(e)
                    if e.class_name_is("AttributeError") || e.class_name_is("OSError") =>
                {
                    _interp.assign_attr(self_val.0.clone(), "seekable", Value::bool_(false))?;
                }
                Err(e) => return Err(e),
            }
            Ok(Value::none())
        }

        /// Return the name (ID) of the current chunk.
        fn getname(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "chunkname")
        }

        /// Return the size of the current chunk.
        fn getsize(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "chunksize")
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let closed = _interp.get_attr(self_val.0, "closed")?;
            if !_interp.truthy_value(&closed)? {
                let res = call_method(_interp, self_val.0, "skip", &[]);
                _interp.assign_attr(self_val.0.clone(), "closed", Value::bool_(true))?;
                res?;
            }
            Ok(Value::none())
        }

        fn isatty(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            check_not_closed(_interp, self_val.0)?;
            Ok(Value::bool_(false))
        }

        /// Seek to specified position into the chunk.
        fn seek(
            #[positional_only] self_val: PyValueRef<'_>,
            pos: PyIndex,
            #[default(0i64.into())] whence: PyIndex,
        ) -> Result<Value> {
            check_not_closed(_interp, self_val.0)?;
            let seekable = _interp.get_attr(self_val.0, "seekable")?;
            if !_interp.truthy_value(&seekable)? {
                return Err(PyError::named("OSError", "cannot seek"));
            }
            let size_read = get_int_attr(_interp, self_val.0, "size_read")?;
            let chunksize = get_int_attr(_interp, self_val.0, "chunksize")?;
            let mut target = pos.expect_i64("seek", "pos")?;
            let whence_val = whence.expect_i64("seek", "whence")?;
            if whence_val == 1 {
                target += size_read;
            } else if whence_val == 2 {
                target += chunksize;
            }
            if target < 0 || target > chunksize {
                return Err(PyError::named("RuntimeError", ""));
            }
            let offset = get_int_attr(_interp, self_val.0, "offset")?;
            let file = _interp.get_attr(self_val.0, "file")?;
            call_method(
                _interp,
                &file,
                "seek",
                &[Value::int(offset + target), Value::int(0)],
            )?;
            _interp.assign_attr(self_val.0.clone(), "size_read", Value::int(target))?;
            Ok(Value::none())
        }

        fn tell(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            check_not_closed(_interp, self_val.0)?;
            _interp.get_attr(self_val.0, "size_read")
        }

        /// Read at most size bytes from the chunk.
        fn read(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default((-1i64).into())] size: PyIndex,
        ) -> Result<Value> {
            check_not_closed(_interp, self_val.0)?;
            let size_read = get_int_attr(_interp, self_val.0, "size_read")?;
            let chunksize = get_int_attr(_interp, self_val.0, "chunksize")?;
            if size_read >= chunksize {
                return Ok(Value::bytes(Vec::new()));
            }
            let remaining = chunksize - size_read;
            let size_val = size.expect_i64("read", "size")?;
            let to_read = if size_val < 0 || size_val > remaining {
                remaining
            } else {
                size_val
            };
            let file = _interp.get_attr(self_val.0, "file")?;
            let data = call_method(_interp, &file, "read", &[Value::int(to_read)])?;
            let mut new_size_read = size_read + py_len(_interp, &data)?;
            _interp.assign_attr(self_val.0.clone(), "size_read", Value::int(new_size_read))?;
            let align_val = _interp.get_attr(self_val.0, "align")?;
            if new_size_read == chunksize
                && _interp.truthy_value(&align_val)?
                && (chunksize & 1) != 0
            {
                let dummy = call_method(_interp, &file, "read", &[Value::int(1)])?;
                new_size_read += py_len(_interp, &dummy)?;
                _interp.assign_attr(self_val.0.clone(), "size_read", Value::int(new_size_read))?;
            }
            Ok(data)
        }

        /// Skip the rest of the chunk.
        fn skip(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            check_not_closed(_interp, self_val.0)?;
            let seekable = _interp.get_attr(self_val.0, "seekable")?;
            if _interp.truthy_value(&seekable)? {
                let chunksize = get_int_attr(_interp, self_val.0, "chunksize")?;
                let size_read = get_int_attr(_interp, self_val.0, "size_read")?;
                let align_val = _interp.get_attr(self_val.0, "align")?;
                let mut n = chunksize - size_read;
                if _interp.truthy_value(&align_val)? && (chunksize & 1) != 0 {
                    n += 1;
                }
                let file = _interp.get_attr(self_val.0, "file")?;
                match call_method(_interp, &file, "seek", &[Value::int(n), Value::int(1)]) {
                    Ok(_) => {
                        _interp.assign_attr(
                            self_val.0.clone(),
                            "size_read",
                            Value::int(size_read + n),
                        )?;
                        return Ok(Value::none());
                    }
                    Err(e) if e.class_name_is("OSError") => {}
                    Err(e) => return Err(e),
                }
            }
            loop {
                let size_read = get_int_attr(_interp, self_val.0, "size_read")?;
                let chunksize = get_int_attr(_interp, self_val.0, "chunksize")?;
                if size_read >= chunksize {
                    break;
                }
                let n = (chunksize - size_read).min(8192);
                let dummy = call_method(_interp, self_val.0, "read", &[Value::int(n)])?;
                if !_interp.truthy_value(&dummy)? {
                    return Err(PyError::named("EOFError", ""));
                }
            }
            Ok(Value::none())
        }
    }
}
