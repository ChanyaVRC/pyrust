//! Single-source-of-truth instruction metadata for [`Insn`] and [`InsnDesc`].
//!
//! Every classifier and operand visitor in this module matches exhaustively
//! over all [`Insn`] (and [`InsnDesc`]) variants with zero wildcard `_ =>`
//! arms, so adding a new opcode forces a compile-time decision in one place
//! instead of silently drifting across optimizer and MIR passes.

use super::instruction::{
    CallExArgsDesc, CallMethodKwDesc, DescIdx, DictGetAddStoreDesc, Insn, InsnDesc, KwCallName,
    MatchClassPositionalDesc, NO_ARGS_SPLAT, NO_ASSERT_MSG, NO_CLASS_LOCAL, NO_KWARGS,
    NO_METACLASS, Reg,
};

/// Bitflags describing the control-flow, exception, re-entrancy, and staging
/// properties of a bytecode [`Insn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct InsnEffects(u8);

impl InsnEffects {
    pub(crate) const NONE: Self = Self(0);
    /// Unconditionally terminates the current execution path with no
    /// fallthrough (`Return`, `ReturnNone`, `Raise*`).
    pub(crate) const TERMINATOR: Self = Self(1 << 0);
    /// Changes control flow non-trivially (branches, jumps, terminators,
    /// exception setup/pop/end/match, `Yield`, `YieldFrom`).
    pub(crate) const CONTROL_FLOW: Self = Self(1 << 1);
    /// Conservative: may raise an exception at runtime and unwind to the
    /// innermost active exception handler.
    pub(crate) const MAY_RAISE: Self = Self(1 << 2);
    /// Conservative: may invoke Python protocol code, imports, class hooks, or
    /// namespace synchronization that can mutate named-local registers
    /// re-entrantly without an explicit bytecode write.
    pub(crate) const MAY_INVALIDATE_NAMED_LOCALS: Self = Self(1 << 3);
    /// Produced only by late-stage guarded passes (`pass_int_loop_version`,
    /// `pass_inline_leaf_binop`, `pass_type_is_fusion`,
    /// `pass_builtin_call_fusion`, `pass_rotate_for_loops`).
    pub(crate) const LATE_STAGE_GUARD: Self = Self(1 << 4);
    /// Backward branch whose relative offset is `< 0` (a loop back-edge).
    pub(crate) const BACK_EDGE: Self = Self(1 << 5);

    #[inline]
    pub(crate) const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Visit the register backing a [`KwCallName`].
#[inline]
fn kwcall_name_for_each_read(name: &KwCallName, f: &mut impl FnMut(Reg)) {
    match name {
        KwCallName::Callee(reg) => f(*reg),
        KwCallName::Method { obj, .. } => f(*obj),
    }
}

/// Apply a register substitution `s` to the register backing a [`KwCallName`].
#[inline]
pub(crate) fn kwcall_name_subst(name: KwCallName, mut s: impl FnMut(Reg) -> Reg) -> KwCallName {
    match name {
        KwCallName::Callee(reg) => KwCallName::Callee(s(reg)),
        KwCallName::Method { obj, name_idx } => KwCallName::Method {
            obj: s(obj),
            name_idx,
        },
    }
}

/// Visit every register *read* by `insn` without allocating.
#[inline]
pub(crate) fn for_each_read(insn: &Insn, descs: &[InsnDesc], mut f: impl FnMut(Reg)) {
    match insn {
        // Zero register sources.
        Insn::LoadConst(..)
        | Insn::LoadGlobal(..)
        | Insn::LoadCell(..)
        | Insn::LoadClassDeref(..)
        | Insn::LoadNone(..)
        | Insn::LoadExc(..)
        | Insn::ImportModule(..)
        | Insn::DeleteName(..)
        | Insn::DeleteCell(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::DeleteLocal(..)
        | Insn::Jump(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::EndExcept
        | Insn::PopExcContext
        | Insn::ReturnNone
        | Insn::RaiseReRaise
        | Insn::ForIter(..)
        | Insn::ForIterBack(..)
        | Insn::ForIterBackInt(..)
        | Insn::DeleteModuleGlobal(..)
        | Insn::MakeTypeVar(..)
        | Insn::IsSubclassGlobal { .. } => {}

        // Optional single register source (sentinel-guarded).
        Insn::LoadClassName(_, local, _) => {
            if *local != NO_CLASS_LOCAL {
                f(*local);
            }
        }
        Insn::RaiseAssert(s) => {
            if *s != NO_ASSERT_MSG {
                f(*s);
            }
        }

        // Single register source.
        Insn::StoreGlobal(_, s)
        | Insn::StoreCell(_, s)
        | Insn::ImportStar(s)
        | Insn::Move(_, s)
        | Insn::UnaryOp(_, _, s)
        | Insn::FormatValue(_, s)
        | Insn::MatchSeqExcluded(_, s)
        | Insn::MatchMapping(_, s)
        | Insn::Return(s)
        | Insn::PrintExpr(s)
        | Insn::RaiseValue(s)
        | Insn::RaiseExceptStarResidual(s)
        | Insn::JumpIfFalse(s, _)
        | Insn::JumpIfTrue(s, _)
        | Insn::GetIter(_, s)
        | Insn::GetAwaitable(_, s)
        | Insn::BuildListReserve(_, s)
        | Insn::BuildDictReserve(_, s)
        | Insn::Unpack(_, s, _)
        | Insn::UnpackEx { src: s, .. }
        | Insn::CheckLocal(s, _)
        | Insn::GetAttr(_, s, _)
        | Insn::GetAttrForWith(_, s, _, _)
        | Insn::LoadSpecialForWith { obj: s, .. }
        | Insn::LoadSuperMethod { callee: s, .. }
        | Insn::LoadExcTraceback(_, s)
        | Insn::ImportFromAttr(_, s, _)
        | Insn::DeleteAttr(s, _)
        | Insn::BinOpConst(_, s, _, _, _)
        | Insn::BinOpImm(_, s, _, _, _)
        | Insn::CmpJumpIfFalseConst(s, _, _, _)
        | Insn::CmpJumpIfTrueConst(s, _, _, _)
        | Insn::JumpIfNotInt(s, _)
        | Insn::JumpIfNotSeq(s, _)
        | Insn::JumpIfNotBuiltinLen(s, _)
        | Insn::LenSeqOrExit(_, s, _)
        | Insn::MatchExcept(s, _)
        | Insn::RecordClassStore(s)
        | Insn::RecordClassDel(s)
        | Insn::PushExcContext(s)
        | Insn::SyncModuleGlobal(s, _)
        | Insn::Yield { src: s, .. }
        | Insn::TypeIsGlobal { arg: s, .. }
        | Insn::TypeIsGlobalJump { arg: s, .. }
        | Insn::CallGlobalUnary { arg: s, .. }
        | Insn::IsInstanceGlobal { arg: s, .. } => f(*s),

        // Two register sources.
        Insn::BinOp(_, a, _, b)
        | Insn::BinOpInPlace(_, a, _, b)
        | Insn::CmpJumpIfFalse(a, _, b, _)
        | Insn::CmpJumpIfTrue(a, _, b, _)
        | Insn::CountCmpJumpTrue(a, _, b, _, _)
        | Insn::CountCmpJumpFalse(a, _, b, _, _)
        | Insn::RaiseFrom(a, b)
        | Insn::SetAdd(a, b)
        | Insn::SumStep(a, b)
        | Insn::ListAppend(a, b)
        | Insn::ListExtend(a, b)
        | Insn::DictUpdate(a, b)
        | Insn::GetItem(_, a, b)
        | Insn::GetItemSeqIntOrExit(_, a, b, _)
        | Insn::FormatValueSpec(_, a, b)
        | Insn::DeleteItem(a, b)
        | Insn::SetAttr(a, _, b)
        | Insn::SetTypeVarAttr(a, _, b)
        | Insn::MakeTypeAlias(_, _, a, b)
        | Insn::YieldFrom {
            iter_reg: a,
            sent_reg: b,
            ..
        } => {
            f(*a);
            f(*b);
        }

        // Three register sources.
        Insn::SetItem(a, b, c) => {
            f(*a);
            f(*b);
            f(*c);
        }

        // Descriptor-backed scalar reads.
        Insn::MatchExceptStar(desc_idx, _) => {
            let desc = descs[*desc_idx as usize].as_match_except_star();
            f(desc.type_reg);
            f(desc.src_group);
        }
        Insn::ListExtendCall(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_list_extend_call();
            f(desc.list);
            f(desc.src);
            kwcall_name_for_each_read(&desc.name, &mut f);
        }
        Insn::DictMergeKwCall(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_dict_merge_kw_call();
            f(desc.dict);
            f(desc.src);
            kwcall_name_for_each_read(&desc.name, &mut f);
        }
        Insn::SetItemKwCall(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_set_item_kw_call();
            f(desc.dict);
            f(desc.key);
            f(desc.val);
            kwcall_name_for_each_read(&desc.name, &mut f);
        }
        Insn::CallMethodExpanded(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_call_method_expanded();
            f(desc.obj);
            f(desc.pos_list);
            f(desc.kw_dict);
        }
        Insn::MatchClassPositional(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_match_class_positional();
            f(desc.subj);
            f(desc.cls);
        }
        Insn::CallInlineBinOp(desc_idx, _) => {
            let desc = descs[*desc_idx as usize].as_call_inline_binop();
            f(desc.callee);
            f(desc.a);
            f(desc.b);
        }
        Insn::DictGetAddStore(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_dict_get_add_store();
            f(desc.dict_reg);
            f(desc.key_reg);
            f(desc.default_reg);
        }

        // Contiguous register ranges.
        Insn::Call(base, argc) | Insn::CallMemo(base, argc) => {
            for r in *base..=(*base + *argc as u32) {
                f(r);
            }
        }
        Insn::CallReg {
            func,
            arg0,
            arg1,
            argc,
            ..
        } => {
            f(u32::from(*func));
            if *argc >= 1 {
                f(u32::from(*arg0));
            }
            if *argc >= 2 {
                f(u32::from(*arg1));
            }
        }
        Insn::CallKw { func, total, .. } => {
            for r in *func..=(*func + *total as u32) {
                f(r);
            }
        }
        Insn::CallExArgs(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_call_ex_args();
            for r in desc.func..=(desc.func + desc.npos as u32 + desc.nkw as u32) {
                f(r);
            }
            if desc.args_splat != NO_ARGS_SPLAT {
                f(desc.args_splat);
            }
            if desc.kwargs != NO_KWARGS {
                f(desc.kwargs);
            }
        }
        Insn::BuildList(_, base, n) | Insn::BuildTuple(_, base, n) => {
            for r in *base..(*base + *n) {
                f(r);
            }
        }
        Insn::BuildString(_, base, n) => {
            for r in *base..(*base + *n as u32) {
                f(r);
            }
        }
        Insn::BuildSlice(_, base) => {
            for r in *base..(*base + 3) {
                f(r);
            }
        }
        Insn::GetSlice(_, obj, base) => {
            f(*obj);
            for r in *base..(*base + 3) {
                f(r);
            }
        }
        Insn::BuildDict(_, base, n, _) => {
            for r in *base..(*base + 2 * *n) {
                f(r);
            }
        }
        Insn::BuildConstKeyDict {
            val_base,
            template_idx,
            ..
        } => {
            let n = descs[*template_idx as usize].as_const_key_dict().keys.len() as u32;
            for r in *val_base..(*val_base + n) {
                f(r);
            }
        }
        Insn::CallMethod {
            obj,
            args_base,
            nargs,
            ..
        } => {
            f(*obj);
            for r in *args_base..(*args_base + *nargs as u32) {
                f(r);
            }
        }
        Insn::CallMethodKw(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_call_method_kw();
            f(desc.obj);
            for r in desc.args_base..(desc.args_base + desc.total as u32) {
                f(r);
            }
        }
        Insn::CallSuperMethod(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_call_super_method();
            if desc.fused_super_name_idx.is_none() {
                f(desc.func);
                f(desc.recv);
            }
            for r in desc.args_base..(desc.args_base + desc.nargs as u32) {
                f(r);
            }
        }
        Insn::CallSpecialForWith { func, method, argc } => {
            for r in *func..=(*func + *argc as u32) {
                f(r);
            }
            f(*method);
        }
        Insn::MakeFunction(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_make_function();
            for r in desc.defs_base..(desc.defs_base + desc.defs_n) {
                f(r);
            }
            if desc.annots_n > 0 {
                for r in desc.annots_base..(desc.annots_base + desc.annots_n) {
                    f(r);
                }
            }
        }
        Insn::MakeClass(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_make_class();
            if desc.meta_reg != NO_METACLASS {
                f(desc.meta_reg);
            }
            for r in desc.bases_base..(desc.bases_base + desc.bases_n) {
                f(r);
            }
            if desc.kwarg_n > 0 {
                for r in desc.kwarg_base..(desc.kwarg_base + desc.kwarg_n) {
                    f(r);
                }
            }
        }
        Insn::Concat { base, count, .. } => {
            for r in *base..(*base + *count as u32) {
                f(r);
            }
        }
    }
}

/// Returns `true` if `insn` reads register `reg`.
#[inline]
pub(crate) fn insn_reads_reg(insn: &Insn, descs: &[InsnDesc], reg: Reg) -> bool {
    let mut found = false;
    for_each_read(insn, descs, |r| {
        if r == reg {
            found = true;
        }
    });
    found
}

/// Visit every register *written* (defined) by `insn` without allocating.
#[inline]
pub(crate) fn for_each_write(insn: &Insn, descs: &[InsnDesc], mut f: impl FnMut(Reg)) {
    match insn {
        // Single register destination.
        Insn::LoadConst(r, _)
        | Insn::LoadGlobal(r, _)
        | Insn::LoadClassName(r, _, _)
        | Insn::LoadCell(r, _)
        | Insn::LoadClassDeref(r, _)
        | Insn::LoadNone(r)
        | Insn::LoadExc(r)
        | Insn::LoadExcTraceback(r, _)
        | Insn::ImportModule(r, _)
        | Insn::MakeTypeAlias(r, _, _, _)
        | Insn::MakeTypeVar(r, _, _)
        | Insn::BuildList(r, _, _)
        | Insn::BuildListReserve(r, _)
        | Insn::BuildDictReserve(r, _)
        | Insn::BuildTuple(r, _, _)
        | Insn::BuildString(r, _, _)
        | Insn::BuildSlice(r, _)
        | Insn::BuildDict(r, _, _, _)
        | Insn::BinOp(r, _, _, _)
        | Insn::BinOpInPlace(r, _, _, _)
        | Insn::BinOpConst(r, _, _, _, _)
        | Insn::CountCmpJumpTrue(r, _, _, _, _)
        | Insn::CountCmpJumpFalse(r, _, _, _, _)
        | Insn::BinOpImm(r, _, _, _, _)
        | Insn::UnaryOp(r, _, _)
        | Insn::FormatValue(r, _)
        | Insn::FormatValueSpec(r, _, _)
        | Insn::MatchSeqExcluded(r, _)
        | Insn::MatchMapping(r, _)
        | Insn::GetAttr(r, _, _)
        | Insn::GetAttrForWith(r, _, _, _)
        | Insn::ImportFromAttr(r, _, _)
        | Insn::GetItem(r, _, _)
        | Insn::GetItemSeqIntOrExit(r, _, _, _)
        | Insn::LenSeqOrExit(r, _, _)
        | Insn::GetSlice(r, _, _)
        | Insn::GetAwaitable(r, _)
        | Insn::Call(r, _)
        | Insn::CallMemo(r, _)
        | Insn::CallKw { func: r, .. }
        | Insn::CallSpecialForWith { func: r, .. }
        | Insn::CallMethod { dst: r, .. }
        | Insn::Yield { dst: r, .. }
        | Insn::ForIter(r, _, _)
        | Insn::ForIterBack(r, _, _)
        | Insn::ForIterBackInt(r, _, _)
        | Insn::Move(r, _)
        | Insn::DeleteLocal(r, _, _)
        | Insn::Concat { dst: r, .. }
        | Insn::BuildConstKeyDict { dst: r, .. }
        | Insn::TypeIsGlobal { dst: r, .. }
        | Insn::CallGlobalUnary { dst: r, .. }
        | Insn::IsInstanceGlobal { dst: r, .. }
        | Insn::IsSubclassGlobal { dst: r, .. } => f(*r),
        Insn::CallReg { dst, .. } => f(u32::from(*dst)),

        // Descriptor-backed single destination.
        Insn::CallInlineBinOp(desc_idx, _) => {
            f(descs[*desc_idx as usize].as_call_inline_binop().dst);
        }
        Insn::CallExArgs(desc_idx) => {
            f(descs[*desc_idx as usize].as_call_ex_args().func);
        }
        Insn::MakeFunction(desc_idx) => {
            f(descs[*desc_idx as usize].as_make_function().dst);
        }
        Insn::MakeClass(desc_idx) => {
            f(descs[*desc_idx as usize].as_make_class().dst);
        }
        Insn::CallMethodKw(desc_idx) => {
            f(descs[*desc_idx as usize].as_call_method_kw().dst);
        }
        Insn::CallMethodExpanded(desc_idx) => {
            f(descs[*desc_idx as usize].as_call_method_expanded().dst);
        }
        Insn::CallSuperMethod(desc_idx) => {
            f(descs[*desc_idx as usize].as_call_super_method().dst);
        }

        // Multi-destination instructions.
        Insn::LoadSuperMethod { func, recv, .. } => {
            f(*func);
            f(*recv);
        }
        Insn::LoadSpecialForWith { dst, method, .. } => {
            f(*dst);
            f(*method);
        }
        Insn::MatchExceptStar(desc_idx, _) => {
            let desc = descs[*desc_idx as usize].as_match_except_star();
            f(desc.src_group); // src_group is updated to remaining
            f(desc.matched_dst); // matched_dst gets the sub-group
        }
        Insn::YieldFrom {
            result_reg,
            sent_reg,
            ..
        } => {
            f(*result_reg);
            // sent_reg is overwritten with None before suspension and with the
            // caller's `.send(v)` payload on each resume.
            f(*sent_reg);
        }
        Insn::Unpack(base, _, n) => {
            for i in 0..*n {
                f(base + i);
            }
        }
        Insn::UnpackEx {
            dst_base,
            before,
            after,
            ..
        } => {
            for i in 0..(*before as u32 + 1 + *after) {
                f(dst_base + i);
            }
        }
        Insn::MatchClassPositional(desc_idx) => {
            let desc = descs[*desc_idx as usize].as_match_class_positional();
            for i in 0..desc.window_len() {
                f(desc.dst_base + i);
            }
        }

        // Zero register destinations.
        Insn::StoreGlobal(..)
        | Insn::StoreCell(..)
        | Insn::ImportStar(..)
        | Insn::SetAttr(..)
        | Insn::SetTypeVarAttr(..)
        | Insn::SetItem(..)
        | Insn::DeleteAttr(..)
        | Insn::DeleteItem(..)
        | Insn::DeleteName(..)
        | Insn::DeleteCell(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::GetIter(..)
        | Insn::Jump(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::Return(..)
        | Insn::ReturnNone
        | Insn::RaiseValue(..)
        | Insn::RaiseExceptStarResidual(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise
        | Insn::RaiseAssert(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::EndExcept
        | Insn::MatchExcept(..)
        | Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::CheckLocal(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::ListExtendCall(..)
        | Insn::DictUpdate(..)
        | Insn::DictMergeKwCall(..)
        | Insn::SetItemKwCall(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::SyncModuleGlobal(..)
        | Insn::DeleteModuleGlobal(..)
        | Insn::TypeIsGlobalJump { .. }
        | Insn::DictGetAddStore(..) => {}
    }
}

/// Returns `true` if `insn` writes register `reg`.
#[inline]
pub(crate) fn insn_writes_reg(insn: &Insn, descs: &[InsnDesc], reg: Reg) -> bool {
    let mut found = false;
    for_each_write(insn, descs, |w| {
        if w == reg {
            found = true;
        }
    });
    found
}

/// Exhaustive single-source-of-truth dispatch for PC-relative jump offsets on
/// both `&Insn` and `&mut Insn` via match ergonomics.
macro_rules! dispatch_jump_offset {
    (
        $insn:expr,
        i32: |$off32:ident| $on_i32:expr,
        i16: |$off16:ident| $on_i16:expr,
        none: $on_none:expr $(,)?
    ) => {
        match $insn {
            Insn::Jump($off32)
            | Insn::JumpIfFalse(_, $off32)
            | Insn::JumpIfTrue(_, $off32)
            | Insn::CmpJumpIfFalse(_, _, _, $off32)
            | Insn::CmpJumpIfTrue(_, _, _, $off32)
            | Insn::CmpJumpIfFalseConst(_, _, _, $off32)
            | Insn::CmpJumpIfTrueConst(_, _, _, $off32)
            | Insn::JumpIfNotInt(_, $off32)
            | Insn::JumpIfNotSeq(_, $off32)
            | Insn::CountCmpJumpTrue(_, _, _, _, $off32)
            | Insn::CountCmpJumpFalse(_, _, _, _, $off32)
            | Insn::JumpIfIterNotIntRange(_, $off32)
            | Insn::JumpIfIterNotIndexedSeq(_, $off32)
            | Insn::JumpIfIterNotPairCursor(_, $off32)
            | Insn::JumpIfIterNotEnumerate(_, $off32)
            | Insn::JumpIfIterNotIntRangeExact(_, $off32)
            | Insn::JumpIfNotBuiltinLen(_, $off32)
            | Insn::LenSeqOrExit(_, _, $off32)
            | Insn::CallInlineBinOp(_, $off32)
            | Insn::ForIter(_, _, $off32)
            | Insn::ForIterBack(_, _, $off32)
            | Insn::ForIterBackInt(_, _, $off32)
            | Insn::SetupExcept($off32)
            | Insn::MatchExcept(_, $off32)
            | Insn::MatchExceptStar(_, $off32)
            | Insn::TypeIsGlobalJump { offset: $off32, .. } => $on_i32,
            Insn::GetItemSeqIntOrExit(_, _, _, $off16) => $on_i16,

            Insn::LoadConst(..)
            | Insn::LoadGlobal(..)
            | Insn::LoadClassName(..)
            | Insn::StoreGlobal(..)
            | Insn::LoadCell(..)
            | Insn::StoreCell(..)
            | Insn::DeleteCell(..)
            | Insn::LoadClassDeref(..)
            | Insn::LoadNone(..)
            | Insn::Move(..)
            | Insn::BinOp(..)
            | Insn::BinOpInPlace(..)
            | Insn::BinOpConst(..)
            | Insn::BinOpImm(..)
            | Insn::UnaryOp(..)
            | Insn::MatchSeqExcluded(..)
            | Insn::MatchMapping(..)
            | Insn::GetAttr(..)
            | Insn::GetAttrForWith(..)
            | Insn::LoadSpecialForWith { .. }
            | Insn::SetAttr(..)
            | Insn::DeleteAttr(..)
            | Insn::GetItem(..)
            | Insn::GetSlice(..)
            | Insn::SetItem(..)
            | Insn::DeleteItem(..)
            | Insn::DeleteName(..)
            | Insn::PushTypeParamEnv
            | Insn::PopTypeParamEnv
            | Insn::DeleteLocal(..)
            | Insn::Call(..)
            | Insn::CallMemo(..)
            | Insn::CallMethod { .. }
            | Insn::CallMethodExpanded(..)
            | Insn::CallKw { .. }
            | Insn::CallExArgs(..)
            | Insn::CallMethodKw(..)
            | Insn::LoadSuperMethod { .. }
            | Insn::CallSuperMethod(..)
            | Insn::CallSpecialForWith { .. }
            | Insn::Return(..)
            | Insn::ReturnNone
            | Insn::BuildList(..)
            | Insn::BuildListReserve(..)
            | Insn::BuildDictReserve(..)
            | Insn::BuildTuple(..)
            | Insn::BuildString(..)
            | Insn::FormatValue(..)
            | Insn::FormatValueSpec(..)
            | Insn::BuildSlice(..)
            | Insn::BuildDict(..)
            | Insn::Unpack(..)
            | Insn::UnpackEx { .. }
            | Insn::GetIter(..)
            | Insn::CheckLocal(..)
            | Insn::RaiseAssert(..)
            | Insn::RaiseValue(..)
            | Insn::RaiseFrom(..)
            | Insn::RaiseReRaise
            | Insn::RaiseExceptStarResidual(..)
            | Insn::MatchClassPositional(..)
            | Insn::MakeFunction(..)
            | Insn::ImportModule(..)
            | Insn::ImportFromAttr(..)
            | Insn::ImportStar(..)
            | Insn::PopExcept
            | Insn::LoadExc(..)
            | Insn::LoadExcTraceback(..)
            | Insn::EndExcept
            | Insn::PushExcContext(..)
            | Insn::PopExcContext
            | Insn::MakeClass(..)
            | Insn::MakeTypeVar(..)
            | Insn::SetTypeVarAttr(..)
            | Insn::MakeTypeAlias(..)
            | Insn::PrintExpr(..)
            | Insn::SetAdd(..)
            | Insn::SumStep(..)
            | Insn::ListAppend(..)
            | Insn::ListExtend(..)
            | Insn::ListExtendCall(..)
            | Insn::DictUpdate(..)
            | Insn::DictMergeKwCall(..)
            | Insn::SetItemKwCall(..)
            | Insn::Yield { .. }
            | Insn::YieldFrom { .. }
            | Insn::GetAwaitable(..)
            | Insn::RecordClassStore(..)
            | Insn::RecordClassDel(..)
            | Insn::Concat { .. }
            | Insn::SyncModuleGlobal(..)
            | Insn::DeleteModuleGlobal(..)
            | Insn::TypeIsGlobal { .. }
            | Insn::BuildConstKeyDict { .. }
            | Insn::CallGlobalUnary { .. }
            | Insn::IsInstanceGlobal { .. }
            | Insn::IsSubclassGlobal { .. }
            | Insn::CallReg { .. }
            | Insn::DictGetAddStore(..) => $on_none,
        }
    };
}

/// Return the PC-relative jump offset carried by `insn`, if any.
#[inline]
pub(crate) fn jump_offset(insn: &Insn) -> Option<i32> {
    dispatch_jump_offset!(
        insn,
        i32: |offset| Some(*offset),
        i16: |offset| Some(i32::from(*offset)),
        none: None,
    )
}

/// Update the PC-relative jump offset carried by `insn`, returning `true` if
/// `insn` carries a jump offset.
#[inline]
pub(crate) fn set_jump_offset(insn: &mut Insn, off: i32) -> bool {
    dispatch_jump_offset!(
        insn,
        i32: |offset| {
            *offset = off;
            true
        },
        i16: |offset| {
            *offset = i16::try_from(off).expect("GetItemSeqIntOrExit side-exit offset fits i16");
            true
        },
        none: false,
    )
}

/// Mutable reference to the `i32` jump offset carried by `insn`, if any.
///
/// Returns `None` for non-branching opcodes and for `GetItemSeqIntOrExit`,
/// whose inline side-exit offset is `i16` (use [`set_jump_offset`] to update
/// arbitrary branching opcodes).
#[inline]
pub(crate) fn jump_offset_mut(insn: &mut Insn) -> Option<&mut i32> {
    dispatch_jump_offset!(
        insn,
        i32: |offset| Some(offset),
        i16: |_offset| None,
        none: None,
    )
}

/// Exhaustive single-source-of-truth dispatch for descriptor pool indices on
/// both `&Insn` and `&mut Insn`.
macro_rules! dispatch_desc_idx {
    ($insn:expr, some: |$idx:ident| $on_some:expr, none: $on_none:expr $(,)?) => {
        match $insn {
            Insn::JumpIfIterNotIntRangeExact($idx, _)
            | Insn::CallInlineBinOp($idx, _)
            | Insn::CallMethodExpanded($idx)
            | Insn::CallExArgs($idx)
            | Insn::CallMethodKw($idx)
            | Insn::CallSuperMethod($idx)
            | Insn::MatchClassPositional($idx)
            | Insn::MakeFunction($idx)
            | Insn::MatchExceptStar($idx, _)
            | Insn::MakeClass($idx)
            | Insn::ListExtendCall($idx)
            | Insn::DictMergeKwCall($idx)
            | Insn::SetItemKwCall($idx)
            | Insn::BuildConstKeyDict {
                template_idx: $idx, ..
            }
            | Insn::DictGetAddStore($idx) => $on_some,

            Insn::LoadConst(..)
            | Insn::LoadGlobal(..)
            | Insn::LoadClassName(..)
            | Insn::StoreGlobal(..)
            | Insn::LoadCell(..)
            | Insn::StoreCell(..)
            | Insn::DeleteCell(..)
            | Insn::LoadClassDeref(..)
            | Insn::LoadNone(..)
            | Insn::Move(..)
            | Insn::BinOp(..)
            | Insn::BinOpInPlace(..)
            | Insn::BinOpConst(..)
            | Insn::BinOpImm(..)
            | Insn::UnaryOp(..)
            | Insn::MatchSeqExcluded(..)
            | Insn::MatchMapping(..)
            | Insn::GetAttr(..)
            | Insn::GetAttrForWith(..)
            | Insn::LoadSpecialForWith { .. }
            | Insn::SetAttr(..)
            | Insn::DeleteAttr(..)
            | Insn::GetItem(..)
            | Insn::GetItemSeqIntOrExit(..)
            | Insn::GetSlice(..)
            | Insn::SetItem(..)
            | Insn::DeleteItem(..)
            | Insn::DeleteName(..)
            | Insn::PushTypeParamEnv
            | Insn::PopTypeParamEnv
            | Insn::DeleteLocal(..)
            | Insn::Jump(..)
            | Insn::JumpIfFalse(..)
            | Insn::JumpIfTrue(..)
            | Insn::CmpJumpIfFalse(..)
            | Insn::CmpJumpIfTrue(..)
            | Insn::CmpJumpIfFalseConst(..)
            | Insn::CmpJumpIfTrueConst(..)
            | Insn::JumpIfNotInt(..)
            | Insn::JumpIfNotSeq(..)
            | Insn::CountCmpJumpTrue(..)
            | Insn::CountCmpJumpFalse(..)
            | Insn::JumpIfIterNotIntRange(..)
            | Insn::JumpIfIterNotIndexedSeq(..)
            | Insn::JumpIfIterNotPairCursor(..)
            | Insn::JumpIfIterNotEnumerate(..)
            | Insn::JumpIfNotBuiltinLen(..)
            | Insn::LenSeqOrExit(..)
            | Insn::Call(..)
            | Insn::CallMemo(..)
            | Insn::CallMethod { .. }
            | Insn::CallKw { .. }
            | Insn::LoadSuperMethod { .. }
            | Insn::CallSpecialForWith { .. }
            | Insn::Return(..)
            | Insn::ReturnNone
            | Insn::BuildList(..)
            | Insn::BuildListReserve(..)
            | Insn::BuildDictReserve(..)
            | Insn::BuildTuple(..)
            | Insn::BuildString(..)
            | Insn::FormatValue(..)
            | Insn::FormatValueSpec(..)
            | Insn::BuildSlice(..)
            | Insn::BuildDict(..)
            | Insn::Unpack(..)
            | Insn::UnpackEx { .. }
            | Insn::GetIter(..)
            | Insn::ForIter(..)
            | Insn::ForIterBack(..)
            | Insn::ForIterBackInt(..)
            | Insn::CheckLocal(..)
            | Insn::RaiseAssert(..)
            | Insn::RaiseValue(..)
            | Insn::RaiseFrom(..)
            | Insn::RaiseReRaise
            | Insn::RaiseExceptStarResidual(..)
            | Insn::ImportModule(..)
            | Insn::ImportFromAttr(..)
            | Insn::ImportStar(..)
            | Insn::SetupExcept(..)
            | Insn::PopExcept
            | Insn::LoadExc(..)
            | Insn::LoadExcTraceback(..)
            | Insn::MatchExcept(..)
            | Insn::EndExcept
            | Insn::PushExcContext(..)
            | Insn::PopExcContext
            | Insn::MakeTypeVar(..)
            | Insn::SetTypeVarAttr(..)
            | Insn::MakeTypeAlias(..)
            | Insn::PrintExpr(..)
            | Insn::SetAdd(..)
            | Insn::SumStep(..)
            | Insn::ListAppend(..)
            | Insn::ListExtend(..)
            | Insn::DictUpdate(..)
            | Insn::Yield { .. }
            | Insn::YieldFrom { .. }
            | Insn::GetAwaitable(..)
            | Insn::RecordClassStore(..)
            | Insn::RecordClassDel(..)
            | Insn::Concat { .. }
            | Insn::SyncModuleGlobal(..)
            | Insn::DeleteModuleGlobal(..)
            | Insn::TypeIsGlobal { .. }
            | Insn::TypeIsGlobalJump { .. }
            | Insn::CallGlobalUnary { .. }
            | Insn::IsInstanceGlobal { .. }
            | Insn::IsSubclassGlobal { .. }
            | Insn::CallReg { .. } => $on_none,
        }
    };
}

/// Return the descriptor pool index carried by `insn`, if any.
#[inline]
pub(crate) fn desc_idx(insn: &Insn) -> Option<DescIdx> {
    dispatch_desc_idx!(insn, some: |idx| Some(*idx), none: None)
}

/// Update the descriptor pool index carried by `insn`, returning `true` if
/// `insn` carries a descriptor index.
#[inline]
pub(crate) fn set_desc_idx(insn: &mut Insn, new_idx: DescIdx) -> bool {
    dispatch_desc_idx!(
        insn,
        some: |idx| {
            *idx = new_idx;
            true
        },
        none: false,
    )
}

/// Verify that any descriptor index carried by `insn` is within `descs` and
/// references the matching [`InsnDesc`] variant.
///
/// Exhaustive over all [`Insn`] variants so descriptor-backed opcodes cannot
/// drift silently.
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn check_insn_desc(insn: &Insn, descs: &[InsnDesc]) -> Result<(), String> {
    macro_rules! expect_desc {
        ($idx:expr, $variant:path, $label:literal) => {{
            let idx = *$idx as usize;
            let Some(desc) = descs.get(idx) else {
                return Err(format!(
                    "descriptor index {idx} out of bounds (descs.len() == {}) for {}",
                    descs.len(),
                    $label
                ));
            };
            if !matches!(desc, $variant(_)) {
                return Err(format!(
                    "descriptor index {idx} has wrong variant for {} (expected {})",
                    $label, $label
                ));
            }
            Ok(())
        }};
    }

    match insn {
        Insn::JumpIfIterNotIntRangeExact(idx, _) => {
            expect_desc!(idx, InsnDesc::IntRangeExactGuard, "IntRangeExactGuard")
        }
        Insn::CallInlineBinOp(idx, _) => {
            expect_desc!(idx, InsnDesc::CallInlineBinOp, "CallInlineBinOp")
        }
        Insn::CallMethodExpanded(idx) => {
            expect_desc!(idx, InsnDesc::CallMethodExpanded, "CallMethodExpanded")
        }
        Insn::CallExArgs(idx) => expect_desc!(idx, InsnDesc::CallExArgs, "CallExArgs"),
        Insn::CallMethodKw(idx) => expect_desc!(idx, InsnDesc::CallMethodKw, "CallMethodKw"),
        Insn::CallSuperMethod(idx) => {
            expect_desc!(idx, InsnDesc::CallSuperMethod, "CallSuperMethod")
        }
        Insn::MatchClassPositional(idx) => {
            expect_desc!(idx, InsnDesc::MatchClassPositional, "MatchClassPositional")
        }
        Insn::MakeFunction(idx) => expect_desc!(idx, InsnDesc::MakeFunction, "MakeFunction"),
        Insn::MatchExceptStar(idx, _) => {
            expect_desc!(idx, InsnDesc::MatchExceptStar, "MatchExceptStar")
        }
        Insn::MakeClass(idx) => expect_desc!(idx, InsnDesc::MakeClass, "MakeClass"),
        Insn::ListExtendCall(idx) => {
            expect_desc!(idx, InsnDesc::ListExtendCall, "ListExtendCall")
        }
        Insn::DictMergeKwCall(idx) => {
            expect_desc!(idx, InsnDesc::DictMergeKwCall, "DictMergeKwCall")
        }
        Insn::SetItemKwCall(idx) => expect_desc!(idx, InsnDesc::SetItemKwCall, "SetItemKwCall"),
        Insn::BuildConstKeyDict { template_idx, .. } => {
            expect_desc!(template_idx, InsnDesc::ConstKeyDict, "ConstKeyDict")
        }
        Insn::DictGetAddStore(idx) => {
            expect_desc!(idx, InsnDesc::DictGetAddStore, "DictGetAddStore")
        }

        Insn::LoadConst(..)
        | Insn::LoadGlobal(..)
        | Insn::LoadClassName(..)
        | Insn::StoreGlobal(..)
        | Insn::LoadCell(..)
        | Insn::StoreCell(..)
        | Insn::DeleteCell(..)
        | Insn::LoadClassDeref(..)
        | Insn::LoadNone(..)
        | Insn::Move(..)
        | Insn::BinOp(..)
        | Insn::BinOpInPlace(..)
        | Insn::BinOpConst(..)
        | Insn::BinOpImm(..)
        | Insn::UnaryOp(..)
        | Insn::MatchSeqExcluded(..)
        | Insn::MatchMapping(..)
        | Insn::GetAttr(..)
        | Insn::GetAttrForWith(..)
        | Insn::LoadSpecialForWith { .. }
        | Insn::SetAttr(..)
        | Insn::DeleteAttr(..)
        | Insn::GetItem(..)
        | Insn::GetItemSeqIntOrExit(..)
        | Insn::GetSlice(..)
        | Insn::SetItem(..)
        | Insn::DeleteItem(..)
        | Insn::DeleteName(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::DeleteLocal(..)
        | Insn::Jump(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::CountCmpJumpTrue(..)
        | Insn::CountCmpJumpFalse(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::LenSeqOrExit(..)
        | Insn::Call(..)
        | Insn::CallMemo(..)
        | Insn::CallMethod { .. }
        | Insn::CallKw { .. }
        | Insn::LoadSuperMethod { .. }
        | Insn::CallSpecialForWith { .. }
        | Insn::Return(..)
        | Insn::ReturnNone
        | Insn::BuildList(..)
        | Insn::BuildListReserve(..)
        | Insn::BuildDictReserve(..)
        | Insn::BuildTuple(..)
        | Insn::BuildString(..)
        | Insn::FormatValue(..)
        | Insn::FormatValueSpec(..)
        | Insn::BuildSlice(..)
        | Insn::BuildDict(..)
        | Insn::Unpack(..)
        | Insn::UnpackEx { .. }
        | Insn::GetIter(..)
        | Insn::ForIter(..)
        | Insn::ForIterBack(..)
        | Insn::ForIterBackInt(..)
        | Insn::CheckLocal(..)
        | Insn::RaiseAssert(..)
        | Insn::RaiseValue(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(..)
        | Insn::ImportModule(..)
        | Insn::ImportFromAttr(..)
        | Insn::ImportStar(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::LoadExc(..)
        | Insn::LoadExcTraceback(..)
        | Insn::MatchExcept(..)
        | Insn::EndExcept
        | Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::MakeTypeVar(..)
        | Insn::SetTypeVarAttr(..)
        | Insn::MakeTypeAlias(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::DictUpdate(..)
        | Insn::Yield { .. }
        | Insn::YieldFrom { .. }
        | Insn::GetAwaitable(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::Concat { .. }
        | Insn::SyncModuleGlobal(..)
        | Insn::DeleteModuleGlobal(..)
        | Insn::TypeIsGlobal { .. }
        | Insn::TypeIsGlobalJump { .. }
        | Insn::CallGlobalUnary { .. }
        | Insn::IsInstanceGlobal { .. }
        | Insn::IsSubclassGlobal { .. }
        | Insn::CallReg { .. } => Ok(()),
    }
}

/// Visit every `names`-pool index directly carried on `insn` (not in `descs`).
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_insn_name_idx(insn: &Insn, mut f: impl FnMut(u16)) {
    match insn {
        Insn::LoadGlobal(_, idx)
        | Insn::LoadClassName(_, _, idx)
        | Insn::StoreGlobal(idx, _)
        | Insn::GetAttr(_, _, idx)
        | Insn::GetAttrForWith(_, _, idx, _)
        | Insn::LoadSpecialForWith { name_idx: idx, .. }
        | Insn::SetAttr(_, idx, _)
        | Insn::DeleteAttr(_, idx)
        | Insn::DeleteName(idx)
        | Insn::DeleteLocal(_, idx, _)
        | Insn::CallMethod { name_idx: idx, .. }
        | Insn::LoadSuperMethod { name_idx: idx, .. }
        | Insn::CheckLocal(_, idx)
        | Insn::ImportModule(_, idx)
        | Insn::ImportFromAttr(_, _, idx)
        | Insn::SetTypeVarAttr(_, idx, _)
        | Insn::SyncModuleGlobal(_, idx)
        | Insn::DeleteModuleGlobal(idx)
        | Insn::CallGlobalUnary { name_idx: idx, .. } => f(*idx),

        Insn::TypeIsGlobal {
            type_name_idx,
            target_name_idx,
            ..
        }
        | Insn::TypeIsGlobalJump {
            type_name_idx,
            target_name_idx,
            ..
        } => {
            f(*type_name_idx);
            f(*target_name_idx);
        }

        Insn::IsInstanceGlobal {
            fn_name_idx,
            t0_idx,
            t1_idx,
            ..
        } => {
            f(*fn_name_idx);
            f(*t0_idx);
            if *t1_idx != u16::MAX {
                f(*t1_idx);
            }
        }

        Insn::IsSubclassGlobal {
            fn_name_idx,
            cls_idx,
            base_idx,
            ..
        } => {
            f(*fn_name_idx);
            f(*cls_idx);
            f(*base_idx);
        }

        Insn::LoadConst(..)
        | Insn::LoadCell(..)
        | Insn::StoreCell(..)
        | Insn::DeleteCell(..)
        | Insn::LoadClassDeref(..)
        | Insn::LoadNone(..)
        | Insn::Move(..)
        | Insn::BinOp(..)
        | Insn::BinOpInPlace(..)
        | Insn::BinOpConst(..)
        | Insn::BinOpImm(..)
        | Insn::UnaryOp(..)
        | Insn::MatchSeqExcluded(..)
        | Insn::MatchMapping(..)
        | Insn::GetItem(..)
        | Insn::GetItemSeqIntOrExit(..)
        | Insn::GetSlice(..)
        | Insn::SetItem(..)
        | Insn::DeleteItem(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::Jump(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::CountCmpJumpTrue(..)
        | Insn::CountCmpJumpFalse(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::LenSeqOrExit(..)
        | Insn::CallInlineBinOp(..)
        | Insn::Call(..)
        | Insn::CallMemo(..)
        | Insn::CallMethodExpanded(..)
        | Insn::CallKw { .. }
        | Insn::CallExArgs(..)
        | Insn::CallMethodKw(..)
        | Insn::CallSuperMethod(..)
        | Insn::CallSpecialForWith { .. }
        | Insn::Return(..)
        | Insn::ReturnNone
        | Insn::BuildList(..)
        | Insn::BuildListReserve(..)
        | Insn::BuildDictReserve(..)
        | Insn::BuildTuple(..)
        | Insn::BuildString(..)
        | Insn::FormatValue(..)
        | Insn::FormatValueSpec(..)
        | Insn::BuildSlice(..)
        | Insn::BuildDict(..)
        | Insn::Unpack(..)
        | Insn::UnpackEx { .. }
        | Insn::GetIter(..)
        | Insn::ForIter(..)
        | Insn::ForIterBack(..)
        | Insn::ForIterBackInt(..)
        | Insn::RaiseAssert(..)
        | Insn::RaiseValue(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(..)
        | Insn::MatchClassPositional(..)
        | Insn::MakeFunction(..)
        | Insn::ImportStar(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::LoadExc(..)
        | Insn::LoadExcTraceback(..)
        | Insn::MatchExcept(..)
        | Insn::MatchExceptStar(..)
        | Insn::EndExcept
        | Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::MakeClass(..)
        | Insn::MakeTypeVar(..)
        | Insn::MakeTypeAlias(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::ListExtendCall(..)
        | Insn::DictUpdate(..)
        | Insn::DictMergeKwCall(..)
        | Insn::SetItemKwCall(..)
        | Insn::Yield { .. }
        | Insn::YieldFrom { .. }
        | Insn::GetAwaitable(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::Concat { .. }
        | Insn::BuildConstKeyDict { .. }
        | Insn::CallReg { .. }
        | Insn::DictGetAddStore(..) => {}
    }
}

/// Visit every `names`-pool index carried on a side-table [`InsnDesc`].
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_desc_name_idx(desc: &InsnDesc, mut f: impl FnMut(u16)) {
    match desc {
        InsnDesc::CallMethodExpanded(d) => f(d.name_idx),
        InsnDesc::CallMethodKw(d) => f(d.name_idx),
        InsnDesc::CallSuperMethod(d) => {
            f(d.name_idx);
            if let Some(super_name_idx) = d.fused_super_name_idx {
                f(super_name_idx);
            }
        }
        InsnDesc::MakeClass(d) => f(d.name_idx),
        InsnDesc::ListExtendCall(d) => {
            if let KwCallName::Method { name_idx, .. } = d.name {
                f(name_idx);
            }
        }
        InsnDesc::DictMergeKwCall(d) => {
            if let KwCallName::Method { name_idx, .. } = d.name {
                f(name_idx);
            }
        }
        InsnDesc::SetItemKwCall(d) => {
            if let KwCallName::Method { name_idx, .. } = d.name {
                f(name_idx);
            }
        }
        InsnDesc::DictGetAddStore(d) => f(d.method_name_idx),
        InsnDesc::IntRangeExactGuard(_)
        | InsnDesc::CallInlineBinOp(_)
        | InsnDesc::CallExArgs(_)
        | InsnDesc::MatchClassPositional(_)
        | InsnDesc::MakeFunction(_)
        | InsnDesc::MatchExceptStar(_)
        | InsnDesc::ConstKeyDict(_) => {}
    }
}

/// Visit every `cell_slots` index carried on `insn`.
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_insn_cell_idx(insn: &Insn, mut f: impl FnMut(u16)) {
    match insn {
        Insn::LoadCell(_, idx)
        | Insn::StoreCell(idx, _)
        | Insn::DeleteCell(idx, _)
        | Insn::LoadClassDeref(_, idx) => f(*idx),

        Insn::LoadConst(..)
        | Insn::LoadGlobal(..)
        | Insn::LoadClassName(..)
        | Insn::StoreGlobal(..)
        | Insn::LoadNone(..)
        | Insn::Move(..)
        | Insn::BinOp(..)
        | Insn::BinOpInPlace(..)
        | Insn::BinOpConst(..)
        | Insn::BinOpImm(..)
        | Insn::UnaryOp(..)
        | Insn::MatchSeqExcluded(..)
        | Insn::MatchMapping(..)
        | Insn::GetAttr(..)
        | Insn::GetAttrForWith(..)
        | Insn::LoadSpecialForWith { .. }
        | Insn::SetAttr(..)
        | Insn::DeleteAttr(..)
        | Insn::GetItem(..)
        | Insn::GetItemSeqIntOrExit(..)
        | Insn::GetSlice(..)
        | Insn::SetItem(..)
        | Insn::DeleteItem(..)
        | Insn::DeleteName(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::DeleteLocal(..)
        | Insn::Jump(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::CountCmpJumpTrue(..)
        | Insn::CountCmpJumpFalse(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::LenSeqOrExit(..)
        | Insn::CallInlineBinOp(..)
        | Insn::Call(..)
        | Insn::CallMemo(..)
        | Insn::CallMethod { .. }
        | Insn::CallMethodExpanded(..)
        | Insn::CallKw { .. }
        | Insn::CallExArgs(..)
        | Insn::CallMethodKw(..)
        | Insn::LoadSuperMethod { .. }
        | Insn::CallSuperMethod(..)
        | Insn::CallSpecialForWith { .. }
        | Insn::Return(..)
        | Insn::ReturnNone
        | Insn::BuildList(..)
        | Insn::BuildListReserve(..)
        | Insn::BuildDictReserve(..)
        | Insn::BuildTuple(..)
        | Insn::BuildString(..)
        | Insn::FormatValue(..)
        | Insn::FormatValueSpec(..)
        | Insn::BuildSlice(..)
        | Insn::BuildDict(..)
        | Insn::Unpack(..)
        | Insn::UnpackEx { .. }
        | Insn::GetIter(..)
        | Insn::ForIter(..)
        | Insn::ForIterBack(..)
        | Insn::ForIterBackInt(..)
        | Insn::CheckLocal(..)
        | Insn::RaiseAssert(..)
        | Insn::RaiseValue(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(..)
        | Insn::MatchClassPositional(..)
        | Insn::MakeFunction(..)
        | Insn::ImportModule(..)
        | Insn::ImportFromAttr(..)
        | Insn::ImportStar(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::LoadExc(..)
        | Insn::LoadExcTraceback(..)
        | Insn::MatchExcept(..)
        | Insn::MatchExceptStar(..)
        | Insn::EndExcept
        | Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::MakeClass(..)
        | Insn::MakeTypeVar(..)
        | Insn::SetTypeVarAttr(..)
        | Insn::MakeTypeAlias(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::ListExtendCall(..)
        | Insn::DictUpdate(..)
        | Insn::DictMergeKwCall(..)
        | Insn::SetItemKwCall(..)
        | Insn::Yield { .. }
        | Insn::YieldFrom { .. }
        | Insn::GetAwaitable(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::Concat { .. }
        | Insn::SyncModuleGlobal(..)
        | Insn::DeleteModuleGlobal(..)
        | Insn::TypeIsGlobal { .. }
        | Insn::TypeIsGlobalJump { .. }
        | Insn::BuildConstKeyDict { .. }
        | Insn::CallGlobalUnary { .. }
        | Insn::IsInstanceGlobal { .. }
        | Insn::IsSubclassGlobal { .. }
        | Insn::CallReg { .. }
        | Insn::DictGetAddStore(..) => {}
    }
}

/// Visit every iterator slot index directly carried on `insn` (not in `descs`).
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_insn_iter_slot(insn: &Insn, mut f: impl FnMut(u8)) {
    match insn {
        Insn::GetIter(slot, _)
        | Insn::ForIter(_, slot, _)
        | Insn::ForIterBack(_, slot, _)
        | Insn::ForIterBackInt(_, slot, _)
        | Insn::JumpIfIterNotIntRange(slot, _)
        | Insn::JumpIfIterNotIndexedSeq(slot, _)
        | Insn::JumpIfIterNotPairCursor(slot, _)
        | Insn::JumpIfIterNotEnumerate(slot, _) => f(*slot),

        Insn::LoadConst(..)
        | Insn::LoadGlobal(..)
        | Insn::LoadClassName(..)
        | Insn::StoreGlobal(..)
        | Insn::LoadCell(..)
        | Insn::StoreCell(..)
        | Insn::DeleteCell(..)
        | Insn::LoadClassDeref(..)
        | Insn::LoadNone(..)
        | Insn::Move(..)
        | Insn::BinOp(..)
        | Insn::BinOpInPlace(..)
        | Insn::BinOpConst(..)
        | Insn::BinOpImm(..)
        | Insn::UnaryOp(..)
        | Insn::MatchSeqExcluded(..)
        | Insn::MatchMapping(..)
        | Insn::GetAttr(..)
        | Insn::GetAttrForWith(..)
        | Insn::LoadSpecialForWith { .. }
        | Insn::SetAttr(..)
        | Insn::DeleteAttr(..)
        | Insn::GetItem(..)
        | Insn::GetItemSeqIntOrExit(..)
        | Insn::GetSlice(..)
        | Insn::SetItem(..)
        | Insn::DeleteItem(..)
        | Insn::DeleteName(..)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::DeleteLocal(..)
        | Insn::Jump(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::CountCmpJumpTrue(..)
        | Insn::CountCmpJumpFalse(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::LenSeqOrExit(..)
        | Insn::CallInlineBinOp(..)
        | Insn::Call(..)
        | Insn::CallMemo(..)
        | Insn::CallMethod { .. }
        | Insn::CallMethodExpanded(..)
        | Insn::CallKw { .. }
        | Insn::CallExArgs(..)
        | Insn::CallMethodKw(..)
        | Insn::LoadSuperMethod { .. }
        | Insn::CallSuperMethod(..)
        | Insn::CallSpecialForWith { .. }
        | Insn::Return(..)
        | Insn::ReturnNone
        | Insn::BuildList(..)
        | Insn::BuildListReserve(..)
        | Insn::BuildDictReserve(..)
        | Insn::BuildTuple(..)
        | Insn::BuildString(..)
        | Insn::FormatValue(..)
        | Insn::FormatValueSpec(..)
        | Insn::BuildSlice(..)
        | Insn::BuildDict(..)
        | Insn::Unpack(..)
        | Insn::UnpackEx { .. }
        | Insn::CheckLocal(..)
        | Insn::RaiseAssert(..)
        | Insn::RaiseValue(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(..)
        | Insn::MatchClassPositional(..)
        | Insn::MakeFunction(..)
        | Insn::ImportModule(..)
        | Insn::ImportFromAttr(..)
        | Insn::ImportStar(..)
        | Insn::SetupExcept(..)
        | Insn::PopExcept
        | Insn::LoadExc(..)
        | Insn::LoadExcTraceback(..)
        | Insn::MatchExcept(..)
        | Insn::MatchExceptStar(..)
        | Insn::EndExcept
        | Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::MakeClass(..)
        | Insn::MakeTypeVar(..)
        | Insn::SetTypeVarAttr(..)
        | Insn::MakeTypeAlias(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::ListExtendCall(..)
        | Insn::DictUpdate(..)
        | Insn::DictMergeKwCall(..)
        | Insn::SetItemKwCall(..)
        | Insn::Yield { .. }
        | Insn::YieldFrom { .. }
        | Insn::GetAwaitable(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::Concat { .. }
        | Insn::SyncModuleGlobal(..)
        | Insn::DeleteModuleGlobal(..)
        | Insn::TypeIsGlobal { .. }
        | Insn::TypeIsGlobalJump { .. }
        | Insn::BuildConstKeyDict { .. }
        | Insn::CallGlobalUnary { .. }
        | Insn::IsInstanceGlobal { .. }
        | Insn::IsSubclassGlobal { .. }
        | Insn::CallReg { .. }
        | Insn::DictGetAddStore(..) => {}
    }
}

/// Visit every iterator slot index carried on a side-table [`InsnDesc`].
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_desc_iter_slot(desc: &InsnDesc, mut f: impl FnMut(u8)) {
    match desc {
        InsnDesc::IntRangeExactGuard(g) => f(g.slot),
        InsnDesc::CallInlineBinOp(_)
        | InsnDesc::CallMethodExpanded(_)
        | InsnDesc::CallExArgs(_)
        | InsnDesc::CallMethodKw(_)
        | InsnDesc::CallSuperMethod(_)
        | InsnDesc::MatchClassPositional(_)
        | InsnDesc::MakeFunction(_)
        | InsnDesc::MatchExceptStar(_)
        | InsnDesc::MakeClass(_)
        | InsnDesc::ListExtendCall(_)
        | InsnDesc::DictMergeKwCall(_)
        | InsnDesc::SetItemKwCall(_)
        | InsnDesc::ConstKeyDict(_)
        | InsnDesc::DictGetAddStore(_) => {}
    }
}

/// Visit every `fn_protos` index carried on a side-table [`InsnDesc`].
#[inline]
#[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
pub(crate) fn for_each_desc_proto_idx(desc: &InsnDesc, mut f: impl FnMut(u16)) {
    match desc {
        InsnDesc::MakeFunction(d) => f(d.proto_idx),
        InsnDesc::MakeClass(d) => f(d.proto_idx),
        InsnDesc::CallInlineBinOp(d) => f(d.proto),
        InsnDesc::IntRangeExactGuard(_)
        | InsnDesc::CallMethodExpanded(_)
        | InsnDesc::CallExArgs(_)
        | InsnDesc::CallMethodKw(_)
        | InsnDesc::CallSuperMethod(_)
        | InsnDesc::MatchClassPositional(_)
        | InsnDesc::MatchExceptStar(_)
        | InsnDesc::ListExtendCall(_)
        | InsnDesc::DictMergeKwCall(_)
        | InsnDesc::SetItemKwCall(_)
        | InsnDesc::ConstKeyDict(_)
        | InsnDesc::DictGetAddStore(_) => {}
    }
}

/// Exhaustive single-source-of-truth dispatch for direct constant-pool indices
/// carried on both `&Insn` and `&mut Insn`.
macro_rules! dispatch_insn_const_idx {
    ($insn:expr, some: |$c:ident| $on_some:expr, none: $on_none:expr $(,)?) => {
        match $insn {
            Insn::LoadConst(_, $c)
            | Insn::BinOpConst(_, _, _, $c, _)
            | Insn::CmpJumpIfFalseConst(_, _, $c, _)
            | Insn::CmpJumpIfTrueConst(_, _, $c, _)
            | Insn::MakeTypeAlias(_, $c, _, _)
            | Insn::MakeTypeVar(_, $c, _)
            | Insn::CallKw {
                kwnames_idx: $c, ..
            } => $on_some,

            Insn::LoadGlobal(..)
            | Insn::LoadClassName(..)
            | Insn::StoreGlobal(..)
            | Insn::LoadCell(..)
            | Insn::StoreCell(..)
            | Insn::DeleteCell(..)
            | Insn::LoadClassDeref(..)
            | Insn::LoadNone(..)
            | Insn::Move(..)
            | Insn::BinOp(..)
            | Insn::BinOpInPlace(..)
            | Insn::BinOpImm(..)
            | Insn::UnaryOp(..)
            | Insn::MatchSeqExcluded(..)
            | Insn::MatchMapping(..)
            | Insn::GetAttr(..)
            | Insn::GetAttrForWith(..)
            | Insn::LoadSpecialForWith { .. }
            | Insn::SetAttr(..)
            | Insn::DeleteAttr(..)
            | Insn::GetItem(..)
            | Insn::GetItemSeqIntOrExit(..)
            | Insn::GetSlice(..)
            | Insn::SetItem(..)
            | Insn::DeleteItem(..)
            | Insn::DeleteName(..)
            | Insn::PushTypeParamEnv
            | Insn::PopTypeParamEnv
            | Insn::DeleteLocal(..)
            | Insn::Jump(..)
            | Insn::JumpIfFalse(..)
            | Insn::JumpIfTrue(..)
            | Insn::CmpJumpIfFalse(..)
            | Insn::CmpJumpIfTrue(..)
            | Insn::JumpIfNotInt(..)
            | Insn::JumpIfNotSeq(..)
            | Insn::CountCmpJumpTrue(..)
            | Insn::CountCmpJumpFalse(..)
            | Insn::JumpIfIterNotIntRange(..)
            | Insn::JumpIfIterNotIndexedSeq(..)
            | Insn::JumpIfIterNotPairCursor(..)
            | Insn::JumpIfIterNotEnumerate(..)
            | Insn::JumpIfIterNotIntRangeExact(..)
            | Insn::JumpIfNotBuiltinLen(..)
            | Insn::LenSeqOrExit(..)
            | Insn::CallInlineBinOp(..)
            | Insn::Call(..)
            | Insn::CallMemo(..)
            | Insn::CallMethod { .. }
            | Insn::CallMethodExpanded(..)
            | Insn::CallExArgs(..)
            | Insn::CallMethodKw(..)
            | Insn::LoadSuperMethod { .. }
            | Insn::CallSuperMethod(..)
            | Insn::CallSpecialForWith { .. }
            | Insn::Return(..)
            | Insn::ReturnNone
            | Insn::BuildList(..)
            | Insn::BuildListReserve(..)
            | Insn::BuildDictReserve(..)
            | Insn::BuildTuple(..)
            | Insn::BuildString(..)
            | Insn::FormatValue(..)
            | Insn::FormatValueSpec(..)
            | Insn::BuildSlice(..)
            | Insn::BuildDict(..)
            | Insn::Unpack(..)
            | Insn::UnpackEx { .. }
            | Insn::GetIter(..)
            | Insn::ForIter(..)
            | Insn::ForIterBack(..)
            | Insn::ForIterBackInt(..)
            | Insn::CheckLocal(..)
            | Insn::RaiseAssert(..)
            | Insn::RaiseValue(..)
            | Insn::RaiseFrom(..)
            | Insn::RaiseReRaise
            | Insn::RaiseExceptStarResidual(..)
            | Insn::MatchClassPositional(..)
            | Insn::MakeFunction(..)
            | Insn::ImportModule(..)
            | Insn::ImportFromAttr(..)
            | Insn::ImportStar(..)
            | Insn::SetupExcept(..)
            | Insn::PopExcept
            | Insn::LoadExc(..)
            | Insn::LoadExcTraceback(..)
            | Insn::MatchExcept(..)
            | Insn::MatchExceptStar(..)
            | Insn::EndExcept
            | Insn::PushExcContext(..)
            | Insn::PopExcContext
            | Insn::MakeClass(..)
            | Insn::SetTypeVarAttr(..)
            | Insn::PrintExpr(..)
            | Insn::SetAdd(..)
            | Insn::SumStep(..)
            | Insn::ListAppend(..)
            | Insn::ListExtend(..)
            | Insn::ListExtendCall(..)
            | Insn::DictUpdate(..)
            | Insn::DictMergeKwCall(..)
            | Insn::SetItemKwCall(..)
            | Insn::Yield { .. }
            | Insn::YieldFrom { .. }
            | Insn::GetAwaitable(..)
            | Insn::RecordClassStore(..)
            | Insn::RecordClassDel(..)
            | Insn::Concat { .. }
            | Insn::SyncModuleGlobal(..)
            | Insn::DeleteModuleGlobal(..)
            | Insn::TypeIsGlobal { .. }
            | Insn::TypeIsGlobalJump { .. }
            | Insn::BuildConstKeyDict { .. }
            | Insn::CallGlobalUnary { .. }
            | Insn::IsInstanceGlobal { .. }
            | Insn::IsSubclassGlobal { .. }
            | Insn::CallReg { .. }
            | Insn::DictGetAddStore(..) => $on_none,
        }
    };
}

/// Exhaustive single-source-of-truth dispatch for constant-pool indices
/// carried on both `&InsnDesc` and `&mut InsnDesc`.
macro_rules! dispatch_desc_const_idx {
    ($desc:expr, some: |$c:ident| $on_some:expr, none: $on_none:expr $(,)?) => {
        match $desc {
            InsnDesc::CallMethodKw(CallMethodKwDesc {
                kwnames_idx: $c, ..
            }) => $on_some,
            InsnDesc::CallExArgs(CallExArgsDesc {
                nkw,
                kwnames_idx: $c,
                ..
            }) => {
                if *nkw > 0 {
                    $on_some
                } else {
                    $on_none
                }
            }
            InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                nkw,
                kwnames_idx: $c,
                ..
            }) => {
                if *nkw > 0 {
                    $on_some
                } else {
                    $on_none
                }
            }
            InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                delta_const_idx: $c,
                ..
            }) => {
                if *$c != u16::MAX {
                    $on_some
                } else {
                    $on_none
                }
            }
            InsnDesc::IntRangeExactGuard(_)
            | InsnDesc::CallInlineBinOp(_)
            | InsnDesc::CallMethodExpanded(_)
            | InsnDesc::CallSuperMethod(_)
            | InsnDesc::MakeFunction(_)
            | InsnDesc::MatchExceptStar(_)
            | InsnDesc::MakeClass(_)
            | InsnDesc::ListExtendCall(_)
            | InsnDesc::DictMergeKwCall(_)
            | InsnDesc::SetItemKwCall(_)
            | InsnDesc::ConstKeyDict(_) => $on_none,
        }
    };
}

/// Visit every constant-pool index directly carried on `insn` (not in `descs`).
#[inline]
pub(crate) fn for_each_insn_const_idx(insn: &Insn, mut f: impl FnMut(u16)) {
    dispatch_insn_const_idx!(insn, some: |c| f(*c), none: {});
}

/// Visit every constant-pool index carried on a side-table [`InsnDesc`].
#[inline]
pub(crate) fn for_each_desc_const_idx(desc: &InsnDesc, mut f: impl FnMut(u16)) {
    dispatch_desc_const_idx!(desc, some: |c| f(*c), none: {});
}

/// Remap every constant-pool index directly carried on `insn` (not in `descs`).
#[inline]
pub(crate) fn remap_insn_const_indices(insn: &mut Insn, mut remap: impl FnMut(u16) -> u16) {
    dispatch_insn_const_idx!(insn, some: |c| *c = remap(*c), none: {});
}

/// Remap every constant-pool index carried on a side-table [`InsnDesc`].
#[inline]
pub(crate) fn remap_desc_const_indices(desc: &mut InsnDesc, mut remap: impl FnMut(u16) -> u16) {
    dispatch_desc_const_idx!(desc, some: |c| *c = remap(*c), none: {});
}

/// Remap every constant-pool index across an instruction stream and its
/// descriptor pool, visiting each descriptor entry at most once so shared
/// [`DescIdx`] entries are never double-remapped.
pub(crate) fn remap_const_indices(
    insns: &mut [Insn],
    descs: &mut [InsnDesc],
    mut remap: impl FnMut(u16) -> u16,
) {
    for insn in insns {
        remap_insn_const_indices(insn, &mut remap);
    }
    for desc in descs {
        remap_desc_const_indices(desc, &mut remap);
    }
}

/// Return the canonical [`InsnEffects`] bitflags for `insn`.
///
/// Exhaustive over all [`Insn`] variants: a newly added opcode must be
/// classified explicitly here.
#[inline]
pub(crate) fn insn_effects(insn: &Insn) -> InsnEffects {
    const R: InsnEffects = InsnEffects::MAY_RAISE;
    const I: InsnEffects = InsnEffects::MAY_INVALIDATE_NAMED_LOCALS;
    const C: InsnEffects = InsnEffects::CONTROL_FLOW;
    const T: InsnEffects = InsnEffects::TERMINATOR;
    const L: InsnEffects = InsnEffects::LATE_STAGE_GUARD;

    let mut effects = match insn {
        // Pure non-raising, non-reentrant value/container builders & moves.
        Insn::LoadConst(..)
        | Insn::LoadNone(..)
        | Insn::Move(..)
        | Insn::BuildList(..)
        | Insn::BuildListReserve(..)
        | Insn::BuildDictReserve(..)
        | Insn::BuildConstKeyDict { .. }
        | Insn::BuildTuple(..)
        | Insn::BuildString(..)
        | Insn::BuildSlice(..)
        | Insn::MakeFunction(..) => InsnEffects::NONE,

        // May raise (NameError/UnboundLocalError) but read runtime-owned
        // namespaces/slots without invoking Python protocols.
        Insn::LoadGlobal(..)
        | Insn::LoadClassName(..)
        | Insn::LoadCell(..)
        | Insn::CheckLocal(..) => R,

        // Non-raising scope/exception-context bookkeeping (conservative named-local barrier).
        Insn::PushExcContext(..)
        | Insn::PopExcContext
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv => I,

        // Non-raising control-flow / exception-region transitions.
        Insn::Jump(..) | Insn::SetupExcept(..) | Insn::PopExcept | Insn::EndExcept => C.union(I),

        // Non-raising unconditional terminators.
        Insn::Return(..) | Insn::ReturnNone => T.union(C).union(I),

        // Raising unconditional terminators (includes S1 RaiseExceptStarResidual).
        Insn::RaiseAssert(..)
        | Insn::RaiseValue(..)
        | Insn::RaiseExceptStarResidual(..)
        | Insn::RaiseFrom(..)
        | Insn::RaiseReRaise => T.union(C).union(R).union(I),

        // Pre-late-stage branching / suspension control flow (includes S1 MatchExceptStar & YieldFrom).
        Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::ForIter(..)
        | Insn::MatchExcept(..)
        | Insn::MatchExceptStar(..)
        | Insn::Yield { .. }
        | Insn::YieldFrom { .. } => C.union(R).union(I),

        // Late-stage branching guard / rotated-loop opcodes.
        Insn::JumpIfNotInt(..)
        | Insn::JumpIfNotSeq(..)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::GetItemSeqIntOrExit(..)
        | Insn::JumpIfNotBuiltinLen(..)
        | Insn::LenSeqOrExit(..)
        | Insn::CountCmpJumpTrue(..)
        | Insn::CountCmpJumpFalse(..)
        | Insn::CallInlineBinOp(..)
        | Insn::ForIterBack(..)
        | Insn::ForIterBackInt(..)
        | Insn::TypeIsGlobalJump { .. } => C.union(R).union(I).union(L),

        // Late-stage non-branching guard opcodes.
        Insn::TypeIsGlobal { .. }
        | Insn::CallGlobalUnary { .. }
        | Insn::IsInstanceGlobal { .. }
        | Insn::IsSubclassGlobal { .. }
        | Insn::CallReg { .. }
        | Insn::DictGetAddStore(..) => R.union(I).union(L),

        // Potentially-raising / re-entrant straight-line opcodes.
        Insn::StoreGlobal(..)
        | Insn::StoreCell(..)
        | Insn::DeleteCell(..)
        | Insn::LoadClassDeref(..)
        | Insn::BinOp(..)
        | Insn::BinOpInPlace(..)
        | Insn::BinOpConst(..)
        | Insn::BinOpImm(..)
        | Insn::UnaryOp(..)
        | Insn::MatchSeqExcluded(..)
        | Insn::MatchMapping(..)
        | Insn::GetAttr(..)
        | Insn::GetAttrForWith(..)
        | Insn::LoadSpecialForWith { .. }
        | Insn::SetAttr(..)
        | Insn::DeleteAttr(..)
        | Insn::GetItem(..)
        | Insn::GetSlice(..)
        | Insn::SetItem(..)
        | Insn::DeleteItem(..)
        | Insn::DeleteName(..)
        | Insn::DeleteLocal(..)
        | Insn::Call(..)
        | Insn::CallMemo(..)
        | Insn::CallMethod { .. }
        | Insn::CallMethodExpanded(..)
        | Insn::CallKw { .. }
        | Insn::CallExArgs(..)
        | Insn::CallMethodKw(..)
        | Insn::LoadSuperMethod { .. }
        | Insn::CallSuperMethod(..)
        | Insn::CallSpecialForWith { .. }
        | Insn::FormatValue(..)
        | Insn::FormatValueSpec(..)
        | Insn::BuildDict(..)
        | Insn::Unpack(..)
        | Insn::UnpackEx { .. }
        | Insn::GetIter(..)
        | Insn::MatchClassPositional(..)
        | Insn::ImportModule(..)
        | Insn::ImportFromAttr(..)
        | Insn::ImportStar(..)
        | Insn::LoadExc(..)
        | Insn::LoadExcTraceback(..)
        | Insn::MakeClass(..)
        | Insn::MakeTypeVar(..)
        | Insn::SetTypeVarAttr(..)
        | Insn::MakeTypeAlias(..)
        | Insn::PrintExpr(..)
        | Insn::SetAdd(..)
        | Insn::SumStep(..)
        | Insn::ListAppend(..)
        | Insn::ListExtend(..)
        | Insn::ListExtendCall(..)
        | Insn::DictUpdate(..)
        | Insn::DictMergeKwCall(..)
        | Insn::SetItemKwCall(..)
        | Insn::GetAwaitable(..)
        | Insn::RecordClassStore(..)
        | Insn::RecordClassDel(..)
        | Insn::Concat { .. }
        | Insn::SyncModuleGlobal(..)
        | Insn::DeleteModuleGlobal(..) => R.union(I),
    };

    if !matches!(insn, Insn::SetupExcept(_)) && jump_offset(insn).is_some_and(|off| off < 0) {
        effects = effects.union(InsnEffects::BACK_EDGE);
    }

    effects
}

/// Returns `true` when `insn` ends a basic block (either branches/sets up a
/// jump target or terminates execution with no fallthrough).
#[inline]
pub(crate) fn ends_basic_block(insn: &Insn) -> bool {
    jump_offset(insn).is_some() || insn_effects(insn).contains(InsnEffects::TERMINATOR)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        InsnEffects, desc_idx, ends_basic_block, for_each_desc_const_idx, for_each_insn_const_idx,
        for_each_read, for_each_write, insn_effects, insn_reads_reg, insn_writes_reg, jump_offset,
        jump_offset_mut, kwcall_name_subst, remap_const_indices, set_desc_idx, set_jump_offset,
    };
    use crate::ast::{BinaryOp, TypeParamKind};
    use crate::bytecode::{
        CallExArgsDesc, CallInlineBinOpDesc, CallMethodExpandedDesc, CallMethodKwDesc,
        CallSuperMethodDesc, DictGetAddStoreDesc, DictKeyKindHint, DictMergeKwCallDesc, Insn,
        InsnDesc, KwCallName, ListExtendCallDesc, MakeClassDesc, MakeFunctionDesc,
        MatchClassPositionalDesc, MatchExceptStarDesc, NO_ARGS_SPLAT, NO_ASSERT_MSG,
        NO_CLASS_LOCAL, NO_KWARGS, NO_METACLASS, Reg, SetItemKwCallDesc,
    };

    #[test]
    fn jump_offset_roundtrips_every_branching_variant() {
        let mut branching: Vec<(Insn, bool)> = vec![
            (Insn::Jump(3), true),
            (Insn::JumpIfFalse(1, 4), true),
            (Insn::JumpIfTrue(1, 5), true),
            (Insn::CmpJumpIfFalse(1, BinaryOp::Lt, 2, 6), true),
            (Insn::CmpJumpIfTrue(1, BinaryOp::Ge, 2, 7), true),
            (Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 0, 8), true),
            (Insn::CmpJumpIfTrueConst(1, BinaryOp::Ne, 0, 9), true),
            (Insn::JumpIfNotInt(1, 10), true),
            (Insn::JumpIfNotSeq(1, 11), true),
            (Insn::CountCmpJumpTrue(1, BinaryOp::Lt, 2, 1, 12), true),
            (Insn::CountCmpJumpFalse(1, BinaryOp::Lt, 2, 1, 13), true),
            (Insn::JumpIfIterNotIntRange(0, 14), true),
            (Insn::JumpIfIterNotIndexedSeq(0, 15), true),
            (Insn::JumpIfIterNotPairCursor(0, 16), true),
            (Insn::JumpIfIterNotEnumerate(0, 17), true),
            (Insn::JumpIfIterNotIntRangeExact(0, 18), true),
            (Insn::JumpIfNotBuiltinLen(1, 19), true),
            (Insn::LenSeqOrExit(1, 2, 20), true),
            (Insn::GetItemSeqIntOrExit(1, 2, 3, 21), false),
            (Insn::CallInlineBinOp(0, 22), true),
            (Insn::ForIter(1, 0, 23), true),
            (Insn::ForIterBack(1, 0, 24), true),
            (Insn::ForIterBackInt(1, 0, 25), true),
            (Insn::SetupExcept(26), true),
            (Insn::MatchExcept(1, 27), true),
            (Insn::MatchExceptStar(0, 28), true),
            (
                Insn::TypeIsGlobalJump {
                    arg: 1,
                    type_name_idx: 0,
                    target_name_idx: 1,
                    jump_if_match: true,
                    offset: 29,
                },
                true,
            ),
        ];

        assert_eq!(branching.len(), 27);

        for (idx, (insn, has_i32_mut)) in branching.iter_mut().enumerate() {
            let initial = 3 + idx as i32;
            assert_eq!(jump_offset(insn), Some(initial), "initial offset: {insn:?}");
            assert!(ends_basic_block(insn), "branch ends basic block: {insn:?}");
            assert!(
                insn_effects(insn).contains(InsnEffects::CONTROL_FLOW),
                "branch has CONTROL_FLOW: {insn:?}"
            );
            assert!(
                !insn_effects(insn).contains(InsnEffects::BACK_EDGE),
                "positive offset is not BACK_EDGE: {insn:?}"
            );

            // Round-trip negative offset (back-edge).
            let neg = -(1 + idx as i32);
            assert!(
                set_jump_offset(insn, neg),
                "set_jump_offset must succeed: {insn:?}"
            );
            assert_eq!(jump_offset(insn), Some(neg), "updated offset: {insn:?}");

            let expect_back_edge = !matches!(insn, Insn::SetupExcept(_));
            assert_eq!(
                insn_effects(insn).contains(InsnEffects::BACK_EDGE),
                expect_back_edge,
                "BACK_EDGE classification for {insn:?}"
            );

            // `jump_offset_mut` works for every i32-offset branch and returns None for i16-offset.
            if *has_i32_mut {
                let slot = jump_offset_mut(insn).expect("i32 branch must expose mutable slot");
                *slot = 42;
                assert_eq!(jump_offset(insn), Some(42));
            } else {
                assert!(jump_offset_mut(insn).is_none());
            }
        }

        // Non-branching instructions return None / false.
        let mut non_branching = [
            Insn::LoadConst(0, 0),
            Insn::Move(0, 1),
            Insn::BinOp(0, 1, BinaryOp::Add, 2),
            Insn::Return(0),
            Insn::ReturnNone,
            Insn::RaiseExceptStarResidual(0),
            Insn::YieldFrom {
                iter_reg: 1,
                sent_reg: 2,
                result_reg: 3,
            },
            Insn::TypeIsGlobal {
                dst: 0,
                arg: 1,
                type_name_idx: 0,
                target_name_idx: 1,
                is_not: false,
            },
            Insn::CallGlobalUnary {
                dst: 0,
                arg: 1,
                name_idx: 0,
                expected_tag: Insn::UNARY_BUILTIN_LEN,
            },
            Insn::IsInstanceGlobal {
                dst: 0,
                arg: 1,
                fn_name_idx: 0,
                t0_idx: 1,
                t1_idx: u16::MAX,
            },
            Insn::IsSubclassGlobal {
                dst: 0,
                fn_name_idx: 0,
                cls_idx: 1,
                base_idx: 2,
            },
            Insn::CallReg {
                dst: 0,
                func: 1,
                arg0: 2,
                arg1: 3,
                argc: 2,
            },
        ];
        for insn in &mut non_branching {
            assert_eq!(jump_offset(insn), None);
            assert!(!set_jump_offset(insn, 7));
            assert!(jump_offset_mut(insn).is_none());
        }
    }

    #[test]
    fn desc_idx_roundtrips_every_descriptor_variant() {
        let mut with_desc = [
            Insn::JumpIfIterNotIntRangeExact(1, 0),
            Insn::CallInlineBinOp(2, 0),
            Insn::CallMethodExpanded(3),
            Insn::CallExArgs(4),
            Insn::CallMethodKw(5),
            Insn::CallSuperMethod(6),
            Insn::MatchClassPositional(7),
            Insn::MakeFunction(8),
            Insn::MatchExceptStar(9, 0),
            Insn::MakeClass(10),
            Insn::ListExtendCall(11),
            Insn::DictMergeKwCall(12),
            Insn::SetItemKwCall(13),
            Insn::BuildConstKeyDict {
                dst: 0,
                val_base: 1,
                template_idx: 14,
            },
            Insn::DictGetAddStore(15),
        ];

        assert_eq!(with_desc.len(), 15);
        for (idx, insn) in with_desc.iter_mut().enumerate() {
            let initial = (idx + 1) as u32;
            let updated = 100 + initial;
            assert_eq!(desc_idx(insn), Some(initial));
            assert!(set_desc_idx(insn, updated));
            assert_eq!(desc_idx(insn), Some(updated));
        }

        let mut no_desc = [Insn::LoadConst(0, 0), Insn::Jump(1), Insn::ReturnNone];
        for insn in &mut no_desc {
            assert_eq!(desc_idx(insn), None);
            assert!(!set_desc_idx(insn, 99));
        }
    }

    #[test]
    fn const_indices_collect_and_remap_without_double_remapping_shared_descs() {
        let mut insns = vec![
            Insn::LoadConst(0, 1),
            Insn::BinOpConst(1, 0, BinaryOp::Add, 2, false),
            Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 3, 2),
            Insn::CmpJumpIfTrueConst(1, BinaryOp::Ne, 4, 1),
            Insn::MakeTypeAlias(2, 5, 0, 1),
            Insn::MakeTypeVar(3, 6, TypeParamKind::TypeVar),
            Insn::CallKw {
                func: 4,
                total: 1,
                nkw: 1,
                kwnames_idx: 7,
            },
            // Two instructions intentionally share descriptor 0 to verify
            // `remap_const_indices` visits each descriptor entry once.
            Insn::CallMethodKw(0),
            Insn::CallMethodKw(0),
            Insn::CallExArgs(1),
            Insn::CallExArgs(2),
            Insn::MatchClassPositional(3),
            Insn::MatchClassPositional(4),
            Insn::DictGetAddStore(5),
            Insn::DictGetAddStore(6),
        ];
        let mut descs = vec![
            InsnDesc::CallMethodKw(CallMethodKwDesc {
                dst: 0,
                obj: 1,
                name_idx: 0,
                args_base: 2,
                total: 1,
                nkw: 1,
                kwnames_idx: 8,
            }),
            InsnDesc::CallExArgs(CallExArgsDesc {
                func: 0,
                npos: 1,
                nkw: 1,
                kwnames_idx: 9,
                args_splat: NO_ARGS_SPLAT,
                kwargs: NO_KWARGS,
            }),
            // nkw == 0: kwnames_idx is unused sentinel and must not be visited or remapped.
            InsnDesc::CallExArgs(CallExArgsDesc {
                func: 0,
                npos: 1,
                nkw: 0,
                kwnames_idx: 999,
                args_splat: 2,
                kwargs: NO_KWARGS,
            }),
            InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                dst_base: 5,
                subj: 0,
                cls: 1,
                n: 1,
                nkw: 1,
                kwnames_idx: 10,
            }),
            // nkw == 0: kwnames_idx must not be visited or remapped.
            InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                dst_base: 5,
                subj: 0,
                cls: 1,
                n: 2,
                nkw: 0,
                kwnames_idx: 888,
            }),
            InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                dict_reg: 0,
                key_reg: 1,
                default_reg: 2,
                method_name_idx: 0,
                delta_const_idx: 11,
                delta_imm: 0,
            }),
            // delta_const_idx == u16::MAX (immediate delta): must not be visited or remapped.
            InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                dict_reg: 0,
                key_reg: 1,
                default_reg: 2,
                method_name_idx: 0,
                delta_const_idx: u16::MAX,
                delta_imm: 1,
            }),
        ];

        let mut seen = Vec::new();
        for insn in &insns {
            for_each_insn_const_idx(insn, |c| seen.push(c));
        }
        for desc in &descs {
            for_each_desc_const_idx(desc, |c| seen.push(c));
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);

        remap_const_indices(&mut insns, &mut descs, |c| c + 100);

        let mut remapped = Vec::new();
        for insn in &insns {
            for_each_insn_const_idx(insn, |c| remapped.push(c));
        }
        for desc in &descs {
            for_each_desc_const_idx(desc, |c| remapped.push(c));
        }
        assert_eq!(
            remapped,
            vec![101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111]
        );
        // Untouched nkw == 0 / immediate sentinels stay intact.
        assert_eq!(descs[2].as_call_ex_args().kwnames_idx, 999);
        assert_eq!(descs[4].as_match_class_positional().kwnames_idx, 888);
        assert_eq!(descs[6].as_dict_get_add_store().delta_const_idx, u16::MAX);
    }

    #[test]
    fn for_each_write_covers_multi_write_and_agrees_with_insn_writes_reg() {
        let descs = vec![
            InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                dst_base: 10,
                subj: 1,
                cls: 2,
                n: 2,
                nkw: 1,
                kwnames_idx: 0,
            }),
            InsnDesc::MatchExceptStar(MatchExceptStarDesc {
                type_reg: 3,
                src_group: 4,
                matched_dst: 5,
            }),
            InsnDesc::CallInlineBinOp(CallInlineBinOpDesc {
                callee: 0,
                dst: 7,
                a: 1,
                op: BinaryOp::Add,
                b: 2,
                proto: 0,
            }),
        ];

        let cases: Vec<(Insn, Vec<Reg>)> = vec![
            (Insn::Unpack(4, 0, 3), vec![4, 5, 6]),
            (
                Insn::UnpackEx {
                    src: 0,
                    before: 1,
                    after: 2,
                    dst_base: 6,
                },
                vec![6, 7, 8, 9],
            ),
            (
                Insn::YieldFrom {
                    iter_reg: 1,
                    sent_reg: 2,
                    result_reg: 3,
                },
                vec![3, 2],
            ),
            (Insn::MatchClassPositional(0), vec![10, 11, 12, 13]),
            (Insn::MatchExceptStar(1, 4), vec![4, 5]),
            (
                Insn::LoadSuperMethod {
                    func: 8,
                    recv: 9,
                    callee: 1,
                    name_idx: 0,
                },
                vec![8, 9],
            ),
            (
                Insn::LoadSpecialForWith {
                    dst: 14,
                    method: 15,
                    obj: 2,
                    name_idx: 0,
                    proto: 0,
                },
                vec![14, 15],
            ),
            (Insn::CallInlineBinOp(2, 3), vec![7]),
            (Insn::StoreGlobal(0, 1), vec![]),
            (
                Insn::TypeIsGlobalJump {
                    arg: 1,
                    type_name_idx: 0,
                    target_name_idx: 1,
                    jump_if_match: false,
                    offset: 2,
                },
                vec![],
            ),
        ];

        for (insn, expected) in &cases {
            let mut got = Vec::new();
            for_each_write(insn, &descs, |w| got.push(w));
            assert_eq!(&got, expected, "writes for {insn:?}");

            let set: HashSet<Reg> = got.into_iter().collect();
            for r in 0..20 {
                assert_eq!(
                    insn_writes_reg(insn, &descs, r),
                    set.contains(&r),
                    "insn_writes_reg parity for reg {r} on {insn:?}"
                );
            }
        }
    }

    #[test]
    fn for_each_read_matches_insn_reads_reg_across_opcode_shapes() {
        let descs = vec![
            InsnDesc::MatchExceptStar(MatchExceptStarDesc {
                type_reg: 2,
                src_group: 5,
                matched_dst: 6,
            }),
            InsnDesc::ListExtendCall(ListExtendCallDesc {
                list: 1,
                src: 3,
                name: KwCallName::Callee(7),
            }),
            InsnDesc::DictMergeKwCall(DictMergeKwCallDesc {
                dict: 2,
                src: 4,
                name: KwCallName::Method {
                    obj: 8,
                    name_idx: 0,
                },
            }),
            InsnDesc::SetItemKwCall(SetItemKwCallDesc {
                dict: 1,
                key: 2,
                val: 3,
                name: KwCallName::Callee(9),
            }),
            InsnDesc::CallExArgs(CallExArgsDesc {
                func: 4,
                npos: 1,
                nkw: 1,
                kwnames_idx: 0,
                args_splat: 10,
                kwargs: 11,
            }),
            InsnDesc::CallExArgs(CallExArgsDesc {
                func: 4,
                npos: 1,
                nkw: 0,
                kwnames_idx: 0,
                args_splat: NO_ARGS_SPLAT,
                kwargs: NO_KWARGS,
            }),
            InsnDesc::const_key_dict(["a", "b", "c"]),
            InsnDesc::CallMethodKw(CallMethodKwDesc {
                dst: 0,
                obj: 1,
                name_idx: 0,
                args_base: 5,
                total: 2,
                nkw: 1,
                kwnames_idx: 0,
            }),
            InsnDesc::CallSuperMethod(CallSuperMethodDesc {
                dst: 0,
                func: 2,
                recv: 3,
                args_base: 6,
                nargs: 2,
                name_idx: 0,
                fused_super_name_idx: None,
            }),
            InsnDesc::CallMethodExpanded(CallMethodExpandedDesc {
                dst: 0,
                obj: 1,
                name_idx: 0,
                pos_list: 4,
                kw_dict: 5,
            }),
            InsnDesc::MakeFunction(MakeFunctionDesc {
                dst: 0,
                proto_idx: 0,
                defs_base: 2,
                defs_n: 2,
                annots_base: 8,
                annots_n: 2,
            }),
            InsnDesc::MakeClass(MakeClassDesc {
                dst: 0,
                proto_idx: 0,
                bases_base: 3,
                bases_n: 2,
                name_idx: 0,
                kwarg_base: 7,
                kwarg_n: 1,
                meta_reg: 12,
            }),
            InsnDesc::MakeClass(MakeClassDesc {
                dst: 0,
                proto_idx: 0,
                bases_base: 3,
                bases_n: 1,
                name_idx: 0,
                kwarg_base: 0,
                kwarg_n: 0,
                meta_reg: NO_METACLASS,
            }),
            InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                dst_base: 10,
                subj: 2,
                cls: 6,
                n: 1,
                nkw: 0,
                kwnames_idx: 0,
            }),
            InsnDesc::CallInlineBinOp(CallInlineBinOpDesc {
                callee: 1,
                dst: 0,
                a: 4,
                op: BinaryOp::Mul,
                b: 9,
                proto: 0,
            }),
            InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                dict_reg: 2,
                key_reg: 4,
                default_reg: 11,
                method_name_idx: 0,
                delta_const_idx: u16::MAX,
                delta_imm: 1,
            }),
            InsnDesc::CallSuperMethod(CallSuperMethodDesc {
                dst: 0,
                func: 2,
                recv: 3,
                args_base: 6,
                nargs: 2,
                name_idx: 0,
                fused_super_name_idx: Some(1),
            }),
        ];

        let cases: Vec<(Insn, Vec<Reg>)> = vec![
            (Insn::LoadConst(0, 0), vec![]),
            (Insn::LoadClassName(0, NO_CLASS_LOCAL, 0), vec![]),
            (Insn::LoadClassName(0, 3, 0), vec![3]),
            (Insn::RaiseAssert(NO_ASSERT_MSG), vec![]),
            (Insn::RaiseAssert(5), vec![5]),
            (Insn::MatchExceptStar(0, 2), vec![2, 5]),
            (Insn::ListExtendCall(1), vec![1, 3, 7]),
            (Insn::DictMergeKwCall(2), vec![2, 4, 8]),
            (Insn::SetItemKwCall(3), vec![1, 2, 3, 9]),
            (Insn::Call(2, 2), vec![2, 3, 4]),
            (
                Insn::CallKw {
                    func: 3,
                    total: 2,
                    nkw: 1,
                    kwnames_idx: 0,
                },
                vec![3, 4, 5],
            ),
            (Insn::CallExArgs(4), vec![4, 5, 6, 10, 11]),
            (Insn::CallExArgs(5), vec![4, 5]),
            (Insn::BuildSlice(0, 5), vec![5, 6, 7]),
            (Insn::GetSlice(0, 1, 5), vec![1, 5, 6, 7]),
            (
                Insn::BuildDict(0, 2, 2, DictKeyKindHint::Unknown),
                vec![2, 3, 4, 5],
            ),
            (
                Insn::BuildConstKeyDict {
                    dst: 0,
                    val_base: 4,
                    template_idx: 6,
                },
                vec![4, 5, 6],
            ),
            (Insn::CallMethodKw(7), vec![1, 5, 6]),
            (Insn::CallSuperMethod(8), vec![2, 3, 6, 7]),
            (
                Insn::CallSpecialForWith {
                    func: 2,
                    method: 9,
                    argc: 1,
                },
                vec![2, 3, 9],
            ),
            (Insn::CallMethodExpanded(9), vec![1, 4, 5]),
            (Insn::MakeFunction(10), vec![2, 3, 8, 9]),
            (Insn::MakeClass(11), vec![12, 3, 4, 7]),
            (Insn::MakeClass(12), vec![3]),
            (Insn::MatchClassPositional(13), vec![2, 6]),
            (Insn::CallInlineBinOp(14, 2), vec![1, 4, 9]),
            (Insn::DictGetAddStore(15), vec![2, 4, 11]),
            (Insn::CallSuperMethod(16), vec![6, 7]),
            (
                Insn::Concat {
                    dst: 0,
                    base: 6,
                    count: 3,
                },
                vec![6, 7, 8],
            ),
            (
                Insn::YieldFrom {
                    iter_reg: 3,
                    sent_reg: 4,
                    result_reg: 5,
                },
                vec![3, 4],
            ),
        ];

        for (insn, expected) in &cases {
            let mut got = Vec::new();
            for_each_read(insn, &descs, |r| got.push(r));
            assert_eq!(&got, expected, "reads for {insn:?}");

            let set: HashSet<Reg> = got.into_iter().collect();
            for r in 0..16 {
                assert_eq!(
                    insn_reads_reg(insn, &descs, r),
                    set.contains(&r),
                    "insn_reads_reg parity for reg {r} on {insn:?}"
                );
            }
        }

        // Verify `kwcall_name_subst` transforms both variants.
        assert_eq!(
            kwcall_name_subst(KwCallName::Callee(2), |r| r + 10),
            KwCallName::Callee(12)
        );
        assert_eq!(
            kwcall_name_subst(
                KwCallName::Method {
                    obj: 3,
                    name_idx: 7
                },
                |r| r + 10
            ),
            KwCallName::Method {
                obj: 13,
                name_idx: 7
            }
        );
    }

    #[test]
    fn insn_effects_preserves_s1_barriers_and_late_stage_classification() {
        // S1: RaiseExceptStarResidual is a raising terminator + control-flow barrier.
        let r_star = insn_effects(&Insn::RaiseExceptStarResidual(2));
        assert!(r_star.contains(InsnEffects::TERMINATOR));
        assert!(r_star.contains(InsnEffects::CONTROL_FLOW));
        assert!(r_star.contains(InsnEffects::MAY_RAISE));
        assert!(r_star.contains(InsnEffects::MAY_INVALIDATE_NAMED_LOCALS));
        assert!(ends_basic_block(&Insn::RaiseExceptStarResidual(2)));

        // S1: MatchExceptStar and YieldFrom are control-flow barriers (not terminators).
        let m_star = insn_effects(&Insn::MatchExceptStar(0, 2));
        assert!(m_star.contains(InsnEffects::CONTROL_FLOW));
        assert!(!m_star.contains(InsnEffects::TERMINATOR));
        assert!(m_star.contains(InsnEffects::MAY_RAISE));
        assert!(m_star.contains(InsnEffects::MAY_INVALIDATE_NAMED_LOCALS));

        let yf = insn_effects(&Insn::YieldFrom {
            iter_reg: 1,
            sent_reg: 2,
            result_reg: 3,
        });
        assert!(yf.contains(InsnEffects::CONTROL_FLOW));
        assert!(!yf.contains(InsnEffects::TERMINATOR));
        assert!(yf.contains(InsnEffects::MAY_RAISE));
        assert!(yf.contains(InsnEffects::MAY_INVALIDATE_NAMED_LOCALS));

        // Pure non-raising non-reentrant ops have NONE.
        for pure in [
            Insn::LoadConst(0, 0),
            Insn::LoadNone(0),
            Insn::Move(0, 1),
            Insn::BuildList(0, 1, 2),
            Insn::BuildConstKeyDict {
                dst: 0,
                val_base: 1,
                template_idx: 0,
            },
            Insn::MakeFunction(0),
        ] {
            assert_eq!(insn_effects(&pure), InsnEffects::NONE, "{pure:?}");
            assert!(!ends_basic_block(&pure));
        }

        // Raising but non-reentrant namespace/slot loads.
        for load in [
            Insn::LoadGlobal(0, 0),
            Insn::LoadClassName(0, 1, 0),
            Insn::LoadCell(0, 0),
            Insn::CheckLocal(0, 0),
        ] {
            let eff = insn_effects(&load);
            assert!(eff.contains(InsnEffects::MAY_RAISE));
            assert!(!eff.contains(InsnEffects::MAY_INVALIDATE_NAMED_LOCALS));
            assert!(!eff.contains(InsnEffects::CONTROL_FLOW));
        }

        // All 19 late-stage guarded opcodes carry LATE_STAGE_GUARD.
        let late_stage = [
            Insn::JumpIfNotInt(0, 1),
            Insn::JumpIfNotSeq(0, 1),
            Insn::JumpIfIterNotIntRange(0, 1),
            Insn::JumpIfIterNotIndexedSeq(0, 1),
            Insn::JumpIfIterNotPairCursor(0, 1),
            Insn::JumpIfIterNotEnumerate(0, 1),
            Insn::JumpIfIterNotIntRangeExact(0, 1),
            Insn::GetItemSeqIntOrExit(0, 1, 2, 1),
            Insn::JumpIfNotBuiltinLen(0, 1),
            Insn::LenSeqOrExit(0, 1, 1),
            Insn::CountCmpJumpTrue(0, BinaryOp::Lt, 1, 1, -1),
            Insn::CountCmpJumpFalse(0, BinaryOp::Ge, 1, 1, -1),
            Insn::CallInlineBinOp(0, 1),
            Insn::ForIterBack(0, 0, -2),
            Insn::ForIterBackInt(0, 0, -2),
            Insn::TypeIsGlobal {
                dst: 0,
                arg: 1,
                type_name_idx: 0,
                target_name_idx: 1,
                is_not: false,
            },
            Insn::TypeIsGlobalJump {
                arg: 1,
                type_name_idx: 0,
                target_name_idx: 1,
                jump_if_match: true,
                offset: 1,
            },
            Insn::CallGlobalUnary {
                dst: 0,
                arg: 1,
                name_idx: 0,
                expected_tag: Insn::UNARY_BUILTIN_ABS,
            },
            Insn::IsInstanceGlobal {
                dst: 0,
                arg: 1,
                fn_name_idx: 0,
                t0_idx: 1,
                t1_idx: u16::MAX,
            },
            Insn::IsSubclassGlobal {
                dst: 0,
                fn_name_idx: 0,
                cls_idx: 1,
                base_idx: 2,
            },
            Insn::CallReg {
                dst: 0,
                func: 1,
                arg0: 2,
                arg1: 3,
                argc: 2,
            },
            Insn::DictGetAddStore(0),
        ];
        assert_eq!(late_stage.len(), 22);
        for insn in &late_stage {
            assert!(
                insn_effects(insn).contains(InsnEffects::LATE_STAGE_GUARD),
                "missing LATE_STAGE_GUARD on {insn:?}"
            );
        }
    }
}
