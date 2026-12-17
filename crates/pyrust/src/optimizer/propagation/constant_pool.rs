// ─── Constant-pool compaction ─────────────────────────────────────────────────

use crate::bytecode::{DescIdx, Insn, InsnDesc};
use crate::value::Value;

/// Compact the descriptor side-table to only entries still referenced by
/// `insns`, rewriting every instruction's [`DescIdx`] accordingly.
pub(in crate::optimizer) fn pass_compact_descs(
    mut insns: Vec<Insn>,
    descs: Vec<InsnDesc>,
) -> (Vec<Insn>, Vec<InsnDesc>) {
    if descs.is_empty() {
        return (insns, descs);
    }
    let old_len = descs.len();
    let mut used = vec![false; old_len];
    for insn in &insns {
        if let Some(idx) = crate::bytecode::insn_meta::desc_idx(insn)
            && (idx as usize) < old_len
        {
            used[idx as usize] = true;
        }
    }
    if used.iter().all(|&u| u) {
        return (insns, descs);
    }
    let mut old_to_new: Vec<Option<DescIdx>> = vec![None; old_len];
    let mut new_descs: Vec<InsnDesc> = Vec::with_capacity(used.iter().filter(|&&u| u).count());
    for (old_idx, desc) in descs.into_iter().enumerate() {
        if used[old_idx] {
            old_to_new[old_idx] = Some(new_descs.len() as DescIdx);
            new_descs.push(desc);
        }
    }
    for insn in &mut insns {
        if let Some(old_idx) = crate::bytecode::insn_meta::desc_idx(insn) {
            let new_idx =
                old_to_new[old_idx as usize].expect("referenced desc must have new index");
            crate::bytecode::insn_meta::set_desc_idx(insn, new_idx);
        }
    }
    (insns, new_descs)
}

/// Remove unreferenced entries from the constant pool and rewrite every
/// instruction-side and descriptor-side index through the resulting old-to-new map.
///
/// Assumes `pass_compact_descs` has already run so every entry in `descs` is
/// live and visited exactly once.
///
/// Reference: CPython `flowgraph.c` `remove_unused_consts()`.
pub(in crate::optimizer) fn pass_compact_consts(
    mut insns: Vec<Insn>,
    descs: &mut [InsnDesc],
    consts: Vec<Value>,
) -> (Vec<Insn>, Vec<Value>) {
    let old_len = consts.len();
    if old_len == 0 {
        return (insns, consts);
    }

    // Step 1: collect referenced indices.
    let mut used = vec![false; old_len];
    let mut mark = |idx: u16| {
        if (idx as usize) < used.len() {
            used[idx as usize] = true;
        }
    };
    for insn in &insns {
        crate::bytecode::insn_meta::for_each_insn_const_idx(insn, &mut mark);
    }
    for desc in descs.iter() {
        crate::bytecode::insn_meta::for_each_desc_const_idx(desc, &mut mark);
    }

    // Early exit if every entry is still referenced.
    if used.iter().all(|&u| u) {
        return (insns, consts);
    }

    // Step 2: build remap table.
    let mut old_to_new: Vec<Option<u16>> = vec![None; old_len];
    let mut new_consts: Vec<Value> = Vec::with_capacity(used.iter().filter(|&&u| u).count());
    for (old_idx, val) in consts.into_iter().enumerate() {
        if used[old_idx] {
            old_to_new[old_idx] = Some(
                u16::try_from(new_consts.len())
                    .expect("u16-indexed instructions reference at most 65536 constants"),
            );
            new_consts.push(val);
        }
    }

    // Step 3: rewrite constant indices in instructions and descriptors.
    crate::bytecode::insn_meta::remap_const_indices(&mut insns, descs, |c| {
        old_to_new[c as usize].expect("referenced const must have new index")
    });

    (insns, new_consts)
}
