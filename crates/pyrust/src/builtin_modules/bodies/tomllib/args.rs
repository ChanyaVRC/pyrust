//! CPython `initialize_locals` argument binding for the two public `def`s of
//! `Lib/tomllib/_parser.py`:
//!
//! ```python
//! def load(fp, /, *, parse_float=float): ...
//! def loads(s, /, *, parse_float=float): ...
//! ```
//!
//! Both are plain Python functions in CPython, so a bad call reports the
//! interpreter's wordings in its check order: keyword problems first (a
//! positional-only name passed by keyword wins over an unknown keyword), then
//! too many positional arguments, then the missing positional argument.

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

/// The only keyword-only parameter of `load` / `loads`.
const PARSE_FLOAT: &str = "parse_float";

/// The arguments of one `load` / `loads` call.
pub(super) struct Bound {
    /// The positional-only `fp` / `s`.
    pub(super) first: Value,
    /// `parse_float`, or `None` when the `float` default applies.
    pub(super) parse_float: Option<Value>,
}

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Bind `args` to `def <name>(<first>, /, *, parse_float=float)`.
pub(super) fn bind(name: &str, first: &str, args: &[ExpandedCallArg]) -> Result<Bound> {
    let mut positional = args.iter().filter(|arg| arg.name.is_none());
    let first_value = positional.next().map(|arg| arg.value.clone());
    let given = usize::from(first_value.is_some()) + positional.count();

    let mut parse_float: Option<Value> = None;
    for arg in args {
        let Some(keyword) = arg.name.as_deref() else {
            continue;
        };
        if keyword == PARSE_FLOAT {
            if parse_float.is_some() {
                return Err(type_error(format!(
                    "{name}() got multiple values for argument '{PARSE_FLOAT}'"
                )));
            }
            parse_float = Some(arg.value.clone());
            continue;
        }
        // `positional_only_passed_as_keyword` scans every keyword, not just
        // the one that failed the lookup.
        if args.iter().any(|a| a.name.as_deref() == Some(first)) {
            return Err(type_error(format!(
                "{name}() got some positional-only arguments passed as keyword arguments: '{first}'"
            )));
        }
        return Err(type_error(format!(
            "{name}() got an unexpected keyword argument '{keyword}'"
        )));
    }

    if given > 1 {
        let kwonly = if parse_float.is_some() {
            format!(
                " positional argument{} (and 1 keyword-only argument)",
                plural(given)
            )
        } else {
            String::new()
        };
        return Err(type_error(format!(
            "{name}() takes 1 positional argument but {given}{kwonly} were given"
        )));
    }
    let Some(first_value) = first_value else {
        return Err(type_error(format!(
            "{name}() missing 1 required positional argument: '{first}'"
        )));
    };
    Ok(Bound {
        first: first_value,
        parse_float,
    })
}
