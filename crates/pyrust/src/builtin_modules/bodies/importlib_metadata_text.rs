// `importlib.metadata._text` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_text.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::{PyInt, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn str_lower(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_lowercase());
    }
    let lower_fn = interp.get_attr(val, "lower")?;
    let lowered = call_pos(interp, lower_fn, &[])?;
    Ok(lowered.as_str().unwrap_or_default().to_string())
}

fn raw_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_string());
    }
    let s_val = call_pos(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(val),
    )?;
    Ok(s_val.as_str().unwrap_or_default().to_string())
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let ft_mod = interp.load_module("importlib.metadata._functools")?;
    let method_cache = interp.get_attr(&ft_mod, "method_cache")?;

    let mut m = module.borrow_mut();
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("method_cache".to_string(), method_cache);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    class FoldedCase("str") {
        fn lower(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let s = raw_str(_interp, self_val.0)?;
            Ok(Value::string(s.to_lowercase()))
        }

        fn __lt__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let rhs = str_lower(_interp, &other.0)?;
            Ok(Value::bool_(lhs < rhs))
        }

        fn __gt__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let rhs = str_lower(_interp, &other.0)?;
            Ok(Value::bool_(lhs > rhs))
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let Ok(rhs) = str_lower(_interp, &other.0) else {
                return Ok(Value::not_implemented());
            };
            Ok(Value::bool_(lhs == rhs))
        }

        fn __ne__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let Ok(rhs) = str_lower(_interp, &other.0) else {
                return Ok(Value::not_implemented());
            };
            Ok(Value::bool_(lhs != rhs))
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let lhs = Value::string(raw_str(_interp, self_val.0)?.to_lowercase());
            call_pos(_interp, Value::builtin_function("hash"), &[lhs])
        }

        fn __contains__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let rhs = str_lower(_interp, &other.0)?;
            Ok(Value::bool_(lhs.contains(&rhs)))
        }

        fn in_(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let lhs = raw_str(_interp, self_val.0)?.to_lowercase();
            let rhs = str_lower(_interp, &other.0)?;
            Ok(Value::bool_(rhs.contains(&lhs)))
        }

        fn index(#[positional_only] self_val: PyValueRef<'_>, sub: PyValue) -> Result<Value> {
            let lhs = Value::string(raw_str(_interp, self_val.0)?.to_lowercase());
            let rhs = Value::string(str_lower(_interp, &sub.0)?);
            let idx_fn = _interp.get_attr(&lhs, "index")?;
            call_pos(_interp, idx_fn, &[rhs])
        }

        fn split(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(" ".into())] splitter: PyStr<'_>,
            #[default(0i64.into())] maxsplit: PyInt<'_>,
        ) -> Result<Value> {
            let re_mod = _interp.load_module("re")?;
            let escape_fn = _interp.get_attr(&re_mod, "escape")?;
            let compile_fn = _interp.get_attr(&re_mod, "compile")?;
            let ig_flag = _interp.get_attr(&re_mod, "I")?;
            let escaped = call_pos(_interp, escape_fn, &[Value::string(&*splitter.0)])?;
            let pat = call_pos(_interp, compile_fn, &[escaped, ig_flag])?;
            let split_fn = _interp.get_attr(&pat, "split")?;
            let text = raw_str(_interp, self_val.0)?;
            call_pos(
                _interp,
                split_fn,
                &[Value::string(text), Value::int(maxsplit.as_i64().unwrap_or(0))],
            )
        }
    }
}
