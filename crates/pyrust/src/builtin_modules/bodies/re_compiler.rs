// `re._compiler` — 100% native Rust port of CPython 3.12.3's `Lib/re/_compiler.py`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::ast::{BinaryOp, UnaryOp};
use crate::builtin_modules::bz2::support::{call, call_kw};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::re_constants::{
    self, ConstantsState, MAXREPEAT_INT, SRE_FLAG_DEBUG, SRE_FLAG_DOTALL, SRE_FLAG_IGNORECASE,
    SRE_FLAG_LOCALE, SRE_FLAG_MULTILINE, SRE_FLAG_TEMPLATE, SRE_FLAG_UNICODE, SRE_INFO_CHARSET,
    SRE_INFO_LITERAL, SRE_INFO_PREFIX, at, ch, op,
};
use crate::builtin_modules::re_mod::compiler as engine_compiler;
use crate::builtin_modules::re_mod::objects::{self as engine_objects, PatternData, PatternKind};
use crate::builtin_modules::re_mod::parser::{
    At as EngineAt, Cat as EngineCat, Node as EngineNode, RepeatKind as EngineRepeatKind,
    Seq as EngineSeq, SetItem as EngineSetItem, Width as EngineWidth,
};
use crate::builtin_modules::re_mod::unicode;
use crate::builtin_modules::re_parser::{self, TYPE_FLAGS};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, render_value_repr, values_are_identical,
};
use crate::value::{PyDict, PyModule, Value, ValueKind};

const CODESIZE: usize = 4;
const CODEBITS: usize = CODESIZE * 8;
const MAXCODE_U64: u64 = (1u64 << CODEBITS) - 1;
const MAXCODE_I64: i64 = MAXCODE_U64 as i64;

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

fn raise_re_error(interp: &mut Interpreter, msg: &str) -> PyError {
    let built = (|| -> Result<PyError> {
        let cst = re_constants::ensure_state(interp)?;
        let exc = call(interp, cst.error.clone(), &[Value::string(msg)])?;
        Ok(PyError::raised(exc))
    })();
    built.unwrap_or_else(|e| e)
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

fn py_append(interp: &mut Interpreter, list: &Value, item: Value) -> Result<()> {
    let f = interp.get_attr(list, "append")?;
    call(interp, f, &[item])?;
    Ok(())
}

fn py_extend(interp: &mut Interpreter, list: &Value, items: Value) -> Result<()> {
    let f = interp.get_attr(list, "extend")?;
    call(interp, f, &[items])?;
    Ok(())
}

fn py_setitem(interp: &mut Interpreter, list: &Value, idx: usize, val: Value) -> Result<()> {
    let f = interp.get_attr(list, "__setitem__")?;
    call(interp, f, &[Value::int(idx as i64), val])?;
    Ok(())
}

fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<usize> {
    let v = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(obj),
    )?;
    Ok(value_to_i64(&v).unwrap_or(0).max(0) as usize)
}

fn deep<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, f)
}

fn make_set(interp: &mut Interpreter, vals: Vec<Value>) -> Result<Value> {
    call(interp, Value::builtin_function("set"), &[Value::list(vals)])
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    re_constants::copy_star_exports(interp, module)?;
    let cst = re_constants::ensure_state(interp)?;
    let casefix_mod = interp.load_module("re._casefix")?;
    let extra_cases = interp.get_attr(&casefix_mod, "_EXTRA_CASES")?;
    let parser_mod = interp.load_module("re._parser")?;
    let sre_mod = interp.load_module("_sre")?;

    let literal_codes = make_set(
        interp,
        vec![
            cst.ops[op::LITERAL].clone(),
            cst.ops[op::NOT_LITERAL].clone(),
        ],
    )?;
    let success_codes = make_set(
        interp,
        vec![cst.ops[op::SUCCESS].clone(), cst.ops[op::FAILURE].clone()],
    )?;
    let assert_codes = make_set(
        interp,
        vec![cst.ops[op::ASSERT].clone(), cst.ops[op::ASSERT_NOT].clone()],
    )?;
    let unit_codes = make_set(
        interp,
        vec![
            cst.ops[op::LITERAL].clone(),
            cst.ops[op::NOT_LITERAL].clone(),
            cst.ops[op::ANY].clone(),
            cst.ops[op::IN].clone(),
        ],
    )?;
    let repeating_codes = Value::dict(PyDict::default());
    interp.dict_set_value(
        &repeating_codes,
        cst.ops[op::MIN_REPEAT].clone(),
        Value::tuple(vec![
            cst.ops[op::REPEAT].clone(),
            cst.ops[op::MIN_UNTIL].clone(),
            cst.ops[op::MIN_REPEAT_ONE].clone(),
        ]),
    )?;
    interp.dict_set_value(
        &repeating_codes,
        cst.ops[op::MAX_REPEAT].clone(),
        Value::tuple(vec![
            cst.ops[op::REPEAT].clone(),
            cst.ops[op::MAX_UNTIL].clone(),
            cst.ops[op::REPEAT_ONE].clone(),
        ]),
    )?;
    interp.dict_set_value(
        &repeating_codes,
        cst.ops[op::POSSESSIVE_REPEAT].clone(),
        Value::tuple(vec![
            cst.ops[op::POSSESSIVE_REPEAT].clone(),
            cst.ops[op::SUCCESS].clone(),
            cst.ops[op::POSSESSIVE_REPEAT_ONE].clone(),
        ]),
    )?;

    let mut bits_trans = vec![b'1'; 256];
    bits_trans[0] = b'0';

    {
        let mut m = module.borrow_mut();
        m.insert_attr("_sre".to_string(), sre_mod);
        m.insert_attr("_parser".to_string(), parser_mod);
        m.insert_attr("_EXTRA_CASES".to_string(), extra_cases);
        m.insert_attr("_LITERAL_CODES".to_string(), literal_codes);
        m.insert_attr("_SUCCESS_CODES".to_string(), success_codes);
        m.insert_attr("_ASSERT_CODES".to_string(), assert_codes);
        m.insert_attr("_UNIT_CODES".to_string(), unit_codes);
        m.insert_attr("_REPEATING_CODES".to_string(), repeating_codes);
        m.insert_attr("_CODEBITS".to_string(), Value::int(CODEBITS as i64));
        m.insert_attr("MAXCODE".to_string(), Value::int(MAXCODE_I64));
        m.insert_attr("_BITS_TRANS".to_string(), Value::bytes(bits_trans));
    }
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

const SIG_COMBINE_FLAGS: Sig = sig(
    "_combine_flags",
    &["flags", "add_flags", "del_flags", "TYPE_FLAGS"],
    1,
);
const SIG_COMPILE_INNER: Sig = sig("_compile", &["code", "pattern", "flags"], 0);
const SIG_COMPILE_CHARSET: Sig = sig("_compile_charset", &["charset", "flags", "code"], 0);
const SIG_OPTIMIZE_CHARSET: Sig = sig(
    "_optimize_charset",
    &["charset", "iscased", "fixup", "fixes"],
    3,
);
const SIG_MK_BITMAP: Sig = sig("_mk_bitmap", &["bits", "_CODEBITS", "_int"], 2);
const SIG_BYTES_TO_CODES: Sig = sig("_bytes_to_codes", &["b"], 0);
const SIG_SIMPLE: Sig = sig("_simple", &["p"], 0);
const SIG_OVERLAP: Sig = sig("_generate_overlap_table", &["prefix"], 0);
const SIG_GET_ISCASED: Sig = sig("_get_iscased", &["flags"], 0);
const SIG_LITERAL_PREFIX: Sig = sig("_get_literal_prefix", &["pattern", "flags"], 0);
const SIG_CHARSET_PREFIX: Sig = sig("_get_charset_prefix", &["pattern", "flags"], 0);
const SIG_COMPILE_INFO: Sig = sig("_compile_info", &["code", "pattern", "flags"], 0);
const SIG_ISSTRING: Sig = sig("isstring", &["obj"], 0);
const SIG_CODE: Sig = sig("_code", &["p", "flags"], 0);
const SIG_HEX_CODE: Sig = sig("_hex_code", &["code"], 0);
const SIG_DIS: Sig = sig("dis", &["code"], 0);
const SIG_COMPILE: Sig = sig("compile", &["p", "flags"], 1);

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn combine_flags_i64(mut flags: i64, add_flags: i64, del_flags: i64, type_flags: i64) -> i64 {
    if (add_flags & type_flags) != 0 {
        flags &= !type_flags;
    }
    (flags | add_flags) & !del_flags
}

fn combine_flags_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMBINE_FLAGS, args)?;
    let mut flags = b.take_or_none(0);
    let add_flags = b.take_or_none(1);
    let del_flags = b.take_or_none(2);
    let type_flags = b.take_or(3, || Value::int(TYPE_FLAGS));
    let has_type = interp.eval_binary(add_flags.clone(), BinaryOp::BitAnd, type_flags.clone())?;
    if interp.truthy_value(&has_type)? {
        let not_type = interp.eval_unary(type_flags, UnaryOp::BitNot)?;
        flags = interp.eval_binary(flags, BinaryOp::BitAnd, not_type)?;
    }
    let or_val = interp.eval_binary(flags, BinaryOp::BitOr, add_flags)?;
    let not_del = interp.eval_unary(del_flags, UnaryOp::BitNot)?;
    interp.eval_binary(or_val, BinaryOp::BitAnd, not_del)
}

fn isstring_val(obj: &Value) -> bool {
    match obj.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => true,
        _ => builtin_data_backing(obj)
            .is_some_and(|b| matches!(b.kind(), ValueKind::Str(_) | ValueKind::Bytes(_))),
    }
}

fn isstring_fn(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ISSTRING, args)?;
    let obj = b.take_or_none(0);
    Ok(Value::bool_(isstring_val(&obj)))
}

fn mk_bitmap_bytes(bits: &[u8], codebits: usize) -> Vec<i64> {
    let mut out = Vec::with_capacity(bits.len() / codebits);
    let mut i = 0;
    while i + codebits <= bits.len() {
        let mut word: u64 = 0;
        for k in 0..codebits {
            if bits[i + k] != 0 {
                word |= 1u64 << k;
            }
        }
        out.push(word as i64);
        i += codebits;
    }
    out
}

fn extract_bytes_like(val: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(b) = val.kind() {
        return Ok(b.as_ref().clone());
    }
    if let Some(snap) = pyrust_builtins::bytearray::as_bytearray_snapshot(val) {
        return Ok(snap);
    }
    if pyrust_builtins::memoryview::is_memoryview(val) {
        return pyrust_builtins::memoryview::to_bytes_checked(val);
    }
    if let Some(backing) = builtin_data_backing(val) {
        if let ValueKind::Bytes(b) = backing.kind() {
            return Ok(b.as_ref().clone());
        }
        if let Some(snap) = pyrust_builtins::bytearray::as_bytearray_snapshot(&backing) {
            return Ok(snap);
        }
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "a bytes-like object is required, not '{}'",
            pyrust_core::builtin_type_name(val)
        ),
    ))
}

fn mk_bitmap_fn(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MK_BITMAP, args)?;
    let bits_val = b.take_or_none(0);
    let cb = value_to_i64(&b.take_or(1, || Value::int(CODEBITS as i64))).unwrap_or(CODEBITS as i64)
        as usize;
    let raw = extract_bytes_like(&bits_val)?;
    let words = mk_bitmap_bytes(&raw, cb);
    Ok(Value::list(words.into_iter().map(Value::int).collect()))
}

fn bytes_to_codes_raw(raw: &[u8]) -> Vec<i64> {
    let mut out = Vec::with_capacity(raw.len() / CODESIZE);
    for chunk in raw.as_chunks::<CODESIZE>().0 {
        let w = u32::from_ne_bytes(*chunk);
        out.push(i64::from(w));
    }
    out
}

fn bytes_to_codes_fn(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_BYTES_TO_CODES, args)?;
    let raw = extract_bytes_like(&b.take_or_none(0))?;
    Ok(Value::list(
        bytes_to_codes_raw(&raw)
            .into_iter()
            .map(Value::int)
            .collect(),
    ))
}

fn generate_overlap_table_vec(prefix: &[i64]) -> Vec<i64> {
    let mut table = vec![0i64; prefix.len()];
    for i in 1..prefix.len() {
        let mut idx = table[i - 1] as usize;
        loop {
            if prefix[i] == prefix[idx] {
                table[i] = (idx + 1) as i64;
                break;
            }
            if idx == 0 {
                table[i] = 0;
                break;
            }
            idx = table[idx - 1] as usize;
        }
    }
    table
}

fn generate_overlap_table_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_OVERLAP, args)?;
    let prefix_val = b.take_or_none(0);
    let items = interp.collect_iterable(&prefix_val)?;
    let n = items.len();
    let mut table = vec![0usize; n];
    for i in 1..n {
        let mut idx = table[i - 1];
        loop {
            let eq_val = interp.eval_binary(items[i].clone(), BinaryOp::Eq, items[idx].clone())?;
            let eq = interp.truthy_value(&eq_val)?;
            if eq {
                table[i] = idx + 1;
                break;
            }
            if idx == 0 {
                table[i] = 0;
                break;
            }
            idx = table[idx - 1];
        }
    }
    Ok(Value::list(
        table.into_iter().map(|v| Value::int(v as i64)).collect(),
    ))
}

fn simple_impl(interp: &mut Interpreter, p: &Value, cst: &ConstantsState) -> Result<bool> {
    if py_len(interp, p)? != 1 {
        return Ok(false);
    }
    let item0 = interp.eval_index(p, Value::int(0))?;
    let op_val = interp.eval_index(&item0, Value::int(0))?;
    let av = interp.eval_index(&item0, Value::int(1))?;
    if values_are_identical(&op_val, &cst.ops[op::SUBPATTERN]) {
        let grp = interp.eval_index(&av, Value::int(0))?;
        if !grp.is_none() {
            return Ok(false);
        }
        let sub = interp.eval_index(&av, Value::int(-1))?;
        return deep(|| simple_impl(interp, &sub, cst));
    }
    Ok(values_are_identical(&op_val, &cst.ops[op::LITERAL])
        || values_are_identical(&op_val, &cst.ops[op::NOT_LITERAL])
        || values_are_identical(&op_val, &cst.ops[op::ANY])
        || values_are_identical(&op_val, &cst.ops[op::IN]))
}

fn simple_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SIMPLE, args)?;
    let p = b.take_or_none(0);
    let cst = re_constants::ensure_state(interp)?;
    Ok(Value::bool_(simple_impl(interp, &p, &cst)?))
}

fn get_iscased_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_GET_ISCASED, args)?;
    let flags = value_to_i64(&b.take_or_none(0)).unwrap_or(0);
    if (flags & SRE_FLAG_IGNORECASE) == 0 {
        return Ok(Value::none());
    }
    let sre = interp.load_module("_sre")?;
    if (flags & SRE_FLAG_UNICODE) != 0 {
        interp.get_attr(&sre, "unicode_iscased")
    } else {
        interp.get_attr(&sre, "ascii_iscased")
    }
}

#[derive(Clone, Copy)]
enum CaseMode {
    None,
    Ascii,
    Unicode,
}

impl CaseMode {
    fn from_flags(flags: i64) -> Self {
        if (flags & SRE_FLAG_IGNORECASE) == 0 {
            CaseMode::None
        } else if (flags & SRE_FLAG_UNICODE) != 0 {
            CaseMode::Unicode
        } else {
            CaseMode::Ascii
        }
    }

    fn iscased(self, cp: u32) -> bool {
        match self {
            CaseMode::None => false,
            CaseMode::Ascii => unicode::ascii_iscased(cp),
            CaseMode::Unicode => unicode::unicode_iscased(cp),
        }
    }

    fn tolower(self, cp: u32) -> u32 {
        match self {
            CaseMode::None => cp,
            CaseMode::Ascii => unicode::lower_ascii(cp),
            CaseMode::Unicode => unicode::lower_unicode(cp),
        }
    }

    fn has_fixes(self) -> bool {
        matches!(self, CaseMode::Unicode)
    }
}

fn get_literal_prefix_impl(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: i64,
    cst: &ConstantsState,
) -> Result<(Vec<i64>, Option<usize>, bool)> {
    let mut prefix: Vec<i64> = Vec::new();
    let mut prefix_skip: Option<usize> = None;
    let mode = CaseMode::from_flags(flags);
    let data = interp.get_attr(pattern, "data")?;
    let items = interp.collect_iterable(&data)?;

    for item in items {
        let op_val = interp.eval_index(&item, Value::int(0))?;
        let av = interp.eval_index(&item, Value::int(1))?;
        if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
            let cp = value_to_i64(&av).unwrap_or(0);
            if !matches!(mode, CaseMode::None) && mode.iscased(cp as u32) {
                return Ok((prefix, prefix_skip, false));
            }
            prefix.push(cp);
        } else if values_are_identical(&op_val, &cst.ops[op::SUBPATTERN]) {
            let grp = interp.eval_index(&av, Value::int(0))?;
            let af = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0);
            let df = value_to_i64(&interp.eval_index(&av, Value::int(2))?).unwrap_or(0);
            let sub = interp.eval_index(&av, Value::int(3))?;
            let flags1 = combine_flags_i64(flags, af, df, TYPE_FLAGS);
            if (flags1 & SRE_FLAG_IGNORECASE) != 0 && (flags1 & SRE_FLAG_LOCALE) != 0 {
                return Ok((prefix, prefix_skip, false));
            }
            let (prefix1, prefix_skip1, got_all) =
                deep(|| get_literal_prefix_impl(interp, &sub, flags1, cst))?;
            if prefix_skip.is_none() {
                if !grp.is_none() {
                    prefix_skip = Some(prefix.len());
                } else if let Some(s1) = prefix_skip1 {
                    prefix_skip = Some(prefix.len() + s1);
                }
            }
            prefix.extend(prefix1);
            if !got_all {
                return Ok((prefix, prefix_skip, false));
            }
        } else {
            return Ok((prefix, prefix_skip, false));
        }
    }
    Ok((prefix, prefix_skip, true))
}

fn get_literal_prefix_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LITERAL_PREFIX, args)?;
    let pattern = b.take_or_none(0);
    let flags = value_to_i64(&b.take_or_none(1)).unwrap_or(0);
    let cst = re_constants::ensure_state(interp)?;
    let (prefix, skip, got_all) = get_literal_prefix_impl(interp, &pattern, flags, &cst)?;
    Ok(Value::tuple(vec![
        Value::list(prefix.into_iter().map(Value::int).collect()),
        skip.map_or_else(Value::none, |s| Value::int(s as i64)),
        Value::bool_(got_all),
    ]))
}

fn get_charset_prefix_impl(
    interp: &mut Interpreter,
    mut pattern: Value,
    mut flags: i64,
    cst: &ConstantsState,
) -> Result<Option<Value>> {
    let (op_val, av) = loop {
        let data = interp.get_attr(&pattern, "data")?;
        if py_len(interp, &data)? == 0 {
            return Ok(None);
        }
        let item0 = interp.eval_index(&data, Value::int(0))?;
        let op_v = interp.eval_index(&item0, Value::int(0))?;
        let av_v = interp.eval_index(&item0, Value::int(1))?;
        if !values_are_identical(&op_v, &cst.ops[op::SUBPATTERN]) {
            break (op_v, av_v);
        }
        let af = value_to_i64(&interp.eval_index(&av_v, Value::int(1))?).unwrap_or(0);
        let df = value_to_i64(&interp.eval_index(&av_v, Value::int(2))?).unwrap_or(0);
        pattern = interp.eval_index(&av_v, Value::int(3))?;
        flags = combine_flags_i64(flags, af, df, TYPE_FLAGS);
        if (flags & SRE_FLAG_IGNORECASE) != 0 && (flags & SRE_FLAG_LOCALE) != 0 {
            return Ok(None);
        }
    };

    let mode = CaseMode::from_flags(flags);
    if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
        let cp = value_to_i64(&av).unwrap_or(0) as u32;
        if !matches!(mode, CaseMode::None) && mode.iscased(cp) {
            return Ok(None);
        }
        return Ok(Some(Value::list(vec![Value::tuple(vec![op_val, av])])));
    } else if values_are_identical(&op_val, &cst.ops[op::BRANCH]) {
        let mut charset: Vec<Value> = Vec::new();
        let branches = interp.eval_index(&av, Value::int(1))?;
        for p in interp.collect_iterable(&branches)? {
            if py_len(interp, &p)? == 0 {
                return Ok(None);
            }
            let p0 = interp.eval_index(&p, Value::int(0))?;
            let p0_op = interp.eval_index(&p0, Value::int(0))?;
            let p0_av = interp.eval_index(&p0, Value::int(1))?;
            let cp = value_to_i64(&p0_av).unwrap_or(0) as u32;
            if values_are_identical(&p0_op, &cst.ops[op::LITERAL])
                && !(!matches!(mode, CaseMode::None) && mode.iscased(cp))
            {
                charset.push(Value::tuple(vec![p0_op, p0_av]));
            } else {
                return Ok(None);
            }
        }
        return Ok(Some(Value::list(charset)));
    } else if values_are_identical(&op_val, &cst.ops[op::IN]) {
        if !matches!(mode, CaseMode::None) {
            for item in interp.collect_iterable(&av)? {
                let i_op = interp.eval_index(&item, Value::int(0))?;
                let i_av = interp.eval_index(&item, Value::int(1))?;
                if values_are_identical(&i_op, &cst.ops[op::LITERAL]) {
                    let cp = value_to_i64(&i_av).unwrap_or(0) as u32;
                    if mode.iscased(cp) {
                        return Ok(None);
                    }
                } else if values_are_identical(&i_op, &cst.ops[op::RANGE]) {
                    let lo = value_to_i64(&interp.eval_index(&i_av, Value::int(0))?).unwrap_or(0);
                    let hi = value_to_i64(&interp.eval_index(&i_av, Value::int(1))?).unwrap_or(0);
                    if hi > 0xffff {
                        return Ok(None);
                    }
                    for c in lo..=hi {
                        if mode.iscased(c as u32) {
                            return Ok(None);
                        }
                    }
                }
            }
        }
        return Ok(Some(av));
    }
    Ok(None)
}

fn get_charset_prefix_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CHARSET_PREFIX, args)?;
    let pattern = b.take_or_none(0);
    let flags = value_to_i64(&b.take_or_none(1)).unwrap_or(0);
    let cst = re_constants::ensure_state(interp)?;
    Ok(get_charset_prefix_impl(interp, pattern, flags, &cst)?.unwrap_or_else(Value::none))
}

/// Native `_optimize_charset` matching CPython 3.12.3's exact representation.
fn optimize_charset_native(
    interp: &mut Interpreter,
    charset: &Value,
    mode: CaseMode,
    cst: &ConstantsState,
) -> Result<(Value, bool)> {
    let items = interp.collect_iterable(charset)?;
    let mut out: Vec<Value> = Vec::new();
    let mut tail: Vec<Value> = Vec::new();
    let mut charmap = vec![0u8; 256];
    let mut hascased = false;

    for item in &items {
        let op_val = interp.eval_index(item, Value::int(0))?;
        let av = interp.eval_index(item, Value::int(1))?;

        if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
            let cp = value_to_i64(&av).unwrap_or(0) as u32;
            let set_in_map = |c: u32, map: &mut Vec<u8>| -> bool {
                let idx = c as usize;
                if idx < map.len() {
                    map[idx] = 1;
                    true
                } else if map.len() == 256 && idx < 65536 {
                    map.resize(65536, 0);
                    map[idx] = 1;
                    true
                } else {
                    false
                }
            };
            if !matches!(mode, CaseMode::None) {
                let lo = mode.tolower(cp);
                let mut ok = set_in_map(lo, &mut charmap);
                if ok && mode.has_fixes() {
                    for &k in unicode::extra_cases(lo) {
                        if !set_in_map(k, &mut charmap) {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    if !hascased && mode.iscased(cp) {
                        hascased = true;
                    }
                } else {
                    hascased = true;
                    tail.push(Value::tuple(vec![op_val, av]));
                }
            } else if !set_in_map(cp, &mut charmap) {
                tail.push(Value::tuple(vec![op_val, av]));
            }
        } else if values_are_identical(&op_val, &cst.ops[op::RANGE]) {
            let lo = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(0) as u32;
            let hi = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0) as u32;
            let mut overflowed = false;
            if !matches!(mode, CaseMode::None) {
                for c in lo..=hi {
                    let f = mode.tolower(c) as usize;
                    if f >= charmap.len() {
                        if charmap.len() == 256 && f < 65536 {
                            charmap.resize(65536, 0);
                        } else {
                            overflowed = true;
                            break;
                        }
                    }
                    charmap[f] = 1;
                    if mode.has_fixes() {
                        for &k in unicode::extra_cases(f as u32) {
                            let ku = k as usize;
                            if ku >= charmap.len() {
                                if charmap.len() == 256 && ku < 65536 {
                                    charmap.resize(65536, 0);
                                } else {
                                    overflowed = true;
                                    break;
                                }
                            }
                            charmap[ku] = 1;
                        }
                        if overflowed {
                            break;
                        }
                    }
                }
                if overflowed {
                    hascased = true;
                    tail.push(Value::tuple(vec![
                        cst.ops[op::RANGE_UNI_IGNORE].clone(),
                        av,
                    ]));
                } else if !hascased {
                    for c in lo..=hi {
                        if mode.iscased(c) {
                            hascased = true;
                            break;
                        }
                    }
                }
            } else {
                for c in lo..=hi {
                    let idx = c as usize;
                    if idx >= charmap.len() {
                        if charmap.len() == 256 && idx < 65536 {
                            charmap.resize(65536, 0);
                        } else {
                            overflowed = true;
                            break;
                        }
                    }
                    charmap[idx] = 1;
                }
                if overflowed {
                    tail.push(Value::tuple(vec![op_val, av]));
                }
            }
        } else if values_are_identical(&op_val, &cst.ops[op::NEGATE]) {
            out.push(Value::tuple(vec![op_val, av]));
        } else {
            tail.push(Value::tuple(vec![op_val, av]));
        }
    }

    // Compress runs
    let mut runs: Option<Vec<(usize, usize)>> = Some(Vec::new());
    let mut q = 0usize;
    while q < charmap.len() {
        let Some(rel_p) = charmap[q..].iter().position(|&b| b == 1) else {
            break;
        };
        let p = q + rel_p;
        if runs.as_ref().is_some_and(|r| r.len() >= 2) {
            runs = None;
            break;
        }
        let end = match charmap[p..].iter().position(|&b| b == 0) {
            Some(rel_q) => p + rel_q,
            None => charmap.len(),
        };
        if let Some(r) = runs.as_mut() {
            r.push((p, end));
        }
        q = end;
    }

    if let Some(runs) = runs {
        for (p, end) in runs {
            if end - p == 1 {
                out.push(Value::tuple(vec![
                    cst.ops[op::LITERAL].clone(),
                    Value::int(p as i64),
                ]));
            } else {
                out.push(Value::tuple(vec![
                    cst.ops[op::RANGE].clone(),
                    Value::tuple(vec![Value::int(p as i64), Value::int((end - 1) as i64)]),
                ]));
            }
        }
        out.extend(tail);
        if hascased || out.len() < items.len() {
            return Ok((Value::list(out), hascased));
        }
        return Ok((charset.clone(), hascased));
    }

    if charmap.len() == 256 {
        let bitmap = mk_bitmap_bytes(&charmap, CODEBITS);
        out.push(Value::tuple(vec![
            cst.ops[op::CHARSET].clone(),
            Value::list(bitmap.into_iter().map(Value::int).collect()),
        ]));
        out.extend(tail);
        return Ok((Value::list(out), hascased));
    }

    // BIGCHARSET compression
    let mut comps: HashMap<&[u8], u8> = HashMap::new();
    let mut mapping = [0u8; 256];
    let mut block: u8 = 0;
    let mut data: Vec<u8> = Vec::new();
    for i in 0..256usize {
        let chunk = &charmap[i * 256..(i + 1) * 256];
        if let Some(&b_id) = comps.get(chunk) {
            mapping[i] = b_id;
        } else {
            comps.insert(chunk, block);
            mapping[i] = block;
            block += 1;
            data.extend_from_slice(chunk);
        }
    }
    let mut big_words: Vec<i64> = Vec::new();
    big_words.push(i64::from(block));
    big_words.extend(bytes_to_codes_raw(&mapping));
    big_words.extend(mk_bitmap_bytes(&data, CODEBITS));
    out.push(Value::tuple(vec![
        cst.ops[op::BIGCHARSET].clone(),
        Value::list(big_words.into_iter().map(Value::int).collect()),
    ]));
    out.extend(tail);
    Ok((Value::list(out), hascased))
}

fn optimize_charset_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_OPTIMIZE_CHARSET, args)?;
    let charset = b.take_or_none(0);
    let iscased = b.take_or(1, Value::none);
    let fixup = b.take_or(2, Value::none);
    let fixes = b.take_or(3, Value::none);
    let cst = re_constants::ensure_state(interp)?;

    let mode = if fixup.is_none() && iscased.is_none() {
        CaseMode::None
    } else if !fixes.is_none() {
        CaseMode::Unicode
    } else {
        CaseMode::Ascii
    };
    let (out, hascased) = optimize_charset_native(interp, &charset, mode, &cst)?;
    Ok(Value::tuple(vec![out, Value::bool_(hascased)]))
}

fn map_category(av: &Value, flags: i64, cst: &ConstantsState) -> Value {
    let Some(idx) = value_to_i64(av).and_then(|i| usize::try_from(i).ok()) else {
        return av.clone();
    };
    if (flags & SRE_FLAG_LOCALE) != 0 {
        let mapped = match idx {
            ch::WORD => ch::LOC_WORD,
            ch::NOT_WORD => ch::LOC_NOT_WORD,
            other => other,
        };
        cst.chs.get(mapped).cloned().unwrap_or_else(|| av.clone())
    } else if (flags & SRE_FLAG_UNICODE) != 0 {
        let mapped = match idx {
            ch::DIGIT => ch::UNI_DIGIT,
            ch::NOT_DIGIT => ch::UNI_NOT_DIGIT,
            ch::SPACE => ch::UNI_SPACE,
            ch::NOT_SPACE => ch::UNI_NOT_SPACE,
            ch::WORD => ch::UNI_WORD,
            ch::NOT_WORD => ch::UNI_NOT_WORD,
            ch::LINEBREAK => ch::UNI_LINEBREAK,
            ch::NOT_LINEBREAK => ch::UNI_NOT_LINEBREAK,
            other => other,
        };
        cst.chs.get(mapped).cloned().unwrap_or_else(|| av.clone())
    } else {
        av.clone()
    }
}

fn map_at(av: &Value, flags: i64, cst: &ConstantsState) -> Value {
    let Some(mut idx) = value_to_i64(av).and_then(|i| usize::try_from(i).ok()) else {
        return av.clone();
    };
    if (flags & SRE_FLAG_MULTILINE) != 0 {
        idx = match idx {
            at::BEGINNING => at::BEGINNING_LINE,
            at::END => at::END_LINE,
            other => other,
        };
    }
    if (flags & SRE_FLAG_LOCALE) != 0 {
        idx = match idx {
            at::BOUNDARY => at::LOC_BOUNDARY,
            at::NON_BOUNDARY => at::LOC_NON_BOUNDARY,
            other => other,
        };
    } else if (flags & SRE_FLAG_UNICODE) != 0 {
        idx = match idx {
            at::BOUNDARY => at::UNI_BOUNDARY,
            at::NON_BOUNDARY => at::UNI_NON_BOUNDARY,
            other => other,
        };
    }
    cst.ats.get(idx).cloned().unwrap_or_else(|| av.clone())
}

fn compile_charset_impl(
    interp: &mut Interpreter,
    charset: &Value,
    flags: i64,
    code: &Value,
    cst: &ConstantsState,
) -> Result<()> {
    for item in interp.collect_iterable(charset)? {
        let op_val = interp.eval_index(&item, Value::int(0))?;
        let av = interp.eval_index(&item, Value::int(1))?;
        py_append(interp, code, op_val.clone())?;
        if values_are_identical(&op_val, &cst.ops[op::NEGATE]) {
            // no argument
        } else if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
            py_append(interp, code, av)?;
        } else if values_are_identical(&op_val, &cst.ops[op::RANGE])
            || values_are_identical(&op_val, &cst.ops[op::RANGE_UNI_IGNORE])
        {
            let a0 = interp.eval_index(&av, Value::int(0))?;
            let a1 = interp.eval_index(&av, Value::int(1))?;
            py_append(interp, code, a0)?;
            py_append(interp, code, a1)?;
        } else if values_are_identical(&op_val, &cst.ops[op::CHARSET])
            || values_are_identical(&op_val, &cst.ops[op::BIGCHARSET])
        {
            py_extend(interp, code, av)?;
        } else if values_are_identical(&op_val, &cst.ops[op::CATEGORY]) {
            py_append(interp, code, map_category(&av, flags, cst))?;
        } else {
            let r = render_value_repr(interp, &op_val)?;
            return Err(raise_re_error(
                interp,
                &format!("internal: unsupported set operator {r}"),
            ));
        }
    }
    py_append(interp, code, cst.ops[op::FAILURE].clone())?;
    Ok(())
}

fn compile_charset_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPILE_CHARSET, args)?;
    let charset = b.take_or_none(0);
    let flags = value_to_i64(&b.take_or_none(1)).unwrap_or(0);
    let code = b.take_or_none(2);
    let cst = re_constants::ensure_state(interp)?;
    compile_charset_impl(interp, &charset, flags, &code, &cst)?;
    Ok(Value::none())
}

fn compile_info_impl(
    interp: &mut Interpreter,
    code: &Value,
    pattern: &Value,
    flags: i64,
    cst: &ConstantsState,
) -> Result<()> {
    let gw_fn = interp.get_attr(pattern, "getwidth")?;
    let width_val = call(interp, gw_fn, &[])?;
    let lo = value_to_u128(&interp.eval_index(&width_val, Value::int(0))?).unwrap_or(0);
    let mut hi = value_to_u128(&interp.eval_index(&width_val, Value::int(1))?).unwrap_or(0);
    if hi > u128::from(MAXCODE_U64) {
        hi = u128::from(MAXCODE_U64);
    }
    if lo == 0 {
        py_extend(
            interp,
            code,
            Value::list(vec![
                cst.ops[op::INFO].clone(),
                Value::int(4),
                Value::int(0),
                Value::int(0),
                Value::int(hi as i64),
            ]),
        )?;
        return Ok(());
    }

    let mut prefix: Vec<i64> = Vec::new();
    let mut prefix_skip: Option<usize> = Some(0);
    let mut got_all = false;
    let mut charset: Option<Value> = None;

    if !((flags & SRE_FLAG_IGNORECASE) != 0 && (flags & SRE_FLAG_LOCALE) != 0) {
        let (p, ps, ga) = get_literal_prefix_impl(interp, pattern, flags, cst)?;
        prefix = p;
        prefix_skip = ps;
        got_all = ga;
        if prefix.is_empty() {
            charset = get_charset_prefix_impl(interp, pattern.clone(), flags, cst)?;
        }
    }

    py_append(interp, code, cst.ops[op::INFO].clone())?;
    let skip = py_len(interp, code)?;
    py_append(interp, code, Value::int(0))?;

    let mut mask = 0i64;
    if !prefix.is_empty() {
        mask = SRE_INFO_PREFIX;
        if prefix_skip.is_none() && got_all {
            mask |= SRE_INFO_LITERAL;
        }
    } else if charset.is_some() {
        mask |= SRE_INFO_CHARSET;
    }
    py_append(interp, code, Value::int(mask))?;

    if lo < u128::from(MAXCODE_U64) {
        py_append(interp, code, Value::int(lo as i64))?;
    } else {
        py_append(interp, code, Value::int(MAXCODE_I64))?;
        prefix.truncate(MAXCODE_U64 as usize);
    }
    py_append(interp, code, Value::int(hi as i64))?;

    if !prefix.is_empty() {
        py_append(interp, code, Value::int(prefix.len() as i64))?;
        let ps = prefix_skip.unwrap_or(prefix.len());
        py_append(interp, code, Value::int(ps as i64))?;
        let overlap = generate_overlap_table_vec(&prefix);
        py_extend(
            interp,
            code,
            Value::list(prefix.into_iter().map(Value::int).collect()),
        )?;
        py_extend(
            interp,
            code,
            Value::list(overlap.into_iter().map(Value::int).collect()),
        )?;
    } else if let Some(cs) = charset {
        let (opt_cs, _) = optimize_charset_native(interp, &cs, CaseMode::None, cst)?;
        compile_charset_impl(interp, &opt_cs, flags, code, cst)?;
    }

    let end_len = py_len(interp, code)?;
    py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
    Ok(())
}

fn compile_info_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPILE_INFO, args)?;
    let code = b.take_or_none(0);
    let pattern = b.take_or_none(1);
    let flags = value_to_i64(&b.take_or_none(2)).unwrap_or(0);
    let cst = re_constants::ensure_state(interp)?;
    compile_info_impl(interp, &code, &pattern, flags, &cst)?;
    Ok(Value::none())
}

fn compile_inner_impl(
    interp: &mut Interpreter,
    code: &Value,
    pattern: &Value,
    flags: i64,
    cst: &ConstantsState,
) -> Result<()> {
    deep(|| compile_inner_body(interp, code, pattern, flags, cst))
}

fn compile_inner_body(
    interp: &mut Interpreter,
    code: &Value,
    pattern: &Value,
    flags: i64,
    cst: &ConstantsState,
) -> Result<()> {
    let mode = if (flags & SRE_FLAG_IGNORECASE) != 0 && (flags & SRE_FLAG_LOCALE) == 0 {
        if (flags & SRE_FLAG_UNICODE) != 0 {
            CaseMode::Unicode
        } else {
            CaseMode::Ascii
        }
    } else {
        CaseMode::None
    };

    for item in interp.collect_iterable(pattern)? {
        let op_val = interp.eval_index(&item, Value::int(0))?;
        let av = interp.eval_index(&item, Value::int(1))?;

        if values_are_identical(&op_val, &cst.ops[op::LITERAL])
            || values_are_identical(&op_val, &cst.ops[op::NOT_LITERAL])
        {
            let is_not = values_are_identical(&op_val, &cst.ops[op::NOT_LITERAL]);
            let cp = value_to_i64(&av).unwrap_or(0) as u32;
            if (flags & SRE_FLAG_IGNORECASE) == 0 {
                py_append(interp, code, op_val)?;
                py_append(interp, code, av)?;
            } else if (flags & SRE_FLAG_LOCALE) != 0 {
                let loc_op = if is_not {
                    cst.ops[op::NOT_LITERAL_LOC_IGNORE].clone()
                } else {
                    cst.ops[op::LITERAL_LOC_IGNORE].clone()
                };
                py_append(interp, code, loc_op)?;
                py_append(interp, code, av)?;
            } else if !mode.iscased(cp) {
                py_append(interp, code, op_val)?;
                py_append(interp, code, av)?;
            } else {
                let lo = mode.tolower(cp);
                if !mode.has_fixes() {
                    let ign_op = if is_not {
                        cst.ops[op::NOT_LITERAL_IGNORE].clone()
                    } else {
                        cst.ops[op::LITERAL_IGNORE].clone()
                    };
                    py_append(interp, code, ign_op)?;
                    py_append(interp, code, Value::int(i64::from(lo)))?;
                } else {
                    let extras = unicode::extra_cases(lo);
                    if extras.is_empty() {
                        let uni_op = if is_not {
                            cst.ops[op::NOT_LITERAL_UNI_IGNORE].clone()
                        } else {
                            cst.ops[op::LITERAL_UNI_IGNORE].clone()
                        };
                        py_append(interp, code, uni_op)?;
                        py_append(interp, code, Value::int(i64::from(lo)))?;
                    } else {
                        py_append(interp, code, cst.ops[op::IN_UNI_IGNORE].clone())?;
                        let skip = py_len(interp, code)?;
                        py_append(interp, code, Value::int(0))?;
                        if is_not {
                            py_append(interp, code, cst.ops[op::NEGATE].clone())?;
                        }
                        py_append(interp, code, cst.ops[op::LITERAL].clone())?;
                        py_append(interp, code, Value::int(i64::from(lo)))?;
                        for &k in extras {
                            py_append(interp, code, cst.ops[op::LITERAL].clone())?;
                            py_append(interp, code, Value::int(i64::from(k)))?;
                        }
                        py_append(interp, code, cst.ops[op::FAILURE].clone())?;
                        let end_len = py_len(interp, code)?;
                        py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
                    }
                }
            }
        } else if values_are_identical(&op_val, &cst.ops[op::IN]) {
            let (charset, hascased) = optimize_charset_native(interp, &av, mode, cst)?;
            let in_op = if (flags & SRE_FLAG_IGNORECASE) != 0 && (flags & SRE_FLAG_LOCALE) != 0 {
                cst.ops[op::IN_LOC_IGNORE].clone()
            } else if !hascased {
                cst.ops[op::IN].clone()
            } else if !mode.has_fixes() {
                cst.ops[op::IN_IGNORE].clone()
            } else {
                cst.ops[op::IN_UNI_IGNORE].clone()
            };
            py_append(interp, code, in_op)?;
            let skip = py_len(interp, code)?;
            py_append(interp, code, Value::int(0))?;
            compile_charset_impl(interp, &charset, flags, code, cst)?;
            let end_len = py_len(interp, code)?;
            py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
        } else if values_are_identical(&op_val, &cst.ops[op::ANY]) {
            if (flags & SRE_FLAG_DOTALL) != 0 {
                py_append(interp, code, cst.ops[op::ANY_ALL].clone())?;
            } else {
                py_append(interp, code, cst.ops[op::ANY].clone())?;
            }
        } else if values_are_identical(&op_val, &cst.ops[op::MIN_REPEAT])
            || values_are_identical(&op_val, &cst.ops[op::MAX_REPEAT])
            || values_are_identical(&op_val, &cst.ops[op::POSSESSIVE_REPEAT])
        {
            if (flags & SRE_FLAG_TEMPLATE) != 0 {
                let r = render_value_repr(interp, &op_val)?;
                return Err(raise_re_error(
                    interp,
                    &format!("internal: unsupported template operator {r}"),
                ));
            }
            let (rep_general, rep_until, rep_one) =
                if values_are_identical(&op_val, &cst.ops[op::MIN_REPEAT]) {
                    (
                        cst.ops[op::REPEAT].clone(),
                        cst.ops[op::MIN_UNTIL].clone(),
                        cst.ops[op::MIN_REPEAT_ONE].clone(),
                    )
                } else if values_are_identical(&op_val, &cst.ops[op::MAX_REPEAT]) {
                    (
                        cst.ops[op::REPEAT].clone(),
                        cst.ops[op::MAX_UNTIL].clone(),
                        cst.ops[op::REPEAT_ONE].clone(),
                    )
                } else {
                    (
                        cst.ops[op::POSSESSIVE_REPEAT].clone(),
                        cst.ops[op::SUCCESS].clone(),
                        cst.ops[op::POSSESSIVE_REPEAT_ONE].clone(),
                    )
                };
            let av0 = interp.eval_index(&av, Value::int(0))?;
            let av1 = interp.eval_index(&av, Value::int(1))?;
            let av2 = interp.eval_index(&av, Value::int(2))?;
            if simple_impl(interp, &av2, cst)? {
                py_append(interp, code, rep_one)?;
                let skip = py_len(interp, code)?;
                py_append(interp, code, Value::int(0))?;
                py_append(interp, code, av0)?;
                py_append(interp, code, av1)?;
                compile_inner_impl(interp, code, &av2, flags, cst)?;
                py_append(interp, code, cst.ops[op::SUCCESS].clone())?;
                let end_len = py_len(interp, code)?;
                py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
            } else {
                py_append(interp, code, rep_general)?;
                let skip = py_len(interp, code)?;
                py_append(interp, code, Value::int(0))?;
                py_append(interp, code, av0)?;
                py_append(interp, code, av1)?;
                compile_inner_impl(interp, code, &av2, flags, cst)?;
                let end_len = py_len(interp, code)?;
                py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
                py_append(interp, code, rep_until)?;
            }
        } else if values_are_identical(&op_val, &cst.ops[op::SUBPATTERN]) {
            let grp = interp.eval_index(&av, Value::int(0))?;
            let af = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0);
            let df = value_to_i64(&interp.eval_index(&av, Value::int(2))?).unwrap_or(0);
            let sub = interp.eval_index(&av, Value::int(3))?;
            let g_num = if grp.is_none() {
                None
            } else {
                value_to_i64(&grp).filter(|&g| g != 0)
            };
            if let Some(g) = g_num {
                py_append(interp, code, cst.ops[op::MARK].clone())?;
                py_append(interp, code, Value::int((g - 1) * 2))?;
            }
            let combined = combine_flags_i64(flags, af, df, TYPE_FLAGS);
            compile_inner_impl(interp, code, &sub, combined, cst)?;
            if let Some(g) = g_num {
                py_append(interp, code, cst.ops[op::MARK].clone())?;
                py_append(interp, code, Value::int((g - 1) * 2 + 1))?;
            }
        } else if values_are_identical(&op_val, &cst.ops[op::ATOMIC_GROUP]) {
            py_append(interp, code, cst.ops[op::ATOMIC_GROUP].clone())?;
            let skip = py_len(interp, code)?;
            py_append(interp, code, Value::int(0))?;
            compile_inner_impl(interp, code, &av, flags, cst)?;
            py_append(interp, code, cst.ops[op::SUCCESS].clone())?;
            let end_len = py_len(interp, code)?;
            py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
        } else if values_are_identical(&op_val, &cst.ops[op::SUCCESS])
            || values_are_identical(&op_val, &cst.ops[op::FAILURE])
        {
            py_append(interp, code, op_val)?;
        } else if values_are_identical(&op_val, &cst.ops[op::ASSERT])
            || values_are_identical(&op_val, &cst.ops[op::ASSERT_NOT])
        {
            py_append(interp, code, op_val)?;
            let skip = py_len(interp, code)?;
            py_append(interp, code, Value::int(0))?;
            let dir = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(1);
            let sub = interp.eval_index(&av, Value::int(1))?;
            if dir >= 0 {
                py_append(interp, code, Value::int(0))?;
            } else {
                let gw = interp.get_attr(&sub, "getwidth")?;
                let w = call(interp, gw, &[])?;
                let lo = value_to_u128(&interp.eval_index(&w, Value::int(0))?).unwrap_or(0);
                let hi = value_to_u128(&interp.eval_index(&w, Value::int(1))?).unwrap_or(0);
                if lo > u128::from(MAXCODE_U64) {
                    return Err(raise_re_error(interp, "looks too much behind"));
                }
                if lo != hi {
                    return Err(raise_re_error(
                        interp,
                        "look-behind requires fixed-width pattern",
                    ));
                }
                py_append(interp, code, Value::int(lo as i64))?;
            }
            compile_inner_impl(interp, code, &sub, flags, cst)?;
            py_append(interp, code, cst.ops[op::SUCCESS].clone())?;
            let end_len = py_len(interp, code)?;
            py_setitem(interp, code, skip, Value::int((end_len - skip) as i64))?;
        } else if values_are_identical(&op_val, &cst.ops[op::AT]) {
            py_append(interp, code, op_val)?;
            py_append(interp, code, map_at(&av, flags, cst))?;
        } else if values_are_identical(&op_val, &cst.ops[op::BRANCH]) {
            py_append(interp, code, op_val)?;
            let mut tails: Vec<usize> = Vec::new();
            let branches = interp.eval_index(&av, Value::int(1))?;
            for branch in interp.collect_iterable(&branches)? {
                let skip = py_len(interp, code)?;
                py_append(interp, code, Value::int(0))?;
                compile_inner_impl(interp, code, &branch, flags, cst)?;
                py_append(interp, code, cst.ops[op::JUMP].clone())?;
                tails.push(py_len(interp, code)?);
                py_append(interp, code, Value::int(0))?;
                let cur = py_len(interp, code)?;
                py_setitem(interp, code, skip, Value::int((cur - skip) as i64))?;
            }
            py_append(interp, code, cst.ops[op::FAILURE].clone())?;
            let end_len = py_len(interp, code)?;
            for t in tails {
                py_setitem(interp, code, t, Value::int((end_len - t) as i64))?;
            }
        } else if values_are_identical(&op_val, &cst.ops[op::CATEGORY]) {
            py_append(interp, code, op_val)?;
            py_append(interp, code, map_category(&av, flags, cst))?;
        } else if values_are_identical(&op_val, &cst.ops[op::GROUPREF]) {
            let ref_op = if (flags & SRE_FLAG_IGNORECASE) == 0 {
                op_val
            } else if (flags & SRE_FLAG_LOCALE) != 0 {
                cst.ops[op::GROUPREF_LOC_IGNORE].clone()
            } else if !mode.has_fixes() {
                cst.ops[op::GROUPREF_IGNORE].clone()
            } else {
                cst.ops[op::GROUPREF_UNI_IGNORE].clone()
            };
            let g = value_to_i64(&av).unwrap_or(0);
            py_append(interp, code, ref_op)?;
            py_append(interp, code, Value::int(g - 1))?;
        } else if values_are_identical(&op_val, &cst.ops[op::GROUPREF_EXISTS]) {
            let g = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(0);
            let yes = interp.eval_index(&av, Value::int(1))?;
            let no = interp.eval_index(&av, Value::int(2))?;
            py_append(interp, code, op_val)?;
            py_append(interp, code, Value::int(g - 1))?;
            let skipyes = py_len(interp, code)?;
            py_append(interp, code, Value::int(0))?;
            compile_inner_impl(interp, code, &yes, flags, cst)?;
            if interp.truthy_value(&no)? {
                py_append(interp, code, cst.ops[op::JUMP].clone())?;
                let skipno = py_len(interp, code)?;
                py_append(interp, code, Value::int(0))?;
                let cur = py_len(interp, code)?;
                py_setitem(
                    interp,
                    code,
                    skipyes,
                    Value::int((cur - skipyes + 1) as i64),
                )?;
                compile_inner_impl(interp, code, &no, flags, cst)?;
                let end_len = py_len(interp, code)?;
                py_setitem(interp, code, skipno, Value::int((end_len - skipno) as i64))?;
            } else {
                let cur = py_len(interp, code)?;
                py_setitem(
                    interp,
                    code,
                    skipyes,
                    Value::int((cur - skipyes + 1) as i64),
                )?;
            }
        } else {
            let r = render_value_repr(interp, &op_val)?;
            return Err(raise_re_error(
                interp,
                &format!("internal: unsupported operand type {r}"),
            ));
        }
    }
    Ok(())
}

fn compile_inner_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPILE_INNER, args)?;
    let code = b.take_or_none(0);
    let pattern = b.take_or_none(1);
    let flags = value_to_i64(&b.take_or_none(2)).unwrap_or(0);
    let cst = re_constants::ensure_state(interp)?;
    compile_inner_impl(interp, &code, &pattern, flags, &cst)?;
    Ok(Value::none())
}

fn code_impl(interp: &mut Interpreter, p: &Value, flags: i64) -> Result<Value> {
    let cst = re_constants::ensure_state(interp)?;
    let p_state = interp.get_attr(p, "state")?;
    let st_flags = value_to_i64(&interp.get_attr(&p_state, "flags")?).unwrap_or(0);
    let total_flags = st_flags | flags;
    let code = Value::list(Vec::new());
    compile_info_impl(interp, &code, p, total_flags, &cst)?;
    let data = interp.get_attr(p, "data")?;
    compile_inner_impl(interp, &code, &data, total_flags, &cst)?;
    py_append(interp, &code, cst.ops[op::SUCCESS].clone())?;
    Ok(code)
}

fn code_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CODE, args)?;
    let p = b.take_or_none(0);
    let flags = value_to_i64(&b.take_or_none(1)).unwrap_or(0);
    code_impl(interp, &p, flags)
}

fn format_hex_code(words: &[i64]) -> String {
    let mut out = String::from("[");
    for (idx, &x) in words.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!("{:#010x}", x as u32));
    }
    out.push(']');
    out
}

fn hex_code_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_HEX_CODE, args)?;
    let code_val = b.take_or_none(0);
    let items = interp.collect_iterable(&code_val)?;
    let words: Vec<i64> = items.iter().map(|v| value_to_i64(v).unwrap_or(0)).collect();
    Ok(Value::string(format_hex_code(&words)))
}

fn chr_repr(interp: &mut Interpreter, cp: u32) -> Result<String> {
    let s = pyrust_core::cesu8_encode_codepoint(cp);
    render_value_repr(interp, &Value::string(s))
}

fn dis_impl(interp: &mut Interpreter, code_val: &Value) -> Result<()> {
    let cst = re_constants::ensure_state(interp)?;
    let raw_items = interp.collect_iterable(code_val)?;
    let code: Vec<i64> = raw_items
        .iter()
        .map(|v| value_to_i64(v).unwrap_or(0))
        .collect();
    let offset_width = if code.is_empty() {
        1
    } else {
        (code.len() - 1).to_string().len()
    };
    let mut labels: HashSet<usize> = HashSet::new();
    let mut level: usize = 0;

    #[allow(clippy::too_many_arguments)]
    fn dis_range(
        interp: &mut Interpreter,
        code: &[i64],
        cst: &ConstantsState,
        offset_width: usize,
        labels: &mut HashSet<usize>,
        level: &mut usize,
        range_start: usize,
        end: usize,
    ) -> Result<()> {
        *level += 1;
        let mut i = range_start;

        let print_line = |interp: &mut Interpreter,
                          start: usize,
                          lvl: usize,
                          labels: &mut HashSet<usize>,
                          mut args: Vec<Value>,
                          to: Option<usize>|
         -> Result<()> {
            if let Some(target) = to {
                labels.insert(target);
                args.push(Value::string(format!("(to {target})")));
            }
            let sep = if labels.contains(&start) { ':' } else { '.' };
            let prefix = format!("{start:>offset_width$}{sep} ");
            let pad = "  ".repeat(lvl.saturating_sub(1));
            py_print(interp, &[Value::string(prefix)], Some(&pad))?;
            py_print(interp, &args, None)?;
            Ok(())
        };

        let print_2 = |interp: &mut Interpreter, lvl: usize, args: Vec<Value>| -> Result<()> {
            let pad = " ".repeat(offset_width + 2 * lvl);
            py_print(interp, &[], Some(&pad))?;
            py_print(interp, &args, None)?;
            Ok(())
        };

        while i < end {
            let mut start = i;
            let op_idx = code[i] as usize;
            i += 1;
            let op_val = cst
                .ops
                .get(op_idx)
                .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?
                .clone();

            match op_idx {
                op::SUCCESS
                | op::FAILURE
                | op::ANY
                | op::ANY_ALL
                | op::MAX_UNTIL
                | op::MIN_UNTIL
                | op::NEGATE => {
                    print_line(interp, start, *level, labels, vec![op_val], None)?;
                }
                op::LITERAL
                | op::NOT_LITERAL
                | op::LITERAL_IGNORE
                | op::NOT_LITERAL_IGNORE
                | op::LITERAL_UNI_IGNORE
                | op::NOT_LITERAL_UNI_IGNORE
                | op::LITERAL_LOC_IGNORE
                | op::NOT_LITERAL_LOC_IGNORE => {
                    let arg = code[i] as u32;
                    i += 1;
                    let r = chr_repr(interp, arg)?;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::string(format!("{arg:#x} ({r})"))],
                        None,
                    )?;
                }
                op::AT => {
                    let arg = code[i] as usize;
                    i += 1;
                    let name = re_constants::ATCODE_NAMES
                        .get(arg)
                        .copied()
                        .unwrap_or("AT_");
                    let short = name.strip_prefix("AT_").unwrap_or(name);
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::string(short)],
                        None,
                    )?;
                }
                op::CATEGORY => {
                    let arg = code[i] as usize;
                    i += 1;
                    let name = re_constants::CHCODE_NAMES
                        .get(arg)
                        .copied()
                        .unwrap_or("CATEGORY_");
                    let short = name.strip_prefix("CATEGORY_").unwrap_or(name);
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::string(short)],
                        None,
                    )?;
                }
                op::IN | op::IN_IGNORE | op::IN_UNI_IGNORE | op::IN_LOC_IGNORE => {
                    let skip = code[i] as usize;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64)],
                        Some(i + skip),
                    )?;
                    deep(|| {
                        dis_range(
                            interp,
                            code,
                            cst,
                            offset_width,
                            labels,
                            level,
                            i + 1,
                            i + skip,
                        )
                    })?;
                    i += skip;
                }
                op::RANGE | op::RANGE_UNI_IGNORE => {
                    let lo = code[i] as u32;
                    let hi = code[i + 1] as u32;
                    i += 2;
                    let r_lo = chr_repr(interp, lo)?;
                    let r_hi = chr_repr(interp, hi)?;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![
                            op_val,
                            Value::string(format!("{lo:#x} {hi:#x} ({r_lo}-{r_hi})")),
                        ],
                        None,
                    )?;
                }
                op::CHARSET => {
                    let n = 256 / CODEBITS;
                    let hex = format_hex_code(&code[i..i + n]);
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::string(hex)],
                        None,
                    )?;
                    i += n;
                }
                op::BIGCHARSET => {
                    let arg = code[i] as usize;
                    i += 1;
                    let map_words = 256 / CODESIZE;
                    let mut mapping: Vec<Value> = Vec::with_capacity(256);
                    for &w in &code[i..i + map_words] {
                        for b in (w as u32).to_ne_bytes() {
                            mapping.push(Value::int(i64::from(b)));
                        }
                    }
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(arg as i64), Value::list(mapping)],
                        None,
                    )?;
                    i += map_words;
                    *level += 1;
                    let chunk_words = 256 / CODEBITS;
                    for _ in 0..arg {
                        let hex = format_hex_code(&code[i..i + chunk_words]);
                        print_2(interp, *level, vec![Value::string(hex)])?;
                        i += chunk_words;
                    }
                    *level -= 1;
                }
                op::MARK
                | op::GROUPREF
                | op::GROUPREF_IGNORE
                | op::GROUPREF_UNI_IGNORE
                | op::GROUPREF_LOC_IGNORE => {
                    let arg = code[i];
                    i += 1;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(arg)],
                        None,
                    )?;
                }
                op::JUMP => {
                    let skip = code[i] as usize;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64)],
                        Some(i + skip),
                    )?;
                    i += 1;
                }
                op::BRANCH => {
                    let mut skip = code[i] as usize;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64)],
                        Some(i + skip),
                    )?;
                    while skip != 0 {
                        deep(|| {
                            dis_range(
                                interp,
                                code,
                                cst,
                                offset_width,
                                labels,
                                level,
                                i + 1,
                                i + skip,
                            )
                        })?;
                        i += skip;
                        start = i;
                        skip = code[i] as usize;
                        if skip != 0 {
                            print_line(
                                interp,
                                start,
                                *level,
                                labels,
                                vec![Value::string("branch"), Value::int(skip as i64)],
                                Some(i + skip),
                            )?;
                        } else {
                            print_line(
                                interp,
                                start,
                                *level,
                                labels,
                                vec![cst.ops[op::FAILURE].clone()],
                                None,
                            )?;
                        }
                    }
                    i += 1;
                }
                op::REPEAT
                | op::REPEAT_ONE
                | op::MIN_REPEAT_ONE
                | op::POSSESSIVE_REPEAT
                | op::POSSESSIVE_REPEAT_ONE => {
                    let skip = code[i] as usize;
                    let rmin = code[i + 1];
                    let rmax = code[i + 2];
                    let max_val = if rmax == MAXREPEAT_INT {
                        Value::string("MAXREPEAT")
                    } else {
                        Value::int(rmax)
                    };
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64), Value::int(rmin), max_val],
                        Some(i + skip),
                    )?;
                    deep(|| {
                        dis_range(
                            interp,
                            code,
                            cst,
                            offset_width,
                            labels,
                            level,
                            i + 3,
                            i + skip,
                        )
                    })?;
                    i += skip;
                }
                op::GROUPREF_EXISTS => {
                    let arg = code[i];
                    let skip = code[i + 1] as usize;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(arg), Value::int(skip as i64)],
                        Some(i + skip),
                    )?;
                    i += 2;
                }
                op::ASSERT | op::ASSERT_NOT => {
                    let skip = code[i] as usize;
                    let arg = code[i + 1];
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64), Value::int(arg)],
                        Some(i + skip),
                    )?;
                    deep(|| {
                        dis_range(
                            interp,
                            code,
                            cst,
                            offset_width,
                            labels,
                            level,
                            i + 2,
                            i + skip,
                        )
                    })?;
                    i += skip;
                }
                op::ATOMIC_GROUP => {
                    let skip = code[i] as usize;
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![op_val, Value::int(skip as i64)],
                        Some(i + skip),
                    )?;
                    deep(|| {
                        dis_range(
                            interp,
                            code,
                            cst,
                            offset_width,
                            labels,
                            level,
                            i + 1,
                            i + skip,
                        )
                    })?;
                    i += skip;
                }
                op::INFO => {
                    let skip = code[i] as usize;
                    let info_flags = code[i + 1];
                    let rmin = code[i + 2];
                    let rmax = code[i + 3];
                    let max_val = if rmax == MAXREPEAT_INT {
                        Value::string("MAXREPEAT")
                    } else {
                        Value::int(rmax)
                    };
                    let bin_flags = format!("0b{info_flags:b}");
                    print_line(
                        interp,
                        start,
                        *level,
                        labels,
                        vec![
                            op_val,
                            Value::int(skip as i64),
                            Value::string(bin_flags),
                            Value::int(rmin),
                            max_val,
                        ],
                        Some(i + skip),
                    )?;
                    let mut cur = i + 4;
                    if (info_flags & SRE_INFO_PREFIX) != 0 {
                        let prefix_len = code[i + 4] as usize;
                        let prefix_skip = code[i + 5];
                        print_2(
                            interp,
                            *level,
                            vec![Value::string("  prefix_skip"), Value::int(prefix_skip)],
                        )?;
                        cur = i + 6;
                        let pref = &code[cur..cur + prefix_len];
                        let hex_list = pref
                            .iter()
                            .map(|&x| format!("{:#x}", x as u32))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let mut pref_str = String::new();
                        for &x in pref {
                            pref_str.push_str(&pyrust_core::cesu8_encode_codepoint(x as u32));
                        }
                        let pref_repr = render_value_repr(interp, &Value::string(pref_str))?;
                        print_2(
                            interp,
                            *level,
                            vec![
                                Value::string("  prefix"),
                                Value::string(format!("[{hex_list}]")),
                                Value::string(format!("({pref_repr})")),
                            ],
                        )?;
                        cur += prefix_len;
                        let overlap = Value::list(
                            code[cur..cur + prefix_len]
                                .iter()
                                .map(|&x| Value::int(x))
                                .collect(),
                        );
                        print_2(interp, *level, vec![Value::string("  overlap"), overlap])?;
                        cur += prefix_len;
                    }
                    if (info_flags & SRE_INFO_CHARSET) != 0 {
                        *level += 1;
                        print_2(interp, *level, vec![Value::string("in")])?;
                        deep(|| {
                            dis_range(
                                interp,
                                code,
                                cst,
                                offset_width,
                                labels,
                                level,
                                cur,
                                i + skip,
                            )
                        })?;
                        *level -= 1;
                    }
                    i += skip;
                }
                _ => {
                    return Err(PyError::named("ValueError", format!("{op_idx}")));
                }
            }
        }
        *level -= 1;
        Ok(())
    }

    dis_range(
        interp,
        &code,
        &cst,
        offset_width,
        &mut labels,
        &mut level,
        0,
        code.len(),
    )
}

fn dis_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DIS, args)?;
    let code_val = b.take_or_none(0);
    dis_impl(interp, &code_val)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// SubPattern -> native engine Seq conversion (for `re._compiler.compile`)
// ---------------------------------------------------------------------------

fn cat_from_val(val: &Value) -> Option<EngineCat> {
    match value_to_i64(val)? as usize {
        ch::DIGIT | ch::UNI_DIGIT => Some(EngineCat::Digit),
        ch::NOT_DIGIT | ch::UNI_NOT_DIGIT => Some(EngineCat::NotDigit),
        ch::SPACE | ch::UNI_SPACE => Some(EngineCat::Space),
        ch::NOT_SPACE | ch::UNI_NOT_SPACE => Some(EngineCat::NotSpace),
        ch::WORD | ch::UNI_WORD | ch::LOC_WORD => Some(EngineCat::Word),
        ch::NOT_WORD | ch::UNI_NOT_WORD | ch::LOC_NOT_WORD => Some(EngineCat::NotWord),
        _ => None,
    }
}

fn at_from_val(val: &Value) -> Option<EngineAt> {
    match value_to_i64(val)? as usize {
        at::BEGINNING | at::BEGINNING_LINE => Some(EngineAt::Beginning),
        at::BEGINNING_STRING => Some(EngineAt::BeginningString),
        at::BOUNDARY | at::LOC_BOUNDARY | at::UNI_BOUNDARY => Some(EngineAt::Boundary),
        at::NON_BOUNDARY | at::LOC_NON_BOUNDARY | at::UNI_NON_BOUNDARY => {
            Some(EngineAt::NonBoundary)
        }
        at::END | at::END_LINE => Some(EngineAt::End),
        at::END_STRING => Some(EngineAt::EndString),
        _ => None,
    }
}

fn subpattern_to_engine_seq(
    interp: &mut Interpreter,
    sub: &Value,
    cst: &ConstantsState,
) -> Result<EngineSeq> {
    deep(|| subpattern_to_engine_seq_body(interp, sub, cst))
}

fn subpattern_to_engine_seq_body(
    interp: &mut Interpreter,
    sub: &Value,
    cst: &ConstantsState,
) -> Result<EngineSeq> {
    let data = interp.get_attr(sub, "data")?;
    let mut nodes: Vec<EngineNode> = Vec::new();

    for item in interp.collect_iterable(&data)? {
        let op_val = interp.eval_index(&item, Value::int(0))?;
        let av = interp.eval_index(&item, Value::int(1))?;
        if values_are_identical(&op_val, &cst.ops[op::LITERAL]) {
            nodes.push(EngineNode::Literal(value_to_i64(&av).unwrap_or(0) as u32));
        } else if values_are_identical(&op_val, &cst.ops[op::NOT_LITERAL]) {
            nodes.push(EngineNode::NotLiteral(value_to_i64(&av).unwrap_or(0) as u32));
        } else if values_are_identical(&op_val, &cst.ops[op::ANY]) {
            nodes.push(EngineNode::Any);
        } else if values_are_identical(&op_val, &cst.ops[op::IN]) {
            let mut set_items = Vec::new();
            for s in interp.collect_iterable(&av)? {
                let sop = interp.eval_index(&s, Value::int(0))?;
                let sav = interp.eval_index(&s, Value::int(1))?;
                if values_are_identical(&sop, &cst.ops[op::NEGATE]) {
                    set_items.push(EngineSetItem::Negate);
                } else if values_are_identical(&sop, &cst.ops[op::LITERAL]) {
                    set_items.push(EngineSetItem::Literal(
                        value_to_i64(&sav).unwrap_or(0) as u32
                    ));
                } else if values_are_identical(&sop, &cst.ops[op::RANGE]) {
                    let lo =
                        value_to_i64(&interp.eval_index(&sav, Value::int(0))?).unwrap_or(0) as u32;
                    let hi =
                        value_to_i64(&interp.eval_index(&sav, Value::int(1))?).unwrap_or(0) as u32;
                    set_items.push(EngineSetItem::Range(lo, hi));
                } else if values_are_identical(&sop, &cst.ops[op::CATEGORY])
                    && let Some(cat) = cat_from_val(&sav)
                {
                    set_items.push(EngineSetItem::Category(cat));
                }
            }
            nodes.push(EngineNode::In(set_items));
        } else if values_are_identical(&op_val, &cst.ops[op::CATEGORY]) {
            if let Some(cat) = cat_from_val(&av) {
                nodes.push(EngineNode::In(vec![EngineSetItem::Category(cat)]));
            }
        } else if values_are_identical(&op_val, &cst.ops[op::AT]) {
            if let Some(a) = at_from_val(&av) {
                nodes.push(EngineNode::At(a));
            }
        } else if values_are_identical(&op_val, &cst.ops[op::BRANCH]) {
            let branches = interp.eval_index(&av, Value::int(1))?;
            let mut seqs = Vec::new();
            for br in interp.collect_iterable(&branches)? {
                seqs.push(subpattern_to_engine_seq(interp, &br, cst)?);
            }
            nodes.push(EngineNode::Branch(seqs));
        } else if values_are_identical(&op_val, &cst.ops[op::SUBPATTERN]) {
            let grp = interp.eval_index(&av, Value::int(0))?;
            let af = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0) as u32;
            let df = value_to_i64(&interp.eval_index(&av, Value::int(2))?).unwrap_or(0) as u32;
            let inner = interp.eval_index(&av, Value::int(3))?;
            let group = if grp.is_none() {
                None
            } else {
                value_to_i64(&grp).map(|g| g as u32)
            };
            nodes.push(EngineNode::Subpattern {
                group,
                add_flags: af,
                del_flags: df,
                p: subpattern_to_engine_seq(interp, &inner, cst)?,
            });
        } else if values_are_identical(&op_val, &cst.ops[op::ATOMIC_GROUP]) {
            nodes.push(EngineNode::Atomic(subpattern_to_engine_seq(
                interp, &av, cst,
            )?));
        } else if values_are_identical(&op_val, &cst.ops[op::MAX_REPEAT])
            || values_are_identical(&op_val, &cst.ops[op::MIN_REPEAT])
            || values_are_identical(&op_val, &cst.ops[op::POSSESSIVE_REPEAT])
        {
            let kind = if values_are_identical(&op_val, &cst.ops[op::MIN_REPEAT]) {
                EngineRepeatKind::Min
            } else if values_are_identical(&op_val, &cst.ops[op::POSSESSIVE_REPEAT]) {
                EngineRepeatKind::Possessive
            } else {
                EngineRepeatKind::Max
            };
            let rmin = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(0) as u32;
            let rmax = value_to_i64(&interp.eval_index(&av, Value::int(1))?).unwrap_or(0) as u32;
            let body = interp.eval_index(&av, Value::int(2))?;
            nodes.push(EngineNode::Repeat {
                kind,
                min: rmin,
                max: rmax,
                body: subpattern_to_engine_seq(interp, &body, cst)?,
            });
        } else if values_are_identical(&op_val, &cst.ops[op::GROUPREF]) {
            nodes.push(EngineNode::GroupRef(value_to_i64(&av).unwrap_or(0) as u32));
        } else if values_are_identical(&op_val, &cst.ops[op::GROUPREF_EXISTS]) {
            let grp = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(0) as u32;
            let yes = interp.eval_index(&av, Value::int(1))?;
            let no = interp.eval_index(&av, Value::int(2))?;
            let yes_seq = subpattern_to_engine_seq(interp, &yes, cst)?;
            let no_seq = if no.is_none() {
                None
            } else {
                Some(subpattern_to_engine_seq(interp, &no, cst)?)
            };
            nodes.push(EngineNode::GroupRefExists {
                group: grp,
                yes: yes_seq,
                no: no_seq,
            });
        } else if values_are_identical(&op_val, &cst.ops[op::ASSERT])
            || values_are_identical(&op_val, &cst.ops[op::ASSERT_NOT])
        {
            let dir = value_to_i64(&interp.eval_index(&av, Value::int(0))?).unwrap_or(1);
            let inner = interp.eval_index(&av, Value::int(1))?;
            nodes.push(EngineNode::Assert {
                behind: dir < 0,
                negate: values_are_identical(&op_val, &cst.ops[op::ASSERT_NOT]),
                p: subpattern_to_engine_seq(interp, &inner, cst)?,
            });
        } else if values_are_identical(&op_val, &cst.ops[op::SUCCESS]) {
            break;
        }
    }

    Ok(EngineSeq::new(nodes))
}

fn compile_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPILE, args)?;
    let p_arg = b.take_or_none(0);
    let flags_val = b.take_or(1, || Value::int(0));
    let flags = value_to_i64(&flags_val).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                pyrust_core::builtin_type_name(&flags_val)
            ),
        )
    })?;

    // Ensure `re` is initialized so `re.Pattern` class state exists.
    let _ = interp.load_module("re")?;
    let cst = re_constants::ensure_state(interp)?;

    let (pattern_val, kind, parsed) = if isstring_val(&p_arg) {
        let is_str = p_arg.is_str() || builtin_data_backing(&p_arg).is_some_and(|b| b.is_str());
        let k = if is_str {
            PatternKind::Str
        } else {
            PatternKind::Bytes
        };
        let parsed =
            re_parser::parse_impl(interp, p_arg.clone(), flags_val.clone(), Value::none())?;
        (p_arg, k, parsed)
    } else {
        (Value::none(), PatternKind::Either, p_arg)
    };

    let code = code_impl(interp, &parsed, flags)?;

    if (flags & SRE_FLAG_DEBUG) != 0 {
        py_print(interp, &[], None)?;
        dis_impl(interp, &code)?;
    }

    let p_state = interp.get_attr(&parsed, "state")?;
    let st_flags = value_to_i64(&interp.get_attr(&p_state, "flags")?).unwrap_or(0);
    let final_flags = (flags | st_flags) as u32;
    let total_groups = value_to_i64(&interp.get_attr(&p_state, "groups")?).unwrap_or(1);
    let groups = (total_groups - 1).max(0) as u32;

    let groupdict_val = interp.get_attr(&p_state, "groupdict")?;
    let mut groupdict: IndexMap<String, u32> = IndexMap::new();
    let items_fn = interp.get_attr(&groupdict_val, "items")?;
    let items = call(interp, items_fn, &[])?;
    for pair in interp.collect_iterable(&items)? {
        let k = interp.eval_index(&pair, Value::int(0))?;
        let v = interp.eval_index(&pair, Value::int(1))?;
        if let (Some(ks), Some(vi)) = (k.as_str(), value_to_i64(&v)) {
            groupdict.insert(ks.to_string(), vi as u32);
        }
    }

    let gw_val = interp.get_attr(&p_state, "groupwidths")?;
    let mut groupwidths: Vec<Option<EngineWidth>> = Vec::new();
    for entry in interp.collect_iterable(&gw_val)? {
        if entry.is_none() {
            groupwidths.push(None);
        } else {
            let lo = value_to_u128(&interp.eval_index(&entry, Value::int(0))?).unwrap_or(0);
            let hi = value_to_u128(&interp.eval_index(&entry, Value::int(1))?).unwrap_or(0);
            groupwidths.push(Some((lo, hi)));
        }
    }

    let seq = subpattern_to_engine_seq(interp, &parsed, &cst)?;
    let prog = engine_compiler::compile(&seq, final_flags, groups, &groupwidths)
        .map_err(|err| raise_re_error(interp, &err.0))?;

    engine_objects::new_pattern(PatternData::new(
        prog,
        pattern_val,
        final_flags,
        groups as usize,
        groupdict,
        kind,
    ))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("Internal support module for sre"),
    }

    fn _combine_flags(args) -> Result<Value> {
        combine_flags_fn(_interp, args)
    }

    fn _compile(args) -> Result<Value> {
        compile_inner_fn(_interp, args)
    }

    fn _compile_charset(args) -> Result<Value> {
        compile_charset_fn(_interp, args)
    }

    fn _optimize_charset(args) -> Result<Value> {
        optimize_charset_fn(_interp, args)
    }

    fn _mk_bitmap(args) -> Result<Value> {
        mk_bitmap_fn(_interp, args)
    }

    fn _bytes_to_codes(args) -> Result<Value> {
        bytes_to_codes_fn(_interp, args)
    }

    fn _simple(args) -> Result<Value> {
        simple_fn(_interp, args)
    }

    fn _generate_overlap_table(args) -> Result<Value> {
        generate_overlap_table_fn(_interp, args)
    }

    fn _get_iscased(args) -> Result<Value> {
        get_iscased_fn(_interp, args)
    }

    fn _get_literal_prefix(args) -> Result<Value> {
        get_literal_prefix_fn(_interp, args)
    }

    fn _get_charset_prefix(args) -> Result<Value> {
        get_charset_prefix_fn(_interp, args)
    }

    fn _compile_info(args) -> Result<Value> {
        compile_info_fn(_interp, args)
    }

    fn isstring(args) -> Result<Value> {
        isstring_fn(_interp, args)
    }

    fn _code(args) -> Result<Value> {
        code_fn(_interp, args)
    }

    fn _hex_code(args) -> Result<Value> {
        hex_code_fn(_interp, args)
    }

    fn dis(args) -> Result<Value> {
        dis_fn(_interp, args)
    }

    fn compile(args) -> Result<Value> {
        compile_fn(_interp, args)
    }
}
