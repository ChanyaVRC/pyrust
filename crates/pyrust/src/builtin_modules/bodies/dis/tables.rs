//! The CPython 3.12.3 opcode tables `Lib/dis.py` derives from `opcode`:
//! `_all_opname` / `_all_opmap` (the specialized instructions filled into the
//! unassigned slots), `deoptmap`, the `has*` classifications and the
//! inline-cache layout, all computed from the `opcode` module's constant
//! tables (`bodies/opcode.rs`).
//!
//! The tables are immutable process-wide data (no interpreter state).

use std::sync::LazyLock;

use crate::builtin_modules::opcode::{
    CACHE_FORMAT, CMP_OP, EXTENDED_ARG, HASCOMPARE, HASCONST, HASFREE, HASJABS, HASJREL, HASLOCAL,
    HASNAME, INTRINSIC_1_DESCS, INTRINSIC_2_DESCS, MAX_PSEUDO_OPCODE, NB_OPS, OPMAP,
    SPECIALIZATIONS, has_arg, opname_of,
};

pub(super) const FORMAT_VALUE: i64 = 155;
pub(super) const MAKE_FUNCTION: i64 = 132;
pub(super) const LOAD_CONST: i64 = 100;
pub(super) const RETURN_CONST: i64 = 121;
pub(super) const LOAD_GLOBAL: i64 = 116;
pub(super) const BINARY_OP: i64 = 122;
pub(super) const JUMP_BACKWARD: i64 = 140;
pub(super) const FOR_ITER: i64 = 93;
pub(super) const SEND: i64 = 123;
pub(super) const LOAD_ATTR: i64 = 106;
pub(super) const LOAD_SUPER_ATTR: i64 = 141;
pub(super) const CALL_INTRINSIC_1: i64 = 173;
pub(super) const CALL_INTRINSIC_2: i64 = 174;
pub(super) const CACHE: i64 = 0;
pub(super) const IMPORT_NAME: i64 = 108;
pub(super) const STORE_NAME: i64 = 90;
pub(super) const STORE_GLOBAL: i64 = 97;
pub(super) const EXTENDED_ARG_OP: i64 = EXTENDED_ARG;

/// `len(opcode.opname)`.
pub(super) const OPNAME_LEN: usize = (MAX_PSEUDO_OPCODE + 1) as usize;

/// `MAKE_FUNCTION_FLAGS`.
pub(super) const MAKE_FUNCTION_FLAGS: [&str; 4] =
    ["defaults", "kwdefaults", "annotations", "closure"];

/// `FORMAT_VALUE_CONVERTERS` reprs (`(None, ''), (str, 'str'), ...`).
pub(super) const FORMAT_VALUE_CONVERTER_NAMES: [&str; 4] = ["", "str", "repr", "ascii"];

pub(super) struct Tables {
    /// `opcode.opname` (`'<N>'` for unassigned codes).
    pub(super) opname: Vec<String>,
    /// `_all_opname`.
    pub(super) all_opname: Vec<String>,
    /// `_empty_slot`.
    pub(super) empty_slot: Vec<usize>,
    /// The `(spec_op, specialized)` pairs of the fill loop.
    pub(super) filled: Vec<(usize, &'static str)>,
    /// `_deoptop(op)` for every `op` in `range(len(_all_opname))`.
    pub(super) deopt: Vec<i64>,
    /// `_inline_cache_entries` (indexed by opcode `0..256`).
    pub(super) inline_cache_entries: [i64; 256],
}

pub(super) static TABLES: LazyLock<Tables> = LazyLock::new(build);

fn build() -> Tables {
    let opname: Vec<String> = (0..OPNAME_LEN as i64)
        .map(|code| match opname_of(code) {
            Some(name) => name.to_string(),
            None => format!("<{code}>"),
        })
        .collect();
    let empty_slot: Vec<usize> = opname
        .iter()
        .enumerate()
        .filter(|(_, name)| name.starts_with('<'))
        .map(|(slot, _)| slot)
        .collect();
    let specialized = SPECIALIZATIONS
        .iter()
        .flat_map(|(_, ops)| ops.iter().copied());
    let filled: Vec<(usize, &'static str)> = empty_slot.iter().copied().zip(specialized).collect();
    let mut all_opname = opname.clone();
    for &(slot, name) in &filled {
        all_opname[slot] = name.to_string();
    }
    let deopt = all_opname
        .iter()
        .enumerate()
        .map(|(op, name)| {
            SPECIALIZATIONS
                .iter()
                .find(|(_, family)| family.contains(&name.as_str()))
                .and_then(|(base, _)| opmap(base))
                .unwrap_or(op as i64)
        })
        .collect();
    let mut inline_cache_entries = [0i64; 256];
    for (code, slot) in inline_cache_entries.iter_mut().enumerate() {
        if let Some(name) = opname_of(code as i64) {
            *slot = cache_format(name).iter().map(|&(_, n)| n).sum();
        }
    }
    Tables {
        opname,
        all_opname,
        empty_slot,
        filled,
        deopt,
        inline_cache_entries,
    }
}

/// `opcode.opmap[name]`.
pub(super) fn opmap(name: &str) -> Option<i64> {
    OPMAP
        .iter()
        .find(|&&(n, _)| n == name)
        .map(|&(_, code)| i64::from(code))
}

/// `_cache_format[name]` (empty when `name` has no inline cache).
pub(super) fn cache_format(name: &str) -> &'static [(&'static str, i64)] {
    CACHE_FORMAT
        .iter()
        .find(|&&(n, _)| n == name)
        .map_or(&[], |&(_, fields)| fields)
}

/// `opcode.opname[op]` for an opcode in `range(len(opname))`.
pub(super) fn opname(op: i64) -> &'static str {
    TABLES.opname[op as usize].as_str()
}

/// `_inline_cache_entries[deop]`.
pub(super) fn inline_cache_entries(deop: i64) -> i64 {
    usize::try_from(deop)
        .ok()
        .and_then(|i| TABLES.inline_cache_entries.get(i).copied())
        .unwrap_or(0)
}

fn contains(table: &[u16], op: i64) -> bool {
    table.iter().any(|&code| i64::from(code) == op)
}

/// `op in hasarg`.
pub(super) fn in_hasarg(op: i64) -> bool {
    opname_of(op).is_some() && has_arg(op)
}

pub(super) fn in_hasconst(op: i64) -> bool {
    contains(&HASCONST, op)
}

pub(super) fn in_hasname(op: i64) -> bool {
    contains(&HASNAME, op)
}

pub(super) fn in_hasjrel(op: i64) -> bool {
    contains(&HASJREL, op)
}

pub(super) fn in_hasjabs(op: i64) -> bool {
    contains(&HASJABS, op)
}

pub(super) fn in_haslocal(op: i64) -> bool {
    contains(&HASLOCAL, op)
}

pub(super) fn in_hasfree(op: i64) -> bool {
    contains(&HASFREE, op)
}

pub(super) fn in_hascompare(op: i64) -> bool {
    contains(&HASCOMPARE, op)
}

/// `_is_backward_jump(op)`: `'JUMP_BACKWARD' in opname[op]`.
pub(super) fn is_backward_jump(op: i64) -> bool {
    usize::try_from(op)
        .ok()
        .and_then(|i| TABLES.opname.get(i))
        .is_some_and(|name| name.contains("JUMP_BACKWARD"))
}

/// `seq[index]` index resolution with Python's negative indexing.
pub(super) fn py_index(len: usize, index: i64) -> Option<usize> {
    let len = len as i64;
    let resolved = if index < 0 { index + len } else { index };
    (0..len).contains(&resolved).then_some(resolved as usize)
}

/// `cmp_op[index]`.
pub(super) fn cmp_op(index: i64) -> Option<&'static str> {
    py_index(CMP_OP.len(), index).map(|i| CMP_OP[i])
}

/// `_nb_ops[index][1]`.
pub(super) fn nb_op(index: i64) -> Option<&'static str> {
    py_index(NB_OPS.len(), index).map(|i| NB_OPS[i].1)
}

/// `_intrinsic_1_descs[index]`.
pub(super) fn intrinsic_1(index: i64) -> Option<&'static str> {
    py_index(INTRINSIC_1_DESCS.len(), index).map(|i| INTRINSIC_1_DESCS[i])
}

/// `_intrinsic_2_descs[index]`.
pub(super) fn intrinsic_2(index: i64) -> Option<&'static str> {
    py_index(INTRINSIC_2_DESCS.len(), index).map(|i| INTRINSIC_2_DESCS[i])
}
