// ─── Jump threading ────────────────────────────────────────────────────────────

use std::collections::HashSet;

use crate::bytecode::Insn;
use crate::optimizer::control_flow::insn_jump_off;

/// Thread chains of unconditional `Jump`s so that any jump whose target is
/// itself a `Jump` is redirected to the chain's final non-`Jump` destination.
/// Conditional jumps have only their taken-branch target threaded; the
/// fallthrough path is unchanged.  No instructions are removed in this pass.
///
/// Only **forward** `Jump`s (offset ≥ 0) are followed in the chain. Backward
/// jumps (loop back-edges, offset < 0) are treated as opaque non-`Jump`
/// instructions and terminate the chain, preserving the original loop edge.
pub(in crate::optimizer) fn pass_thread_jumps(mut insns: Vec<Insn>) -> Vec<Insn> {
    // Follow a chain of unconditional forward Jumps from `start`, returning the
    // index of the first instruction that is NOT an unconditional forward Jump.
    // The first 2 hops run inline with zero heap allocation; a visited-set is
    // allocated lazily only for chains longer than 2 hops to guard against cycles.
    fn follow(insns: &[Insn], start: usize) -> usize {
        let len = insns.len();
        let mut pc = start;
        let first = pc;
        if pc >= len {
            return pc;
        }
        match &insns[pc] {
            Insn::Jump(k) if *k >= 0 => pc = (pc as i64 + 1 + *k as i64) as usize,
            _ => return pc,
        }
        if pc >= len || pc == first {
            return pc;
        }
        let second = pc;
        match &insns[pc] {
            Insn::Jump(k) if *k >= 0 => pc = (pc as i64 + 1 + *k as i64) as usize,
            _ => return pc,
        }
        if pc >= len || pc == first || pc == second {
            return pc;
        }
        let mut seen = HashSet::new();
        seen.insert(first);
        seen.insert(second);
        loop {
            if pc >= len || !seen.insert(pc) {
                break;
            }
            match &insns[pc] {
                Insn::Jump(k) if *k >= 0 => pc = (pc as i64 + 1 + *k as i64) as usize,
                _ => break,
            }
        }
        pc
    }

    // Collect only jumps whose target is an unconditional forward Jump; when
    // none exist (the common case), `updates` stays empty with zero allocations
    // and `insns` is returned untouched.
    let len = insns.len();
    let mut updates: Vec<(usize, i32)> = Vec::new();
    for (i, insn) in insns.iter().enumerate() {
        if let Some(k) = insn_jump_off(insn) {
            let raw = (i as i64 + 1 + k as i64) as usize;
            if raw < len && matches!(insns[raw], Insn::Jump(next_k) if next_k >= 0) {
                let final_t = follow(&insns, raw);
                let new_off = (final_t as i64 - i as i64 - 1) as i32;
                if new_off != k {
                    updates.push((i, new_off));
                }
            }
        }
    }
    for (i, new_off) in updates {
        crate::bytecode::insn_meta::set_jump_offset(&mut insns[i], new_off);
    }
    insns
}
