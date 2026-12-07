// `zipfile._path.glob` — 100% native-Rust port of CPython 3.12.3's
// `Lib/zipfile/_path/glob.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::{PyStr, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const SEPARATE_PATTERN: &str = r"([^\[]+)|(?P<set>[\[].*?[\]])|([\[][^\]]*$)";

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn separate_impl(interp: &mut Interpreter, pattern: &str) -> Result<Value> {
    let re_mod = interp.load_module("re")?;
    let finditer = interp.get_attr(&re_mod, "finditer")?;
    call_pos(
        interp,
        finditer,
        &[Value::string(SEPARATE_PATTERN), Value::string(pattern)],
    )
}

fn replace_impl(interp: &mut Interpreter, match_val: &Value) -> Result<Value> {
    let group_fn = interp.get_attr(match_val, "group")?;
    let set_grp = call_pos(interp, group_fn.clone(), &[Value::string("set")])?;
    if interp.truthy_value(&set_grp)? {
        return Ok(set_grp);
    }
    let whole = call_pos(interp, group_fn, &[Value::int(0)])?;
    let re_mod = interp.load_module("re")?;
    let escape_fn = interp.get_attr(&re_mod, "escape")?;
    let escaped = call_pos(interp, escape_fn, &[whole])?;
    let s = escaped.as_str().unwrap_or_default();
    let translated = s
        .replace(r"\*\*", ".*")
        .replace(r"\*", "[^/]*")
        .replace(r"\?", ".");
    Ok(Value::string(translated))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    module.borrow_mut().insert_attr("re".to_string(), re_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("zipfile._path"),
    }

    fn separate(pattern: PyStr<'_>) -> Result<Value> {
        separate_impl(_interp, &pattern.0)
    }

    fn replace(r#match: PyValue) -> Result<Value> {
        replace_impl(_interp, &r#match.0)
    }

    fn translate(pattern: PyStr<'_>) -> Result<Value> {
        let iter = separate_impl(_interp, &pattern.0)?;
        let matches = _interp.collect_iterable(&iter)?;
        let mut out = String::new();
        for m in matches {
            let piece = replace_impl(_interp, &m)?;
            if let Some(s) = piece.as_str() {
                out.push_str(s);
            }
        }
        Ok(Value::string(out))
    }
}
