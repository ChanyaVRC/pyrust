//! Dominator-tree-scoped Global Value Numbering / Common Subexpression
//! Elimination (`mir_cse`).
//!
//! Walks basic blocks in dominator-tree DFS preorder, deduplicating strictly
//! pure, proven non-raising SSA expressions (`Const`, type-proven non-raising
//! `BinOp`, and type-proven non-raising `UnaryOp`) across dominated blocks.
//! Matches are replaced with `MirOp::Copy(prev_val)` so [`super::mir_copy_prop`]
//! eliminates them cleanly.

use std::collections::HashMap;

use crate::ast::{BinaryOp, UnaryOp};

use super::super::ir::{
    BlockId, MirBlock, MirFn, MirOp, MirType, Val, is_proven_non_raising_binop,
    is_proven_non_raising_unary,
};
use super::super::verify::DominatorTree;
use super::MirPipelineCtx;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum GvnKey {
    BinOp(BinaryOp, Val, Val),
    UnaryOp(UnaryOp, Val),
}

fn gvn_key_for_op(op: &MirOp, types: &[MirType]) -> Option<GvnKey> {
    // Deliberately do NOT CSE `MirOp::Const`: cheap constants are fused into
    // `BinOpImm` / `BinOpConst` / `CmpJump*Const` by the bytecode backend, and
    // deduplicating them across blocks extends register live ranges and blocks
    // immediate fusion.
    match op {
        MirOp::BinOp {
            op,
            lhs,
            rhs,
            is_inplace: false,
        } => {
            let lt = &types[lhs.0 as usize];
            let rt = &types[rhs.0 as usize];
            if !is_proven_non_raising_binop(*op, lt, rt) {
                return None;
            }
            // Canonicalize commutative operations on exact integers.
            let (a, b) = if lt.is_int()
                && rt.is_int()
                && matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Mul
                        | BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                ) {
                if lhs.0 <= rhs.0 {
                    (*lhs, *rhs)
                } else {
                    (*rhs, *lhs)
                }
            } else {
                (*lhs, *rhs)
            };
            Some(GvnKey::BinOp(*op, a, b))
        }
        MirOp::UnaryOp { op, arg } => {
            let at = &types[arg.0 as usize];
            if !is_proven_non_raising_unary(*op, at) {
                return None;
            }
            Some(GvnKey::UnaryOp(*op, *arg))
        }
        _ => None,
    }
}

/// Dominator-tree-scoped GVN / CSE over pure, proven non-raising SSA ops.
#[allow(dead_code)]
pub fn mir_cse(func: &mut MirFn) {
    if func.blocks.is_empty() {
        return;
    }
    let mut ctx = MirPipelineCtx::new();
    ctx.ensure_types(func);
    run_cse(func, &mut ctx);
}

/// Internal CSE pass reusing cached `val_types` and `DominatorTree` from
/// [`MirPipelineCtx`]. Returns `true` if any expression was deduplicated.
pub(super) fn run_cse(func: &mut MirFn, ctx: &mut MirPipelineCtx) -> bool {
    if func.blocks.is_empty() {
        return false;
    }

    // CSE can only deduplicate if at least two non-inplace `BinOp` or `UnaryOp`
    // instructions define SSA values.
    let mut candidate_count = 0usize;
    'count: for block in &func.blocks {
        for inst in &block.instrs {
            if inst.def.is_some()
                && matches!(
                    inst.op,
                    MirOp::BinOp {
                        is_inplace: false,
                        ..
                    } | MirOp::UnaryOp { .. }
                )
            {
                candidate_count += 1;
                if candidate_count >= 2 {
                    break 'count;
                }
            }
        }
    }
    if candidate_count < 2 {
        return false;
    }

    ctx.ensure_types(func);

    let mut table: HashMap<GvnKey, Val> = HashMap::new();
    let mut changed = false;

    if func.blocks.len() == 1 {
        let bi = func.entry.0 as usize;
        let types = &func.val_types;
        for inst in &mut func.blocks[bi].instrs {
            let Some(def) = inst.def else {
                continue;
            };
            if let Some(key) = gvn_key_for_op(&inst.op, types) {
                if let Some(&prev_val) = table.get(&key) {
                    inst.op = MirOp::Copy(prev_val);
                    changed = true;
                } else {
                    table.insert(key, def);
                }
            }
        }
        return changed;
    }

    let dom = ctx.dom(func);

    fn walk(
        bb: BlockId,
        blocks: &mut [MirBlock],
        dom: &DominatorTree,
        types: &[MirType],
        table: &mut HashMap<GvnKey, Val>,
        changed: &mut bool,
    ) {
        let mut inserted: Vec<GvnKey> = Vec::new();
        let bi = bb.0 as usize;
        for inst in &mut blocks[bi].instrs {
            let Some(def) = inst.def else {
                continue;
            };
            if let Some(key) = gvn_key_for_op(&inst.op, types) {
                if let Some(&prev_val) = table.get(&key) {
                    inst.op = MirOp::Copy(prev_val);
                    *changed = true;
                } else {
                    table.insert(key.clone(), def);
                    inserted.push(key);
                }
            }
        }

        for &child in &dom.children[bi] {
            walk(child, blocks, dom, types, table, changed);
        }

        for key in inserted {
            table.remove(&key);
        }
    }

    walk(
        func.entry,
        &mut func.blocks,
        dom,
        &func.val_types,
        &mut table,
        &mut changed,
    );
    changed
}
