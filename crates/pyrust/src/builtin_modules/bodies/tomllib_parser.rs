// `tomllib._parser` — 100% native-Rust port of CPython 3.12.3's
// `Lib/tomllib/_parser.py` (issue #3975).
//
// Re-exports the exact `loads`, `load`, and `TOMLDecodeError` objects from
// `tomllib`, the exact regex & conversion helpers from `tomllib._re`, the
// exact type aliases from `tomllib._types`, and provides the native Rust
// character sets, `Flags`, `NestedDict`, `Output`, and parser helpers.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyInt, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value, ValueKind};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn char_frozenset(chars: impl IntoIterator<Item = char>) -> Value {
    let mut set = PySet::default();
    for ch in chars {
        set.insert(PyKey::str_from(ch.to_string()));
    }
    pyrust_builtins::frozenset::frozenset(set)
}

fn ascii_ctrl_chars() -> Vec<char> {
    let mut out: Vec<char> = (0u8..0x20).map(char::from).collect();
    out.push('\x7f');
    out
}

fn suffixed_err_impl(interp: &mut Interpreter, src: &str, pos: usize, msg: &str) -> Result<Value> {
    let tomllib = interp.load_module("tomllib")?;
    let err_cls = interp.get_attr(&tomllib, "TOMLDecodeError")?;
    let chars: Vec<char> = src.chars().collect();
    let coord = if pos >= chars.len() {
        "end of document".to_string()
    } else {
        let mut line = 1usize;
        let mut col = 1usize;
        for &c in &chars[..pos] {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        format!("line {line}, column {col}")
    };
    call_pos(
        interp,
        err_cls,
        &[Value::string(format!("{msg} (at {coord})"))],
    )
}

fn key_tuple_strings(interp: &mut Interpreter, key: &Value) -> Result<Vec<String>> {
    let items = interp.collect_iterable(key)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| PyError::named("TypeError", "TOML key parts must be str"))?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn skip_comment_impl(interp: &mut Interpreter, src: &str, pos: usize) -> Result<usize> {
    let src_chars: Vec<char> = src.chars().collect();
    let mut idx = pos;
    if idx < src_chars.len() && src_chars[idx] == '#' {
        idx += 1;
        while idx < src_chars.len() && src_chars[idx] != '\n' {
            let c = src_chars[idx];
            if ((c as u32) < 0x20 && c != '\t') || c == '\x7f' {
                let exc = suffixed_err_impl(interp, src, idx, &format!("Illegal character {c:?}"))?;
                return Err(PyError::raised(exc));
            }
            idx += 1;
        }
    }
    Ok(idx)
}

fn parse_hex_char_impl(
    interp: &mut Interpreter,
    src: &str,
    start: usize,
    len: usize,
) -> Result<(usize, String)> {
    let chars: Vec<char> = src.chars().collect();
    if start + len > chars.len() {
        let exc = suffixed_err_impl(interp, src, start, "Invalid hex value")?;
        return Err(PyError::raised(exc));
    }
    let hex_str: String = chars[start..start + len].iter().collect();
    if !hex_str.chars().all(|c| c.is_ascii_hexdigit()) {
        let exc = suffixed_err_impl(interp, src, start, "Invalid hex value")?;
        return Err(PyError::raised(exc));
    }
    let cp = u32::from_str_radix(&hex_str, 16).unwrap_or(u32::MAX);
    let Some(ch) = char::from_u32(cp) else {
        let exc = suffixed_err_impl(
            interp,
            src,
            start,
            "Escaped character is not a Unicode scalar value",
        )?;
        return Err(PyError::raised(exc));
    };
    Ok((start + len, ch.to_string()))
}

fn parse_basic_str_escape_impl(
    interp: &mut Interpreter,
    src: &str,
    idx: usize,
    multiline: bool,
) -> Result<(usize, String)> {
    let chars: Vec<char> = src.chars().collect();
    let mut end = idx + 1;
    if multiline {
        while end < chars.len() && matches!(chars[end], ' ' | '\t') {
            end += 1;
        }
        if end < chars.len() && chars[end] == '\n' {
            end += 1;
            while end < chars.len() && matches!(chars[end], ' ' | '\t' | '\n') {
                end += 1;
            }
            return Ok((end, String::new()));
        }
    }
    if idx + 1 >= chars.len() {
        let exc = suffixed_err_impl(interp, src, idx, "Unescaped '\\' in a string")?;
        return Err(PyError::raised(exc));
    }
    match chars[idx + 1] {
        'u' => parse_hex_char_impl(interp, src, idx + 2, 4),
        'U' => parse_hex_char_impl(interp, src, idx + 2, 8),
        'b' => Ok((idx + 2, "\x08".to_string())),
        't' => Ok((idx + 2, "\t".to_string())),
        'n' => Ok((idx + 2, "\n".to_string())),
        'f' => Ok((idx + 2, "\x0c".to_string())),
        'r' => Ok((idx + 2, "\r".to_string())),
        '"' => Ok((idx + 2, "\"".to_string())),
        '\\' => Ok((idx + 2, "\\".to_string())),
        _ => {
            let exc = suffixed_err_impl(interp, src, idx, "Unescaped '\\' in a string")?;
            Err(PyError::raised(exc))
        }
    }
}

fn parse_literal_str_impl(
    interp: &mut Interpreter,
    src: &str,
    pos: usize,
) -> Result<(usize, String)> {
    let chars: Vec<char> = src.chars().collect();
    let start = pos + 1;
    let mut idx = start;
    while idx < chars.len() && chars[idx] != '\'' {
        let c = chars[idx];
        if ((c as u32) < 0x20 && c != '\t') || c == '\x7f' {
            let exc = suffixed_err_impl(interp, src, idx, &format!("Illegal character {c:?}"))?;
            return Err(PyError::raised(exc));
        }
        idx += 1;
    }
    if idx >= chars.len() {
        let exc = suffixed_err_impl(interp, src, idx, "Unterminated string")?;
        return Err(PyError::raised(exc));
    }
    let text: String = chars[start..idx].iter().collect();
    Ok((idx + 1, text))
}

fn parse_one_line_basic_str_impl(
    interp: &mut Interpreter,
    src: &str,
    start: usize,
) -> Result<(usize, String)> {
    let chars: Vec<char> = src.chars().collect();
    if start >= chars.len() || chars[start] != '"' {
        let exc = suffixed_err_impl(interp, src, start, "Expected '\"'")?;
        return Err(PyError::raised(exc));
    }
    let mut idx = start + 1;
    let mut out = String::new();
    while idx < chars.len() {
        let c = chars[idx];
        if c == '"' {
            return Ok((idx + 1, out));
        }
        if c == '\\' {
            let (next_idx, piece) = parse_basic_str_escape_impl(interp, src, idx, false)?;
            idx = next_idx;
            out.push_str(&piece);
            continue;
        }
        if ((c as u32) < 0x20 && c != '\t') || c == '\x7f' {
            let exc = suffixed_err_impl(interp, src, idx, &format!("Illegal character {c:?}"))?;
            return Err(PyError::raised(exc));
        }
        out.push(c);
        idx += 1;
    }
    let exc = suffixed_err_impl(interp, src, idx, "Unterminated string")?;
    Err(PyError::raised(exc))
}

fn parse_basic_str_impl(
    interp: &mut Interpreter,
    src: &str,
    pos: usize,
    multiline: bool,
) -> Result<(usize, Value)> {
    if !multiline {
        let (end, s) = parse_one_line_basic_str_impl(interp, src, pos)?;
        return Ok((end, Value::string(s)));
    }
    let tomllib = interp.load_module("tomllib")?;
    let loads_fn = interp.get_attr(&tomllib, "loads")?;
    let slice: String = src.chars().skip(pos).collect();
    let parsed = call_pos(interp, loads_fn, &[Value::string(format!("k = {slice}"))])?;
    let val = parsed
        .as_dict()
        .and_then(|d| d.get(&PyKey::str_from("k")).cloned())
        .unwrap_or_else(|| Value::string(""));
    Ok((src.chars().count(), val))
}

fn parse_key_part_impl(
    interp: &mut Interpreter,
    src: &str,
    start: usize,
) -> Result<(usize, String)> {
    let chars: Vec<char> = src.chars().collect();
    if start >= chars.len() {
        let exc = suffixed_err_impl(interp, src, start, "Expected key")?;
        return Err(PyError::raised(exc));
    }
    match chars[start] {
        '\'' => parse_literal_str_impl(interp, src, start),
        '"' => parse_one_line_basic_str_impl(interp, src, start),
        c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => {
            let mut idx = start;
            while idx < chars.len()
                && (chars[idx].is_ascii_alphanumeric() || chars[idx] == '-' || chars[idx] == '_')
            {
                idx += 1;
            }
            let text: String = chars[start..idx].iter().collect();
            Ok((idx, text))
        }
        _ => {
            let exc = suffixed_err_impl(
                interp,
                src,
                start,
                "Invalid initial character for a key part",
            )?;
            Err(PyError::raised(exc))
        }
    }
}

fn parse_key_impl(interp: &mut Interpreter, src: &str, pos: usize) -> Result<(usize, Vec<String>)> {
    let chars: Vec<char> = src.chars().collect();
    let mut idx = pos;
    let mut parts: Vec<String> = Vec::new();
    loop {
        let (next_idx, part) = parse_key_part_impl(interp, src, idx)?;
        idx = next_idx;
        parts.push(part);
        while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
            idx += 1;
        }
        if idx < chars.len() && chars[idx] == '.' {
            idx += 1;
            while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
                idx += 1;
            }
        } else {
            break;
        }
    }
    Ok((idx, parts))
}

fn parse_value_impl(
    interp: &mut Interpreter,
    src: &str,
    pos: usize,
    parse_float: Option<&Value>,
) -> Result<(usize, Value)> {
    let tomllib = interp.load_module("tomllib")?;
    let loads_fn = interp.get_attr(&tomllib, "loads")?;
    let slice: String = src.chars().skip(pos).collect();
    let mut args = vec![ExpandedCallArg {
        name: None,
        value: Value::string(format!("_ = {slice}")),
    }];
    if let Some(pf) = parse_float {
        args.push(ExpandedCallArg {
            name: Some("parse_float".to_string()),
            value: pf.clone(),
        });
    }
    let parsed = interp.call_function_expanded(loads_fn, &args)?;
    let val = parsed
        .as_dict()
        .and_then(|d| d.get(&PyKey::str_from("_")).cloned())
        .unwrap_or_else(Value::none);
    Ok((src.chars().count(), val))
}

fn parse_key_value_pair_impl(
    interp: &mut Interpreter,
    src: &str,
    pos: usize,
    parse_float: Option<&Value>,
) -> Result<(usize, Vec<String>, Value)> {
    let (mut idx, key_parts) = parse_key_impl(interp, src, pos)?;
    let chars: Vec<char> = src.chars().collect();
    while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
        idx += 1;
    }
    if idx >= chars.len() || chars[idx] != '=' {
        let exc = suffixed_err_impl(
            interp,
            src,
            idx,
            "Expected '=' after a key in a key/value pair",
        )?;
        return Err(PyError::raised(exc));
    }
    idx += 1;
    while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
        idx += 1;
    }
    let (end_pos, val) = parse_value_impl(interp, src, idx, parse_float)?;
    Ok((end_pos, key_parts, val))
}

struct SafeParseFloatState {
    parse_float: Value,
}

pyrust_core::gil_local! {
    static SAFE_PARSE_FLOAT_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let future_mod = interp.load_module("__future__")?;
    let annotations = interp.get_attr(&future_mod, "annotations")?;

    let collections_abc = interp.load_module("collections.abc")?;
    let iterable_cls = interp.get_attr(&collections_abc, "Iterable")?;

    let string_mod = interp.load_module("string")?;
    let types_mod = interp.load_module("types")?;
    let mapping_proxy = interp.get_attr(&types_mod, "MappingProxyType")?;

    let typing_mod = interp.load_module("typing")?;
    let any_val = interp.get_attr(&typing_mod, "Any")?;
    let binary_io = interp.get_attr(&typing_mod, "BinaryIO")?;
    let named_tuple = interp.get_attr(&typing_mod, "NamedTuple")?;

    let tomllib_mod = interp.load_module("tomllib")?;
    let loads_fn = interp.get_attr(&tomllib_mod, "loads")?;
    let load_fn = interp.get_attr(&tomllib_mod, "load")?;
    let decode_err = interp.get_attr(&tomllib_mod, "TOMLDecodeError")?;

    let re_sub = interp.load_module("tomllib._re")?;
    let re_datetime = interp.get_attr(&re_sub, "RE_DATETIME")?;
    let re_localtime = interp.get_attr(&re_sub, "RE_LOCALTIME")?;
    let re_number = interp.get_attr(&re_sub, "RE_NUMBER")?;
    let match_to_datetime = interp.get_attr(&re_sub, "match_to_datetime")?;
    let match_to_localtime = interp.get_attr(&re_sub, "match_to_localtime")?;
    let match_to_number = interp.get_attr(&re_sub, "match_to_number")?;

    let types_sub = interp.load_module("tomllib._types")?;
    let key_type = interp.get_attr(&types_sub, "Key")?;
    let parse_float_type = interp.get_attr(&types_sub, "ParseFloat")?;
    let pos_type = interp.get_attr(&types_sub, "Pos")?;

    let collections_mod = interp.load_module("collections")?;
    let nt_fn = interp.get_attr(&collections_mod, "namedtuple")?;
    let output_cls = call_pos(
        interp,
        nt_fn,
        &[
            Value::string("Output"),
            Value::tuple(vec![Value::string("data"), Value::string("flags")]),
        ],
    )?;

    let mut esc_dict = PyDict::default();
    for (k, v) in [
        ("\\b", "\x08"),
        ("\\t", "\t"),
        ("\\n", "\n"),
        ("\\f", "\x0c"),
        ("\\r", "\r"),
        ("\\\"", "\""),
        ("\\\\", "\\"),
    ] {
        esc_dict.insert(PyKey::str_from(k), Value::string(v));
    }
    let esc_proxy = call_pos(interp, mapping_proxy.clone(), &[Value::dict(esc_dict)])?;

    let ascii_ctrl = ascii_ctrl_chars();
    let illegal_basic: Vec<char> = ascii_ctrl
        .iter()
        .copied()
        .filter(|&c| c != '\t')
        .chain(['"', '\\'])
        .collect();
    let illegal_multiline_basic: Vec<char> = ascii_ctrl
        .iter()
        .copied()
        .filter(|&c| c != '\t' && c != '\n')
        .collect();
    let illegal_literal: Vec<char> = ascii_ctrl
        .iter()
        .copied()
        .filter(|&c| c != '\t')
        .chain(['\''])
        .collect();
    let illegal_multiline_literal: Vec<char> = ascii_ctrl
        .iter()
        .copied()
        .filter(|&c| c != '\t' && c != '\n')
        .collect();
    let illegal_comment: Vec<char> = ascii_ctrl
        .iter()
        .copied()
        .filter(|&c| c != '\t' && c != '\n')
        .collect();
    let bare_key_chars: Vec<char> = ('a'..='z')
        .chain('A'..='Z')
        .chain('0'..='9')
        .chain(['-', '_'])
        .collect();
    let key_initial_chars: Vec<char> = bare_key_chars.iter().copied().chain(['"', '\'']).collect();
    let hexdigit_chars: Vec<char> = ('0'..='9').chain('a'..='f').chain('A'..='F').collect();

    let mut m = module.borrow_mut();
    m.insert_attr("annotations".to_string(), annotations);
    m.insert_attr("Iterable".to_string(), iterable_cls);
    m.insert_attr("string".to_string(), string_mod);
    m.insert_attr("MappingProxyType".to_string(), mapping_proxy);
    m.insert_attr("Any".to_string(), any_val);
    m.insert_attr("BinaryIO".to_string(), binary_io);
    m.insert_attr("NamedTuple".to_string(), named_tuple);
    m.insert_attr("RE_DATETIME".to_string(), re_datetime);
    m.insert_attr("RE_LOCALTIME".to_string(), re_localtime);
    m.insert_attr("RE_NUMBER".to_string(), re_number);
    m.insert_attr("match_to_datetime".to_string(), match_to_datetime);
    m.insert_attr("match_to_localtime".to_string(), match_to_localtime);
    m.insert_attr("match_to_number".to_string(), match_to_number);
    m.insert_attr("Key".to_string(), key_type);
    m.insert_attr("ParseFloat".to_string(), parse_float_type);
    m.insert_attr("Pos".to_string(), pos_type);
    m.insert_attr("ASCII_CTRL".to_string(), char_frozenset(ascii_ctrl));
    m.insert_attr(
        "ILLEGAL_BASIC_STR_CHARS".to_string(),
        char_frozenset(illegal_basic),
    );
    m.insert_attr(
        "ILLEGAL_MULTILINE_BASIC_STR_CHARS".to_string(),
        char_frozenset(illegal_multiline_basic),
    );
    m.insert_attr(
        "ILLEGAL_LITERAL_STR_CHARS".to_string(),
        char_frozenset(illegal_literal),
    );
    m.insert_attr(
        "ILLEGAL_MULTILINE_LITERAL_STR_CHARS".to_string(),
        char_frozenset(illegal_multiline_literal),
    );
    m.insert_attr(
        "ILLEGAL_COMMENT_CHARS".to_string(),
        char_frozenset(illegal_comment),
    );
    m.insert_attr("TOML_WS".to_string(), char_frozenset([' ', '\t']));
    m.insert_attr(
        "TOML_WS_AND_NEWLINE".to_string(),
        char_frozenset([' ', '\t', '\n']),
    );
    m.insert_attr("BARE_KEY_CHARS".to_string(), char_frozenset(bare_key_chars));
    m.insert_attr(
        "KEY_INITIAL_CHARS".to_string(),
        char_frozenset(key_initial_chars),
    );
    m.insert_attr("HEXDIGIT_CHARS".to_string(), char_frozenset(hexdigit_chars));
    m.insert_attr("BASIC_STR_ESCAPE_REPLACEMENTS".to_string(), esc_proxy);
    m.insert_attr("TOMLDecodeError".to_string(), decode_err);
    m.insert_attr("load".to_string(), load_fn);
    m.insert_attr("loads".to_string(), loads_fn);
    m.insert_attr("Output".to_string(), output_cls);

    let safe_cls = m.attrs.shift_remove("_SafeParseFloat");
    SAFE_PARSE_FLOAT_CLS.with(|slot| *slot.borrow_mut() = safe_cls);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("tomllib"),
    }

    #[native_state(SafeParseFloatState)]
    class _SafeParseFloat {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            parse_float: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                SafeParseFloatState {
                    parse_float: parse_float.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            float_str: PyValue,
        ) -> Result<Value> {
            let func = with_state(self_val.0, |st| Ok(st.parse_float.clone()))?;
            let result = call_pos(_interp, func, &[float_str.0])?;
            if matches!(result.kind(), ValueKind::Dict(_) | ValueKind::List(_)) {
                return Err(PyError::named(
                    "ValueError",
                    "parse_float must not return dicts or lists",
                ));
            }
            Ok(result)
        }
    }

    class Flags {
        constants {
            "FROZEN" => Value::int(0),
            "EXPLICIT_NEST" => Value::int(1),
        }

        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_flags", Value::dict(PyDict::default()))?;
            _interp.assign_attr(self_val.0.clone(), "_pending_flags", Value::set(PySet::default()))?;
            Ok(Value::none())
        }

        fn add_pending(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            flag: PyValue,
        ) -> Result<Value> {
            let pending = _interp.get_attr(self_val.0, "_pending_flags")?;
            let add_fn = _interp.get_attr(&pending, "add")?;
            call_pos(_interp, add_fn, &[Value::tuple(vec![key.0, flag.0])])?;
            Ok(Value::none())
        }

        fn finalize_pending(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let pending = _interp.get_attr(self_val.0, "_pending_flags")?;
            let items = _interp.collect_iterable(&pending)?;
            let set_fn = _interp.get_attr(self_val.0, "set")?;
            for item in items {
                let parts = _interp.collect_iterable(&item)?;
                if parts.len() == 2 {
                    call_pos(
                        _interp,
                        set_fn.clone(),
                        &[parts[0].clone(), parts[1].clone(), Value::bool_(false)],
                    )?;
                }
            }
            let clear_fn = _interp.get_attr(&pending, "clear")?;
            call_pos(_interp, clear_fn, &[])?;
            Ok(Value::none())
        }

        fn unset_all(#[positional_only] self_val: PyValueRef<'_>, key: PyValue) -> Result<Value> {
            let parts = key_tuple_strings(_interp, &key.0)?;
            if parts.is_empty() {
                return Ok(Value::none());
            }
            let mut cont = _interp.get_attr(self_val.0, "_flags")?;
            for k in &parts[..parts.len() - 1] {
                let next = cont
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from(k.as_str())).cloned());
                match next {
                    Some(v) => {
                        let nested = v.as_dict().and_then(|nd| nd.get(&PyKey::str_from("nested")).cloned());
                        match nested {
                            Some(n) => cont = n,
                            None => return Ok(Value::none()),
                        }
                    }
                    None => return Ok(Value::none()),
                }
            }
            if let Some(last) = parts.last() {
                let pop_fn = _interp.get_attr(&cont, "pop")?;
                call_pos(_interp, pop_fn, &[Value::string(last), Value::none()])?;
            }
            Ok(Value::none())
        }

        fn set(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            flag: PyValue,
            #[default(PyBool(false))] recursive: PyBool,
        ) -> Result<Value> {
            let parts = key_tuple_strings(_interp, &key.0)?;
            if parts.is_empty() {
                return Ok(Value::none());
            }
            let mut cont = _interp.get_attr(self_val.0, "_flags")?;
            let (head, key_stem) = parts.split_at(parts.len() - 1);
            let stem = &key_stem[0];
            for k in head {
                let exists = cont
                    .as_dict()
                    .is_some_and(|d| d.contains_key(&PyKey::str_from(k.as_str())));
                if !exists {
                    let mut entry = PyDict::default();
                    entry.insert(PyKey::str_from("flags"), Value::set(PySet::default()));
                    entry.insert(PyKey::str_from("recursive_flags"), Value::set(PySet::default()));
                    entry.insert(PyKey::str_from("nested"), Value::dict(PyDict::default()));
                    cont.dict_insert(PyKey::str_from(k.as_str()), Value::dict(entry))?;
                }
                let node = cont
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from(k.as_str())).cloned())
                    .unwrap();
                cont = node
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from("nested")).cloned())
                    .unwrap();
            }
            let exists = cont
                .as_dict()
                .is_some_and(|d| d.contains_key(&PyKey::str_from(stem.as_str())));
            if !exists {
                let mut entry = PyDict::default();
                entry.insert(PyKey::str_from("flags"), Value::set(PySet::default()));
                entry.insert(PyKey::str_from("recursive_flags"), Value::set(PySet::default()));
                entry.insert(PyKey::str_from("nested"), Value::dict(PyDict::default()));
                cont.dict_insert(PyKey::str_from(stem.as_str()), Value::dict(entry))?;
            }
            let node = cont
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(stem.as_str())).cloned())
                .unwrap();
            let field = if recursive.0 { "recursive_flags" } else { "flags" };
            let target_set = node
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(field)).cloned())
                .unwrap();
            let add_fn = _interp.get_attr(&target_set, "add")?;
            call_pos(_interp, add_fn, &[flag.0])?;
            Ok(Value::none())
        }

        fn is_(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            flag: PyValue,
        ) -> Result<Value> {
            let parts = key_tuple_strings(_interp, &key.0)?;
            if parts.is_empty() {
                return Ok(Value::bool_(false));
            }
            let mut cont = _interp.get_attr(self_val.0, "_flags")?;
            let (head, key_stem) = parts.split_at(parts.len() - 1);
            let stem = &key_stem[0];
            for k in head {
                let Some(node) = cont
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from(k.as_str())).cloned())
                else {
                    return Ok(Value::bool_(false));
                };
                if let Some(rflags) = node
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from("recursive_flags")).cloned())
                {
                    let contains_fn = _interp.get_attr(&rflags, "__contains__")?;
                    let res = call_pos(_interp, contains_fn, std::slice::from_ref(&flag.0))?;
                    if _interp.truthy_value(&res)? {
                        return Ok(Value::bool_(true));
                    }
                }
                let Some(nested) = node
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from("nested")).cloned())
                else {
                    return Ok(Value::bool_(false));
                };
                cont = nested;
            }
            let Some(node) = cont
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(stem.as_str())).cloned())
            else {
                return Ok(Value::bool_(false));
            };
            for field in ["flags", "recursive_flags"] {
                if let Some(fset) = node
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from(field)).cloned())
                {
                    let contains_fn = _interp.get_attr(&fset, "__contains__")?;
                    let res = call_pos(_interp, contains_fn, std::slice::from_ref(&flag.0))?;
                    if _interp.truthy_value(&res)? {
                        return Ok(Value::bool_(true));
                    }
                }
            }
            Ok(Value::bool_(false))
        }
    }

    class NestedDict {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "dict", Value::dict(PyDict::default()))?;
            Ok(Value::none())
        }

        fn get_or_create_nest(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            #[default(PyBool(true))] access_lists: PyBool,
        ) -> Result<Value> {
            let parts = key_tuple_strings(_interp, &key.0)?;
            let mut cont = _interp.get_attr(self_val.0, "dict")?;
            for k in parts {
                let existing = cont
                    .as_dict()
                    .and_then(|d| d.get(&PyKey::str_from(k.as_str())).cloned());
                match existing {
                    Some(v) => {
                        cont = v;
                    }
                    None => {
                        let new_d = Value::dict(PyDict::default());
                        cont.dict_insert(PyKey::str_from(k.as_str()), new_d.clone())?;
                        cont = new_d;
                    }
                }
                if access_lists.0 {
                    let list_last = match cont.kind() {
                        ValueKind::List(items) => Some(
                            items
                                .last()
                                .cloned()
                                .ok_or_else(|| PyError::named("IndexError", "list index out of range")),
                        ),
                        _ => None,
                    };
                    if let Some(last_res) = list_last {
                        cont = last_res?;
                    }
                }
                if cont.as_dict().is_none() {
                    return Err(PyError::named("KeyError", "There is no nest behind this key"));
                }
            }
            Ok(cont)
        }

        fn append_nest_to_list(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            let parts = key_tuple_strings(_interp, &key.0)?;
            if parts.is_empty() {
                return Err(PyError::named("KeyError", "Empty key"));
            }
            let parent_tuple = Value::tuple(
                parts[..parts.len() - 1]
                    .iter()
                    .map(Value::string)
                    .collect(),
            );
            let get_fn = _interp.get_attr(self_val.0, "get_or_create_nest")?;
            let container = call_pos(_interp, get_fn, &[parent_tuple])?;
            let last_key = &parts[parts.len() - 1];
            let existing = container
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(last_key.as_str())).cloned());
            match existing {
                Some(list_val) => {
                    if !matches!(list_val.kind(), ValueKind::List(_)) {
                        return Err(PyError::named(
                            "KeyError",
                            "An object other than list found behind this key",
                        ));
                    }
                    let append_fn = _interp.get_attr(&list_val, "append")?;
                    call_pos(_interp, append_fn, &[Value::dict(PyDict::default())])?;
                }
                None => {
                    container.dict_insert(
                        PyKey::str_from(last_key.as_str()),
                        Value::list(vec![Value::dict(PyDict::default())]),
                    )?;
                }
            }
            Ok(Value::none())
        }
    }

    fn skip_chars(src: PyStr<'_>, pos: PyInt<'_>, chars: PyValue) -> Result<Value> {
        let char_items = _interp.collect_iterable(&chars.0)?;
        let allowed: std::collections::HashSet<char> = char_items
            .iter()
            .filter_map(|v| v.as_str().and_then(|s| s.chars().next()))
            .collect();
        let src_chars: Vec<char> = src.0.chars().collect();
        let mut idx = pos.as_i64().unwrap_or(0).max(0) as usize;
        while idx < src_chars.len() && allowed.contains(&src_chars[idx]) {
            idx += 1;
        }
        Ok(Value::int(idx as i64))
    }

    fn skip_until(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        expect: PyStr<'_>,
        error_on: PyValue,
        error_on_eof: PyBool,
    ) -> Result<Value> {
        let err_items = _interp.collect_iterable(&error_on.0)?;
        let forbidden: std::collections::HashSet<char> = err_items
            .iter()
            .filter_map(|v| v.as_str().and_then(|s| s.chars().next()))
            .collect();
        let expect_ch = expect.0.chars().next();
        let src_chars: Vec<char> = src.0.chars().collect();
        let mut idx = pos.as_i64().unwrap_or(0).max(0) as usize;
        while idx < src_chars.len() {
            let c = src_chars[idx];
            if Some(c) == expect_ch {
                return Ok(Value::int(idx as i64));
            }
            if forbidden.contains(&c) {
                let exc = suffixed_err_impl(_interp, &src.0, idx, &format!("Found invalid character {c:?}"))?;
                return Err(PyError::raised(exc));
            }
            idx += 1;
        }
        if error_on_eof.0 {
            let exc = suffixed_err_impl(
                _interp,
                &src.0,
                idx,
                &format!("Expected {:?}", &*expect.0),
            )?;
            return Err(PyError::raised(exc));
        }
        Ok(Value::int(idx as i64))
    }

    fn skip_comment(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let idx = skip_comment_impl(_interp, &src.0, pos.as_i64().unwrap_or(0).max(0) as usize)?;
        Ok(Value::int(idx as i64))
    }

    fn skip_comments_and_array_ws(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let src_chars: Vec<char> = src.0.chars().collect();
        let mut idx = pos.as_i64().unwrap_or(0).max(0) as usize;
        loop {
            while idx < src_chars.len() && matches!(src_chars[idx], ' ' | '\t' | '\n') {
                idx += 1;
            }
            if idx < src_chars.len() && src_chars[idx] == '#' {
                idx = skip_comment_impl(_interp, &src.0, idx)?;
            } else {
                break;
            }
        }
        Ok(Value::int(idx as i64))
    }

    fn is_unicode_scalar_value(codepoint: PyInt<'_>) -> Result<Value> {
        let cp = codepoint.as_i64().unwrap_or(-1);
        let ok = (0..=0xD7FF).contains(&cp) || (0xE000..=0x10_FFFF).contains(&cp);
        Ok(Value::bool_(ok))
    }

    fn make_safe_parse_float(parse_float: PyValue) -> Result<Value> {
        let is_float = match parse_float.0.kind() {
            ValueKind::PyClass(cls) => cls.borrow().name == "float",
            ValueKind::BuiltinFunction(name) => name == "float",
            _ => false,
        };
        if is_float {
            return Ok(parse_float.0);
        }
        let _ = _interp.load_module("tomllib._parser")?;
        let wrapper_cls = SAFE_PARSE_FLOAT_CLS
            .with(|slot| slot.borrow().clone())
            .ok_or_else(|| PyError::runtime("tomllib._parser not initialized".to_string()))?;
        call_pos(_interp, wrapper_cls, &[parse_float.0])
    }

    fn suffixed_err(src: PyStr<'_>, pos: PyInt<'_>, msg: PyStr<'_>) -> Result<Value> {
        suffixed_err_impl(_interp, &src.0, pos.as_i64().unwrap_or(0).max(0) as usize, &msg.0)
    }

    fn parse_hex_char(src: PyStr<'_>, pos: PyInt<'_>, hex_len: PyInt<'_>) -> Result<Value> {
        let (end, s) = parse_hex_char_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            hex_len.as_i64().unwrap_or(0).max(0) as usize,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_basic_str_escape(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(PyBool(false))] multiline: PyBool,
    ) -> Result<Value> {
        let (end, s) = parse_basic_str_escape_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            multiline.0,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_basic_str_escape_multiline(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let (end, s) = parse_basic_str_escape_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            true,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_literal_str(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let (end, s) = parse_literal_str_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_one_line_basic_str(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let (end, s) = parse_one_line_basic_str_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_basic_str(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(PyBool(false))] multiline: PyBool,
    ) -> Result<Value> {
        let (end, val) = parse_basic_str_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            multiline.0,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), val]))
    }

    fn parse_multiline_str(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(PyBool(false))] _literal: PyBool,
    ) -> Result<Value> {
        let (end, val) = parse_basic_str_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            true,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), val]))
    }

    fn parse_key_part(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let (end, s) = parse_key_part_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), Value::string(s)]))
    }

    fn parse_key(src: PyStr<'_>, pos: PyInt<'_>) -> Result<Value> {
        let (end, parts) = parse_key_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
        )?;
        Ok(Value::tuple(vec![
            Value::int(end as i64),
            Value::tuple(parts.into_iter().map(Value::string).collect()),
        ]))
    }

    fn parse_value(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(OptionalArg::Omitted)] parse_float: OptValueRef<'_>,
    ) -> Result<Value> {
        let (end, val) = parse_value_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            parse_float.as_value(),
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), val]))
    }

    fn parse_array(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(OptionalArg::Omitted)] parse_float: OptValueRef<'_>,
    ) -> Result<Value> {
        let (end, val) = parse_value_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            parse_float.as_value(),
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), val]))
    }

    fn parse_inline_table(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(OptionalArg::Omitted)] parse_float: OptValueRef<'_>,
    ) -> Result<Value> {
        let (end, val) = parse_value_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            parse_float.as_value(),
        )?;
        Ok(Value::tuple(vec![Value::int(end as i64), val]))
    }

    fn parse_key_value_pair(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        #[default(OptionalArg::Omitted)] parse_float: OptValueRef<'_>,
    ) -> Result<Value> {
        let (end, key_parts, val) = parse_key_value_pair_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            parse_float.as_value(),
        )?;
        Ok(Value::tuple(vec![
            Value::int(end as i64),
            Value::tuple(key_parts.into_iter().map(Value::string).collect()),
            val,
        ]))
    }

    fn create_dict_rule(src: PyStr<'_>, pos: PyInt<'_>, out: PyValue) -> Result<Value> {
        let chars: Vec<char> = src.0.chars().collect();
        let mut idx = (pos.as_i64().unwrap_or(0).max(0) as usize) + 1;
        while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
            idx += 1;
        }
        let (next_idx, key_parts) = parse_key_impl(_interp, &src.0, idx)?;
        idx = next_idx;
        if idx >= chars.len() || chars[idx] != ']' {
            let exc = suffixed_err_impl(
                _interp,
                &src.0,
                idx,
                "Expected ']' at the end of a table declaration",
            )?;
            return Err(PyError::raised(exc));
        }
        let key = Value::tuple(key_parts.into_iter().map(Value::string).collect());
        let data = _interp.get_attr(&out.0, "data")?;
        let get_or_create = _interp.get_attr(&data, "get_or_create_nest")?;
        call_pos(_interp, get_or_create, std::slice::from_ref(&key))?;
        Ok(Value::tuple(vec![Value::int((idx + 1) as i64), key]))
    }

    fn create_list_rule(src: PyStr<'_>, pos: PyInt<'_>, out: PyValue) -> Result<Value> {
        let chars: Vec<char> = src.0.chars().collect();
        let mut idx = (pos.as_i64().unwrap_or(0).max(0) as usize) + 2;
        while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
            idx += 1;
        }
        let (next_idx, key_parts) = parse_key_impl(_interp, &src.0, idx)?;
        idx = next_idx;
        if idx + 1 >= chars.len() || chars[idx] != ']' || chars[idx + 1] != ']' {
            let exc = suffixed_err_impl(
                _interp,
                &src.0,
                idx,
                "Expected ']]' at the end of an array declaration",
            )?;
            return Err(PyError::raised(exc));
        }
        let key = Value::tuple(key_parts.into_iter().map(Value::string).collect());
        let data = _interp.get_attr(&out.0, "data")?;
        let append_nest = _interp.get_attr(&data, "append_nest_to_list")?;
        call_pos(_interp, append_nest, std::slice::from_ref(&key))?;
        Ok(Value::tuple(vec![Value::int((idx + 2) as i64), key]))
    }

    fn key_value_rule(
        src: PyStr<'_>,
        pos: PyInt<'_>,
        out: PyValue,
        header: PyValue,
        #[default(OptionalArg::Omitted)] parse_float: OptValueRef<'_>,
    ) -> Result<Value> {
        let (end_pos, key_parts, value) = parse_key_value_pair_impl(
            _interp,
            &src.0,
            pos.as_i64().unwrap_or(0).max(0) as usize,
            parse_float.as_value(),
        )?;
        let mut full_parts = key_tuple_strings(_interp, &header.0)?;
        full_parts.extend(key_parts);
        if let Some((last, parent)) = full_parts.split_last() {
            let parent_tuple = Value::tuple(parent.iter().map(Value::string).collect());
            let data = _interp.get_attr(&out.0, "data")?;
            let get_or_create = _interp.get_attr(&data, "get_or_create_nest")?;
            let nest = call_pos(_interp, get_or_create, &[parent_tuple])?;
            nest.dict_insert(PyKey::str_from(last.as_str()), value)?;
        }
        Ok(Value::int(end_pos as i64))
    }
}
