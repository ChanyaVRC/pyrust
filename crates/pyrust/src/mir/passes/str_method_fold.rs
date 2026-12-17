//! Compile-time constant folding helper for pure `str` methods in SSA MIR.
//!
//! Used by both [`super::sccp`] and [`super::const_fold`] to fold
//! `MirOp::SideEffectInsn { insn: Insn::CallMethod { .. }, .. }` instructions
//! whose receiver is a compile-time `str` constant and whose positional
//! arguments are all compile-time constants into `MirOp::Const(result)`.
//!
//! Preserves exact CPython 3.12.3 semantics:
//! - Only methods in the known-pure allowlist are folded.
//! - Only immutable return types (`str`, `bool`, `int`, `float`, `tuple`) are
//!   folded so mutable containers can never alias the constant pool.
//! - Any runtime error (wrong arity, wrong argument type, `ValueError`, etc.)
//!   returns `None` so the call remains in MIR and raises identically at runtime.
//! - Expanding string methods (`zfill`, `center`, `ljust`, `rjust`,
//!   `expandtabs`, `replace`) enforce a strict 4 KiB output-byte cap so untaken
//!   or dynamic branches like `if cond: "a".zfill(10**9)` never allocate huge
//!   compile-time constants.

use crate::bytecode::Insn;
use crate::mir::ir::{MirFn, MirOp};
use crate::value::{Value, ValueKind};

/// Maximum output byte length folded at compile time for expanding string
/// methods (`zfill`, `center`, `ljust`, `rjust`, `expandtabs`, `replace`).
/// Prevents untaken or dynamic branches like `if cond: "a".zfill(10**9)` from
/// allocating huge constants at compile time.
pub(crate) const MAX_STR_FOLD_OUTPUT_BYTES: usize = 4096;

#[inline]
fn extract_small_int(val: &Value) -> Option<i64> {
    match val.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    }
}

fn exceeds_expanding_str_fold_cap(method: &str, obj_s: &str, args: &[Value]) -> bool {
    match method {
        "zfill" => {
            if args.len() != 1 {
                return false;
            }
            let Some(width) = extract_small_int(&args[0]) else {
                return true;
            };
            if width <= 0 {
                return obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            let width = width as usize;
            if width > MAX_STR_FOLD_OUTPUT_BYTES || obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES {
                return true;
            }
            let pad = width.saturating_sub(obj_s.chars().count());
            obj_s.len().saturating_add(pad) > MAX_STR_FOLD_OUTPUT_BYTES
        }
        "center" | "ljust" | "rjust" => {
            if !(1..=2).contains(&args.len()) {
                return false;
            }
            let Some(width) = extract_small_int(&args[0]) else {
                return true;
            };
            if width <= 0 {
                return obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            let width = width as usize;
            if width > MAX_STR_FOLD_OUTPUT_BYTES || obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES {
                return true;
            }
            let fill_bytes = args
                .get(1)
                .and_then(|v| v.as_str())
                .map_or(1, |s| s.len().max(1));
            let pad = width.saturating_sub(obj_s.chars().count());
            obj_s.len().saturating_add(pad.saturating_mul(fill_bytes)) > MAX_STR_FOLD_OUTPUT_BYTES
        }
        "expandtabs" => {
            if args.len() > 1 {
                return false;
            }
            let tabsize = if let Some(arg) = args.first() {
                let Some(t) = extract_small_int(arg) else {
                    return true;
                };
                t
            } else {
                8
            };
            if tabsize <= 0 {
                return obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            if obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES {
                return true;
            }
            let tab_count = obj_s.bytes().filter(|&b| b == b'\t').count();
            let extra_per_tab = (tabsize as usize).saturating_sub(1);
            obj_s
                .len()
                .saturating_add(tab_count.saturating_mul(extra_per_tab))
                > MAX_STR_FOLD_OUTPUT_BYTES
        }
        "replace" => {
            if !(2..=3).contains(&args.len()) {
                return false;
            }
            let (Some(old), Some(new)) = (args[0].as_str(), args[1].as_str()) else {
                return true;
            };
            let max_count = if let Some(arg) = args.get(2) {
                let Some(c) = extract_small_int(arg) else {
                    return true;
                };
                if c < 0 { usize::MAX } else { c as usize }
            } else {
                usize::MAX
            };
            if max_count == 0 {
                return obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            if old.is_empty() {
                if obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES {
                    return true;
                }
                let insertions = obj_s.chars().count().saturating_add(1).min(max_count);
                return obj_s
                    .len()
                    .saturating_add(insertions.saturating_mul(new.len()))
                    > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            if new.len() <= old.len() {
                return obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES;
            }
            if obj_s.len() > MAX_STR_FOLD_OUTPUT_BYTES {
                return true;
            }
            let growth_per_match = new.len() - old.len();
            let matches = obj_s.matches(old).take(max_count).count();
            obj_s
                .len()
                .saturating_add(matches.saturating_mul(growth_per_match))
                > MAX_STR_FOLD_OUTPUT_BYTES
        }
        _ => false,
    }
}

/// True if `method` is in the allowlist of pure, immutable-returning `str`
/// methods eligible for compile-time constant folding.
#[inline]
pub(crate) fn is_foldable_str_method(method: &str) -> bool {
    matches!(
        method,
        "casefold"
            | "lower"
            | "upper"
            | "swapcase"
            | "title"
            | "capitalize"
            | "center"
            | "ljust"
            | "rjust"
            | "zfill"
            | "expandtabs"
            | "strip"
            | "lstrip"
            | "rstrip"
            | "removeprefix"
            | "removesuffix"
            | "replace"
            | "partition"
            | "rpartition"
            | "islower"
            | "isupper"
            | "istitle"
            | "isascii"
            | "isdecimal"
            | "isnumeric"
            | "isidentifier"
            | "isprintable"
            | "isdigit"
            | "isalpha"
            | "isalnum"
            | "isspace"
            | "startswith"
            | "endswith"
            | "find"
            | "rfind"
            | "count"
    )
}

/// Extract `(method_name, nargs)` when `insn` is an `Insn::CallMethod` whose
/// method name is in [`is_foldable_str_method`].
#[inline]
pub(crate) fn foldable_str_method_call<'a>(
    insn: &Insn,
    names: &'a [pyrust_core::Symbol],
) -> Option<(&'a str, usize)> {
    let Insn::CallMethod {
        name_idx, nargs, ..
    } = insn
    else {
        return None;
    };
    let method = names.get(*name_idx as usize)?.as_str();
    if is_foldable_str_method(method) {
        Some((method, *nargs as usize))
    } else {
        None
    }
}

/// True if `func` contains at least one `SideEffectInsn` carrying a foldable
/// `str` `CallMethod`.
pub(crate) fn has_foldable_str_method_call(func: &MirFn) -> bool {
    func.blocks.iter().any(|block| {
        block.instrs.iter().any(|inst| {
            matches!(
                &inst.op,
                MirOp::SideEffectInsn { insn, .. }
                    if foldable_str_method_call(insn, &func.names).is_some()
            )
        })
    })
}

/// Compute which SSA `Val`s are bound to a named local (`LoadLocal`,
/// `StoreLocal`, block parameters, or transitive `Copy`s of them).
///
/// Pure `str` method folding skips named-local receivers and arguments (such as
/// `s = "text"; s.upper()`), preserving CPython 3.12.3's observable
/// `sys.monitoring` `CALL`/`C_RETURN` events and matching the retired bytecode
/// `pass_str_method_const_fold`'s temp-only (`dst >= num_locals`) contract.
pub(crate) fn compute_local_bound_vals(func: &MirFn) -> Vec<bool> {
    let nvals = func.next_val as usize;
    let mut local_bound = vec![false; nvals];
    for block in &func.blocks {
        for &p in &block.params {
            if (p.0 as usize) < nvals {
                local_bound[p.0 as usize] = true;
            }
        }
        for inst in &block.instrs {
            match &inst.op {
                MirOp::LoadLocal(_) => {
                    if let Some(d) = inst.def {
                        local_bound[d.0 as usize] = true;
                    }
                }
                MirOp::StoreLocal { val, .. } => {
                    local_bound[val.0 as usize] = true;
                }
                _ => {}
            }
        }
    }
    loop {
        let mut changed = false;
        for block in &func.blocks {
            for inst in &block.instrs {
                if let (Some(d), MirOp::Copy(src)) = (inst.def, &inst.op)
                    && local_bound[src.0 as usize]
                    && !local_bound[d.0 as usize]
                {
                    local_bound[d.0 as usize] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    local_bound
}

/// Evaluate a known-pure `str` method call on compile-time constant operands.
///
/// Returns `None` if `obj_val` is not a `str`, `method` is not foldable, the
/// expanding-method 4 KiB output cap would be exceeded, the method raises an
/// exception, or the result is not an immutable value type.
pub(crate) fn eval_mir_str_method(
    method: &str,
    obj_val: &Value,
    arg_vals: &[Value],
) -> Option<Value> {
    let obj_s = obj_val.as_str()?;
    if !is_foldable_str_method(method) {
        return None;
    }
    if exceeds_expanding_str_fold_cap(method, obj_s, arg_vals) {
        return None;
    }
    let result = pyrust_builtins::string::call(method, obj_val, arg_vals).ok()?;
    if matches!(
        method,
        "zfill" | "center" | "ljust" | "rjust" | "expandtabs" | "replace"
    ) && result
        .as_str()
        .is_some_and(|s| s.len() > MAX_STR_FOLD_OUTPUT_BYTES)
    {
        return None;
    }
    // Exclude mutable containers to avoid aliasing the constant pool.
    let immutable = matches!(
        result.kind(),
        ValueKind::Str(_)
            | ValueKind::Bool(_)
            | ValueKind::Int(_)
            | ValueKind::Float(_)
            | ValueKind::Tuple(_)
    );
    if immutable { Some(result) } else { None }
}
