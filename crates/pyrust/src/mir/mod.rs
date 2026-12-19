//! SSA-based Mid-Level IR (MIR) between AST/compilation and register bytecode
//! (issue #457).
//!
//! Architecture:
//! - [`ir`]: SSA value/block/op/terminator schema and [`MirType`] provenance lattice
//! - [`verify`]: Dominator tree + single-assignment / dominance / CFG verifier
//! - [`print`]: Clean Cranelift-style textual IR pretty-printer (`--emit mir`)
//! - [`ssa`]: CFG construction and Cytron-style SSA promotion (`FnCode` -> `MirFn`)
//! - [`passes`]: 8 SSA optimizer passes (SCCP, ConstFold, Algebraic, CopyProp,
//!   CSE/GVN, ConstBranchElim, DCE, and `#357` Reassociate)
//! - [`lower_bytecode`]: Register allocation, cycle-safe parallel-copy phi de-SSA,
//!   and exact `lineno_table`/`col_table` emission (`MirFn` -> `FnCode`)
//! - [`lower_ast`]: AST -> MIR entry points and `--emit mir` source driver

pub(crate) mod insn_info;
pub mod ir;
pub mod lower_ast;
pub mod lower_bytecode;
pub mod passes;
pub mod print;
pub mod ssa;
pub mod verify;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use ir::{BlockId, MirBlock, MirFn, MirInst, MirOp, MirType, Terminator, Val};
#[allow(unused_imports)]
pub use lower_ast::{
    compile_source_to_mir, compile_source_to_mir_with_filename, compile_stmts_to_mir,
    lower_ast_to_mir,
};
#[allow(unused_imports)]
pub use lower_bytecode::lower_mir_to_fncode;
pub(crate) use lower_bytecode::{MirLoweredStream, lower_mir_to_fncode_owned, lower_mir_to_stream};
#[allow(unused_imports)]
pub use passes::{
    MirPipelineCtx, mir_algebraic_simplify, mir_const_branch_elim, mir_const_fold, mir_copy_prop,
    mir_cse, mir_dce, mir_reassociate, mir_sccp, run_mir_passes, run_mir_passes_with_ctx,
};
#[allow(unused_imports)]
pub use print::format_mir_fn;
#[allow(unused_imports)]
pub use ssa::lower_fncode_to_mir;
#[allow(unused_imports)]
pub use verify::verify_mir;

use crate::bytecode::FnCode;
use ssa::lower_fncode_to_mir_owned_with_dom;

/// Run the owned SSA MIR optimization pipeline (`FnCode -> MirFn -> passes ->
/// (MirFn, Option<DominatorTree>)`) with zero metadata clones and cached
/// `DominatorTree` reuse.
fn run_owned_mir_pipeline(code: FnCode) -> (MirFn, Option<verify::DominatorTree>) {
    let (mut mir, dom) = lower_fncode_to_mir_owned_with_dom(code);
    #[cfg(debug_assertions)]
    verify_mir(&mir).unwrap_or_else(|err| {
        panic!(
            "MIR verifier failed after SSA construction for '{}': {err}\n{}",
            mir.qualname,
            format_mir_fn(&mir)
        )
    });
    let mut ctx = MirPipelineCtx::with_valid_types_and_dom(dom);
    run_mir_passes_with_ctx(&mut mir, &mut ctx);
    #[cfg(debug_assertions)]
    verify_mir(&mir).unwrap_or_else(|err| {
        panic!(
            "MIR verifier failed after SSA passes for '{}': {err}\n{}",
            mir.qualname,
            format_mir_fn(&mir)
        )
    });
    let dom = ctx.take_dom();
    (mir, dom)
}

/// Run the full SSA MIR optimization pipeline on `code`:
/// `FnCode -> SSA MirFn -> verify -> 8 SSA MIR passes -> verify -> FnCode`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn optimize_fncode_via_mir(code: FnCode) -> FnCode {
    let (mir, dom) = run_owned_mir_pipeline(code);
    lower_mir_to_fncode_owned(mir, dom)
}

/// Owned zero-clone MIR-to-stream pipeline for the bytecode optimizer driver:
/// `FnCode -> SSA MirFn -> verify -> 8 SSA MIR passes -> verify -> MirLoweredStream`.
///
/// Moves all metadata fields without double-cloning, hands dense normalized
/// `linenos`/`cols` directly to `BytecodeStream` (skipping `LinenoTable` /
/// `ColTable` round-trip compression), and defers `intern_const_pool` to the
/// driver's final `FnCode` assembly after constant-pool compaction (#4239).
pub(crate) fn optimize_fncode_via_mir_to_stream(code: FnCode) -> MirLoweredStream {
    let (mir, dom) = run_owned_mir_pipeline(code);
    lower_mir_to_stream(mir, dom)
}
