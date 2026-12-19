use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::bytecode::{
    FnCode, Insn, InsnDesc, ListExtendCallDesc, MAX_FRAME_REGS, NO_ARGS_SPLAT, NO_ASSERT_MSG,
    NO_METACLASS, Reg, push_desc,
};
use crate::value::{Value, ValueKind};

use super::constant_folding::{
    pass_cmpjump_fusion, pass_const_branch_elim, pass_dead_code, pass_thread_jumps,
};
use super::control_flow::{
    BytecodeCtx, EMPTY_CARET_SPAN, EXC_NO_HANDLER, SourceLocs, analyze_active_handler_stacks,
    apply_str_regs_transfer, build_exc_table, build_exc_table_with_locs, compact,
    has_exception_handlers, insn_jump_off, pass_builtin_call_fusion, pass_concat_merge,
    pass_cross_jump, pass_dict_get_add_store_fusion, pass_rotate_for_loops, pass_type_is_fusion,
};
use super::effects::{
    is_control_flow, is_late_stage_guard_insn, is_terminator, may_invalidate_named_locals,
};
use super::elimination::{pass_dead_store_elim, pass_pre};
use super::inlining::pass_inline_leaf_binop;
use super::loop_motion::{
    INT_LOOP_LEN_HEADER_TRIPLE, IntLoopRegionInsn, IntLoopVersioningResult, LenHoistSafety,
    classify_int_loop_region_insn, collect_complete_loop_intervals, pass_exit_inline,
    pass_int_loop_version, pass_licm, pass_not_invert, stub_sync_sources,
};
use super::optimize;
use super::pipeline::optimize_fn_code_with_ctx;
use super::propagation::{
    pass_compact_consts, pass_compact_descs, pass_copy_prop, pass_loop_inversion,
    pass_thread_loop_exit_backedges, pass_trivial_nop,
};
use super::register_analysis::{
    collect_reads, collect_writes, for_each_write, insn_reads_reg, reg_is_read_before_next_write,
    scratch_dead_after, slice_has_back_edge,
};

fn compile_fn(src: &str) -> FnCode {
    use crate::{interpreter::collect_local_names, lexer::Lexer, parser::Parser};
    use std::collections::HashSet;
    let tokens = Lexer::new(src).unwrap().into_tokens();
    let mut parser = Parser::new(tokens);
    let stmts = parser.parse_program().unwrap();
    let empty: HashSet<String> = HashSet::new();
    let names = collect_local_names(&[], &stmts, &empty, &empty);
    let local_index = std::rc::Rc::new(
        (0u32..)
            .zip(names.iter())
            .map(|(i, n)| (n.clone(), i))
            .collect(),
    );
    crate::compiler::compile_script_with_linenos(&stmts, local_index, false, &[], "<test>").unwrap()
}

/// Like `compile_fn`, but supplies a per-top-level-statement line-number
/// slice so the resulting `FnCode::lineno_table` is populated (the plain
/// `compile_script` path leaves it all zeros).
fn compile_script_with_linenos_for_test(src: &str, stmt_linenos: &[u32]) -> FnCode {
    use crate::{interpreter::collect_local_names, lexer::Lexer, parser::Parser};
    use std::collections::HashSet;
    let tokens = Lexer::new(src).unwrap().into_tokens();
    let mut parser = Parser::new(tokens);
    let stmts = parser.parse_program().unwrap();
    let empty: HashSet<String> = HashSet::new();
    let names = collect_local_names(&[], &stmts, &empty, &empty);
    let local_index = std::rc::Rc::new(
        (0u32..)
            .zip(names.iter())
            .map(|(i, n)| (n.clone(), i))
            .collect(),
    );
    crate::compiler::compile_script_with_linenos(&stmts, local_index, false, stmt_linenos, "<test>")
        .unwrap()
}

// ── pass_binop_const_fusion ───────────────────────────────────────────────

mod backedge_threading;
mod binding_safety;
mod branch_boolops;
mod bytecode_verifier;
mod cleanup;
mod concat_and_loop_inversion;
mod constant_folding;
mod copy_prop_p4c;
mod cross_jump;
mod ctx_p2d;
mod elimination;
mod for_loop_rotation;
mod inlining;
mod int_loop_versioning;
mod loop_motion;
mod metadata;
mod perf_p2b;
mod pre;
mod recursive_calls;
mod soundness_p1a;
mod source_locs_p2c;
mod v17_d6_fusions;
mod v18_e5_call_fusions;
mod v20_g3_compile_parity;
