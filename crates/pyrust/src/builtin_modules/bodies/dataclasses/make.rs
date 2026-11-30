//! `make_dataclass`.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, Value};

use super::args::{self, bind};
use super::process::{Options, process_class};
use super::support::{
    call, call_builtin, call_kw, call_method, isinstance_builtin, new_dict, repr_of, set_attr,
    setitem, text_of, truthy, type_error, types_attr,
};

/// `keyword.kwlist` (CPython 3.12).
const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// The module name of the Python frame calling `make_dataclass()`
/// (`sys._getframemodulename(1) or '__main__'`).
fn caller_module_name(interp: &mut Interpreter) -> Result<Value> {
    let frame = interp.build_frame_object(0, pyrust_core::get_current_vm_line() as i64);
    if frame.is_none() {
        return Ok(Value::string("__main__"));
    }
    let globals = interp.get_attr(&frame, "f_globals")?;
    if let Some(dict) = globals.as_dict()
        && let Some(name) = dict.get(&PyKey::str_from("__name__"))
        && name.as_str().is_some_and(|name| !name.is_empty())
    {
        return Ok(name.clone());
    }
    Ok(Value::string("__main__"))
}

/// `make_dataclass(cls_name, fields, *, bases=(), namespace=None, init=True,
/// repr=True, eq=True, order=False, unsafe_hash=False, frozen=False,
/// match_args=True, kw_only=False, slots=False, weakref_slot=False,
/// module=None)`.
pub(super) fn make_dataclass(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::MAKE_DATACLASS, args)?;
    let cls_name = bound.or_none(0);
    let fields = bound.or_none(1);
    let bases = bound.or(2, || Value::tuple(Vec::new()));
    let namespace = bound
        .take(3)
        .filter(|ns| !ns.is_none())
        .unwrap_or_else(new_dict);
    let options = Options::with((4..=13).map(|i| bound.take(i)).collect());
    let module = bound.or_none(14);

    // While we're looking through the field names, validate that they are
    // identifiers, are not keywords, and not duplicates.
    let mut seen: Vec<String> = Vec::new();
    let annotations = new_dict();
    let defaults = new_dict();
    for item in interp.collect_iterable(&fields)? {
        let (name, tp) = if isinstance_builtin(interp, &item, "str")? {
            (item.clone(), Value::string("typing.Any"))
        } else {
            let len = call_builtin(interp, "len", std::slice::from_ref(&item))?;
            match len.as_int() {
                Some(2) => {
                    let parts = interp.collect_iterable(&item)?;
                    let [name, tp] = <[Value; 2]>::try_from(parts)
                        .map_err(|_| type_error("make_dataclass() field must unpack to 2 items"))?;
                    (name, tp)
                }
                Some(3) => {
                    let parts = interp.collect_iterable(&item)?;
                    let [name, tp, spec] = <[Value; 3]>::try_from(parts)
                        .map_err(|_| type_error("make_dataclass() field must unpack to 3 items"))?;
                    setitem(interp, &defaults, name.clone(), spec)?;
                    (name, tp)
                }
                _ => {
                    let text = repr_of(interp, &item)?;
                    return Err(type_error(format!("Invalid field: {text}")));
                }
            }
        };

        let is_identifier = if isinstance_builtin(interp, &name, "str")? {
            let result = call_method(interp, &name, "isidentifier", &[])?;
            truthy(interp, &result)?
        } else {
            false
        };
        if !is_identifier {
            let text = repr_of(interp, &name)?;
            return Err(type_error(format!(
                "Field names must be valid identifiers: {text}"
            )));
        }
        let text = text_of(&name).unwrap_or_default();
        if KEYWORDS.contains(&text.as_str()) {
            let shown = repr_of(interp, &name)?;
            return Err(type_error(format!(
                "Field names must not be keywords: {shown}"
            )));
        }
        if seen.contains(&text) {
            let shown = repr_of(interp, &name)?;
            return Err(type_error(format!("Field name duplicated: {shown}")));
        }
        seen.push(text);
        setitem(interp, &annotations, name, tp)?;
    }

    // cls = types.new_class(cls_name, bases, {}, exec_body_callback), where
    // exec_body_callback updates 'ns' with the user-supplied namespace plus
    // our calculated values.
    let resolve_bases = types_attr(interp, "resolve_bases")?;
    let resolved_bases = call(interp, resolve_bases, std::slice::from_ref(&bases))?;
    let prepare_class = types_attr(interp, "prepare_class")?;
    let prepared = call(
        interp,
        prepare_class,
        &[cls_name.clone(), resolved_bases.clone(), new_dict()],
    )?;
    let prepared = interp.collect_iterable(&prepared)?;
    let [meta, ns, kwds] = <[Value; 3]>::try_from(prepared)
        .map_err(|_| type_error("types.prepare_class() must return 3 items"))?;
    call_method(interp, &ns, "update", &[namespace])?;
    call_method(interp, &ns, "update", &[defaults])?;
    setitem(interp, &ns, Value::string("__annotations__"), annotations)?;
    if !resolved_bases.is_identical_to(&bases) {
        setitem(interp, &ns, Value::string("__orig_bases__"), bases)?;
    }
    let mut keywords = Vec::new();
    if let Some(dict) = kwds.as_dict() {
        for (key, value) in dict.iter() {
            if let PyKey::Str(name) = key {
                keywords.push((name.to_string(), value.clone()));
            }
        }
    }
    let keywords: Vec<(&str, Value)> = keywords
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    let cls = call_kw(interp, meta, &[cls_name, resolved_bases, ns], &keywords)?;

    // For pickling to work, the __module__ variable needs to be set to the
    // frame where the dataclass is created.
    let module = if module.is_none() {
        caller_module_name(interp)?
    } else {
        module
    };
    if !module.is_none() {
        set_attr(interp, &cls, "__module__", module)?;
    }

    // Apply the normal decorator.
    process_class(interp, cls, &options)
}
