// Control-flow analysis and rewriting helpers.

/// Extract the PC-relative jump field from an instruction, when present.
///
/// Several pass families need one shared definition when collecting branch
/// targets. Keeping it with the control-flow utilities avoids coupling those
/// passes to any particular loop transformation.
fn insn_jump_off(insn: &Insn) -> Option<i32> {
    match insn {
        Insn::Jump(offset) => Some(*offset),
        Insn::JumpIfFalse(_, offset)
        | Insn::JumpIfTrue(_, offset)
        | Insn::JumpIfNotInt(_, offset)
        | Insn::JumpIfNotSeq(_, offset)
        | Insn::JumpIfIterNotIntRange(_, offset)
        | Insn::JumpIfIterNotIndexedSeq(_, offset)
        | Insn::JumpIfIterNotPairCursor(_, offset)
        | Insn::JumpIfIterNotEnumerate(_, offset)
        | Insn::JumpIfIterNotIntRangeExact(_, offset)
        | Insn::JumpIfNotBuiltinLen(_, offset)
        | Insn::LenSeqOrExit(_, _, offset) => Some(*offset),
        Insn::GetItemSeqIntOrExit(_, _, _, offset) => Some(i32::from(*offset)),
        Insn::CmpJumpIfFalse(_, _, _, offset)
        | Insn::CmpJumpIfTrue(_, _, _, offset)
        | Insn::CmpJumpIfFalseConst(_, _, _, offset)
        | Insn::CmpJumpIfTrueConst(_, _, _, offset)
        | Insn::CountCmpJumpTrue(_, _, _, _, offset)
        | Insn::CountCmpJumpFalse(_, _, _, _, offset)
        | Insn::ForIter(_, _, offset)
        | Insn::ForIterBack(_, _, offset)
        | Insn::ForIterBackInt(_, _, offset) => Some(*offset),
        Insn::CallInlineBinOp(_, skip) => Some(*skip),
        Insn::SetupExcept(offset)
        | Insn::MatchExcept(_, offset)
        | Insn::MatchExceptStar(_, offset)
        | Insn::TypeIsGlobalJump { offset, .. } => Some(*offset),
        _ => None,
    }
}

include!("control_flow/exception_regions.rs");
include!("control_flow/exception_table.rs");
include!("control_flow/compaction.rs");
include!("control_flow/string_concat.rs");
include!("control_flow/cross_jumping.rs");
include!("control_flow/type_is_fusion.rs");
include!("control_flow/builtin_call_fusion.rs");
include!("control_flow/for_loop_rotation.rs");
