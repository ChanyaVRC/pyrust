// `importlib.resources._itertools` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/resources/_itertools.py` (issue #3975).

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::Value;

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.resources"),
    }

    fn only(
        iterable: PyValue,
        #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] too_long: OptValueRef<'_>,
    ) -> Result<Value> {
        let iter_fn = Value::builtin_function("iter");
        let next_fn = Value::builtin_function("next");
        let it = call_pos(_interp, iter_fn, &[iterable.0])?;
        let def = default.as_value().cloned().unwrap_or_else(Value::none);

        let first_value = match call_pos(_interp, next_fn.clone(), std::slice::from_ref(&it)) {
            Ok(v) => v,
            Err(e) if e.class_name_is("StopIteration") => return Ok(def),
            Err(e) => return Err(e),
        };

        match call_pos(_interp, next_fn, &[it]) {
            Ok(second_value) => {
                if let Some(exc_arg) = too_long.as_value()
                    && !exc_arg.is_none()
                {
                    let exc = if matches!(exc_arg.kind(), crate::value::ValueKind::PyClass(_)) {
                        call_pos(_interp, exc_arg.clone(), &[])?
                    } else {
                        exc_arg.clone()
                    };
                    return Err(PyError::raised(exc));
                }
                let r1 = render_value_repr(_interp, &first_value)?;
                let r2 = render_value_repr(_interp, &second_value)?;
                Err(PyError::named(
                    "ValueError",
                    format!(
                        "Expected exactly one item in iterable, but got {r1}, {r2}, and perhaps more."
                    ),
                ))
            }
            Err(e) if e.class_name_is("StopIteration") => Ok(first_value),
            Err(e) => Err(e),
        }
    }
}
