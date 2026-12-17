// ─── Dead code elimination ─────────────────────────────────────────────────────

use crate::bytecode::Insn;
use crate::optimizer::control_flow::{BytecodeCtx, SourceLocs, compact_with_locs, insn_jump_off};
use crate::optimizer::effects::{debug_assert_no_late_stage_insns, is_terminator};

/// Remove instructions that are unreachable from `pc = 0`.
/// Uses a BFS reachability pass that follows all possible instruction successors
/// (both fallthrough and jump targets, including exception handler targets).
pub(in crate::optimizer) fn pass_dead_code(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    debug_assert_no_late_stage_insns(&insns, "pass_dead_code");
    let n = insns.len();
    // A single-block stream has no jump or early terminator before `n - 1`, so
    // every instruction `0..n` is reachable by fallthrough from `pc = 0`.
    if n == 0 || !ctx.has_multi_block(&insns) {
        return insns;
    }
    let mut reachable = vec![false; n];
    let mut queue = vec![0usize];

    while let Some(pc) = queue.pop() {
        if pc >= n || reachable[pc] {
            continue;
        }
        reachable[pc] = true;

        let jt = |k: i32| (pc as i64 + 1 + k as i64) as usize;

        match &insns[pc] {
            Insn::Jump(k) => queue.push(jt(*k)),
            insn if is_terminator(insn) => {}
            insn => {
                queue.push(pc + 1);
                if let Some(k) = insn_jump_off(insn) {
                    queue.push(jt(k));
                    if matches!(insn, Insn::ForIterBackInt(..)) {
                        queue.push(jt(k) + 1);
                    }
                }
            }
        }
    }

    let out = compact_with_locs(insns, locs, &reachable);
    if out.len() != n {
        ctx.invalidate_cfg();
    }
    out
}
