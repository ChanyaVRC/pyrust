// `re._parser` — 100% native Rust port of CPython 3.12.3's `Lib/re/_parser.py`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call, call_kw};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::re_constants::{
    self, ConstantsState, MAXGROUPS_INT, SRE_FLAG_ASCII, SRE_FLAG_DEBUG, SRE_FLAG_DOTALL,
    SRE_FLAG_IGNORECASE, SRE_FLAG_LOCALE, SRE_FLAG_MULTILINE, SRE_FLAG_TEMPLATE, SRE_FLAG_UNICODE,
    SRE_FLAG_VERBOSE, at, ch, op,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, get_call_depth, get_recursion_limit,
    lookup_exc_class, make_slice_value, primitive_class_by_name, render_value_repr,
    values_are_identical,
};

fn builtin_type(name: &str) -> Result<Value> {
    primitive_class_by_name(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("re._parser: missing builtin class {name}")))
}

fn attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let val = interp.get_attr(obj, name)?;
    interp.truthy_value(&val)
}

fn call_truthy(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<bool> {
    let val = call(interp, callee, args)?;
    interp.truthy_value(&val)
}

fn binary_truthy(interp: &mut Interpreter, lhs: Value, op: BinaryOp, rhs: Value) -> Result<bool> {
    let val = interp.eval_binary(lhs, op, rhs)?;
    interp.truthy_value(&val)
}
use crate::value::{PyBigInt, PyDict, PyModule, Value, ValueKind};

pub(crate) const SPECIAL_CHARS: &str = ".\\[{()*+?^$|";
pub(crate) const REPEAT_CHARS: &str = "*+?{";
pub(crate) const DIGITS_STR: &str = "0123456789";
pub(crate) const OCTDIGITS_STR: &str = "01234567";
pub(crate) const HEXDIGITS_STR: &str = "0123456789abcdefABCDEF";
pub(crate) const ASCIILETTERS_STR: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub(crate) const WHITESPACE_STR: &str = " \t\n\r\x0b\x0c";

pub(crate) const TYPE_FLAGS: i64 = SRE_FLAG_ASCII | SRE_FLAG_LOCALE | SRE_FLAG_UNICODE;
pub(crate) const GLOBAL_FLAGS: i64 = SRE_FLAG_DEBUG | SRE_FLAG_TEMPLATE;
pub(crate) const MAXWIDTH_U128: u128 = 1u128 << 64;

pub(crate) struct ParserState {
    pub(crate) state_class: Value,
    pub(crate) subpattern_class: Value,
    pub(crate) tokenizer_class: Value,
    pub(crate) escapes: Value,
    pub(crate) categories: Value,
    pub(crate) flags_map: Value,
    pub(crate) octdigits: Value,
    pub(crate) hexdigits: Value,
}

// Per-interpreter cache for `re._parser` classes and tables:
// (a) Why: `parse`, `SubPattern.__getitem__`, `_parse_sub`, etc. instantiate
//     this module's `State`, `SubPattern`, `Tokenizer` classes and look up
//     its `ESCAPES`/`CATEGORIES`/`FLAGS` tables.
// (b) Reset on each `post_load_init` (fresh interpreter or reload).
pyrust_core::gil_local! {
    static PARSER_STATE: RefCell<Option<Rc<ParserState>>> = const { RefCell::new(None) };
}

pub(crate) fn ensure_parser_state(interp: &mut Interpreter) -> Result<Rc<ParserState>> {
    if let Some(st) = PARSER_STATE.with(|slot| slot.borrow().clone()) {
        return Ok(st);
    }
    let _ = interp.load_module("re._parser")?;
    PARSER_STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("re._parser: module state is not initialised".into()))
}

fn u128_to_value(n: u128) -> Value {
    if let Ok(i) = i64::try_from(n) {
        Value::int(i)
    } else {
        Value::bigint(PyBigInt::from(n))
    }
}

fn value_to_i64(val: &Value) -> Option<i64> {
    match val.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => match builtin_data_backing(val).as_ref().map(Value::kind) {
            Some(ValueKind::Int(n)) => Some(n),
            Some(ValueKind::Bool(b)) => Some(i64::from(b)),
            _ => None,
        },
    }
}

fn value_to_u128(val: &Value) -> Option<u128> {
    if let Some(i) = value_to_i64(val) {
        return u128::try_from(i).ok();
    }
    match val.kind() {
        ValueKind::BigInt(b) => b.to_string().parse::<u128>().ok(),
        _ => match builtin_data_backing(val).as_ref().map(Value::kind) {
            Some(ValueKind::BigInt(b)) => b.to_string().parse::<u128>().ok(),
            _ => None,
        },
    }
}

fn is_str_value(val: &Value) -> bool {
    val.is_str() || builtin_data_backing(val).is_some_and(|b| b.is_str())
}

fn is_slice_value(val: &Value) -> bool {
    pyrust_builtins::slice::is_slice(val)
}

fn is_subpattern_instance(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let pst = ensure_parser_state(interp)?;
    let res = call(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), pst.subpattern_class.clone()],
    )?;
    interp.truthy_value(&res)
}

fn make_frozenset_chars(interp: &mut Interpreter, chars: &str) -> Result<Value> {
    let items: Vec<Value> = chars
        .chars()
        .map(|c| Value::string(c.to_string()))
        .collect();
    call(
        interp,
        Value::builtin_function("frozenset"),
        &[Value::list(items)],
    )
}

fn make_frozenset_vals(interp: &mut Interpreter, vals: Vec<Value>) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("frozenset"),
        &[Value::list(vals)],
    )
}

fn raise_re_error(
    interp: &mut Interpreter,
    msg: &str,
    pattern: Option<Value>,
    pos: Option<Value>,
) -> PyError {
    let built = (|| -> Result<PyError> {
        let cst = re_constants::ensure_state(interp)?;
        let args = match (pattern, pos) {
            (Some(pat), Some(p)) => vec![Value::string(msg), pat, p],
            (Some(pat), None) => vec![Value::string(msg), pat],
            (None, _) => vec![Value::string(msg)],
        };
        let exc = call(interp, cst.error.clone(), &args)?;
        Ok(PyError::raised(exc))
    })();
    built.unwrap_or_else(|e| e)
}

fn source_error(interp: &mut Interpreter, source: &Value, msg: &str, offset: i64) -> PyError {
    let built = (|| -> Result<PyError> {
        let err_fn = interp.get_attr(source, "error")?;
        let exc = if offset == 0 {
            call(interp, err_fn, &[Value::string(msg)])?
        } else {
            call(interp, err_fn, &[Value::string(msg), Value::int(offset)])?
        };
        Ok(PyError::raised(exc))
    })();
    built.unwrap_or_else(|e| e)
}

fn emit_future_warning(interp: &mut Interpreter, msg: &str, stacklevel: i64) -> Result<()> {
    let Some(cat) = lookup_exc_class("FutureWarning") else {
        return Ok(());
    };
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    call_kw(
        interp,
        warn,
        &[Value::string(msg), Value::py_class(cat)],
        &[("stacklevel", Value::int(stacklevel))],
    )?;
    Ok(())
}

fn check_recursion(interp: &Interpreter, nested: i64) -> Result<()> {
    let limit = get_recursion_limit(interp);
    let depth = get_call_depth().saturating_add(nested.max(0) as usize);
    if depth >= limit {
        return Err(PyError::named(
            "RecursionError",
            "maximum recursion depth exceeded".to_string(),
        ));
    }
    Ok(())
}

fn deep<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, f)
}

fn py_setitem(interp: &mut Interpreter, target: &Value, index: Value, value: Value) -> Result<()> {
    let f = interp.get_attr(target, "__setitem__")?;
    call(interp, f, &[index, value])?;
    Ok(())
}

fn py_delitem(interp: &mut Interpreter, target: &Value, index: Value) -> Result<()> {
    let f = interp.get_attr(target, "__delitem__")?;
    call(interp, f, &[index])?;
    Ok(())
}

fn py_print(interp: &mut Interpreter, args: &[Value], end: Option<&str>) -> Result<()> {
    let print_fn = Value::builtin_function("print");
    match end {
        Some(e) => {
            call_kw(interp, print_fn, args, &[("end", Value::string(e))])?;
        }
        None => {
            call(interp, print_fn, args)?;
        }
    }
    Ok(())
}

fn py_str_len(s: &str) -> usize {
    pyrust_core::str_codepoint_count(s)
}

fn py_str_char_at(s: &str, idx: usize) -> Option<String> {
    pyrust_core::cesu8_codepoints(s)
        .nth(idx)
        .map(pyrust_core::cesu8_encode_codepoint)
}

fn py_first_codepoint(s: &str) -> Option<u32> {
    pyrust_core::cesu8_codepoints(s).next()
}

fn py_nth_codepoint(s: &str, n: usize) -> Option<u32> {
    pyrust_core::cesu8_codepoints(s).nth(n)
}

fn is_ascii_decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn str_isidentifier(interp: &mut Interpreter, s: &str) -> Result<bool> {
    let val = Value::string(s);
    let m = interp.get_attr(&val, "isidentifier")?;
    let r = call(interp, m, &[])?;
    interp.truthy_value(&r)
}

fn str_isalpha(interp: &mut Interpreter, s: &str) -> Result<bool> {
    let val = Value::string(s);
    let m = interp.get_attr(&val, "isalpha")?;
    let r = call(interp, m, &[])?;
    interp.truthy_value(&r)
}

fn escape_ascii_backslashreplace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for cp in pyrust_core::cesu8_codepoints(s) {
        if cp < 0x80 {
            out.push(cp as u8 as char);
        } else if cp <= 0xFF {
            out.push_str(&format!("\\x{cp:02x}"));
        } else if cp <= 0xFFFF {
            out.push_str(&format!("\\u{cp:04x}"));
        } else {
            out.push_str(&format!("\\U{cp:08x}"));
        }
    }
    out
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    re_constants::copy_star_exports(interp, module)?;
    let cst = re_constants::ensure_state(interp)?;

    let digits = make_frozenset_chars(interp, DIGITS_STR)?;
    let octdigits = make_frozenset_chars(interp, OCTDIGITS_STR)?;
    let hexdigits = make_frozenset_chars(interp, HEXDIGITS_STR)?;
    let asciiletters = make_frozenset_chars(interp, ASCIILETTERS_STR)?;
    let whitespace = make_frozenset_chars(interp, WHITESPACE_STR)?;

    let repeatcodes = make_frozenset_vals(
        interp,
        vec![
            cst.ops[op::MIN_REPEAT].clone(),
            cst.ops[op::MAX_REPEAT].clone(),
            cst.ops[op::POSSESSIVE_REPEAT].clone(),
        ],
    )?;
    let unitcodes = make_frozenset_vals(
        interp,
        vec![
            cst.ops[op::ANY].clone(),
            cst.ops[op::RANGE].clone(),
            cst.ops[op::IN].clone(),
            cst.ops[op::LITERAL].clone(),
            cst.ops[op::NOT_LITERAL].clone(),
            cst.ops[op::CATEGORY].clone(),
        ],
    )?;

    let escapes = Value::dict(PyDict::default());
    for (k, code) in [
        ("\\a", 0x07i64),
        ("\\b", 0x08),
        ("\\f", 0x0c),
        ("\\n", 0x0a),
        ("\\r", 0x0d),
        ("\\t", 0x09),
        ("\\v", 0x0b),
        ("\\\\", 0x5c),
    ] {
        let val = Value::tuple(vec![cst.ops[op::LITERAL].clone(), Value::int(code)]);
        interp.dict_set_value(&escapes, Value::string(k), val)?;
    }

    let categories = Value::dict(PyDict::default());
    for (k, val) in [
        (
            "\\A",
            Value::tuple(vec![
                cst.ops[op::AT].clone(),
                cst.ats[at::BEGINNING_STRING].clone(),
            ]),
        ),
        (
            "\\b",
            Value::tuple(vec![cst.ops[op::AT].clone(), cst.ats[at::BOUNDARY].clone()]),
        ),
        (
            "\\B",
            Value::tuple(vec![
                cst.ops[op::AT].clone(),
                cst.ats[at::NON_BOUNDARY].clone(),
            ]),
        ),
        (
            "\\d",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::DIGIT].clone(),
                ])]),
            ]),
        ),
        (
            "\\D",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::NOT_DIGIT].clone(),
                ])]),
            ]),
        ),
        (
            "\\s",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::SPACE].clone(),
                ])]),
            ]),
        ),
        (
            "\\S",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::NOT_SPACE].clone(),
                ])]),
            ]),
        ),
        (
            "\\w",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::WORD].clone(),
                ])]),
            ]),
        ),
        (
            "\\W",
            Value::tuple(vec![
                cst.ops[op::IN].clone(),
                Value::list(vec![Value::tuple(vec![
                    cst.ops[op::CATEGORY].clone(),
                    cst.chs[ch::NOT_WORD].clone(),
                ])]),
            ]),
        ),
        (
            "\\Z",
            Value::tuple(vec![
                cst.ops[op::AT].clone(),
                cst.ats[at::END_STRING].clone(),
            ]),
        ),
    ] {
        interp.dict_set_value(&categories, Value::string(k), val)?;
    }

    let flags_map = Value::dict(PyDict::default());
    for (k, v) in [
        ("i", SRE_FLAG_IGNORECASE),
        ("L", SRE_FLAG_LOCALE),
        ("m", SRE_FLAG_MULTILINE),
        ("s", SRE_FLAG_DOTALL),
        ("x", SRE_FLAG_VERBOSE),
        ("a", SRE_FLAG_ASCII),
        ("t", SRE_FLAG_TEMPLATE),
        ("u", SRE_FLAG_UNICODE),
    ] {
        interp.dict_set_value(&flags_map, Value::string(k), Value::int(v))?;
    }

    let maxwidth = u128_to_value(MAXWIDTH_U128);

    let (state_class, subpattern_class, tokenizer_class) = {
        let mut m = module.borrow_mut();
        m.insert_attr("DIGITS".to_string(), digits);
        m.insert_attr("OCTDIGITS".to_string(), octdigits.clone());
        m.insert_attr("HEXDIGITS".to_string(), hexdigits.clone());
        m.insert_attr("ASCIILETTERS".to_string(), asciiletters);
        m.insert_attr("WHITESPACE".to_string(), whitespace);
        m.insert_attr("_REPEATCODES".to_string(), repeatcodes);
        m.insert_attr("_UNITCODES".to_string(), unitcodes);
        m.insert_attr("ESCAPES".to_string(), escapes.clone());
        m.insert_attr("CATEGORIES".to_string(), categories.clone());
        m.insert_attr("FLAGS".to_string(), flags_map.clone());
        m.insert_attr("MAXWIDTH".to_string(), maxwidth);
        let sc = m
            .get_attr_value("State")
            .ok_or_else(|| PyError::runtime("re._parser: missing State".into()))?;
        let sp = m
            .get_attr_value("SubPattern")
            .ok_or_else(|| PyError::runtime("re._parser: missing SubPattern".into()))?;
        let tk = m
            .get_attr_value("Tokenizer")
            .ok_or_else(|| PyError::runtime("re._parser: missing Tokenizer".into()))?;
        (sc, sp, tk)
    };

    PARSER_STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(ParserState {
            state_class,
            subpattern_class,
            tokenizer_class,
            escapes,
            categories,
            flags_map,
            octdigits,
            hexdigits,
        }));
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_STATE_INIT: Sig = sig("State.__init__", &["self"], 0);
const SIG_STATE_OPENGROUP: Sig = sig("State.opengroup", &["self", "name"], 1);
const SIG_STATE_CLOSEGROUP: Sig = sig("State.closegroup", &["self", "gid", "p"], 0);
const SIG_STATE_CHECKGROUP: Sig = sig("State.checkgroup", &["self", "gid"], 0);
const SIG_STATE_CHECKLB: Sig = sig("State.checklookbehindgroup", &["self", "gid", "source"], 0);

const SIG_SUBPAT_INIT: Sig = sig("SubPattern.__init__", &["self", "state", "data"], 1);
const SIG_SUBPAT_DUMP: Sig = sig("SubPattern.dump", &["self", "level"], 1);
const SIG_SUBPAT_SELF: Sig = sig("SubPattern", &["self"], 0);
const SIG_SUBPAT_INDEX: Sig = sig("SubPattern.__getitem__", &["self", "index"], 0);
const SIG_SUBPAT_SETITEM: Sig = sig("SubPattern.__setitem__", &["self", "index", "code"], 0);
const SIG_SUBPAT_INSERT: Sig = sig("SubPattern.insert", &["self", "index", "code"], 0);
const SIG_SUBPAT_APPEND: Sig = sig("SubPattern.append", &["self", "code"], 0);

const SIG_TOK_INIT: Sig = sig("Tokenizer.__init__", &["self", "string"], 0);
const SIG_TOK_SELF: Sig = sig("Tokenizer", &["self"], 0);
const SIG_TOK_MATCH: Sig = sig("Tokenizer.match", &["self", "char"], 0);
const SIG_TOK_GETWHILE: Sig = sig("Tokenizer.getwhile", &["self", "n", "charset"], 0);
const SIG_TOK_GETUNTIL: Sig = sig("Tokenizer.getuntil", &["self", "terminator", "name"], 0);
const SIG_TOK_SEEK: Sig = sig("Tokenizer.seek", &["self", "index"], 0);
const SIG_TOK_ERROR: Sig = sig("Tokenizer.error", &["self", "msg", "offset"], 1);
const SIG_TOK_CHECKGROUPNAME: Sig = sig("Tokenizer.checkgroupname", &["self", "name", "offset"], 0);

const SIG_UNIQ: Sig = sig("_uniq", &["items"], 0);
const SIG_CLASS_ESCAPE: Sig = sig("_class_escape", &["source", "escape"], 0);
const SIG_ESCAPE: Sig = sig("_escape", &["source", "escape", "state"], 0);
const SIG_PARSE_SUB: Sig = sig("_parse_sub", &["source", "state", "verbose", "nested"], 0);
const SIG_PARSE_INNER: Sig = sig(
    "_parse",
    &["source", "state", "verbose", "nested", "first"],
    1,
);
const SIG_PARSE_FLAGS: Sig = sig("_parse_flags", &["source", "state", "char"], 0);
const SIG_FIX_FLAGS: Sig = sig("fix_flags", &["src", "flags"], 0);
const SIG_PARSE: Sig = sig("parse", &["str", "flags", "state"], 2);
const SIG_PARSE_TEMPLATE: Sig = sig("parse_template", &["source", "pattern"], 0);

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

fn state_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STATE_INIT, args)?;
    let this = b.take_or_none(0);
    interp.assign_attr(this.clone(), "flags", Value::int(0))?;
    interp.assign_attr(this.clone(), "groupdict", Value::dict(PyDict::default()))?;
    interp.assign_attr(
        this.clone(),
        "groupwidths",
        Value::list(vec![Value::none()]),
    )?;
    interp.assign_attr(this.clone(), "lookbehindgroups", Value::none())?;
    interp.assign_attr(this, "grouprefpos", Value::dict(PyDict::default()))?;
    Ok(Value::none())
}

fn state_groups(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let gw = interp.get_attr(this, "groupwidths")?;
    call(interp, Value::builtin_function("len"), &[gw])
}

fn state_opengroup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STATE_OPENGROUP, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or(1, Value::none);
    let gid_val = interp.get_attr(&this, "groups")?;
    let gw = interp.get_attr(&this, "groupwidths")?;
    let append_fn = interp.get_attr(&gw, "append")?;
    call(interp, append_fn, &[Value::none()])?;
    let groups_after = interp.get_attr(&this, "groups")?;
    if value_to_i64(&groups_after).is_some_and(|g| g > MAXGROUPS_INT) {
        return Err(raise_re_error(interp, "too many groups", None, None));
    }
    if !name.is_none() {
        let gd = interp.get_attr(&this, "groupdict")?;
        let get_fn = interp.get_attr(&gd, "get")?;
        let ogid = call(interp, get_fn, &[name.clone(), Value::none()])?;
        if !ogid.is_none() {
            let name_repr = render_value_repr(interp, &name)?;
            let gid_i = value_to_i64(&gid_val).unwrap_or(0);
            let ogid_i = value_to_i64(&ogid).unwrap_or(0);
            let msg = format!(
                "redefinition of group name {name_repr} as group {gid_i}; was group {ogid_i}"
            );
            return Err(raise_re_error(interp, &msg, None, None));
        }
        interp.dict_set_value(&gd, name, gid_val.clone())?;
    }
    Ok(gid_val)
}

fn state_closegroup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STATE_CLOSEGROUP, args)?;
    let this = b.take_or_none(0);
    let gid = b.take_or_none(1);
    let p = b.take_or_none(2);
    let getwidth = interp.get_attr(&p, "getwidth")?;
    let width = call(interp, getwidth, &[])?;
    let gw = interp.get_attr(&this, "groupwidths")?;
    py_setitem(interp, &gw, gid, width)?;
    Ok(Value::none())
}

fn state_checkgroup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STATE_CHECKGROUP, args)?;
    let this = b.take_or_none(0);
    let gid = b.take_or_none(1);
    let groups = interp.get_attr(&this, "groups")?;
    let lt = interp.eval_binary(gid.clone(), BinaryOp::Lt, groups)?;
    if !interp.truthy_value(&lt)? {
        return Ok(Value::bool_(false));
    }
    let gw = interp.get_attr(&this, "groupwidths")?;
    let entry = interp.eval_index(&gw, gid)?;
    Ok(Value::bool_(!entry.is_none()))
}

fn state_checklookbehindgroup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STATE_CHECKLB, args)?;
    let this = b.take_or_none(0);
    let gid = b.take_or_none(1);
    let source = b.take_or_none(2);
    let lbg = interp.get_attr(&this, "lookbehindgroups")?;
    if !lbg.is_none() {
        let check_fn = interp.get_attr(&this, "checkgroup")?;
        let ok = call(interp, check_fn, std::slice::from_ref(&gid))?;
        if !interp.truthy_value(&ok)? {
            return Err(source_error(
                interp,
                &source,
                "cannot refer to an open group",
                0,
            ));
        }
        let ge = interp.eval_binary(gid, BinaryOp::Ge, lbg)?;
        if interp.truthy_value(&ge)? {
            return Err(source_error(
                interp,
                &source,
                "cannot refer to group defined in the same lookbehind subpattern",
                0,
            ));
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// SubPattern
// ---------------------------------------------------------------------------

fn subpat_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_INIT, args)?;
    let this = b.take_or_none(0);
    let state = b.take_or_none(1);
    let data = b.take_or(2, Value::none);
    let data = if data.is_none() {
        Value::list(Vec::new())
    } else {
        data
    };
    interp.assign_attr(this.clone(), "state", state)?;
    interp.assign_attr(this.clone(), "data", data)?;
    interp.assign_attr(this, "width", Value::none())?;
    Ok(Value::none())
}

fn subpat_dump(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_DUMP, args)?;
    let this = b.take_or_none(0);
    let level_val = b.take_or(1, || Value::int(0));
    let level = value_to_i64(&level_val).unwrap_or(0).max(0) as usize;
    deep(|| subpat_dump_inner(interp, &this, level))?;
    Ok(Value::none())
}

fn subpat_dump_inner(interp: &mut Interpreter, this: &Value, level: usize) -> Result<()> {
    let cst = re_constants::ensure_state(interp)?;
    let data = interp.get_attr(this, "data")?;
    let items = interp.collect_iterable(&data)?;
    let indent = "  ".repeat(level);
    let indent1 = "  ".repeat(level + 1);

    for pair in items {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 2 values to unpack, got {}", parts.len()),
            ));
        }
        let op_val = &parts[0];
        let av = &parts[1];
        let op_str = interp.render_value_as_str(op_val)?;
        py_print(
            interp,
            &[Value::string(format!("{indent}{op_str}"))],
            Some(""),
        )?;

        if values_are_identical(op_val, &cst.ops[op::IN]) {
            py_print(interp, &[], None)?;
            for sub in interp.collect_iterable(av)? {
                let sub_parts = interp.collect_iterable(&sub)?;
                if sub_parts.len() == 2 {
                    let sub_op_str = interp.render_value_as_str(&sub_parts[0])?;
                    py_print(
                        interp,
                        &[
                            Value::string(format!("{indent1}{sub_op_str}")),
                            sub_parts[1].clone(),
                        ],
                        None,
                    )?;
                }
            }
        } else if values_are_identical(op_val, &cst.ops[op::BRANCH]) {
            py_print(interp, &[], None)?;
            let branches = interp.eval_index(av, Value::int(1))?;
            for (i, branch) in interp.collect_iterable(&branches)?.into_iter().enumerate() {
                if i > 0 {
                    py_print(interp, &[Value::string(format!("{indent}OR"))], None)?;
                }
                let dump_fn = interp.get_attr(&branch, "dump")?;
                call(interp, dump_fn, &[Value::int((level + 1) as i64)])?;
            }
        } else if values_are_identical(op_val, &cst.ops[op::GROUPREF_EXISTS]) {
            let av_parts = interp.collect_iterable(av)?;
            if av_parts.len() == 3 {
                py_print(interp, &[Value::string(""), av_parts[0].clone()], None)?;
                let yes_dump = interp.get_attr(&av_parts[1], "dump")?;
                call(interp, yes_dump, &[Value::int((level + 1) as i64)])?;
                if interp.truthy_value(&av_parts[2])? {
                    py_print(interp, &[Value::string(format!("{indent}ELSE"))], None)?;
                    let no_dump = interp.get_attr(&av_parts[2], "dump")?;
                    call(interp, no_dump, &[Value::int((level + 1) as i64)])?;
                }
            }
        } else if is_subpattern_instance(interp, av)? {
            py_print(interp, &[], None)?;
            let dump_fn = interp.get_attr(av, "dump")?;
            call(interp, dump_fn, &[Value::int((level + 1) as i64)])?;
        } else if matches!(av.kind(), ValueKind::Tuple(_) | ValueKind::List(_)) {
            let mut nl = false;
            for a in interp.collect_iterable(av)? {
                if is_subpattern_instance(interp, &a)? {
                    if !nl {
                        py_print(interp, &[], None)?;
                    }
                    let dump_fn = interp.get_attr(&a, "dump")?;
                    call(interp, dump_fn, &[Value::int((level + 1) as i64)])?;
                    nl = true;
                } else {
                    if !nl {
                        py_print(interp, &[Value::string(" ")], Some(""))?;
                    }
                    py_print(interp, &[a], Some(""))?;
                    nl = false;
                }
            }
            if !nl {
                py_print(interp, &[], None)?;
            }
        } else {
            py_print(interp, &[Value::string(""), av.clone()], None)?;
        }
    }
    Ok(())
}

fn subpat_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_SELF, args)?;
    let this = b.take_or_none(0);
    let data = interp.get_attr(&this, "data")?;
    let s = render_value_repr(interp, &data)?;
    Ok(Value::string(s))
}

fn subpat_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_SELF, args)?;
    let this = b.take_or_none(0);
    let data = interp.get_attr(&this, "data")?;
    call(interp, Value::builtin_function("len"), &[data])
}

fn subpat_delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_INDEX, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    let data = interp.get_attr(&this, "data")?;
    py_delitem(interp, &data, index)?;
    Ok(Value::none())
}

fn subpat_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_INDEX, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    let data = interp.get_attr(&this, "data")?;
    let item = interp.eval_index(&data, index.clone())?;
    if is_slice_value(&index) {
        let pst = ensure_parser_state(interp)?;
        let st = interp.get_attr(&this, "state")?;
        return call(interp, pst.subpattern_class.clone(), &[st, item]);
    }
    Ok(item)
}

fn subpat_setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_SETITEM, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    let code = b.take_or_none(2);
    let data = interp.get_attr(&this, "data")?;
    py_setitem(interp, &data, index, code)?;
    Ok(Value::none())
}

fn subpat_insert(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_INSERT, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    let code = b.take_or_none(2);
    let data = interp.get_attr(&this, "data")?;
    let insert_fn = interp.get_attr(&data, "insert")?;
    call(interp, insert_fn, &[index, code])?;
    Ok(Value::none())
}

fn subpat_append(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_APPEND, args)?;
    let this = b.take_or_none(0);
    let code = b.take_or_none(1);
    let data = interp.get_attr(&this, "data")?;
    let append_fn = interp.get_attr(&data, "append")?;
    call(interp, append_fn, &[code])?;
    Ok(Value::none())
}

fn subpat_getwidth(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SUBPAT_SELF, args)?;
    let this = b.take_or_none(0);
    deep(|| subpat_getwidth_inner(interp, &this))
}

fn unpack_width_tuple(interp: &mut Interpreter, val: &Value) -> Result<(u128, u128)> {
    let parts = interp.collect_iterable(val)?;
    if parts.len() != 2 {
        return Err(PyError::named(
            "ValueError",
            "expected 2-tuple width".to_string(),
        ));
    }
    let lo = value_to_u128(&parts[0]).unwrap_or(MAXWIDTH_U128);
    let hi = value_to_u128(&parts[1]).unwrap_or(MAXWIDTH_U128);
    Ok((lo, hi))
}

fn call_getwidth(interp: &mut Interpreter, sub: &Value) -> Result<(u128, u128)> {
    let fn_val = interp.get_attr(sub, "getwidth")?;
    let res = call(interp, fn_val, &[])?;
    unpack_width_tuple(interp, &res)
}

fn subpat_getwidth_inner(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let cached = interp.get_attr(this, "width")?;
    if !cached.is_none() {
        return Ok(cached);
    }
    let cst = re_constants::ensure_state(interp)?;
    let data = interp.get_attr(this, "data")?;
    let items = interp.collect_iterable(&data)?;

    let mut lo: u128 = 0;
    let mut hi: u128 = 0;

    for pair in items {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                "expected (opcode, av) pair".to_string(),
            ));
        }
        let op_val = &parts[0];
        let av = &parts[1];

        if values_are_identical(op_val, &cst.ops[op::BRANCH]) {
            let mut i = MAXWIDTH_U128;
            let mut j = 0u128;
            let branches = interp.eval_index(av, Value::int(1))?;
            for branch in interp.collect_iterable(&branches)? {
                let (l, h) = call_getwidth(interp, &branch)?;
                i = i.min(l);
                j = j.max(h);
            }
            lo = lo.saturating_add(i);
            hi = hi.saturating_add(j);
        } else if values_are_identical(op_val, &cst.ops[op::ATOMIC_GROUP]) {
            let (i, j) = call_getwidth(interp, av)?;
            lo = lo.saturating_add(i);
            hi = hi.saturating_add(j);
        } else if values_are_identical(op_val, &cst.ops[op::SUBPATTERN]) {
            let sub = interp.eval_index(av, Value::int(-1))?;
            let (i, j) = call_getwidth(interp, &sub)?;
            lo = lo.saturating_add(i);
            hi = hi.saturating_add(j);
        } else if values_are_identical(op_val, &cst.ops[op::MIN_REPEAT])
            || values_are_identical(op_val, &cst.ops[op::MAX_REPEAT])
            || values_are_identical(op_val, &cst.ops[op::POSSESSIVE_REPEAT])
        {
            let av0 = interp.eval_index(av, Value::int(0))?;
            let av1 = interp.eval_index(av, Value::int(1))?;
            let av2 = interp.eval_index(av, Value::int(2))?;
            let (i, j) = call_getwidth(interp, &av2)?;
            let rmin = value_to_u128(&av0).unwrap_or(0);
            let rmax = value_to_u128(&av1).unwrap_or(0);
            lo = lo.saturating_add(i.saturating_mul(rmin));
            if rmax == u128::from(re_constants::MAXREPEAT_INT as u64) && j != 0 {
                hi = MAXWIDTH_U128;
            } else {
                hi = hi.saturating_add(j.saturating_mul(rmax));
            }
        } else if values_are_identical(op_val, &cst.ops[op::ANY])
            || values_are_identical(op_val, &cst.ops[op::RANGE])
            || values_are_identical(op_val, &cst.ops[op::IN])
            || values_are_identical(op_val, &cst.ops[op::LITERAL])
            || values_are_identical(op_val, &cst.ops[op::NOT_LITERAL])
            || values_are_identical(op_val, &cst.ops[op::CATEGORY])
        {
            lo = lo.saturating_add(1);
            hi = hi.saturating_add(1);
        } else if values_are_identical(op_val, &cst.ops[op::GROUPREF]) {
            let st = interp.get_attr(this, "state")?;
            let gw = interp.get_attr(&st, "groupwidths")?;
            let entry = interp.eval_index(&gw, av.clone())?;
            let (i, j) = unpack_width_tuple(interp, &entry)?;
            lo = lo.saturating_add(i);
            hi = hi.saturating_add(j);
        } else if values_are_identical(op_val, &cst.ops[op::GROUPREF_EXISTS]) {
            let av1 = interp.eval_index(av, Value::int(1))?;
            let av2 = interp.eval_index(av, Value::int(2))?;
            let (mut i, mut j) = call_getwidth(interp, &av1)?;
            if !av2.is_none() {
                let (l, h) = call_getwidth(interp, &av2)?;
                i = i.min(l);
                j = j.max(h);
            } else {
                i = 0;
            }
            lo = lo.saturating_add(i);
            hi = hi.saturating_add(j);
        } else if values_are_identical(op_val, &cst.ops[op::SUCCESS]) {
            break;
        }
        lo = lo.min(MAXWIDTH_U128);
        hi = hi.min(MAXWIDTH_U128);
    }

    let width = Value::tuple(vec![
        u128_to_value(lo.min(MAXWIDTH_U128)),
        u128_to_value(hi.min(MAXWIDTH_U128)),
    ]);
    interp.assign_attr(this.clone(), "width", width.clone())?;
    Ok(width)
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

fn tok_advance(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let idx_val = interp.get_attr(this, "index")?;
    let mut index = value_to_i64(&idx_val).unwrap_or(0);
    let decoded_val = interp.get_attr(this, "decoded_string")?;
    let decoded = decoded_val.as_str().unwrap_or("");
    let total = py_str_len(decoded);
    if index < 0 || (index as usize) >= total {
        interp.assign_attr(this.clone(), "next", Value::none())?;
        return Ok(());
    }
    let mut ch_str = py_str_char_at(decoded, index as usize).unwrap_or_default();
    if ch_str == "\\" {
        index += 1;
        if (index as usize) >= total {
            let orig = interp.get_attr(this, "string")?;
            let orig_len = call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&orig),
            )?;
            let pos = interp.eval_binary(orig_len, BinaryOp::Sub, Value::int(1))?;
            return Err(raise_re_error(
                interp,
                "bad escape (end of pattern)",
                Some(orig),
                Some(pos),
            ));
        }
        if let Some(ch2) = py_str_char_at(decoded, index as usize) {
            ch_str.push_str(&ch2);
        }
    }
    interp.assign_attr(this.clone(), "index", Value::int(index + 1))?;
    interp.assign_attr(this.clone(), "next", Value::string(ch_str))?;
    Ok(())
}

fn tok_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_INIT, args)?;
    let this = b.take_or_none(0);
    let string = b.take_or_none(1);
    let istext = is_str_value(&string);
    interp.assign_attr(this.clone(), "istext", Value::bool_(istext))?;
    interp.assign_attr(this.clone(), "string", string.clone())?;
    let decoded = if istext {
        string
    } else {
        let str_cls = builtin_type("str")?;
        call(interp, str_cls, &[string, Value::string("latin1")])?
    };
    interp.assign_attr(this.clone(), "decoded_string", decoded)?;
    interp.assign_attr(this.clone(), "index", Value::int(0))?;
    interp.assign_attr(this.clone(), "next", Value::none())?;
    tok_advance(interp, &this)?;
    Ok(Value::none())
}

fn tok_match(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_MATCH, args)?;
    let this = b.take_or_none(0);
    let ch = b.take_or_none(1);
    let next = interp.get_attr(&this, "next")?;
    let eq = interp.eval_binary(ch, BinaryOp::Eq, next)?;
    if interp.truthy_value(&eq)? {
        tok_advance(interp, &this)?;
        return Ok(Value::bool_(true));
    }
    Ok(Value::bool_(false))
}

fn tok_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_SELF, args)?;
    let this = b.take_or_none(0);
    let cur = interp.get_attr(&this, "next")?;
    tok_advance(interp, &this)?;
    Ok(cur)
}

fn tok_getwhile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_GETWHILE, args)?;
    let this = b.take_or_none(0);
    let n_val = b.take_or_none(1);
    let charset = b.take_or_none(2);
    let n = value_to_i64(&n_val).unwrap_or(0).max(0) as usize;
    let mut result = String::new();
    for _ in 0..n {
        let c = interp.get_attr(&this, "next")?;
        let contains = interp.eval_binary(c.clone(), BinaryOp::In, charset.clone())?;
        if !interp.truthy_value(&contains)? {
            break;
        }
        if let Some(s) = c.as_str() {
            result.push_str(s);
        }
        tok_advance(interp, &this)?;
    }
    Ok(Value::string(result))
}

fn tok_getuntil(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_GETUNTIL, args)?;
    let this = b.take_or_none(0);
    let terminator = b.take_or_none(1);
    let name = b.take_or_none(2);
    let term_str = terminator.as_str().unwrap_or("").to_string();
    let name_str = name.as_str().unwrap_or("").to_string();
    let mut result = String::new();
    loop {
        let c = interp.get_attr(&this, "next")?;
        tok_advance(interp, &this)?;
        if c.is_none() {
            if result.is_empty() {
                return Err(source_error(
                    interp,
                    &this,
                    &format!("missing {name_str}"),
                    0,
                ));
            }
            return Err(source_error(
                interp,
                &this,
                &format!("missing {term_str}, unterminated name"),
                py_str_len(&result) as i64,
            ));
        }
        let eq = interp.eval_binary(c.clone(), BinaryOp::Eq, terminator.clone())?;
        if interp.truthy_value(&eq)? {
            if result.is_empty() {
                return Err(source_error(
                    interp,
                    &this,
                    &format!("missing {name_str}"),
                    1,
                ));
            }
            break;
        }
        if let Some(s) = c.as_str() {
            result.push_str(s);
        }
    }
    Ok(Value::string(result))
}

fn tok_tell_val(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let idx = interp.get_attr(this, "index")?;
    let next = interp.get_attr(this, "next")?;
    let next_len = match next.as_str() {
        Some(s) => py_str_len(s) as i64,
        None => 0,
    };
    interp.eval_binary(idx, BinaryOp::Sub, Value::int(next_len))
}

fn tok_tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_SELF, args)?;
    let this = b.take_or_none(0);
    tok_tell_val(interp, &this)
}

fn tok_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_SEEK, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    interp.assign_attr(this.clone(), "index", index)?;
    tok_advance(interp, &this)?;
    Ok(Value::none())
}

fn tok_error(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_ERROR, args)?;
    let this = b.take_or_none(0);
    let msg_val = b.take_or_none(1);
    let offset = b.take_or(2, || Value::int(0));
    let istext = attr_truthy(interp, &this, "istext")?;
    let msg = if istext {
        msg_val
    } else if let Some(s) = msg_val.as_str() {
        Value::string(escape_ascii_backslashreplace(s))
    } else {
        msg_val
    };
    let string = interp.get_attr(&this, "string")?;
    let tell_fn = interp.get_attr(&this, "tell")?;
    let told = call(interp, tell_fn, &[])?;
    let pos = interp.eval_binary(told, BinaryOp::Sub, offset)?;
    let cst = re_constants::ensure_state(interp)?;
    call(interp, cst.error.clone(), &[msg, string, pos])
}

fn tok_checkgroupname(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOK_CHECKGROUPNAME, args)?;
    let this = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let offset_val = b.take_or_none(2);
    let name = name_val.as_str().unwrap_or("");
    let offset = value_to_i64(&offset_val).unwrap_or(0);
    let istext = attr_truthy(interp, &this, "istext")?;
    if !(istext || name.is_ascii()) {
        let a = call(
            interp,
            Value::builtin_function("ascii"),
            std::slice::from_ref(&name_val),
        )?;
        let msg = format!("bad character in group name {}", a.as_str().unwrap_or(""));
        return Err(source_error(
            interp,
            &this,
            &msg,
            py_str_len(name) as i64 + offset,
        ));
    }
    if !str_isidentifier(interp, name)? {
        let r = render_value_repr(interp, &name_val)?;
        let msg = format!("bad character in group name {r}");
        return Err(source_error(
            interp,
            &this,
            &msg,
            py_str_len(name) as i64 + offset,
        ));
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

fn uniq_impl(interp: &mut Interpreter, items: Value) -> Result<Value> {
    let dict_cls = builtin_type("dict")?;
    let fromkeys = interp.get_attr(&dict_cls, "fromkeys")?;
    let d = call(interp, fromkeys, &[items])?;
    let list_cls = builtin_type("list")?;
    call(interp, list_cls, &[d])
}

fn uniq_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_UNIQ, args)?;
    let items = b.take_or_none(0);
    uniq_impl(interp, items)
}

fn lookup_unicode_name(
    interp: &mut Interpreter,
    source: &Value,
    cst: &ConstantsState,
) -> Result<Value> {
    let match_fn = interp.get_attr(source, "match")?;
    let matched = call(interp, match_fn, &[Value::string("{")])?;
    if !interp.truthy_value(&matched)? {
        return Err(source_error(interp, source, "missing {", 0));
    }
    let getuntil = interp.get_attr(source, "getuntil")?;
    let charname_val = call(
        interp,
        getuntil,
        &[Value::string("}"), Value::string("character name")],
    )?;
    let charname = charname_val.as_str().unwrap_or("").to_string();
    let unicodedata = interp.load_module("unicodedata")?;
    let lookup_fn = interp.get_attr(&unicodedata, "lookup")?;
    match call(interp, lookup_fn, std::slice::from_ref(&charname_val)) {
        Ok(found) => {
            let cp = found.as_str().and_then(py_first_codepoint).unwrap_or(0);
            Ok(Value::tuple(vec![
                cst.ops[op::LITERAL].clone(),
                Value::int(i64::from(cp)),
            ]))
        }
        Err(_) => {
            let r = render_value_repr(interp, &charname_val)?;
            let msg = format!("undefined character name {r}");
            Err(source_error(
                interp,
                source,
                &msg,
                py_str_len(&charname) as i64 + 4,
            ))
        }
    }
}

fn class_escape_impl(interp: &mut Interpreter, source: &Value, escape: &str) -> Result<Value> {
    let cst = re_constants::ensure_state(interp)?;
    let pst = ensure_parser_state(interp)?;

    let get_esc = interp.get_attr(&pst.escapes, "get")?;
    let code = call(interp, get_esc, &[Value::string(escape)])?;
    if interp.truthy_value(&code)? {
        return Ok(code);
    }
    let get_cat = interp.get_attr(&pst.categories, "get")?;
    let code = call(interp, get_cat, &[Value::string(escape)])?;
    if interp.truthy_value(&code)? {
        let code0 = interp.eval_index(&code, Value::int(0))?;
        if values_are_identical(&code0, &cst.ops[op::IN]) {
            return Ok(code);
        }
    }

    let istext = attr_truthy(interp, source, "istext")?;
    let mut esc = escape.to_string();
    let c = py_nth_codepoint(&esc, 1);

    if c == Some('x' as u32) {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(2), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 4 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        let val = i64::from_str_radix(&esc[2..], 16).unwrap_or(0);
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if c == Some('u' as u32) && istext {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(4), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 6 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        let val = i64::from_str_radix(&esc[2..], 16).unwrap_or(0);
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if c == Some('U' as u32) && istext {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(8), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 10 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        if let Ok(val) = u32::from_str_radix(&esc[2..], 16)
            && val <= 0x10_FFFF
        {
            return Ok(Value::tuple(vec![
                cst.ops[op::LITERAL].clone(),
                Value::int(i64::from(val)),
            ]));
        }
        return Err(source_error(
            interp,
            source,
            &format!("bad escape {esc}"),
            py_str_len(&esc) as i64,
        ));
    } else if c == Some('N' as u32) && istext {
        return lookup_unicode_name(interp, source, &cst);
    } else if let Some(cp) = c
        && (b'0' as u32..=b'7' as u32).contains(&cp)
    {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(2), pst.octdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        let val = i64::from_str_radix(&esc[1..], 8).unwrap_or(0);
        if val > 0o377 {
            return Err(source_error(
                interp,
                source,
                &format!("octal escape value {esc} outside of range 0-0o377"),
                py_str_len(&esc) as i64,
            ));
        }
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if let Some(cp) = c
        && (b'0' as u32..=b'9' as u32).contains(&cp)
    {
        return Err(source_error(
            interp,
            source,
            &format!("bad escape {esc}"),
            py_str_len(&esc) as i64,
        ));
    }

    if py_str_len(&esc) == 2 {
        let cp = c.unwrap_or(0);
        if cp < 128 && (cp as u8).is_ascii_alphabetic() {
            return Err(source_error(
                interp,
                source,
                &format!("bad escape {esc}"),
                2,
            ));
        }
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(i64::from(cp)),
        ]));
    }
    Err(source_error(
        interp,
        source,
        &format!("bad escape {esc}"),
        py_str_len(&esc) as i64,
    ))
}

fn class_escape_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CLASS_ESCAPE, args)?;
    let source = b.take_or_none(0);
    let escape = b.take_or_none(1);
    class_escape_impl(interp, &source, escape.as_str().unwrap_or(""))
}

fn escape_impl(
    interp: &mut Interpreter,
    source: &Value,
    escape: &str,
    state: &Value,
) -> Result<Value> {
    let cst = re_constants::ensure_state(interp)?;
    let pst = ensure_parser_state(interp)?;

    let get_cat = interp.get_attr(&pst.categories, "get")?;
    let code = call(interp, get_cat, &[Value::string(escape)])?;
    if interp.truthy_value(&code)? {
        return Ok(code);
    }
    let get_esc = interp.get_attr(&pst.escapes, "get")?;
    let code = call(interp, get_esc, &[Value::string(escape)])?;
    if interp.truthy_value(&code)? {
        return Ok(code);
    }

    let istext = attr_truthy(interp, source, "istext")?;
    let mut esc = escape.to_string();
    let c = py_nth_codepoint(&esc, 1);

    if c == Some('x' as u32) {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(2), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 4 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        let val = i64::from_str_radix(&esc[2..], 16).unwrap_or(0);
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if c == Some('u' as u32) && istext {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(4), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 6 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        let val = i64::from_str_radix(&esc[2..], 16).unwrap_or(0);
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if c == Some('U' as u32) && istext {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(8), pst.hexdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        if py_str_len(&esc) != 10 {
            return Err(source_error(
                interp,
                source,
                &format!("incomplete escape {esc}"),
                py_str_len(&esc) as i64,
            ));
        }
        if let Ok(val) = u32::from_str_radix(&esc[2..], 16)
            && val <= 0x10_FFFF
        {
            return Ok(Value::tuple(vec![
                cst.ops[op::LITERAL].clone(),
                Value::int(i64::from(val)),
            ]));
        }
        return Err(source_error(
            interp,
            source,
            &format!("bad escape {esc}"),
            py_str_len(&esc) as i64,
        ));
    } else if c == Some('N' as u32) && istext {
        return lookup_unicode_name(interp, source, &cst);
    } else if c == Some('0' as u32) {
        let gw = interp.get_attr(source, "getwhile")?;
        let extra = call(interp, gw, &[Value::int(2), pst.octdigits.clone()])?;
        esc.push_str(extra.as_str().unwrap_or(""));
        let val = i64::from_str_radix(&esc[1..], 8).unwrap_or(0);
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(val),
        ]));
    } else if let Some(cp) = c
        && (b'0' as u32..=b'9' as u32).contains(&cp)
    {
        let next_val = interp.get_attr(source, "next")?;
        if let Some(ns) = next_val.as_str()
            && ns.len() == 1
            && ns.as_bytes()[0].is_ascii_digit()
        {
            let get_fn = interp.get_attr(source, "get")?;
            let ch2 = call(interp, get_fn.clone(), &[])?;
            esc.push_str(ch2.as_str().unwrap_or(""));
            let b1 = esc.as_bytes()[1];
            let b2 = esc.as_bytes()[2];
            let next2 = interp.get_attr(source, "next")?;
            if (b'0'..=b'7').contains(&b1)
                && (b'0'..=b'7').contains(&b2)
                && let Some(ns2) = next2.as_str()
                && ns2.len() == 1
                && (b'0'..=b'7').contains(&ns2.as_bytes()[0])
            {
                let ch3 = call(interp, get_fn, &[])?;
                esc.push_str(ch3.as_str().unwrap_or(""));
                let val = i64::from_str_radix(&esc[1..], 8).unwrap_or(0);
                if val > 0o377 {
                    return Err(source_error(
                        interp,
                        source,
                        &format!("octal escape value {esc} outside of range 0-0o377"),
                        py_str_len(&esc) as i64,
                    ));
                }
                return Ok(Value::tuple(vec![
                    cst.ops[op::LITERAL].clone(),
                    Value::int(val),
                ]));
            }
        }
        let group: i64 = esc[1..].parse().unwrap_or(0);
        let state_groups = value_to_i64(&interp.get_attr(state, "groups")?).unwrap_or(0);
        if group < state_groups {
            let checkgroup = interp.get_attr(state, "checkgroup")?;
            let ok = call(interp, checkgroup, &[Value::int(group)])?;
            if !interp.truthy_value(&ok)? {
                return Err(source_error(
                    interp,
                    source,
                    "cannot refer to an open group",
                    py_str_len(&esc) as i64,
                ));
            }
            let checklb = interp.get_attr(state, "checklookbehindgroup")?;
            call(interp, checklb, &[Value::int(group), source.clone()])?;
            return Ok(Value::tuple(vec![
                cst.ops[op::GROUPREF].clone(),
                Value::int(group),
            ]));
        }
        return Err(source_error(
            interp,
            source,
            &format!("invalid group reference {group}"),
            py_str_len(&esc) as i64 - 1,
        ));
    }

    if py_str_len(&esc) == 2 {
        let cp = c.unwrap_or(0);
        if cp < 128 && (cp as u8).is_ascii_alphabetic() {
            return Err(source_error(
                interp,
                source,
                &format!("bad escape {esc}"),
                2,
            ));
        }
        return Ok(Value::tuple(vec![
            cst.ops[op::LITERAL].clone(),
            Value::int(i64::from(cp)),
        ]));
    }
    Err(source_error(
        interp,
        source,
        &format!("bad escape {esc}"),
        py_str_len(&esc) as i64,
    ))
}

fn escape_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ESCAPE, args)?;
    let source = b.take_or_none(0);
    let escape = b.take_or_none(1);
    let state = b.take_or_none(2);
    escape_impl(interp, &source, escape.as_str().unwrap_or(""), &state)
}

fn parse_flags_impl(
    interp: &mut Interpreter,
    source: &Value,
    state: &Value,
    initial_char: &str,
) -> Result<Value> {
    let pst = ensure_parser_state(interp)?;
    let istext = attr_truthy(interp, source, "istext")?;
    let get_fn = interp.get_attr(source, "get")?;
    let mut add_flags: i64 = 0;
    let mut del_flags: i64 = 0;
    let mut ch = Some(initial_char.to_string());

    if ch.as_deref() != Some("-") {
        loop {
            let cur = ch.as_deref().unwrap_or("");
            let flag_val = interp.eval_index(&pst.flags_map, Value::string(cur))?;
            let flag = value_to_i64(&flag_val).unwrap_or(0);
            if istext {
                if cur == "L" {
                    return Err(source_error(
                        interp,
                        source,
                        "bad inline flags: cannot use 'L' flag with a str pattern",
                        0,
                    ));
                }
            } else if cur == "u" {
                return Err(source_error(
                    interp,
                    source,
                    "bad inline flags: cannot use 'u' flag with a bytes pattern",
                    0,
                ));
            }
            add_flags |= flag;
            if (flag & TYPE_FLAGS) != 0 && (add_flags & TYPE_FLAGS) != flag {
                return Err(source_error(
                    interp,
                    source,
                    "bad inline flags: flags 'a', 'u' and 'L' are incompatible",
                    0,
                ));
            }
            let next_val = call(interp, get_fn.clone(), &[])?;
            if next_val.is_none() {
                return Err(source_error(interp, source, "missing -, : or )", 0));
            }
            let ns = next_val.as_str().unwrap_or("").to_string();
            if ns == ")" || ns == "-" || ns == ":" {
                ch = Some(ns);
                break;
            }
            let in_flags =
                interp.eval_binary(next_val.clone(), BinaryOp::In, pst.flags_map.clone())?;
            if !interp.truthy_value(&in_flags)? {
                let msg = if str_isalpha(interp, &ns)? {
                    "unknown flag"
                } else {
                    "missing -, : or )"
                };
                return Err(source_error(interp, source, msg, py_str_len(&ns) as i64));
            }
            ch = Some(ns);
        }
    }

    if ch.as_deref() == Some(")") {
        let cur_flags_val = interp.get_attr(state, "flags")?;
        let new_flags =
            interp.eval_binary(cur_flags_val, BinaryOp::BitOr, Value::int(add_flags))?;
        interp.assign_attr(state.clone(), "flags", new_flags)?;
        return Ok(Value::none());
    }
    if (add_flags & GLOBAL_FLAGS) != 0 {
        return Err(source_error(
            interp,
            source,
            "bad inline flags: cannot turn on global flag",
            1,
        ));
    }
    if ch.as_deref() == Some("-") {
        let next_val = call(interp, get_fn.clone(), &[])?;
        if next_val.is_none() {
            return Err(source_error(interp, source, "missing flag", 0));
        }
        let mut cur = next_val.as_str().unwrap_or("").to_string();
        let in_flags = interp.eval_binary(next_val, BinaryOp::In, pst.flags_map.clone())?;
        if !interp.truthy_value(&in_flags)? {
            let msg = if str_isalpha(interp, &cur)? {
                "unknown flag"
            } else {
                "missing flag"
            };
            return Err(source_error(interp, source, msg, py_str_len(&cur) as i64));
        }
        loop {
            let flag_val = interp.eval_index(&pst.flags_map, Value::string(&cur))?;
            let flag = value_to_i64(&flag_val).unwrap_or(0);
            if (flag & TYPE_FLAGS) != 0 {
                return Err(source_error(
                    interp,
                    source,
                    "bad inline flags: cannot turn off flags 'a', 'u' and 'L'",
                    0,
                ));
            }
            del_flags |= flag;
            let nv = call(interp, get_fn.clone(), &[])?;
            if nv.is_none() {
                return Err(source_error(interp, source, "missing :", 0));
            }
            let ns = nv.as_str().unwrap_or("").to_string();
            if ns == ":" {
                break;
            }
            let in_f = interp.eval_binary(nv, BinaryOp::In, pst.flags_map.clone())?;
            if !interp.truthy_value(&in_f)? {
                let msg = if str_isalpha(interp, &ns)? {
                    "unknown flag"
                } else {
                    "missing :"
                };
                return Err(source_error(interp, source, msg, py_str_len(&ns) as i64));
            }
            cur = ns;
        }
    }
    if (del_flags & GLOBAL_FLAGS) != 0 {
        return Err(source_error(
            interp,
            source,
            "bad inline flags: cannot turn off global flag",
            1,
        ));
    }
    if (add_flags & del_flags) != 0 {
        return Err(source_error(
            interp,
            source,
            "bad inline flags: flag turned on and off",
            1,
        ));
    }
    Ok(Value::tuple(vec![
        Value::int(add_flags),
        Value::int(del_flags),
    ]))
}

fn parse_flags_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PARSE_FLAGS, args)?;
    let source = b.take_or_none(0);
    let state = b.take_or_none(1);
    let ch = b.take_or_none(2);
    parse_flags_impl(interp, &source, &state, ch.as_str().unwrap_or(""))
}

fn new_subpattern(interp: &mut Interpreter, state: &Value, data: Option<Value>) -> Result<Value> {
    let pst = ensure_parser_state(interp)?;
    match data {
        Some(d) => call(interp, pst.subpattern_class.clone(), &[state.clone(), d]),
        None => call(
            interp,
            pst.subpattern_class.clone(),
            std::slice::from_ref(state),
        ),
    }
}

fn parse_sub_impl(
    interp: &mut Interpreter,
    source: &Value,
    state: &Value,
    mut verbose: bool,
    nested: i64,
) -> Result<Value> {
    check_recursion(interp, nested)?;
    deep(|| parse_sub_body(interp, source, state, &mut verbose, nested))
}

fn parse_sub_body(
    interp: &mut Interpreter,
    source: &Value,
    state: &Value,
    verbose: &mut bool,
    nested: i64,
) -> Result<Value> {
    let cst = re_constants::ensure_state(interp)?;
    let mut items: Vec<Value> = Vec::new();
    let match_fn = interp.get_attr(source, "match")?;

    loop {
        let first = nested == 0 && items.is_empty();
        let sub = parse_inner_impl(interp, source, state, *verbose, nested + 1, first)?;
        items.push(sub);
        let matched = call(interp, match_fn.clone(), &[Value::string("|")])?;
        if !interp.truthy_value(&matched)? {
            break;
        }
        if nested == 0 {
            let f = value_to_i64(&interp.get_attr(state, "flags")?).unwrap_or(0);
            *verbose = (f & SRE_FLAG_VERBOSE) != 0;
        }
    }

    if items.len() == 1 {
        return Ok(items.into_iter().next().unwrap());
    }

    let subpattern = new_subpattern(interp, state, None)?;
    let sp_append = interp.get_attr(&subpattern, "append")?;

    // Factor out common prefix across all branches.
    loop {
        let mut prefix: Option<Value> = None;
        let mut all_match = true;
        for item in &items {
            if !interp.truthy_value(item)? {
                all_match = false;
                break;
            }
            let item0 = interp.eval_index(item, Value::int(0))?;
            match &prefix {
                None => prefix = Some(item0),
                Some(p) => {
                    let neq = interp.eval_binary(item0, BinaryOp::Ne, p.clone())?;
                    if interp.truthy_value(&neq)? {
                        all_match = false;
                        break;
                    }
                }
            }
        }
        if all_match && let Some(p) = prefix {
            for item in &items {
                py_delitem(interp, item, Value::int(0))?;
            }
            call(interp, sp_append.clone(), &[p])?;
            continue;
        }
        break;
    }

    // Check if the branch can be collapsed into a character set `IN`.
    let mut set_items: Vec<Value> = Vec::new();
    let mut can_collapse = true;
    for item in &items {
        let item_len = value_to_i64(&call(
            interp,
            Value::builtin_function("len"),
            std::slice::from_ref(item),
        )?)
        .unwrap_or(0);
        if item_len != 1 {
            can_collapse = false;
            break;
        }
        let item0 = interp.eval_index(item, Value::int(0))?;
        let op_val = interp.eval_index(&item0, Value::int(0))?;
        let av_val = interp.eval_index(&item0, Value::int(1))?;
        if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
            set_items.push(Value::tuple(vec![op_val, av_val]));
        } else if values_are_identical(&op_val, &cst.ops[op::IN]) {
            let av0 = interp.eval_index(&av_val, Value::int(0))?;
            let av00 = interp.eval_index(&av0, Value::int(0))?;
            if !values_are_identical(&av00, &cst.ops[op::NEGATE]) {
                set_items.extend(interp.collect_iterable(&av_val)?);
            } else {
                can_collapse = false;
                break;
            }
        } else {
            can_collapse = false;
            break;
        }
    }

    if can_collapse {
        let uniq_set = uniq_impl(interp, Value::list(set_items))?;
        call(
            interp,
            sp_append,
            &[Value::tuple(vec![cst.ops[op::IN].clone(), uniq_set])],
        )?;
        return Ok(subpattern);
    }

    call(
        interp,
        sp_append,
        &[Value::tuple(vec![
            cst.ops[op::BRANCH].clone(),
            Value::tuple(vec![Value::none(), Value::list(items)]),
        ])],
    )?;
    Ok(subpattern)
}

fn parse_sub_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PARSE_SUB, args)?;
    let source = b.take_or_none(0);
    let state = b.take_or_none(1);
    let verbose = interp.truthy_value(&b.take_or_none(2))?;
    let nested = value_to_i64(&b.take_or_none(3)).unwrap_or(0);
    parse_sub_impl(interp, &source, &state, verbose, nested)
}

fn parse_inner_impl(
    interp: &mut Interpreter,
    source: &Value,
    state: &Value,
    mut verbose: bool,
    nested: i64,
    first: bool,
) -> Result<Value> {
    check_recursion(interp, nested)?;
    deep(|| parse_inner_body(interp, source, state, &mut verbose, nested, first))
}

fn parse_inner_body(
    interp: &mut Interpreter,
    source: &Value,
    state: &Value,
    verbose: &mut bool,
    nested: i64,
    first: bool,
) -> Result<Value> {
    let cst = re_constants::ensure_state(interp)?;
    let pst = ensure_parser_state(interp)?;

    let subpattern = new_subpattern(interp, state, None)?;
    let sp_append = interp.get_attr(&subpattern, "append")?;
    let source_get = interp.get_attr(source, "get")?;
    let source_match = interp.get_attr(source, "match")?;
    let source_tell = interp.get_attr(source, "tell")?;

    loop {
        let this_val = interp.get_attr(source, "next")?;
        if this_val.is_none() {
            break;
        }
        let this_str = this_val.as_str().unwrap_or("").to_string();
        if this_str == "|" || this_str == ")" {
            break;
        }
        call(interp, source_get.clone(), &[])?;

        if *verbose {
            if this_str.len() == 1 && WHITESPACE_STR.contains(&this_str) {
                continue;
            }
            if this_str == "#" {
                loop {
                    let c = call(interp, source_get.clone(), &[])?;
                    if c.is_none() || c.as_str() == Some("\n") {
                        break;
                    }
                }
                continue;
            }
        }

        if this_str.starts_with('\\') {
            let code = escape_impl(interp, source, &this_str, state)?;
            call(interp, sp_append.clone(), &[code])?;
        } else if !SPECIAL_CHARS.contains(&this_str) {
            let cp = py_first_codepoint(&this_str).unwrap_or(0);
            call(
                interp,
                sp_append.clone(),
                &[Value::tuple(vec![
                    cst.ops[op::LITERAL].clone(),
                    Value::int(i64::from(cp)),
                ])],
            )?;
        } else if this_str == "[" {
            let here = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0) - 1;
            let mut set_vec: Vec<Value> = Vec::new();
            let next_after_lbr = interp.get_attr(source, "next")?;
            if next_after_lbr.as_str() == Some("[") {
                let pos = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                emit_future_warning(
                    interp,
                    &format!("Possible nested set at position {pos}"),
                    nested + 2,
                )?;
            }
            let negate = call_truthy(interp, source_match.clone(), &[Value::string("^")])?;

            loop {
                let c_val = call(interp, source_get.clone(), &[])?;
                if c_val.is_none() {
                    let told = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                    return Err(source_error(
                        interp,
                        source,
                        "unterminated character set",
                        told - here,
                    ));
                }
                let c_str = c_val.as_str().unwrap_or("").to_string();
                if c_str == "]" && !set_vec.is_empty() {
                    break;
                }
                let mut code1 = if c_str.starts_with('\\') {
                    class_escape_impl(interp, source, &c_str)?
                } else {
                    if !set_vec.is_empty()
                        && matches!(c_str.as_str(), "-" | "&" | "~" | "|")
                        && interp.get_attr(source, "next")?.as_str() == Some(c_str.as_str())
                    {
                        let kind_name = match c_str.as_str() {
                            "-" => "difference",
                            "&" => "intersection",
                            "~" => "symmetric difference",
                            _ => "union",
                        };
                        let pos =
                            value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0) - 1;
                        emit_future_warning(
                            interp,
                            &format!("Possible set {kind_name} at position {pos}"),
                            nested + 2,
                        )?;
                    }
                    let cp = py_first_codepoint(&c_str).unwrap_or(0);
                    Value::tuple(vec![
                        cst.ops[op::LITERAL].clone(),
                        Value::int(i64::from(cp)),
                    ])
                };

                let has_dash = call_truthy(interp, source_match.clone(), &[Value::string("-")])?;
                if has_dash {
                    let that_val = call(interp, source_get.clone(), &[])?;
                    if that_val.is_none() {
                        let told =
                            value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                        return Err(source_error(
                            interp,
                            source,
                            "unterminated character set",
                            told - here,
                        ));
                    }
                    let that_str = that_val.as_str().unwrap_or("").to_string();
                    if that_str == "]" {
                        let c1_op = interp.eval_index(&code1, Value::int(0))?;
                        if values_are_identical(&c1_op, &cst.ops[op::IN]) {
                            let c1_av = interp.eval_index(&code1, Value::int(1))?;
                            code1 = interp.eval_index(&c1_av, Value::int(0))?;
                        }
                        set_vec.push(code1);
                        set_vec.push(Value::tuple(vec![
                            cst.ops[op::LITERAL].clone(),
                            Value::int(i64::from(b'-')),
                        ]));
                        break;
                    }
                    let code2 = if that_str.starts_with('\\') {
                        class_escape_impl(interp, source, &that_str)?
                    } else {
                        if that_str == "-" {
                            let pos = value_to_i64(&call(interp, source_tell.clone(), &[])?)
                                .unwrap_or(0)
                                - 2;
                            emit_future_warning(
                                interp,
                                &format!("Possible set difference at position {pos}"),
                                nested + 2,
                            )?;
                        }
                        let cp = py_first_codepoint(&that_str).unwrap_or(0);
                        Value::tuple(vec![
                            cst.ops[op::LITERAL].clone(),
                            Value::int(i64::from(cp)),
                        ])
                    };
                    let c1_op = interp.eval_index(&code1, Value::int(0))?;
                    let c2_op = interp.eval_index(&code2, Value::int(0))?;
                    let c1_is_lit =
                        binary_truthy(interp, c1_op, BinaryOp::Eq, cst.ops[op::LITERAL].clone())?;
                    let c2_is_lit =
                        binary_truthy(interp, c2_op, BinaryOp::Eq, cst.ops[op::LITERAL].clone())?;
                    if !c1_is_lit || !c2_is_lit {
                        return Err(source_error(
                            interp,
                            source,
                            &format!("bad character range {c_str}-{that_str}"),
                            (py_str_len(&c_str) + 1 + py_str_len(&that_str)) as i64,
                        ));
                    }
                    let lo = interp.eval_index(&code1, Value::int(1))?;
                    let hi = interp.eval_index(&code2, Value::int(1))?;
                    let bad = binary_truthy(interp, hi.clone(), BinaryOp::Lt, lo.clone())?;
                    if bad {
                        return Err(source_error(
                            interp,
                            source,
                            &format!("bad character range {c_str}-{that_str}"),
                            (py_str_len(&c_str) + 1 + py_str_len(&that_str)) as i64,
                        ));
                    }
                    set_vec.push(Value::tuple(vec![
                        cst.ops[op::RANGE].clone(),
                        Value::tuple(vec![lo, hi]),
                    ]));
                } else {
                    let c1_op = interp.eval_index(&code1, Value::int(0))?;
                    if values_are_identical(&c1_op, &cst.ops[op::IN]) {
                        let c1_av = interp.eval_index(&code1, Value::int(1))?;
                        code1 = interp.eval_index(&c1_av, Value::int(0))?;
                    }
                    set_vec.push(code1);
                }
            }

            let uniq_list = uniq_impl(interp, Value::list(set_vec))?;
            let uniq_items = interp.collect_iterable(&uniq_list)?;
            let single_lit = if uniq_items.len() == 1 {
                let first_op = interp.eval_index(&uniq_items[0], Value::int(0))?;
                values_are_identical(&first_op, &cst.ops[op::LITERAL])
            } else {
                false
            };
            if single_lit {
                if negate {
                    let lit_val = interp.eval_index(&uniq_items[0], Value::int(1))?;
                    call(
                        interp,
                        sp_append.clone(),
                        &[Value::tuple(vec![
                            cst.ops[op::NOT_LITERAL].clone(),
                            lit_val,
                        ])],
                    )?;
                } else {
                    call(interp, sp_append.clone(), &[uniq_items[0].clone()])?;
                }
            } else {
                if negate {
                    let ins = interp.get_attr(&uniq_list, "insert")?;
                    call(
                        interp,
                        ins,
                        &[
                            Value::int(0),
                            Value::tuple(vec![cst.ops[op::NEGATE].clone(), Value::none()]),
                        ],
                    )?;
                }
                call(
                    interp,
                    sp_append.clone(),
                    &[Value::tuple(vec![cst.ops[op::IN].clone(), uniq_list])],
                )?;
            }
        } else if REPEAT_CHARS.contains(&this_str) {
            let here = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
            let (min_val, max_val): (Value, Value) = match this_str.as_str() {
                "?" => (Value::int(0), Value::int(1)),
                "*" => (Value::int(0), cst.maxrepeat.clone()),
                "+" => (Value::int(1), cst.maxrepeat.clone()),
                "{" => {
                    if interp.get_attr(source, "next")?.as_str() == Some("}") {
                        call(
                            interp,
                            sp_append.clone(),
                            &[Value::tuple(vec![
                                cst.ops[op::LITERAL].clone(),
                                Value::int(i64::from(b'{')),
                            ])],
                        )?;
                        continue;
                    }
                    let mut lo_s = String::new();
                    let mut hi_s = String::new();
                    while let Some(ns) = interp.get_attr(source, "next")?.as_str()
                        && ns.len() == 1
                        && ns.as_bytes()[0].is_ascii_digit()
                    {
                        let g = call(interp, source_get.clone(), &[])?;
                        lo_s.push_str(g.as_str().unwrap_or(""));
                    }
                    if call_truthy(interp, source_match.clone(), &[Value::string(",")])? {
                        while let Some(ns) = interp.get_attr(source, "next")?.as_str()
                            && ns.len() == 1
                            && ns.as_bytes()[0].is_ascii_digit()
                        {
                            let g = call(interp, source_get.clone(), &[])?;
                            hi_s.push_str(g.as_str().unwrap_or(""));
                        }
                    } else {
                        hi_s = lo_s.clone();
                    }
                    if !call_truthy(interp, source_match.clone(), &[Value::string("}")])? {
                        call(
                            interp,
                            sp_append.clone(),
                            &[Value::tuple(vec![
                                cst.ops[op::LITERAL].clone(),
                                Value::int(i64::from(b'{')),
                            ])],
                        )?;
                        let seek_fn = interp.get_attr(source, "seek")?;
                        call(interp, seek_fn, &[Value::int(here)])?;
                        continue;
                    }
                    let min_i: i64 = if !lo_s.is_empty() {
                        match lo_s.parse::<i64>() {
                            Ok(v) if v < re_constants::MAXREPEAT_INT => v,
                            _ => {
                                return Err(PyError::named(
                                    "OverflowError",
                                    "the repetition number is too large".to_string(),
                                ));
                            }
                        }
                    } else {
                        0
                    };
                    let max_v: Value = if !hi_s.is_empty() {
                        match hi_s.parse::<i64>() {
                            Ok(v) if v < re_constants::MAXREPEAT_INT => {
                                if v < min_i {
                                    let told =
                                        value_to_i64(&call(interp, source_tell.clone(), &[])?)
                                            .unwrap_or(0);
                                    return Err(source_error(
                                        interp,
                                        source,
                                        "min repeat greater than max repeat",
                                        told - here,
                                    ));
                                }
                                Value::int(v)
                            }
                            _ => {
                                return Err(PyError::named(
                                    "OverflowError",
                                    "the repetition number is too large".to_string(),
                                ));
                            }
                        }
                    } else {
                        cst.maxrepeat.clone()
                    };
                    (Value::int(min_i), max_v)
                }
                _ => unreachable!(),
            };

            let sp_len = value_to_i64(&call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&subpattern),
            )?)
            .unwrap_or(0);
            let mut item = if sp_len > 0 {
                Some(interp.eval_index(
                    &subpattern,
                    make_slice_value(Some(Value::int(-1)), None, None),
                )?)
            } else {
                None
            };
            let item0_op = match &item {
                Some(it) => {
                    let it0 = interp.eval_index(it, Value::int(0))?;
                    Some(interp.eval_index(&it0, Value::int(0))?)
                }
                None => None,
            };
            if item0_op
                .as_ref()
                .is_none_or(|o| values_are_identical(o, &cst.ops[op::AT]))
            {
                let told = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                return Err(source_error(
                    interp,
                    source,
                    "nothing to repeat",
                    told - here + py_str_len(&this_str) as i64,
                ));
            }
            let item0_op = item0_op.unwrap();
            if values_are_identical(&item0_op, &cst.ops[op::MIN_REPEAT])
                || values_are_identical(&item0_op, &cst.ops[op::MAX_REPEAT])
                || values_are_identical(&item0_op, &cst.ops[op::POSSESSIVE_REPEAT])
            {
                let told = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                return Err(source_error(
                    interp,
                    source,
                    "multiple repeat",
                    told - here + py_str_len(&this_str) as i64,
                ));
            }
            if values_are_identical(&item0_op, &cst.ops[op::SUBPATTERN]) {
                let it = item.as_ref().unwrap();
                let it0 = interp.eval_index(it, Value::int(0))?;
                let av = interp.eval_index(&it0, Value::int(1))?;
                let grp = interp.eval_index(&av, Value::int(0))?;
                let af = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0);
                let df = value_to_i64(&interp.eval_index(&av, Value::int(2))?).unwrap_or(0);
                if grp.is_none() && af == 0 && df == 0 {
                    item = Some(interp.eval_index(&av, Value::int(3))?);
                }
            }
            let rep_op = if call_truthy(interp, source_match.clone(), &[Value::string("?")])? {
                cst.ops[op::MIN_REPEAT].clone()
            } else if call_truthy(interp, source_match.clone(), &[Value::string("+")])? {
                cst.ops[op::POSSESSIVE_REPEAT].clone()
            } else {
                cst.ops[op::MAX_REPEAT].clone()
            };
            py_setitem(
                interp,
                &subpattern,
                Value::int(-1),
                Value::tuple(vec![
                    rep_op,
                    Value::tuple(vec![min_val, max_val, item.unwrap()]),
                ]),
            )?;
        } else if this_str == "." {
            call(
                interp,
                sp_append.clone(),
                &[Value::tuple(vec![cst.ops[op::ANY].clone(), Value::none()])],
            )?;
        } else if this_str == "(" {
            let start = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0) - 1;
            let mut capture = true;
            let mut atomic = false;
            let mut name_val = Value::none();
            let mut add_flags: i64 = 0;
            let mut del_flags: i64 = 0;

            if call_truthy(interp, source_match.clone(), &[Value::string("?")])? {
                let char_val = call(interp, source_get.clone(), &[])?;
                if char_val.is_none() {
                    return Err(source_error(interp, source, "unexpected end of pattern", 0));
                }
                let ch = char_val.as_str().unwrap_or("").to_string();
                if ch == "P" {
                    if call_truthy(interp, source_match.clone(), &[Value::string("<")])? {
                        let gu = interp.get_attr(source, "getuntil")?;
                        name_val = call(
                            interp,
                            gu,
                            &[Value::string(">"), Value::string("group name")],
                        )?;
                        let cgn = interp.get_attr(source, "checkgroupname")?;
                        call(interp, cgn, &[name_val.clone(), Value::int(1)])?;
                    } else if call_truthy(interp, source_match.clone(), &[Value::string("=")])? {
                        let gu = interp.get_attr(source, "getuntil")?;
                        let ref_name_val = call(
                            interp,
                            gu,
                            &[Value::string(")"), Value::string("group name")],
                        )?;
                        let ref_name = ref_name_val.as_str().unwrap_or("").to_string();
                        let cgn = interp.get_attr(source, "checkgroupname")?;
                        call(interp, cgn, &[ref_name_val.clone(), Value::int(1)])?;
                        let gd = interp.get_attr(state, "groupdict")?;
                        let get_fn = interp.get_attr(&gd, "get")?;
                        let gid = call(interp, get_fn, std::slice::from_ref(&ref_name_val))?;
                        if gid.is_none() {
                            let r = render_value_repr(interp, &ref_name_val)?;
                            return Err(source_error(
                                interp,
                                source,
                                &format!("unknown group name {r}"),
                                py_str_len(&ref_name) as i64 + 1,
                            ));
                        }
                        let cg = interp.get_attr(state, "checkgroup")?;
                        let ok = call(interp, cg, std::slice::from_ref(&gid))?;
                        if !interp.truthy_value(&ok)? {
                            return Err(source_error(
                                interp,
                                source,
                                "cannot refer to an open group",
                                py_str_len(&ref_name) as i64 + 1,
                            ));
                        }
                        let clb = interp.get_attr(state, "checklookbehindgroup")?;
                        call(interp, clb, &[gid.clone(), source.clone()])?;
                        call(
                            interp,
                            sp_append.clone(),
                            &[Value::tuple(vec![cst.ops[op::GROUPREF].clone(), gid])],
                        )?;
                        continue;
                    } else {
                        let ch2 = call(interp, source_get.clone(), &[])?;
                        if ch2.is_none() {
                            return Err(source_error(
                                interp,
                                source,
                                "unexpected end of pattern",
                                0,
                            ));
                        }
                        let s2 = ch2.as_str().unwrap_or("");
                        return Err(source_error(
                            interp,
                            source,
                            &format!("unknown extension ?P{s2}"),
                            py_str_len(s2) as i64 + 2,
                        ));
                    }
                } else if ch == ":" {
                    capture = false;
                } else if ch == "#" {
                    loop {
                        if interp.get_attr(source, "next")?.is_none() {
                            let told =
                                value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                            return Err(source_error(
                                interp,
                                source,
                                "missing ), unterminated comment",
                                told - start,
                            ));
                        }
                        let c = call(interp, source_get.clone(), &[])?;
                        if c.as_str() == Some(")") {
                            break;
                        }
                    }
                    continue;
                } else if ch == "=" || ch == "!" || ch == "<" {
                    let mut dir: i64 = 1;
                    let mut assert_ch = ch.clone();
                    let mut saved_lbg = Value::none();
                    if ch == "<" {
                        let ch2 = call(interp, source_get.clone(), &[])?;
                        if ch2.is_none() {
                            return Err(source_error(
                                interp,
                                source,
                                "unexpected end of pattern",
                                0,
                            ));
                        }
                        let s2 = ch2.as_str().unwrap_or("").to_string();
                        if s2 != "=" && s2 != "!" {
                            return Err(source_error(
                                interp,
                                source,
                                &format!("unknown extension ?<{s2}"),
                                py_str_len(&s2) as i64 + 2,
                            ));
                        }
                        assert_ch = s2;
                        dir = -1;
                        saved_lbg = interp.get_attr(state, "lookbehindgroups")?;
                        if saved_lbg.is_none() {
                            let cur_groups = interp.get_attr(state, "groups")?;
                            interp.assign_attr(state.clone(), "lookbehindgroups", cur_groups)?;
                        }
                    }
                    let p = parse_sub_impl(interp, source, state, *verbose, nested + 1)?;
                    if dir < 0 && saved_lbg.is_none() {
                        interp.assign_attr(state.clone(), "lookbehindgroups", Value::none())?;
                    }
                    if !call_truthy(interp, source_match.clone(), &[Value::string(")")])? {
                        let told =
                            value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                        return Err(source_error(
                            interp,
                            source,
                            "missing ), unterminated subpattern",
                            told - start,
                        ));
                    }
                    let op_code = if assert_ch == "=" {
                        cst.ops[op::ASSERT].clone()
                    } else {
                        cst.ops[op::ASSERT_NOT].clone()
                    };
                    call(
                        interp,
                        sp_append.clone(),
                        &[Value::tuple(vec![
                            op_code,
                            Value::tuple(vec![Value::int(dir), p]),
                        ])],
                    )?;
                    continue;
                } else if ch == "(" {
                    let gu = interp.get_attr(source, "getuntil")?;
                    let condname_val = call(
                        interp,
                        gu,
                        &[Value::string(")"), Value::string("group name")],
                    )?;
                    let condname = condname_val.as_str().unwrap_or("").to_string();
                    let condgroup: Value = if !is_ascii_decimal(&condname) {
                        let cgn = interp.get_attr(source, "checkgroupname")?;
                        call(interp, cgn, &[condname_val.clone(), Value::int(1)])?;
                        let gd = interp.get_attr(state, "groupdict")?;
                        let get_fn = interp.get_attr(&gd, "get")?;
                        let g = call(interp, get_fn, std::slice::from_ref(&condname_val))?;
                        if g.is_none() {
                            let r = render_value_repr(interp, &condname_val)?;
                            return Err(source_error(
                                interp,
                                source,
                                &format!("unknown group name {r}"),
                                py_str_len(&condname) as i64 + 1,
                            ));
                        }
                        g
                    } else {
                        let cg_i: i64 = condname.parse().unwrap_or(i64::MAX);
                        if cg_i == 0 {
                            return Err(source_error(
                                interp,
                                source,
                                "bad group number",
                                py_str_len(&condname) as i64 + 1,
                            ));
                        }
                        if cg_i >= MAXGROUPS_INT {
                            return Err(source_error(
                                interp,
                                source,
                                &format!("invalid group reference {cg_i}"),
                                py_str_len(&condname) as i64 + 1,
                            ));
                        }
                        let grp_pos = interp.get_attr(state, "grouprefpos")?;
                        let cg_val = Value::int(cg_i);
                        let in_pos =
                            interp.eval_binary(cg_val.clone(), BinaryOp::In, grp_pos.clone())?;
                        if !interp.truthy_value(&in_pos)? {
                            let told =
                                value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                            interp.dict_set_value(
                                &grp_pos,
                                cg_val.clone(),
                                Value::int(told - py_str_len(&condname) as i64 - 1),
                            )?;
                        }
                        cg_val
                    };
                    let clb = interp.get_attr(state, "checklookbehindgroup")?;
                    call(interp, clb, &[condgroup.clone(), source.clone()])?;
                    let item_yes =
                        parse_inner_impl(interp, source, state, *verbose, nested + 1, false)?;
                    let item_no =
                        if call_truthy(interp, source_match.clone(), &[Value::string("|")])? {
                            let no = parse_inner_impl(
                                interp,
                                source,
                                state,
                                *verbose,
                                nested + 1,
                                false,
                            )?;
                            if interp.get_attr(source, "next")?.as_str() == Some("|") {
                                return Err(source_error(
                                    interp,
                                    source,
                                    "conditional backref with more than two branches",
                                    0,
                                ));
                            }
                            no
                        } else {
                            Value::none()
                        };
                    if !call_truthy(interp, source_match.clone(), &[Value::string(")")])? {
                        let told =
                            value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                        return Err(source_error(
                            interp,
                            source,
                            "missing ), unterminated subpattern",
                            told - start,
                        ));
                    }
                    call(
                        interp,
                        sp_append.clone(),
                        &[Value::tuple(vec![
                            cst.ops[op::GROUPREF_EXISTS].clone(),
                            Value::tuple(vec![condgroup, item_yes, item_no]),
                        ])],
                    )?;
                    continue;
                } else if ch == ">" {
                    capture = false;
                    atomic = true;
                } else if ch == "-"
                    || binary_truthy(
                        interp,
                        char_val.clone(),
                        BinaryOp::In,
                        pst.flags_map.clone(),
                    )?
                {
                    let flags = parse_flags_impl(interp, source, state, &ch)?;
                    if flags.is_none() {
                        if !first || interp.truthy_value(&subpattern)? {
                            let told =
                                value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                            return Err(source_error(
                                interp,
                                source,
                                "global flags not at the start of the expression",
                                told - start,
                            ));
                        }
                        let st_f = value_to_i64(&interp.get_attr(state, "flags")?).unwrap_or(0);
                        *verbose = (st_f & SRE_FLAG_VERBOSE) != 0;
                        continue;
                    }
                    add_flags =
                        value_to_i64(&interp.eval_index(&flags, Value::int(0))?).unwrap_or(0);
                    del_flags =
                        value_to_i64(&interp.eval_index(&flags, Value::int(1))?).unwrap_or(0);
                    capture = false;
                } else {
                    return Err(source_error(
                        interp,
                        source,
                        &format!("unknown extension ?{ch}"),
                        py_str_len(&ch) as i64 + 1,
                    ));
                }
            }

            let group = if capture {
                let og = interp.get_attr(state, "opengroup")?;
                match call(interp, og, &[name_val.clone()]) {
                    Ok(g) => g,
                    Err(err) => {
                        let msg = match err.kind() {
                            pyrust_core::PyErrorKind::Raised(exc) => interp
                                .get_attr(exc, "msg")
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .unwrap_or_else(|| err.to_string()),
                            _ => err.to_string(),
                        };
                        let name_len = name_val.as_str().map(py_str_len).unwrap_or(0) as i64;
                        return Err(source_error(interp, source, &msg, name_len + 1));
                    }
                }
            } else {
                Value::none()
            };

            let sub_verbose = (*verbose || (add_flags & SRE_FLAG_VERBOSE) != 0)
                && (del_flags & SRE_FLAG_VERBOSE) == 0;
            let p = parse_sub_impl(interp, source, state, sub_verbose, nested + 1)?;
            if !call_truthy(interp, source_match.clone(), &[Value::string(")")])? {
                let told = value_to_i64(&call(interp, source_tell.clone(), &[])?).unwrap_or(0);
                return Err(source_error(
                    interp,
                    source,
                    "missing ), unterminated subpattern",
                    told - start,
                ));
            }
            if !group.is_none() {
                let cg = interp.get_attr(state, "closegroup")?;
                call(interp, cg, &[group.clone(), p.clone()])?;
            }
            if atomic {
                call(
                    interp,
                    sp_append.clone(),
                    &[Value::tuple(vec![cst.ops[op::ATOMIC_GROUP].clone(), p])],
                )?;
            } else {
                call(
                    interp,
                    sp_append.clone(),
                    &[Value::tuple(vec![
                        cst.ops[op::SUBPATTERN].clone(),
                        Value::tuple(vec![group, Value::int(add_flags), Value::int(del_flags), p]),
                    ])],
                )?;
            }
        } else if this_str == "^" {
            call(
                interp,
                sp_append.clone(),
                &[Value::tuple(vec![
                    cst.ops[op::AT].clone(),
                    cst.ats[at::BEGINNING].clone(),
                ])],
            )?;
        } else if this_str == "$" {
            call(
                interp,
                sp_append.clone(),
                &[Value::tuple(vec![
                    cst.ops[op::AT].clone(),
                    cst.ats[at::END].clone(),
                ])],
            )?;
        } else {
            return Err(PyError::named(
                "AssertionError",
                format!("unsupported special character '{this_str}'"),
            ));
        }
    }

    // Unpack non-capturing groups with no flag changes.
    let sp_len = value_to_i64(&call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(&subpattern),
    )?)
    .unwrap_or(0);
    for i in (0..sp_len).rev() {
        let entry = interp.eval_index(&subpattern, Value::int(i))?;
        let op_val = interp.eval_index(&entry, Value::int(0))?;
        if values_are_identical(&op_val, &cst.ops[op::SUBPATTERN]) {
            let av = interp.eval_index(&entry, Value::int(1))?;
            let grp = interp.eval_index(&av, Value::int(0))?;
            let af = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0);
            let df = value_to_i64(&interp.eval_index(&av, Value::int(2))?).unwrap_or(0);
            if grp.is_none() && af == 0 && df == 0 {
                let inner_p = interp.eval_index(&av, Value::int(3))?;
                let inner_data = interp.get_attr(&inner_p, "data")?;
                py_setitem(
                    interp,
                    &subpattern,
                    make_slice_value(Some(Value::int(i)), Some(Value::int(i + 1)), None),
                    inner_data,
                )?;
            }
        }
    }

    Ok(subpattern)
}

fn parse_inner_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PARSE_INNER, args)?;
    let source = b.take_or_none(0);
    let state = b.take_or_none(1);
    let verbose = interp.truthy_value(&b.take_or_none(2))?;
    let nested = value_to_i64(&b.take_or_none(3)).unwrap_or(0);
    let first = interp.truthy_value(&b.take_or(4, || Value::bool_(false)))?;
    parse_inner_impl(interp, &source, &state, verbose, nested, first)
}

pub(crate) fn fix_flags_val(
    interp: &mut Interpreter,
    src: &Value,
    flags_val: Value,
) -> Result<Value> {
    let flags = value_to_i64(&flags_val).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "unsupported operand type(s) for &: '{}'",
                pyrust_core::builtin_type_name(&flags_val)
            ),
        )
    })?;
    if is_str_value(src) {
        if (flags & SRE_FLAG_LOCALE) != 0 {
            return Err(PyError::named(
                "ValueError",
                "cannot use LOCALE flag with a str pattern".to_string(),
            ));
        }
        if (flags & SRE_FLAG_ASCII) == 0 {
            return interp.eval_binary(flags_val, BinaryOp::BitOr, Value::int(SRE_FLAG_UNICODE));
        } else if (flags & SRE_FLAG_UNICODE) != 0 {
            return Err(PyError::named(
                "ValueError",
                "ASCII and UNICODE flags are incompatible".to_string(),
            ));
        }
    } else {
        if (flags & SRE_FLAG_UNICODE) != 0 {
            return Err(PyError::named(
                "ValueError",
                "cannot use UNICODE flag with a bytes pattern".to_string(),
            ));
        }
        if (flags & SRE_FLAG_LOCALE) != 0 && (flags & SRE_FLAG_ASCII) != 0 {
            return Err(PyError::named(
                "ValueError",
                "ASCII and LOCALE flags are incompatible".to_string(),
            ));
        }
    }
    Ok(flags_val)
}

fn fix_flags_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIX_FLAGS, args)?;
    let src = b.take_or_none(0);
    let flags_val = b.take_or_none(1);
    fix_flags_val(interp, &src, flags_val)
}

pub(crate) fn parse_impl(
    interp: &mut Interpreter,
    pattern: Value,
    flags_val: Value,
    state: Value,
) -> Result<Value> {
    let flags = value_to_i64(&flags_val).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                pyrust_core::builtin_type_name(&flags_val)
            ),
        )
    })?;
    let pst = ensure_parser_state(interp)?;
    let source = call(
        interp,
        pst.tokenizer_class.clone(),
        std::slice::from_ref(&pattern),
    )?;
    let state = if state.is_none() {
        call(interp, pst.state_class.clone(), &[])?
    } else {
        state
    };
    interp.assign_attr(state.clone(), "flags", flags_val)?;
    interp.assign_attr(state.clone(), "str", pattern.clone())?;

    let p = parse_sub_impl(interp, &source, &state, (flags & SRE_FLAG_VERBOSE) != 0, 0)?;
    let p_state = interp.get_attr(&p, "state")?;
    let cur_flags_val = interp.get_attr(&p_state, "flags")?;
    let fixed_flags_val = fix_flags_val(interp, &pattern, cur_flags_val)?;
    interp.assign_attr(p_state.clone(), "flags", fixed_flags_val)?;

    let rem = interp.get_attr(&source, "next")?;
    if !rem.is_none() {
        return Err(source_error(interp, &source, "unbalanced parenthesis", 0));
    }

    let grp_pos = interp.get_attr(&p_state, "grouprefpos")?;
    let p_groups = value_to_i64(&interp.get_attr(&p_state, "groups")?).unwrap_or(0);
    for g_val in interp.collect_iterable(&grp_pos)? {
        let g = value_to_i64(&g_val).unwrap_or(0);
        if g >= p_groups {
            let pos = interp.eval_index(&grp_pos, g_val)?;
            return Err(raise_re_error(
                interp,
                &format!("invalid group reference {g}"),
                Some(pattern),
                Some(pos),
            ));
        }
    }

    if (flags & SRE_FLAG_DEBUG) != 0 {
        let dump_fn = interp.get_attr(&p, "dump")?;
        call(interp, dump_fn, &[])?;
    }

    Ok(p)
}

fn parse_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PARSE, args)?;
    let pattern = b.take_or_none(0);
    let flags_val = b.take_or(1, || Value::int(0));
    let state = b.take_or(2, Value::none);
    parse_impl(interp, pattern, flags_val, state)
}

fn parse_template_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PARSE_TEMPLATE, args)?;
    let source = b.take_or_none(0);
    let pattern = b.take_or_none(1);

    let pst = ensure_parser_state(interp)?;
    let s = call(interp, pst.tokenizer_class.clone(), &[source])?;
    let istext = attr_truthy(interp, &s, "istext")?;
    let s_get = interp.get_attr(&s, "get")?;
    let s_match = interp.get_attr(&s, "match")?;
    let pat_groups = value_to_i64(&interp.get_attr(&pattern, "groups")?).unwrap_or(0);
    let groupindex = interp.get_attr(&pattern, "groupindex")?;

    let mut result: Vec<Value> = Vec::new();
    let mut literal = String::new();

    let flush_literal = |result: &mut Vec<Value>, literal: &mut String| {
        if istext {
            result.push(Value::string(std::mem::take(literal)));
        } else {
            let bytes: Vec<u8> = pyrust_core::cesu8_codepoints(literal)
                .map(|cp| cp as u8)
                .collect();
            literal.clear();
            result.push(Value::bytes(bytes));
        }
    };

    loop {
        let this_val = call(interp, s_get.clone(), &[])?;
        if this_val.is_none() {
            break;
        }
        let mut this_str = this_val.as_str().unwrap_or("").to_string();
        if this_str.starts_with('\\') {
            let c = py_nth_codepoint(&this_str, 1).unwrap_or(0);
            if c == 'g' as u32 {
                if !call_truthy(interp, s_match.clone(), &[Value::string("<")])? {
                    return Err(source_error(interp, &s, "missing <", 0));
                }
                let gu = interp.get_attr(&s, "getuntil")?;
                let name_val = call(
                    interp,
                    gu,
                    &[Value::string(">"), Value::string("group name")],
                )?;
                let name = name_val.as_str().unwrap_or("").to_string();
                let index: i64 = if !is_ascii_decimal(&name) {
                    let cgn = interp.get_attr(&s, "checkgroupname")?;
                    call(interp, cgn, &[name_val.clone(), Value::int(1)])?;
                    match interp.eval_index(&groupindex, name_val.clone()) {
                        Ok(idx_v) => value_to_i64(&idx_v).unwrap_or(0),
                        Err(_) => {
                            let r = render_value_repr(interp, &name_val)?;
                            return Err(PyError::named(
                                "IndexError",
                                format!("unknown group name {r}"),
                            ));
                        }
                    }
                } else {
                    let idx: i64 = name.parse().unwrap_or(i64::MAX);
                    if idx >= MAXGROUPS_INT {
                        return Err(source_error(
                            interp,
                            &s,
                            &format!("invalid group reference {idx}"),
                            py_str_len(&name) as i64 + 1,
                        ));
                    }
                    idx
                };
                if index > pat_groups {
                    return Err(source_error(
                        interp,
                        &s,
                        &format!("invalid group reference {index}"),
                        py_str_len(&name) as i64 + 1,
                    ));
                }
                flush_literal(&mut result, &mut literal);
                result.push(Value::int(index));
            } else if c == '0' as u32 {
                if let Some(ns) = interp.get_attr(&s, "next")?.as_str()
                    && ns.len() == 1
                    && (b'0'..=b'7').contains(&ns.as_bytes()[0])
                {
                    let g = call(interp, s_get.clone(), &[])?;
                    this_str.push_str(g.as_str().unwrap_or(""));
                    if let Some(ns2) = interp.get_attr(&s, "next")?.as_str()
                        && ns2.len() == 1
                        && (b'0'..=b'7').contains(&ns2.as_bytes()[0])
                    {
                        let g2 = call(interp, s_get.clone(), &[])?;
                        this_str.push_str(g2.as_str().unwrap_or(""));
                    }
                }
                let val = (u32::from_str_radix(&this_str[1..], 8).unwrap_or(0)) & 0xff;
                literal.push_str(&pyrust_core::cesu8_encode_codepoint(val));
            } else if (b'0' as u32..=b'9' as u32).contains(&c) {
                let mut isoctal = false;
                if let Some(ns) = interp.get_attr(&s, "next")?.as_str()
                    && ns.len() == 1
                    && ns.as_bytes()[0].is_ascii_digit()
                {
                    let g = call(interp, s_get.clone(), &[])?;
                    this_str.push_str(g.as_str().unwrap_or(""));
                    let b1 = this_str.as_bytes()[1];
                    let b2 = this_str.as_bytes()[2];
                    if (b'0'..=b'7').contains(&b1)
                        && (b'0'..=b'7').contains(&b2)
                        && let Some(ns2) = interp.get_attr(&s, "next")?.as_str()
                        && ns2.len() == 1
                        && (b'0'..=b'7').contains(&ns2.as_bytes()[0])
                    {
                        let g2 = call(interp, s_get.clone(), &[])?;
                        this_str.push_str(g2.as_str().unwrap_or(""));
                        isoctal = true;
                        let val = u32::from_str_radix(&this_str[1..], 8).unwrap_or(0);
                        if val > 0o377 {
                            return Err(source_error(
                                interp,
                                &s,
                                &format!("octal escape value {this_str} outside of range 0-0o377"),
                                py_str_len(&this_str) as i64,
                            ));
                        }
                        literal.push_str(&pyrust_core::cesu8_encode_codepoint(val));
                    }
                }
                if !isoctal {
                    let index: i64 = this_str[1..].parse().unwrap_or(0);
                    if index > pat_groups {
                        return Err(source_error(
                            interp,
                            &s,
                            &format!("invalid group reference {index}"),
                            py_str_len(&this_str) as i64 - 1,
                        ));
                    }
                    flush_literal(&mut result, &mut literal);
                    result.push(Value::int(index));
                }
            } else {
                let get_esc = interp.get_attr(&pst.escapes, "get")?;
                let found = call(interp, get_esc, &[Value::string(&this_str)])?;
                if !found.is_none() {
                    let code =
                        value_to_i64(&interp.eval_index(&found, Value::int(1))?).unwrap_or(0);
                    literal.push_str(&pyrust_core::cesu8_encode_codepoint(code as u32));
                } else {
                    if c < 128 && (c as u8).is_ascii_alphabetic() {
                        return Err(source_error(
                            interp,
                            &s,
                            &format!("bad escape {this_str}"),
                            py_str_len(&this_str) as i64,
                        ));
                    }
                    literal.push_str(&this_str);
                }
            }
        } else {
            literal.push_str(&this_str);
        }
    }

    flush_literal(&mut result, &mut literal);
    Ok(Value::list(result))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("Internal support module for sre"),
        "SPECIAL_CHARS" => Value::string(SPECIAL_CHARS),
        "REPEAT_CHARS" => Value::string(REPEAT_CHARS),
        "TYPE_FLAGS" => Value::int(TYPE_FLAGS),
        "GLOBAL_FLAGS" => Value::int(GLOBAL_FLAGS),
    }

    class State {
        fn __init__(args) -> Result<Value> {
            state_init(_interp, args)
        }

        #[getter]
        fn groups(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            state_groups(_interp, self_val.0)
        }

        fn opengroup(args) -> Result<Value> {
            state_opengroup(_interp, args)
        }

        fn closegroup(args) -> Result<Value> {
            state_closegroup(_interp, args)
        }

        fn checkgroup(args) -> Result<Value> {
            state_checkgroup(_interp, args)
        }

        fn checklookbehindgroup(args) -> Result<Value> {
            state_checklookbehindgroup(_interp, args)
        }
    }

    class SubPattern {
        fn __init__(args) -> Result<Value> {
            subpat_init(_interp, args)
        }

        fn dump(args) -> Result<Value> {
            subpat_dump(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            subpat_repr(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            subpat_len(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            subpat_delitem(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            subpat_getitem(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            subpat_setitem(_interp, args)
        }

        fn insert(args) -> Result<Value> {
            subpat_insert(_interp, args)
        }

        fn append(args) -> Result<Value> {
            subpat_append(_interp, args)
        }

        fn getwidth(args) -> Result<Value> {
            subpat_getwidth(_interp, args)
        }
    }

    class Tokenizer {
        fn __init__(args) -> Result<Value> {
            tok_init(_interp, args)
        }

        #[py_name = "match"]
        fn match_(args) -> Result<Value> {
            tok_match(_interp, args)
        }

        fn get(args) -> Result<Value> {
            tok_get(_interp, args)
        }

        fn getwhile(args) -> Result<Value> {
            tok_getwhile(_interp, args)
        }

        fn getuntil(args) -> Result<Value> {
            tok_getuntil(_interp, args)
        }

        #[getter]
        fn pos(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            tok_tell_val(_interp, self_val.0)
        }

        fn tell(args) -> Result<Value> {
            tok_tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            tok_seek(_interp, args)
        }

        fn error(args) -> Result<Value> {
            tok_error(_interp, args)
        }

        fn checkgroupname(args) -> Result<Value> {
            tok_checkgroupname(_interp, args)
        }
    }

    fn _class_escape(args) -> Result<Value> {
        class_escape_fn(_interp, args)
    }

    fn _escape(args) -> Result<Value> {
        escape_fn(_interp, args)
    }

    fn _uniq(args) -> Result<Value> {
        uniq_fn(_interp, args)
    }

    fn _parse_sub(args) -> Result<Value> {
        parse_sub_fn(_interp, args)
    }

    fn _parse(args) -> Result<Value> {
        parse_inner_fn(_interp, args)
    }

    fn _parse_flags(args) -> Result<Value> {
        parse_flags_fn(_interp, args)
    }

    fn fix_flags(args) -> Result<Value> {
        fix_flags_fn(_interp, args)
    }

    fn parse(args) -> Result<Value> {
        parse_fn(_interp, args)
    }

    fn parse_template(args) -> Result<Value> {
        parse_template_fn(_interp, args)
    }
}
