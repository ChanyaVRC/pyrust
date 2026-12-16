// ─── Pure string method constant folding ──────────────────────────────────────

/// Fold `CallMethod` instructions whose receiver and all arguments are
/// compile-time constants (loaded via `LoadConst`) and whose method name is in
/// the known-pure list into a single `LoadConst` of the pre-computed result.
///
/// Only methods that return immutable value types (str, bool, int, float,
/// tuple) are eligible; methods returning mutable containers (list, bytes, …)
/// are excluded to prevent aliasing the const pool through a mutable reference.
///
/// The const-register map is cleared at every basic-block boundary (any
/// instruction index that is a jump target) to avoid propagating stale values
/// across control-flow merge points.
fn pass_str_method_const_fold(
    insns: Vec<Insn>,
    descs: &[InsnDesc],
    consts: &mut Vec<Value>,
    names: &[pyrust_core::Symbol],
    num_locals: u32,
) -> Vec<Insn> {
    /// Maximum output byte length folded at compile time for expanding string
    /// methods (`zfill`, `center`, `ljust`, `rjust`, `expandtabs`, `replace`).
    /// Prevents untaken branches like `if False: "a".zfill(10**9)` from
    /// allocating huge constants at compile time.
    const MAX_STR_FOLD_OUTPUT_BYTES: usize = 4096;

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
                obj_s.len().saturating_add(pad.saturating_mul(fill_bytes))
                    > MAX_STR_FOLD_OUTPUT_BYTES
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

    fn is_foldable_str_method(method: &str) -> bool {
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

    // Build the set of basic-block entry points (branch targets).
    let mut bb_starts: HashSet<usize> = HashSet::new();
    for (i, insn) in insns.iter().enumerate() {
        let k: Option<i32> = match insn {
            Insn::Jump(k) => Some(*k),
            Insn::JumpIfFalse(_, k)
            | Insn::JumpIfTrue(_, k)
            | Insn::CmpJumpIfFalse(_, _, _, k)
            | Insn::CmpJumpIfTrue(_, _, _, k)
            | Insn::CmpJumpIfFalseConst(_, _, _, k)
            | Insn::CmpJumpIfTrueConst(_, _, _, k)
            | Insn::ForIter(_, _, k)
            | Insn::ForIterBack(_, _, k)
            | Insn::ForIterBackInt(_, _, k)
            | Insn::SetupExcept(k)
            | Insn::MatchExcept(_, k)
            | Insn::MatchExceptStar(_, k) => Some(*k),
            _ => None,
        };
        if let Some(k) = k {
            let target = (i as i64 + 1 + k as i64) as usize;
            if target < insns.len() {
                bb_starts.insert(target);
            }
        }
    }

    // reg → const-pool index for registers known to hold a constant.
    let mut const_regs: HashMap<u32, u16> = HashMap::new();
    let mut written_buf: HashSet<u32> = HashSet::new();
    let mut out = Vec::with_capacity(insns.len());

    for (i, insn) in insns.into_iter().enumerate() {
        if bb_starts.contains(&i) {
            const_regs.clear();
        }

        match insn {
            Insn::LoadConst(dst, idx) => {
                if dst >= num_locals {
                    const_regs.insert(dst, idx);
                }
                out.push(Insn::LoadConst(dst, idx));
            }
            Insn::CallMethod {
                dst,
                obj,
                name_idx,
                args_base,
                nargs,
            } => {
                let folded = (|| -> Option<Value> {
                    let obj_idx = *const_regs.get(&obj)?;
                    let obj_val = &consts[obj_idx as usize];
                    let obj_s = obj_val.as_str()?; // Only fold string receivers.
                    let method = names.get(name_idx as usize)?.as_str();
                    if !is_foldable_str_method(method) {
                        return None;
                    }
                    let mut arg_vals = Vec::with_capacity(nargs as usize);
                    for j in 0..nargs as u32 {
                        let arg_idx = *const_regs.get(&(args_base + j))?;
                        arg_vals.push(consts[arg_idx as usize].clone());
                    }
                    if exceeds_expanding_str_fold_cap(method, obj_s, &arg_vals) {
                        return None;
                    }
                    let result = pyrust_builtins::string::call(method, obj_val, &arg_vals).ok()?;
                    if matches!(
                        method,
                        "zfill" | "center" | "ljust" | "rjust" | "expandtabs" | "replace"
                    ) && result
                        .as_str()
                        .is_some_and(|s| s.len() > MAX_STR_FOLD_OUTPUT_BYTES)
                    {
                        return None;
                    }
                    // Exclude mutable containers to avoid aliasing the pool.
                    let immutable = matches!(
                        result.kind(),
                        ValueKind::Str(_)
                            | ValueKind::Bool(_)
                            | ValueKind::Int(_)
                            | ValueKind::Float(_)
                            | ValueKind::Tuple(_)
                    );
                    if immutable { Some(result) } else { None }
                })();

                if let Some(result) = folded
                    && let Ok(new_idx) = u16::try_from(consts.len())
                {
                    consts.push(result);
                    if dst >= num_locals {
                        const_regs.insert(dst, new_idx);
                    } else {
                        const_regs.remove(&dst);
                    }
                    out.push(Insn::LoadConst(dst, new_idx));
                } else {
                    const_regs.remove(&dst);
                    out.push(Insn::CallMethod {
                        dst,
                        obj,
                        name_idx,
                        args_base,
                        nargs,
                    });
                }
            }
            insn => {
                written_buf.clear();
                collect_writes(&insn, descs, &mut written_buf);
                for r in &written_buf {
                    const_regs.remove(r);
                }
                out.push(insn);
            }
        }
    }

    out
}
