//! Structural invariant verifier for [`FnCode`].
//!
//! Runs in debug builds at the end of `optimize_fn_code` (zero release-build
//! overhead) and in optimizer unit tests to catch jump-target, register-bound,
//! constant/name/cell/iter/descriptor/prototype pool, metadata-table, and
//! exception-handler-stack bugs immediately after codegen or optimization.
//!
//! All operand and metadata queries delegate to [`crate::bytecode::insn_meta`]
//! so there are zero duplicated `Insn` classification tables here.

use super::insn_meta::{
    InsnEffects, check_insn_desc, for_each_desc_const_idx, for_each_desc_iter_slot,
    for_each_desc_name_idx, for_each_desc_proto_idx, for_each_insn_cell_idx,
    for_each_insn_const_idx, for_each_insn_iter_slot, for_each_insn_name_idx, for_each_read,
    for_each_write, insn_effects, jump_offset,
};
use super::{CaptureSource, ColTable, EXC_NO_HANDLER, FnCode, Insn, MAX_FRAME_REGS};

/// Verify every structural invariant required by the VM on `code`.
///
/// Checks:
/// 1. Frame bounds: `num_locals <= num_regs <= MAX_FRAME_REGS` and
///    `own_cell_count <= cell_slots.len()`.
/// 2. Descriptor bounds & tag parity: every descriptor-backed instruction's
///    `DescIdx` is `< descs.len()` and points to the matching `InsnDesc`
///    variant.
/// 3. Register bounds: every register read or written by every instruction is
///    `< num_regs`.
/// 4. Jump target bounds: every PC-relative jump resolves inside
///    `0..=insns.len()`, and rotated `ForIterBack` / `ForIterBackInt` targets
///    satisfy their VM header/guard contracts.
/// 5. Pool bounds: every constant, name, cell-slot, iterator-slot, and
///    function-prototype index on every instruction, descriptor, and child
///    prototype capture plan is strictly within bounds.
/// 6. Metadata table parity: `lineno_table` and `col_table` entries have
///    strictly ascending PCs `< insns.len()`; `exc_table` is either empty or
///    parallel to `insns` with valid targets and no leftover `SetupExcept` /
///    `PopExcept`; `has_exc_handlers` is never falsely `false`.
/// 7. Exception-handler stack balance: when dynamic `SetupExcept` / `PopExcept`
///    instructions are present, the handler stack never underflows along any
///    reachable path from PC `0`.
pub(crate) fn validate_bytecode_invariants(code: &FnCode) -> Result<(), String> {
    validate_frame_bounds(code)?;
    validate_instructions(code)?;
    validate_descriptors(code)?;
    validate_proto_captures(code)?;
    validate_metadata_tables(code)?;
    validate_exception_handler_stacks(code)?;
    Ok(())
}

fn validate_frame_bounds(code: &FnCode) -> Result<(), String> {
    if code.num_locals > code.num_regs {
        return Err(format!(
            "frame register invariant violated: num_locals ({}) > num_regs ({})",
            code.num_locals, code.num_regs
        ));
    }
    if code.num_regs > MAX_FRAME_REGS {
        return Err(format!(
            "frame register limit exceeded: num_regs ({}) > MAX_FRAME_REGS ({})",
            code.num_regs, MAX_FRAME_REGS
        ));
    }
    if usize::from(code.own_cell_count) > code.cell_slots.len() {
        return Err(format!(
            "cell slot invariant violated: own_cell_count ({}) > cell_slots.len() ({})",
            code.own_cell_count,
            code.cell_slots.len()
        ));
    }
    Ok(())
}

fn validate_instructions(code: &FnCode) -> Result<(), String> {
    let insn_len = code.insns.len();
    let num_regs = code.num_regs;
    let consts_len = code.consts.len();
    let names_len = code.names.len();
    let cells_len = code.cell_slots.len();
    let num_iters = code.num_iters;

    for (pc, insn) in code.insns.iter().enumerate() {
        // 1. Validate descriptor index and variant before touching descriptor operands.
        if let Err(err) = check_insn_desc(insn, &code.descs) {
            return Err(format!("pc {pc}: {err}"));
        }

        // 2. Register reads and writes must stay within `0..num_regs`.
        let mut reg_err: Option<String> = None;
        for_each_read(insn, &code.descs, |reg| {
            if reg >= num_regs && reg_err.is_none() {
                reg_err = Some(format!(
                    "pc {pc}: read register r{reg} out of bounds (num_regs == {num_regs}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = reg_err {
            return Err(err);
        }
        for_each_write(insn, &code.descs, |reg| {
            if reg >= num_regs && reg_err.is_none() {
                reg_err = Some(format!(
                    "pc {pc}: write register r{reg} out of bounds (num_regs == {num_regs}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = reg_err {
            return Err(err);
        }

        // 3. Jump target bounds (`0..=insns.len()` per VM `vm_jump_pc` contract).
        if let Some(offset) = jump_offset(insn) {
            let target = pc as i64 + 1 + i64::from(offset);
            if target < 0 || target as usize > insn_len {
                return Err(format!(
                    "pc {pc}: jump offset {offset} resolves to out-of-bounds target {target} (insns.len() == {insn_len}) in {insn:?}"
                ));
            }
            let target_pc = target as usize;
            match insn {
                Insn::ForIterBack(..) => {
                    if target_pc == 0 || target_pc >= insn_len {
                        return Err(format!(
                            "pc {pc}: ForIterBack target {target_pc} must be in 1..{insn_len}"
                        ));
                    }
                }
                Insn::ForIterBackInt(dst, ..) => {
                    if target_pc == 0 || target_pc >= insn_len {
                        return Err(format!(
                            "pc {pc}: ForIterBackInt target {target_pc} must be in 1..{insn_len}"
                        ));
                    }
                    if !matches!(code.insns[target_pc], Insn::JumpIfNotInt(reg, _) if reg == *dst) {
                        return Err(format!(
                            "pc {pc}: ForIterBackInt target {target_pc} must be JumpIfNotInt(r{dst}, _), found {:?}",
                            code.insns[target_pc]
                        ));
                    }
                }
                _ => {}
            }
        }

        // 4. Direct pool indices carried on the instruction.
        let mut pool_err: Option<String> = None;
        for_each_insn_const_idx(insn, |idx| {
            if usize::from(idx) >= consts_len && pool_err.is_none() {
                pool_err = Some(format!(
                    "pc {pc}: const index {idx} out of bounds (consts.len() == {consts_len}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = pool_err {
            return Err(err);
        }

        for_each_insn_name_idx(insn, |idx| {
            if usize::from(idx) >= names_len && pool_err.is_none() {
                pool_err = Some(format!(
                    "pc {pc}: name index {idx} out of bounds (names.len() == {names_len}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = pool_err {
            return Err(err);
        }

        for_each_insn_cell_idx(insn, |idx| {
            if usize::from(idx) >= cells_len && pool_err.is_none() {
                pool_err = Some(format!(
                    "pc {pc}: cell index {idx} out of bounds (cell_slots.len() == {cells_len}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = pool_err {
            return Err(err);
        }

        for_each_insn_iter_slot(insn, |slot| {
            if slot >= num_iters && pool_err.is_none() {
                pool_err = Some(format!(
                    "pc {pc}: iter slot {slot} out of bounds (num_iters == {num_iters}) in {insn:?}"
                ));
            }
        });
        if let Some(err) = pool_err {
            return Err(err);
        }
    }

    Ok(())
}

fn validate_descriptors(code: &FnCode) -> Result<(), String> {
    let consts_len = code.consts.len();
    let names_len = code.names.len();
    let num_iters = code.num_iters;
    let protos_len = code.fn_protos.len();

    for (desc_idx, desc) in code.descs.iter().enumerate() {
        let mut err: Option<String> = None;
        for_each_desc_const_idx(desc, |idx| {
            if usize::from(idx) >= consts_len && err.is_none() {
                err = Some(format!(
                    "desc[{desc_idx}]: const index {idx} out of bounds (consts.len() == {consts_len})"
                ));
            }
        });
        if let Some(e) = err {
            return Err(e);
        }

        for_each_desc_name_idx(desc, |idx| {
            if usize::from(idx) >= names_len && err.is_none() {
                err = Some(format!(
                    "desc[{desc_idx}]: name index {idx} out of bounds (names.len() == {names_len})"
                ));
            }
        });
        if let Some(e) = err {
            return Err(e);
        }

        for_each_desc_iter_slot(desc, |slot| {
            if slot >= num_iters && err.is_none() {
                err = Some(format!(
                    "desc[{desc_idx}]: iter slot {slot} out of bounds (num_iters == {num_iters})"
                ));
            }
        });
        if let Some(e) = err {
            return Err(e);
        }

        for_each_desc_proto_idx(desc, |proto_idx| {
            if usize::from(proto_idx) >= protos_len && err.is_none() {
                err = Some(format!(
                    "desc[{desc_idx}]: proto index {proto_idx} out of bounds (fn_protos.len() == {protos_len})"
                ));
            }
        });
        if let Some(e) = err {
            return Err(e);
        }
    }

    Ok(())
}

fn validate_proto_captures(code: &FnCode) -> Result<(), String> {
    let cells_len = code.cell_slots.len();
    for (proto_idx, proto) in code.fn_protos.iter().enumerate() {
        for &capture in &proto.closure_capture_map {
            let CaptureSource::EnclosingCell(cell_idx) = capture;
            if usize::from(cell_idx) >= cells_len {
                return Err(format!(
                    "fn_protos[{proto_idx}]: closure capture cell index {cell_idx} out of bounds (cell_slots.len() == {cells_len})"
                ));
            }
        }
    }
    Ok(())
}

fn validate_metadata_tables(code: &FnCode) -> Result<(), String> {
    let insn_len = code.insns.len();

    // `lineno_table`: strictly ascending `start_pc`, each `< insns.len()`.
    let mut prev_line_pc: Option<u32> = None;
    for &(start_pc, _line) in code.lineno_table.runs() {
        if (start_pc as usize) >= insn_len {
            return Err(format!(
                "lineno_table run start_pc {start_pc} out of bounds (insns.len() == {insn_len})"
            ));
        }
        if let Some(prev) = prev_line_pc
            && start_pc <= prev
        {
            return Err(format!(
                "lineno_table runs are not strictly ascending: {prev} followed by {start_pc}"
            ));
        }
        prev_line_pc = Some(start_pc);
    }

    // `col_table`: strictly ascending `pc`, each `< insns.len()`.
    let check_col_pcs = |pcs: &mut dyn Iterator<Item = u32>| -> Result<(), String> {
        let mut prev_pc: Option<u32> = None;
        for pc in pcs {
            if (pc as usize) >= insn_len {
                return Err(format!(
                    "col_table entry pc {pc} out of bounds (insns.len() == {insn_len})"
                ));
            }
            if let Some(prev) = prev_pc
                && pc <= prev
            {
                return Err(format!(
                    "col_table entries are not strictly ascending: {prev} followed by {pc}"
                ));
            }
            prev_pc = Some(pc);
        }
        Ok(())
    };
    match &code.col_table {
        ColTable::Empty => {}
        ColTable::Compact(entries) => {
            check_col_pcs(&mut entries.iter().map(|&(pc, _)| pc))?;
        }
        ColTable::Wide(entries) => {
            check_col_pcs(&mut entries.iter().map(|&(pc, _)| pc))?;
        }
    }

    // `exc_table` and `has_exc_handlers` parity.
    let has_setup_except = code
        .insns
        .iter()
        .any(|insn| matches!(insn, Insn::SetupExcept(_)));
    let has_pop_except = code
        .insns
        .iter()
        .any(|insn| matches!(insn, Insn::PopExcept));

    if !code.exc_table.is_empty() {
        if code.exc_table.len() != insn_len {
            return Err(format!(
                "exc_table length mismatch: exc_table.len() ({}) != insns.len() ({insn_len})",
                code.exc_table.len()
            ));
        }
        if has_setup_except || has_pop_except {
            return Err(
                "non-empty zero-cost exc_table must not coexist with SetupExcept/PopExcept instructions"
                    .to_string(),
            );
        }
        for (pc, &target) in code.exc_table.iter().enumerate() {
            if target != EXC_NO_HANDLER && (target as usize) > insn_len {
                return Err(format!(
                    "exc_table[{pc}] handler target {target} out of bounds (insns.len() == {insn_len})"
                ));
            }
        }
    }

    let has_real_table_handler = code
        .exc_table
        .iter()
        .any(|&target| target != EXC_NO_HANDLER);
    if !code.has_exc_handlers && (has_real_table_handler || has_setup_except) {
        return Err(
            "has_exc_handlers is false despite active exc_table handlers or SetupExcept instructions"
                .to_string(),
        );
    }

    Ok(())
}

fn validate_exception_handler_stacks(code: &FnCode) -> Result<(), String> {
    let n = code.insns.len();
    if n == 0
        || !code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_) | Insn::PopExcept))
    {
        return Ok(());
    }

    // Track the minimum reachable handler-stack depth at each PC. Propagating
    // strictly smaller depths converges cleanly even in loops and catches any
    // reachable path that underflows the handler stack at `PopExcept`.
    let mut min_depth: Vec<Option<usize>> = vec![None; n];
    let mut work: Vec<usize> = Vec::new();
    min_depth[0] = Some(0);
    work.push(0);

    let push_state =
        |min_depth: &mut [Option<usize>], work: &mut Vec<usize>, target: usize, depth: usize| {
            if target >= min_depth.len() {
                return;
            }
            if min_depth[target].is_none_or(|prev| depth < prev) {
                min_depth[target] = Some(depth);
                work.push(target);
            }
        };

    while let Some(pc) = work.pop() {
        let depth = min_depth[pc].expect("queued PC must be reachable");
        let target_of = |offset: i32| -> usize { (pc as i64 + 1 + i64::from(offset)) as usize };

        match &code.insns[pc] {
            Insn::SetupExcept(offset) => {
                let handler = target_of(*offset);
                push_state(&mut min_depth, &mut work, pc + 1, depth + 1);
                push_state(&mut min_depth, &mut work, handler, depth);
            }
            Insn::PopExcept => {
                if depth == 0 {
                    return Err(format!(
                        "PopExcept at pc {pc} underflows empty exception-handler stack"
                    ));
                }
                push_state(&mut min_depth, &mut work, pc + 1, depth - 1);
            }
            Insn::Jump(offset) => {
                push_state(&mut min_depth, &mut work, target_of(*offset), depth);
            }
            Insn::ForIterBackInt(_, _, offset) => {
                let target = target_of(*offset);
                push_state(&mut min_depth, &mut work, target, depth);
                push_state(&mut min_depth, &mut work, target + 1, depth);
                push_state(&mut min_depth, &mut work, pc + 1, depth);
            }
            insn if insn_effects(insn).contains(InsnEffects::TERMINATOR) => {}
            insn => {
                if let Some(offset) = jump_offset(insn) {
                    push_state(&mut min_depth, &mut work, target_of(offset), depth);
                }
                push_state(&mut min_depth, &mut work, pc + 1, depth);
            }
        }
    }

    Ok(())
}
