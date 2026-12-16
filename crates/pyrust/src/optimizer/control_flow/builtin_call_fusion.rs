// ─── Peephole fusion for global unary builtins & `isinstance` (#4163) ────────

#[inline]
fn unary_builtin_expected_tag(name: &str) -> Option<u8> {
    match name {
        "abs" => Some(Insn::UNARY_BUILTIN_ABS),
        "len" => Some(Insn::UNARY_BUILTIN_LEN),
        "id" => Some(Insn::UNARY_BUILTIN_ID),
        "bool" => Some(Insn::UNARY_BUILTIN_BOOL),
        "ord" => Some(Insn::UNARY_BUILTIN_ORD),
        "chr" => Some(Insn::UNARY_BUILTIN_CHR),
        "str" => Some(Insn::UNARY_BUILTIN_STR),
        _ => None,
    }
}

/// Returns `true` when temp register `r` (`>= num_locals`) is provably dead on
/// every path strictly after `after_pc`.
///
/// Unlike `type_is_temp_dead_after`, this also recognizes straight-line
/// unconditional overwrites of a temp that happens to escape elsewhere in the
/// function (e.g., SSA phi-copy temp reused after a fused call via
/// `Move(r, dst)`), as long as no read, jump target, control-flow branch, or
/// guarded raising instruction precedes the overwrite.
#[allow(clippy::too_many_arguments)]
fn builtin_fusion_temp_dead_after(
    insns: &[Insn],
    descs: &[InsnDesc],
    is_jump_target: &[bool],
    escaping_temps: &TempBitset,
    exc_table: &[u32],
    num_locals: u32,
    after_pc: usize,
    r: u32,
) -> bool {
    if r < num_locals {
        return false;
    }
    let escapes = escaping_temps.contains((r - num_locals) as usize);
    for idx in (after_pc + 1)..insns.len() {
        if is_jump_target[idx] {
            return !escapes;
        }
        if insn_reads_reg(&insns[idx], descs, r) {
            return false;
        }
        if escapes
            && (is_control_flow(&insns[idx])
                || (insn_may_raise(&insns[idx])
                    && !exc_table.is_empty()
                    && exc_table[idx] != crate::bytecode::EXC_NO_HANDLER))
        {
            return false;
        }
        if !matches!(
            insns[idx],
            Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            let mut killed = false;
            for_each_write(&insns[idx], descs, |w| {
                if w == r {
                    killed = true;
                }
            });
            if killed {
                return true;
            }
        }
        if is_terminator(&insns[idx])
            || matches!(insns[idx], Insn::Jump(_) | Insn::RaiseExceptStarResidual(_))
        {
            return !escapes;
        }
    }
    !escapes
}

#[inline]
fn builtin_fusion_interior_ok(
    start: usize,
    end: usize,
    is_jump_target: &[bool],
    exc_table: &[u32],
    lineno_table: &[u32],
) -> bool {
    for k in (start + 1)..=end {
        if is_jump_target[k] {
            return false;
        }
        if !exc_table.is_empty() && exc_table[k] != exc_table[start] {
            return false;
        }
        if !lineno_table.is_empty() && lineno_table[k] != lineno_table[start] {
            return false;
        }
    }
    true
}

/// Fuse global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`, `chr`,
/// `str`) into [`Insn::CallGlobalUnary`] and global `isinstance(x, T0)` /
/// `isinstance(x, (T0, T1))` calls into [`Insn::IsInstanceGlobal`] (#4163).
///
/// Runs right after `pass_type_is_fusion` (with finalized `exc_table`,
/// `lineno_table`, and `col_table`) and before `pass_rotate_for_loops` so:
/// - Exact same-line, same-exception-handler, and no-interior-jump-target
///   checks guarantee 100% CPython traceback line and handler parity.
/// - Compaction updates jump offsets, `exc_table`, `lineno_table`, and
///   `col_table` in lockstep.
/// - Subsequent `pass_rotate_for_loops` still rotates enclosing `for` loops.
fn pass_builtin_call_fusion(
    mut insns: Vec<Insn>,
    descs: &[InsnDesc],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    lineno_table: &mut Vec<u32>,
    col_table: &mut Vec<crate::ast::CaretSpan>,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 2 {
        return insns;
    }
    // Same dynamic-handler bail guard as `pass_type_is_fusion` / `pass_rotate_for_loops`.
    if exc_table.is_empty()
        && insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_)))
    {
        return insns;
    }
    if !names.iter().any(|name| {
        name.as_str() == "isinstance" || unary_builtin_expected_tag(name.as_str()).is_some()
    }) {
        return insns;
    }

    // Collect every branch target and exception-handler target, plus slow
    // deopt targets of `JumpIfNotBuiltinLen` / `LenSeqOrExit` (which only run
    // when `len` was already rejected as non-builtin or non-sequence).
    let mut is_jump_target = vec![false; n + 1];
    let mut is_len_deopt_target = vec![false; n + 1];
    is_jump_target[0] = true;
    for (idx, insn) in insns.iter().enumerate() {
        if let Some(off) = insn_jump_off(insn) {
            let target = (idx as i64 + 1 + i64::from(off)) as usize;
            if target <= n {
                is_jump_target[target] = true;
                if matches!(insn, Insn::JumpIfNotBuiltinLen(..) | Insn::LenSeqOrExit(..)) {
                    is_len_deopt_target[target] = true;
                }
            }
        }
    }
    for &handler in exc_table.iter() {
        if handler != crate::bytecode::EXC_NO_HANDLER && (handler as usize) <= n {
            is_jump_target[handler as usize] = true;
        }
    }

    // Block-local temp liveness: identify temp registers that may escape across
    // a control-flow or exception edge.
    let mut defined_temps = TempBitset::new();
    let mut escaping_temps = TempBitset::new();
    for (idx, insn) in insns.iter().enumerate() {
        if is_jump_target[idx] {
            defined_temps.clear();
        }
        for_each_read(insn, descs, |r| {
            if r >= num_locals && !defined_temps.contains((r - num_locals) as usize) {
                escaping_temps.insert((r - num_locals) as usize);
            }
        });
        if !matches!(
            insn,
            Insn::DeleteLocal(..) | Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            for_each_write(insn, descs, |w| {
                if w >= num_locals {
                    defined_temps.insert((w - num_locals) as usize);
                }
            });
        }
        if is_terminator(insn) || matches!(insn, Insn::Jump(_) | Insn::RaiseExceptStarResidual(_)) {
            defined_temps.clear();
        }
    }

    let mut keep = vec![true; n];
    let mut fused_any = false;
    let mut i = 0usize;
    while i + 1 < n {
        let Insn::LoadGlobal(fn_reg, fn_name_idx) = insns[i] else {
            i += 1;
            continue;
        };
        let Some(fn_name) = names.get(fn_name_idx as usize).map(|s| s.as_str()) else {
            i += 1;
            continue;
        };

        let temp_dead = |end_idx: usize, dst: u32, r: u32| -> bool {
            r == dst
                || builtin_fusion_temp_dead_after(
                    &insns,
                    descs,
                    &is_jump_target,
                    &escaping_temps,
                    exc_table,
                    num_locals,
                    end_idx,
                    r,
                )
        };

        let matched: Option<(usize, Insn)> = if fn_name == "isinstance" {
            // Shape IT1 (8 insns):
            //   LoadGlobal(fn_reg, isinstance)
            //   LoadGlobal(t_base, T0)
            //   LoadGlobal(t_base + 1, T1)
            //   BuildTuple(tup_reg, t_base, 2)
            //   Move(call_reg, fn_reg)
            //   Move(call_reg + 1, arg)
            //   Move(call_reg + 2, tup_reg)
            //   Call(call_reg, 2)
            if i + 7 < n
                && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 1]
                && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 2]
                && t_base2 == t_base + 1
                && t1_idx != u16::MAX
                && let Insn::BuildTuple(tup_reg, b_base, 2) = insns[i + 3]
                && b_base == t_base
                && let Insn::Move(call_reg, m_fn) = insns[i + 4]
                && m_fn == fn_reg
                && let Insn::Move(arg_dst, arg) = insns[i + 5]
                && arg_dst == call_reg + 1
                && let Insn::Move(tup_dst, m_tup) = insns[i + 6]
                && tup_dst == call_reg + 2
                && m_tup == tup_reg
                && matches!(insns[i + 7], Insn::Call(c, 2) if c == call_reg)
                && t_base != fn_reg
                && t_base2 != fn_reg
                && tup_reg != fn_reg
                && tup_reg != call_reg
                && tup_reg != call_reg + 1
                && arg != fn_reg
                && arg != t_base
                && arg != t_base2
                && arg != tup_reg
                && arg != call_reg
                && builtin_fusion_interior_ok(i, i + 7, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 7, call_reg, fn_reg)
                && temp_dead(i + 7, call_reg, t_base)
                && temp_dead(i + 7, call_reg, t_base2)
                && temp_dead(i + 7, call_reg, tup_reg)
                && temp_dead(i + 7, call_reg, call_reg + 1)
                && temp_dead(i + 7, call_reg, call_reg + 2)
            {
                Some((
                    i + 7,
                    Insn::IsInstanceGlobal {
                        dst: call_reg,
                        arg,
                        fn_name_idx,
                        t0_idx,
                        t1_idx,
                    },
                ))
            } else if i + 5 < n
                && let Insn::Move(arg_dst, arg) = insns[i + 1]
                && arg_dst == fn_reg + 1
                && arg != fn_reg
                && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 2]
                && t_base != fn_reg
                && t_base != fn_reg + 1
                && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 3]
                && t_base2 == t_base + 1
                && t_base2 != fn_reg
                && t_base2 != fn_reg + 1
                && t1_idx != u16::MAX
                && let Insn::BuildTuple(tup_dst, b_base, 2) = insns[i + 4]
                && tup_dst == fn_reg + 2
                && b_base == t_base
                && matches!(insns[i + 5], Insn::Call(c, 2) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 5, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 5, fn_reg, t_base)
                && temp_dead(i + 5, fn_reg, t_base2)
                && temp_dead(i + 5, fn_reg, fn_reg + 1)
                && temp_dead(i + 5, fn_reg, fn_reg + 2)
            {
                // Shape IT2a (6 insns): Move arg before LoadGlobal T0/T1 + BuildTuple.
                Some((
                    i + 5,
                    Insn::IsInstanceGlobal {
                        dst: fn_reg,
                        arg,
                        fn_name_idx,
                        t0_idx,
                        t1_idx,
                    },
                ))
            } else if i + 5 < n
                && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 1]
                && t_base != fn_reg
                && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 2]
                && t_base2 == t_base + 1
                && t_base2 != fn_reg
                && t1_idx != u16::MAX
                && let Insn::BuildTuple(tup_dst, b_base, 2) = insns[i + 3]
                && tup_dst == fn_reg + 2
                && b_base == t_base
                && let Insn::Move(arg_dst, arg) = insns[i + 4]
                && arg_dst == fn_reg + 1
                && arg != fn_reg
                && arg != t_base
                && arg != t_base2
                && arg != fn_reg + 2
                && matches!(insns[i + 5], Insn::Call(c, 2) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 5, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 5, fn_reg, t_base)
                && temp_dead(i + 5, fn_reg, t_base2)
                && temp_dead(i + 5, fn_reg, fn_reg + 1)
                && temp_dead(i + 5, fn_reg, fn_reg + 2)
            {
                // Shape IT2b (6 insns): LoadGlobal T0/T1 + BuildTuple before Move arg.
                Some((
                    i + 5,
                    Insn::IsInstanceGlobal {
                        dst: fn_reg,
                        arg,
                        fn_name_idx,
                        t0_idx,
                        t1_idx,
                    },
                ))
            } else if i + 3 < n
                && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 1]
                && t0_reg == fn_reg + 2
                && let Insn::Move(arg_dst, arg) = insns[i + 2]
                && arg_dst == fn_reg + 1
                && arg != fn_reg
                && arg != fn_reg + 2
                && matches!(insns[i + 3], Insn::Call(c, 2) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 3, fn_reg, fn_reg + 1)
                && temp_dead(i + 3, fn_reg, fn_reg + 2)
            {
                // Shape I1 (4 insns): LoadGlobal isinstance; LoadGlobal T0; Move arg; Call 2.
                Some((
                    i + 3,
                    Insn::IsInstanceGlobal {
                        dst: fn_reg,
                        arg,
                        fn_name_idx,
                        t0_idx,
                        t1_idx: u16::MAX,
                    },
                ))
            } else if i + 3 < n
                && let Insn::Move(arg_dst, arg) = insns[i + 1]
                && arg_dst == fn_reg + 1
                && arg != fn_reg
                && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 2]
                && t0_reg == fn_reg + 2
                && matches!(insns[i + 3], Insn::Call(c, 2) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 3, fn_reg, fn_reg + 1)
                && temp_dead(i + 3, fn_reg, fn_reg + 2)
            {
                // Shape I2 (4 insns): LoadGlobal isinstance; Move arg; LoadGlobal T0; Call 2.
                Some((
                    i + 3,
                    Insn::IsInstanceGlobal {
                        dst: fn_reg,
                        arg,
                        fn_name_idx,
                        t0_idx,
                        t1_idx: u16::MAX,
                    },
                ))
            } else if i + 2 < n
                && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 1]
                && t0_reg == fn_reg + 2
                && matches!(insns[i + 2], Insn::Call(c, 2) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 2, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 2, fn_reg, fn_reg + 2)
            {
                // Shape I3 (3 insns): arg already materialized in `fn_reg + 1`.
                Some((
                    i + 2,
                    Insn::IsInstanceGlobal {
                        dst: fn_reg,
                        arg: fn_reg + 1,
                        fn_name_idx,
                        t0_idx,
                        t1_idx: u16::MAX,
                    },
                ))
            } else {
                None
            }
        } else if let Some(expected_tag) = unary_builtin_expected_tag(fn_name)
            && !(expected_tag == Insn::UNARY_BUILTIN_LEN && is_len_deopt_target[i])
        {
            if i + 2 < n
                && let Insn::Move(arg_dst, arg) = insns[i + 1]
                && arg_dst == fn_reg + 1
                && arg != fn_reg
                && matches!(insns[i + 2], Insn::Call(c, 1) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 2, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 2, fn_reg, fn_reg + 1)
            {
                // Shape U1 (3 insns): LoadGlobal f; Move arg; Call 1.
                Some((
                    i + 2,
                    Insn::CallGlobalUnary {
                        dst: fn_reg,
                        arg,
                        name_idx: fn_name_idx,
                        expected_tag,
                    },
                ))
            } else if matches!(insns[i + 1], Insn::Call(c, 1) if c == fn_reg)
                && builtin_fusion_interior_ok(i, i + 1, &is_jump_target, exc_table, lineno_table)
            {
                // Shape U2 (2 insns): arg already in `fn_reg + 1`.
                Some((
                    i + 1,
                    Insn::CallGlobalUnary {
                        dst: fn_reg,
                        arg: fn_reg + 1,
                        name_idx: fn_name_idx,
                        expected_tag,
                    },
                ))
            } else if i + 3 < n
                && let Insn::Move(call_reg, m_fn) = insns[i + 1]
                && m_fn == fn_reg
                && let Insn::Move(arg_dst, arg) = insns[i + 2]
                && arg_dst == call_reg + 1
                && arg != fn_reg
                && arg != call_reg
                && matches!(insns[i + 3], Insn::Call(c, 1) if c == call_reg)
                && builtin_fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, lineno_table)
                && temp_dead(i + 3, call_reg, fn_reg)
                && temp_dead(i + 3, call_reg, call_reg + 1)
            {
                // Shape U3 (4 insns): LoadGlobal fn_reg; Move call_reg; Move arg; Call 1.
                Some((
                    i + 3,
                    Insn::CallGlobalUnary {
                        dst: call_reg,
                        arg,
                        name_idx: fn_name_idx,
                        expected_tag,
                    },
                ))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((end_idx, fused_insn)) = matched {
            for k in keep.iter_mut().take(end_idx).skip(i) {
                *k = false;
            }
            insns[end_idx] = fused_insn;
            fused_any = true;
            i = end_idx + 1;
        } else {
            i += 1;
        }
    }

    if !fused_any {
        return insns;
    }

    // Build old→new index map matching `compact()` so `exc_table`,
    // `lineno_table`, and `col_table` stay 1:1 with the compacted stream.
    let mut to_new = vec![0usize; n + 1];
    let mut cnt = 0usize;
    for idx in 0..n {
        to_new[idx] = cnt;
        if keep[idx] {
            cnt += 1;
        }
    }
    to_new[n] = cnt;

    if !exc_table.is_empty() {
        let mut new_exc = Vec::with_capacity(cnt);
        for (idx, &handler) in exc_table.iter().enumerate() {
            if keep[idx] {
                let remapped = if handler == crate::bytecode::EXC_NO_HANDLER {
                    handler
                } else {
                    to_new[handler as usize] as u32
                };
                new_exc.push(remapped);
            }
        }
        *exc_table = new_exc;
    }
    if !lineno_table.is_empty() {
        let mut new_lines = Vec::with_capacity(cnt);
        for (idx, &line) in lineno_table.iter().enumerate() {
            if keep[idx] {
                new_lines.push(line);
            }
        }
        *lineno_table = new_lines;
    }
    if !col_table.is_empty() {
        let mut new_cols = Vec::with_capacity(cnt);
        for (idx, &col) in col_table.iter().enumerate() {
            if keep[idx] {
                new_cols.push(col);
            }
        }
        *col_table = new_cols;
    }

    compact(insns, &keep)
}
