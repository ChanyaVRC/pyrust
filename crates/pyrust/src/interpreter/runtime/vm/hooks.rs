// Out-of-line cold VM hook dispatchers for `sys.settrace()`, `sys.setprofile()`,
// `weakref` callback draining / dead-temporary scrubbing (issue #3190), and
// automatic cyclic garbage collection (U14e).
//
// Performance contract:
// - The hot VM loop tests a single byte (`self.vm_hooks_flags != 0`) packed
//   into existing `Interpreter` struct padding (0 extra bytes).
// - Every helper in this file is `#[cold] #[inline(never)]` so normal execution
//   with tracing, profiling, and weakrefs inactive pays zero measurable cost.

pub(crate) const VM_HOOK_TRACE: u8 = 1 << 0;
pub(crate) const VM_HOOK_PROFILE: u8 = 1 << 1;
/// Live weakrefs, or instances with a pending `__del__`, exist: release dead
/// temporaries and poll the weakref-callback and finalizer queues at the
/// instructions where something may have died (issues #3190, #3341, #3380).
/// One bit for both: the VM loop and the frame-exit gates never told
/// `weakref` and `__del__` apart, which left bit 5 for [`VM_HOOK_GC`].
pub(crate) const VM_HOOK_SAFEPOINT: u8 = 1 << 2;
pub(crate) const VM_HOOK_TRACEMALLOC: u8 = 1 << 3;
pub(crate) const VM_HOOK_THREADING: u8 = 1 << 4;
/// An automatic cyclic collection is due (U14e): the young generation passed
/// `gc.get_threshold()[0]` while `gc.isenabled()`. Armed by the allocation
/// instructions and the safepoints that see the core's due flag, and cleared
/// by the one step that runs the collection.
pub(crate) const VM_HOOK_GC: u8 = 1 << 5;
/// Some class defines `__del__`: poll the finalizer queue at frame exit.
/// Unlike every other bit this one does not divert the VM loop.
pub(crate) const VM_HOOK_FINALIZER_ARMED: u8 = 1 << 6;
/// A `sys.monitoring` (PEP 669) tool has an event enabled (issue #3859).
pub(crate) const VM_HOOK_MONITOR: u8 = 1 << 7;
/// The hooks that observe Python frame entry and exit (`sys.settrace`,
/// `sys.setprofile`, `sys.monitoring`). While one is armed, calls and
/// generator steps leave the trampolines for the hooked native paths. One
/// constant mask, so the hot gates test the same single byte as before.
pub(crate) const VM_HOOK_FRAME_EVENTS: u8 = VM_HOOK_TRACE | VM_HOOK_PROFILE | VM_HOOK_MONITOR;
/// The bits that make the VM loop call `vm_dispatch_step_hooks`.
pub(crate) const VM_HOOK_STEP_MASK: u8 = !VM_HOOK_FINALIZER_ARMED;
/// The step bits that need the cold dispatcher on every instruction. `weakref` and
/// `__del__` alone only need it at their safepoints (issue #3380).
pub(crate) const VM_HOOK_EVERY_STEP_MASK: u8 = VM_HOOK_STEP_MASK & !VM_HOOK_SAFEPOINT;

// Every hook has its own bit, and `VM_HOOK_FINALIZER_ARMED` is the only one
// that does not divert the VM loop.
const _: () = {
    let bits = [
        VM_HOOK_TRACE,
        VM_HOOK_PROFILE,
        VM_HOOK_SAFEPOINT,
        VM_HOOK_TRACEMALLOC,
        VM_HOOK_THREADING,
        VM_HOOK_GC,
        VM_HOOK_FINALIZER_ARMED,
        VM_HOOK_MONITOR,
    ];
    let mut seen = 0u8;
    let mut i = 0;
    while i < bits.len() {
        assert!(bits[i].count_ones() == 1 && seen & bits[i] == 0);
        seen |= bits[i];
        i += 1;
    }
    assert!(VM_HOOK_STEP_MASK & VM_HOOK_GC != 0);
    assert!(VM_HOOK_EVERY_STEP_MASK & VM_HOOK_GC != 0);
};

/// How a Python frame is entered, for the frame-entry hooks (issue #3859).
#[derive(Clone, Copy)]
pub(crate) enum FrameEntryKind {
    /// A new activation: `'call'` / `PY_START`.
    Start,
    /// A generator or coroutine resumed after its suspension at `pc`:
    /// `'call'` / `PY_RESUME`.
    Resume(usize),
    /// An exception thrown into a generator suspended at `pc`: `'call'`; the
    /// caller reports `PY_THROW` itself (see `vm_monitor_throw`), since that
    /// event's callback can replace the thrown exception.
    Throw,
}

/// How a Python frame is left, for the frame-exit hooks (issue #3859).
#[derive(Clone, Copy)]
pub(crate) enum FrameExitKind<'a> {
    /// `return` (or falling off the end): `'return'` / `PY_RETURN`.
    Return(&'a Value),
    /// A generator or coroutine suspended: `'return'` / `PY_YIELD`.
    Yield(&'a Value),
    /// An exception escaped: `'return'` with `None` / `PY_UNWIND`.
    Unwind(&'a PyError),
}

impl<'a> FrameExitKind<'a> {
    /// The value a trace or profile function sees for this exit.
    #[inline]
    fn trace_value(self) -> Option<&'a Value> {
        match self {
            Self::Return(value) | Self::Yield(value) => Some(value),
            Self::Unwind(_) => None,
        }
    }
}

/// Classification of how a single instruction interacts with a candidate
/// temporary register `target_reg`.
enum RegAccess {
    /// Instruction reads `target_reg` (so it is live here).
    Reads,
    /// Instruction unconditionally overwrites `target_reg` without reading it
    /// first (kills liveness along this path).
    WritesOnly,
    /// Instruction may write `target_reg` without reading it, but not on every
    /// path (so it does not kill liveness). The register still counts as
    /// touched: the value it gets can die on the way to the next instruction.
    MayWrite,
    /// Instruction does not access `target_reg`.
    None,
}

#[inline]
fn reg_in_range(target: u32, base: u32, count: u32) -> bool {
    count > 0 && target >= base && target < base.saturating_add(count)
}

fn kw_call_name_reads(name: &crate::bytecode::KwCallName, target: u32) -> bool {
    match name {
        crate::bytecode::KwCallName::Callee(r) => *r == target,
        crate::bytecode::KwCallName::Method { obj, .. } => *obj == target,
    }
}

/// Conservative register access classification for `target` at `insn`.
/// Returns `RegAccess::Reads` whenever `target` might be read before being
/// overwritten, guaranteeing dead-temp scrubbing is 100% sound.
fn insn_reg_access(
    insn: &crate::bytecode::Insn,
    code: &crate::bytecode::FnCode,
    target: u32,
) -> RegAccess {
    use crate::bytecode::Insn;
    match insn {
        Insn::LoadConst(dst, _)
        | Insn::LoadGlobal(dst, _)
        | Insn::LoadCell(dst, _)
        | Insn::LoadClassDeref(dst, _)
        | Insn::LoadNone(dst)
        | Insn::ImportModule(dst, _)
        | Insn::LoadExc(dst)
        | Insn::MakeTypeVar(dst, _, _) => {
            if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::LoadClassName(dst, local, _) => {
            if *local != crate::bytecode::NO_CLASS_LOCAL && *local == target {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::StoreGlobal(_, src)
        | Insn::StoreCell(_, src)
        | Insn::DeleteAttr(src, _)
        | Insn::JumpIfFalse(src, _)
        | Insn::JumpIfTrue(src, _)
        | Insn::CmpJumpIfFalseConst(src, _, _, _)
        | Insn::CmpJumpIfTrueConst(src, _, _, _)
        | Insn::JumpIfNotInt(src, _)
        | Insn::JumpIfNotSeq(src, _)
        | Insn::JumpIfNotBuiltinLen(src, _)
        | Insn::Return(src)
        | Insn::GetIter(_, src)
        | Insn::CheckLocal(src, _)
        | Insn::RaiseValue(src)
        | Insn::RaiseExceptStarResidual(src)
        | Insn::ImportStar(src)
        | Insn::MatchExcept(src, _)
        | Insn::PushExcContext(src)
        | Insn::PrintExpr(src)
        | Insn::RecordClassStore(src)
        | Insn::SyncModuleGlobal(src, _)
        | Insn::TypeIsGlobalJump { arg: src, .. } => {
            if *src == target {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::RaiseAssert(msg) => {
            if *msg != crate::bytecode::NO_ASSERT_MSG && *msg == target {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::Move(dst, src)
        | Insn::BinOpConst(dst, src, _, _, _)
        | Insn::BinOpImm(dst, src, _, _, _)
        | Insn::UnaryOp(dst, _, src)
        | Insn::MatchSeqExcluded(dst, src)
        | Insn::MatchMapping(dst, src)
        | Insn::GetAttr(dst, src, _)
        | Insn::GetAttrForWith(dst, src, _, _)
        | Insn::LenSeqOrExit(dst, src, _)
        | Insn::BuildListReserve(dst, src)
        | Insn::BuildDictReserve(dst, src)
        | Insn::FormatValue(dst, src)
        | Insn::ImportFromAttr(dst, src, _)
        | Insn::LoadExcTraceback(dst, src)
        | Insn::GetAwaitable(dst, src)
        | Insn::Yield { src, dst }
        | Insn::TypeIsGlobal { dst, arg: src, .. }
        | Insn::CallGlobalUnary { dst, arg: src, .. }
        | Insn::IsInstanceGlobal { dst, arg: src, .. } => {
            if *src == target {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BinOp(dst, a, _, b)
        | Insn::BinOpInPlace(dst, a, _, b)
        | Insn::GetItem(dst, a, b)
        | Insn::GetItemSeqIntOrExit(dst, a, b, _)
        | Insn::FormatValueSpec(dst, a, b)
        | Insn::MakeTypeAlias(dst, _, a, b) => {
            if *a == target || *b == target {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::SetAttr(a, _, b)
        | Insn::SetTypeVarAttr(a, _, b)
        | Insn::DeleteItem(a, b)
        | Insn::CmpJumpIfFalse(a, _, b, _)
        | Insn::CmpJumpIfTrue(a, _, b, _)
        | Insn::CountCmpJumpTrue(a, _, b, _, _)
        | Insn::CountCmpJumpFalse(a, _, b, _, _)
        | Insn::RaiseFrom(a, b)
        | Insn::SetAdd(a, b)
        | Insn::SumStep(a, b)
        | Insn::ListAppend(a, b)
        | Insn::ListExtend(a, b)
        | Insn::DictUpdate(a, b) => {
            if *a == target || *b == target {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::SetItem(a, b, c) => {
            if *a == target || *b == target || *c == target {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::GetSlice(dst, obj, base) => {
            if *obj == target || reg_in_range(target, *base, 3) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BuildSlice(dst, base) => {
            if reg_in_range(target, *base, 3) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BuildList(dst, base, n) | Insn::BuildTuple(dst, base, n) => {
            if reg_in_range(target, *base, *n) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BuildString(dst, base, n)
        | Insn::Concat {
            dst,
            base,
            count: n,
        } => {
            if reg_in_range(target, *base, u32::from(*n)) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BuildDict(dst, base, n, _) => {
            if reg_in_range(target, *base, n.saturating_mul(2)) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::BuildConstKeyDict {
            dst,
            val_base,
            template_idx,
        } => {
            let n = code.descs[*template_idx as usize]
                .as_const_key_dict()
                .keys
                .len() as u32;
            if reg_in_range(target, *val_base, n) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::Unpack(dst_base, src, n) => {
            if *src == target {
                RegAccess::Reads
            } else if reg_in_range(target, *dst_base, *n) {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::UnpackEx {
            src,
            before,
            after,
            dst_base,
        } => {
            let total = u32::from(*before).saturating_add(1).saturating_add(*after);
            if *src == target {
                RegAccess::Reads
            } else if reg_in_range(target, *dst_base, total) {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::Call(func, argc) | Insn::CallMemo(func, argc) => {
            if reg_in_range(target, *func, 1 + u32::from(*argc)) {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::CallKw { func, total, .. } => {
            if reg_in_range(target, *func, 1 + u32::from(*total)) {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::CallMethod {
            dst,
            obj,
            args_base,
            nargs,
            ..
        } => {
            if *obj == target || reg_in_range(target, *args_base, u32::from(*nargs)) {
                RegAccess::Reads
            } else if *dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::CallInlineBinOp(desc_idx, _) => {
            let d = code.descs[*desc_idx as usize].as_call_inline_binop();
            if d.callee == target || d.a == target || d.b == target {
                RegAccess::Reads
            } else if d.dst == target {
                // Only conditionally writes (may fall through).
                RegAccess::MayWrite
            } else {
                RegAccess::None
            }
        }
        Insn::CallMethodExpanded(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_call_method_expanded();
            if d.obj == target || d.pos_list == target || d.kw_dict == target {
                RegAccess::Reads
            } else if d.dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::CallExArgs(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_call_ex_args();
            let pos_read = reg_in_range(target, d.func, 1 + u32::from(d.npos));
            let kw_base = d.func.saturating_add(1).saturating_add(u32::from(d.npos));
            let kw_read = reg_in_range(target, kw_base, u32::from(d.nkw));
            let splat_read =
                d.args_splat != crate::bytecode::NO_ARGS_SPLAT && d.args_splat == target;
            let kwargs_read = d.kwargs != crate::bytecode::NO_KWARGS && d.kwargs == target;
            if pos_read || kw_read || splat_read || kwargs_read {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::CallMethodKw(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_call_method_kw();
            if d.obj == target || reg_in_range(target, d.args_base, u32::from(d.total)) {
                RegAccess::Reads
            } else if d.dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::LoadSuperMethod {
            func, recv, callee, ..
        } => {
            if *callee == target {
                RegAccess::Reads
            } else if *func == target || *recv == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::CallSuperMethod(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_call_super_method();
            if d.func == target
                || d.recv == target
                || reg_in_range(target, d.args_base, u32::from(d.nargs))
            {
                RegAccess::Reads
            } else if d.dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::LoadSpecialForWith {
            dst, method, obj, ..
        } => {
            if *obj == target {
                RegAccess::Reads
            } else if *dst == target || *method == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::CallSpecialForWith { func, method, argc } => {
            if *method == target || reg_in_range(target, *func, 1 + u32::from(*argc)) {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::MatchClassPositional(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_match_class_positional();
            if d.subj == target || d.cls == target {
                RegAccess::Reads
            } else if reg_in_range(target, d.dst_base, d.window_len()) {
                // The result window is not written when the match fails early.
                RegAccess::MayWrite
            } else {
                RegAccess::None
            }
        }
        Insn::MakeFunction(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_make_function();
            if reg_in_range(target, d.defs_base, d.defs_n)
                || reg_in_range(target, d.annots_base, d.annots_n)
            {
                RegAccess::Reads
            } else if d.dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::MatchExceptStar(desc_idx, _) => {
            let d = code.descs[*desc_idx as usize].as_match_except_star();
            if d.type_reg == target || d.src_group == target {
                RegAccess::Reads
            } else if d.matched_dst == target {
                RegAccess::MayWrite
            } else {
                RegAccess::None
            }
        }
        Insn::MakeClass(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_make_class();
            if reg_in_range(target, d.bases_base, d.bases_n)
                || reg_in_range(target, d.kwarg_base, d.kwarg_n.saturating_mul(2))
                || (d.meta_reg != crate::bytecode::NO_METACLASS && d.meta_reg == target)
            {
                RegAccess::Reads
            } else if d.dst == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::ListExtendCall(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_list_extend_call();
            if d.list == target || d.src == target || kw_call_name_reads(&d.name, target) {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::DictMergeKwCall(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_dict_merge_kw_call();
            if d.dict == target || d.src == target || kw_call_name_reads(&d.name, target) {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::SetItemKwCall(desc_idx) => {
            let d = code.descs[*desc_idx as usize].as_set_item_kw_call();
            if d.dict == target
                || d.key == target
                || d.val == target
                || kw_call_name_reads(&d.name, target)
            {
                RegAccess::Reads
            } else {
                RegAccess::None
            }
        }
        Insn::YieldFrom {
            iter_reg,
            sent_reg,
            result_reg,
        } => {
            if *iter_reg == target || *sent_reg == target {
                RegAccess::Reads
            } else if *result_reg == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::ForIter(dst, _, _)
        | Insn::ForIterBack(dst, _, _)
        | Insn::ForIterBackInt(dst, _, _) => {
            if *dst == target {
                // Only writes on the non-exhausted branch.
                RegAccess::MayWrite
            } else {
                RegAccess::None
            }
        }
        Insn::DeleteLocal(reg, _, _) => {
            if *reg == target {
                RegAccess::WritesOnly
            } else {
                RegAccess::None
            }
        }
        Insn::DeleteCell(..)
        | Insn::DeleteName(_)
        | Insn::PushTypeParamEnv
        | Insn::PopTypeParamEnv
        | Insn::Jump(_)
        | Insn::JumpIfIterNotIntRange(..)
        | Insn::JumpIfIterNotIndexedSeq(..)
        | Insn::JumpIfIterNotPairCursor(..)
        | Insn::JumpIfIterNotEnumerate(..)
        | Insn::JumpIfIterNotIntRangeExact(..)
        | Insn::ReturnNone
        | Insn::RaiseReRaise
        | Insn::SetupExcept(_)
        | Insn::PopExcept
        | Insn::EndExcept
        | Insn::PopExcContext
        | Insn::RecordClassDel(_)
        | Insn::DeleteModuleGlobal(_) => RegAccess::None,
    }
}

/// The header `ForIter` pc of a rotated `for` back-edge (`ForIterBack`,
/// #3680) at `pc`, if that is what `pc` holds.  The back-edge stands in for
/// the unrotated `Jump` back to the header plus the header itself, so a
/// `'line'` trace step there is reported as a backward jump onto the header:
/// the `for` line fires on every iteration (including the final, exhausting
/// one, and for an empty one-line body whose `ForIterBack` loops onto
/// itself), exactly as before the rotation and as in CPython.
fn rotated_for_header_pc(code: &crate::bytecode::FnCode, pc: usize) -> Option<usize> {
    match code.insns.get(pc) {
        Some(
            crate::bytecode::Insn::ForIterBack(_, _, off)
            | crate::bytecode::Insn::ForIterBackInt(_, _, off),
        ) => usize::try_from(pc as i64 + i64::from(*off)).ok(),
        _ => None,
    }
}

/// Calls `f` with every pc that can run right after the instruction at `pc`:
/// its exception-handler edge (if any) and its own control-flow successors.
fn for_each_successor(code: &crate::bytecode::FnCode, pc: usize, mut f: impl FnMut(usize)) {
    use crate::bytecode::Insn;
    let len = code.insns.len();
    let mut push = |next_pc: usize| {
        if next_pc < len {
            f(next_pc);
        }
    };

    // Also follow exception handler edge if this PC has one.
    if let Some(&handler) = code.exc_table.get(pc)
        && handler != crate::bytecode::EXC_NO_HANDLER
    {
        push(handler as usize);
    }

    let next = pc + 1;
    let jump_target = |offset: i32| -> Option<usize> {
        let tgt = next as i64 + i64::from(offset);
        (tgt >= 0 && (tgt as usize) < len).then_some(tgt as usize)
    };

    match &code.insns[pc] {
        Insn::Return(_)
        | Insn::ReturnNone
        | Insn::RaiseAssert(_)
        | Insn::RaiseValue(_)
        | Insn::RaiseFrom(_, _)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(_) => {}
        Insn::Jump(off) => {
            if let Some(t) = jump_target(*off) {
                push(t);
            }
        }
        Insn::JumpIfFalse(_, off)
        | Insn::JumpIfTrue(_, off)
        | Insn::CmpJumpIfFalse(_, _, _, off)
        | Insn::CmpJumpIfTrue(_, _, _, off)
        | Insn::CmpJumpIfFalseConst(_, _, _, off)
        | Insn::CmpJumpIfTrueConst(_, _, _, off)
        | Insn::JumpIfNotInt(_, off)
        | Insn::JumpIfNotSeq(_, off)
        | Insn::CountCmpJumpTrue(_, _, _, _, off)
        | Insn::CountCmpJumpFalse(_, _, _, _, off)
        | Insn::JumpIfIterNotIntRange(_, off)
        | Insn::JumpIfIterNotIndexedSeq(_, off)
        | Insn::JumpIfIterNotPairCursor(_, off)
        | Insn::JumpIfIterNotEnumerate(_, off)
        | Insn::JumpIfIterNotIntRangeExact(_, off)
        | Insn::JumpIfNotBuiltinLen(_, off)
        | Insn::LenSeqOrExit(_, _, off)
        | Insn::CallInlineBinOp(_, off)
        | Insn::ForIter(_, _, off)
        | Insn::ForIterBack(_, _, off)
        | Insn::SetupExcept(off)
        | Insn::MatchExcept(_, off)
        | Insn::MatchExceptStar(_, off)
        | Insn::TypeIsGlobalJump { offset: off, .. } => {
            push(next);
            if let Some(t) = jump_target(*off) {
                push(t);
            }
        }
        Insn::GetItemSeqIntOrExit(_, _, _, off) => {
            push(next);
            if let Some(t) = jump_target(i32::from(*off)) {
                push(t);
            }
        }
        // The fused back-edge lands on its body-start int guard or, for an
        // int element, one past it (#3726).
        Insn::ForIterBackInt(_, _, off) => {
            push(next);
            if let Some(t) = jump_target(*off) {
                push(t);
                push(t + 1);
            }
        }
        _ => push(next),
    }
}

/// Computes, once per code object, the static facts the dead-temporary
/// safepoint needs (issues #3341 / #3380 / #3639):
///
/// - `live_in[pc]`: the temporaries some path from `pc` may read before
///   overwriting them (backward liveness over the CFG, including exception
///   handler edges and treating an unrecognised access as a read, so the
///   answer is conservative);
/// - `release[pc]`: the temporaries that can *die on an edge into* `pc`, i.e.
///   some predecessor `q` reads or writes them, or has them live, and they are
///   dead at `pc` (a [`crate::bytecode::ReleaseHint`]).
///
/// If the safepoint released every dead temporary that can own another object
/// at each step it ran, a dead temporary can only hold such a value when the
/// instruction just executed touched it or it was live there, so checking the
/// `release[pc]` registers proves whether the step has anything to release.
///
/// The `for`-loop iterator slots get the same backward liveness (`iter_live`,
/// issue #3739), and an edge on which one dies forces the full safepoint
/// ([`crate::bytecode::ReleaseHint::ALWAYS`]) at its target, so a loop left
/// by `break` drops its iterator — closing a suspended generator — before the
/// next statement, as CPython's stack pop does.
fn build_safepoint_table(
    code: &crate::bytecode::FnCode,
    num_locals: usize,
    regs_len: usize,
) -> crate::bytecode::SafepointTable {
    use crate::bytecode::ReleaseHint;
    let len = code.insns.len();
    let temps = regs_len.saturating_sub(num_locals);
    if len == 0 {
        return crate::bytecode::SafepointTable::new(
            num_locals as u32,
            0,
            Box::default(),
            Box::default(),
            Box::default(),
        );
    }

    // Successor edges in compressed-row form.
    let mut succ_start: Vec<usize> = Vec::with_capacity(len + 1);
    let mut succ: Vec<usize> = Vec::new();
    for pc in 0..len {
        succ_start.push(succ.len());
        for_each_successor(code, pc, |next| succ.push(next));
    }
    succ_start.push(succ.len());

    let (live_in, mut release) = if temps == 0 {
        (Box::default(), vec![ReleaseHint::NONE; len])
    } else {
        temp_register_liveness(code, num_locals, temps, &succ, &succ_start)
    };
    let iter_live = iter_slot_liveness(code, &succ, &succ_start, &mut release);
    crate::bytecode::SafepointTable::new(
        num_locals as u32,
        temps as u32,
        live_in,
        release.into_boxed_slice(),
        iter_live,
    )
}

/// Backward liveness of the `for`-loop iterator slots (issue #3739):
/// `GetIter` refills a slot; `ForIter` / `ForIterBack` and the loop-entry
/// guards step or inspect it. Returns `iter_live[pc]` and marks every
/// instruction a slot can die on the way into as a full safepoint in
/// `release`. Frames with more than 64 slots, or whose handlers are only
/// known dynamically (`SetupExcept`, so the CFG lacks the raise edges), are
/// not tracked: an empty table never releases a slot.
fn iter_slot_liveness(
    code: &crate::bytecode::FnCode,
    succ: &[usize],
    succ_start: &[usize],
    release: &mut [u32],
) -> Box<[u64]> {
    use crate::bytecode::{Insn, ReleaseHint};
    let num_iters = usize::from(code.num_iters);
    if num_iters == 0
        || num_iters > 64
        || code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_)))
    {
        return Box::default();
    }
    let len = code.insns.len();
    let bit = |slot: u8| 1u64 << (slot & 63);
    let mut uses = vec![0u64; len];
    let mut defs = vec![0u64; len];
    for (pc, insn) in code.insns.iter().enumerate() {
        match insn {
            Insn::GetIter(slot, _) => defs[pc] |= bit(*slot),
            Insn::ForIter(_, slot, _)
            | Insn::ForIterBack(_, slot, _)
            | Insn::ForIterBackInt(_, slot, _)
            | Insn::JumpIfIterNotIntRange(slot, _)
            | Insn::JumpIfIterNotIndexedSeq(slot, _)
            | Insn::JumpIfIterNotPairCursor(slot, _)
            | Insn::JumpIfIterNotEnumerate(slot, _) => uses[pc] |= bit(*slot),
            Insn::JumpIfIterNotIntRangeExact(desc_idx, _) => {
                uses[pc] |= code
                    .descs
                    .get(*desc_idx as usize)
                    .map_or(u64::MAX, |desc| bit(desc.as_int_range_exact_guard().slot));
            }
            _ => {}
        }
    }
    // CPython keeps a `for` loop's iterator on the stack until control leaves
    // the loop (exhaustion, `break`, `return`, an escaping exception), even
    // when no path steps it again -- `for x in it: f(x); break` drops `it`
    // after `f(x)`, not before.  So a header `ForIter` also uses its slot at
    // every instruction of the loop it heads, laid out between the header
    // and its exit.  Extra uses only delay a release, so a block laid
    // elsewhere is still safe, merely released on entry.
    for (pc, insn) in code.insns.iter().enumerate() {
        if let Insn::ForIter(_, slot, off) = insn
            && let Ok(off) = usize::try_from(*off)
        {
            let slot_bit = bit(*slot);
            let exit = (pc + 1 + off).min(len);
            for body_pc in pc + 1..exit {
                if defs[body_pc] & slot_bit == 0 {
                    uses[body_pc] |= slot_bit;
                }
            }
        }
    }
    let mut live = vec![0u64; len];
    loop {
        let mut changed = false;
        for pc in (0..len).rev() {
            let out = succ[succ_start[pc]..succ_start[pc + 1]]
                .iter()
                .fold(0u64, |acc, &next| acc | live[next]);
            let new = uses[pc] | (out & !defs[pc]);
            if new != live[pc] {
                live[pc] = new;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for pc in 0..len {
        let held = live[pc] | defs[pc];
        for &next in &succ[succ_start[pc]..succ_start[pc + 1]] {
            if held & !live[next] != 0 {
                release[next] = ReleaseHint::ALWAYS;
            }
        }
    }
    live.into_boxed_slice()
}

/// Backward liveness of the temporary registers: `live_in` rows and the
/// per-instruction [`crate::bytecode::ReleaseHint`] words.
fn temp_register_liveness(
    code: &crate::bytecode::FnCode,
    num_locals: usize,
    temps: usize,
    succ: &[usize],
    succ_start: &[usize],
) -> (Box<[u64]>, Vec<u32>) {
    use crate::bytecode::{Insn, ReleaseHint};
    let len = code.insns.len();
    let words = temps.div_ceil(64);

    // Registers each instruction reads (`uses`), overwrites without reading
    // first (`defs`), or may overwrite on some paths only (`maybe_defs`).
    let mut uses = vec![0u64; len * words];
    let mut defs = vec![0u64; len * words];
    let mut maybe_defs = vec![0u64; len * words];
    for (pc, insn) in code.insns.iter().enumerate() {
        for t in 0..temps {
            let slot = pc * words + t / 64;
            let bit = 1u64 << (t % 64);
            match insn_reg_access(insn, code, (num_locals + t) as u32) {
                RegAccess::Reads => uses[slot] |= bit,
                RegAccess::WritesOnly => defs[slot] |= bit,
                RegAccess::MayWrite => maybe_defs[slot] |= bit,
                RegAccess::None => {}
            }
        }
    }

    let mut live_in = vec![0u64; len * words];
    let mut live_out = vec![0u64; words];
    loop {
        let mut changed = false;
        for pc in (0..len).rev() {
            live_out.fill(0);
            for &next in &succ[succ_start[pc]..succ_start[pc + 1]] {
                for (w, out) in live_out.iter_mut().enumerate() {
                    *out |= live_in[next * words + w];
                }
            }
            for (w, out) in live_out.iter().enumerate() {
                let i = pc * words + w;
                let new = uses[i] | (out & !defs[i]);
                if new != live_in[i] {
                    live_in[i] = new;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let tail_mask = match temps % 64 {
        0 => u64::MAX,
        n => (1u64 << n) - 1,
    };
    // `dying[next]`: temporaries touched or live at a predecessor and dead at
    // `next`.
    let mut dying = vec![0u64; len * words];
    for pc in 0..len {
        for &next in &succ[succ_start[pc]..succ_start[pc + 1]] {
            for w in 0..words {
                let mask = if w + 1 == words { tail_mask } else { u64::MAX };
                let i = pc * words + w;
                dying[next * words + w] |=
                    (live_in[i] | defs[i] | maybe_defs[i]) & !live_in[next * words + w] & mask;
            }
        }
    }

    let mut release = vec![ReleaseHint::NONE; len];
    let mut regs: Vec<u32> = Vec::new();
    for (pc, hint) in release.iter_mut().enumerate() {
        regs.clear();
        for w in 0..words {
            let mut bits = dying[pc * words + w];
            while bits != 0 {
                regs.push((num_locals + w * 64) as u32 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
        *hint = ReleaseHint::encode(&regs);
    }

    // Without the zero-cost exception table, a raise jumps to the handler
    // pushed by `SetupExcept` from whichever instruction raised: that edge is
    // not in the CFG, so always release at those targets.
    for (pc, insn) in code.insns.iter().enumerate() {
        if let Insn::SetupExcept(off) = insn {
            let target = pc as i64 + 1 + i64::from(*off);
            if target >= 0 && (target as usize) < len {
                release[target as usize] = ReleaseHint::ALWAYS;
            }
        }
    }

    (live_in.into_boxed_slice(), release)
}

impl Interpreter {
    /// Recompute the single hot-loop hook bitmask from `sys` feature state and the
    /// thread-local weakref counters.
    #[inline]
    pub(crate) fn sync_vm_hooks_flags(&mut self) {
        let mut flags = 0u8;
        let had_safepoint = self.vm_hooks_flags & VM_HOOK_SAFEPOINT != 0;
        let tid = crate::interpreter::current_os_thread_ident();
        let mut tracing_in_progress = false;
        self.features().sys_with(|state| {
            tracing_in_progress = state.is_tracing_in_progress(tid);
            if !tracing_in_progress {
                if state.has_trace_func(tid) {
                    flags |= VM_HOOK_TRACE;
                }
                if state.has_profile_func(tid) {
                    flags |= VM_HOOK_PROFILE;
                }
            }
        });
        // CPython's `tstate->tracing` silences `sys.monitoring` callbacks and
        // trace / profile functions alike while any of them runs.
        if !tracing_in_progress && self.features().monitoring_active() {
            flags |= VM_HOOK_MONITOR;
        }
        if pyrust_core::has_live_weakrefs() || pyrust_core::has_pending_weakref_callbacks() {
            flags |= VM_HOOK_SAFEPOINT;
        }
        if self.features().tracemalloc_tracing() {
            flags |= VM_HOOK_TRACEMALLOC;
        }
        if self.cold.gil_state.has_active_workers() {
            flags |= VM_HOOK_THREADING;
        }
        // A live generator that may need closing on drop is counted like a
        // `__del__` instance without any class defining `__del__` (#3739).
        let finalizers_due =
            pyrust_core::live_finalizable_instances() != 0 || pyrust_core::has_pending_finalizers();
        if pyrust_core::finalizers_armed() || finalizers_due {
            flags |= VM_HOOK_FINALIZER_ARMED;
        }
        if finalizers_due {
            flags |= VM_HOOK_SAFEPOINT;
        }
        if pyrust_core::gc_collection_pending() {
            flags |= VM_HOOK_GC;
        }
        self.vm_hooks_flags = flags;
        self.audit_hooks_active = self.cold.feature_states.has_audit_hooks();
        if !had_safepoint && flags & VM_HOOK_SAFEPOINT != 0 {
            self.bump_safepoint_epoch();
        }
    }

    /// An allocation made an automatic collection due (U14e): run it at the
    /// next instruction boundary.
    #[cold]
    #[inline(never)]
    pub(crate) fn arm_gc_hook(&mut self) {
        self.vm_hooks_flags |= VM_HOOK_GC;
    }

    /// Allocation-instruction poll (U14e): an allocation made inside the
    /// instruction (by the core constructors, which cannot reach the
    /// interpreter) may have made an automatic collection due.
    #[inline(always)]
    pub(crate) fn poll_gc_due(&mut self) {
        if pyrust_core::gc_collection_pending() {
            self.arm_gc_hook();
        }
    }

    /// The `VM_HOOK_GC` step: run the due collection through the same path as
    /// `gc.collect(generation)`, then re-derive every hook bit, since
    /// callbacks and finalizers may have changed what is armed.
    #[cold]
    #[inline(never)]
    fn vm_gc_step(&mut self) {
        self.vm_hooks_flags &= !VM_HOOK_GC;
        self.run_automatic_gc();
        self.sync_vm_hooks_flags();
    }

    /// Start a new safepoint epoch: the dead-temporary safepoint was off (or may
    /// have missed releases), so every activation of the VM loop releases the
    /// dead temporaries of its frame once at its next step.
    #[inline]
    pub(crate) fn bump_safepoint_epoch(&mut self) {
        self.cold.safepoint_epoch = self.cold.safepoint_epoch.wrapping_add(1);
    }

    /// Inline gate of the VM loop: with only the `weakref` / `__del__` bits
    /// armed, whether this instruction must visit the cold safepoint. It must
    /// when the code has no table yet, when a temporary that died on the way
    /// into `pc` holds a value whose drop could free another object, or when a
    /// weakref callback or finalizer is queued. Loops that only move ints,
    /// floats and strings through their temporaries never leave the hot path,
    /// however many weakrefs or `__del__` instances are alive (issue #3639).
    ///
    /// A dying temporary that can own an object is released right here, which
    /// is a reference-count decrement unless it was the last reference; the
    /// cold safepoint runs only if that (or anything else) queued a weakref
    /// callback or finalizer.
    #[inline(always)]
    pub(crate) fn vm_safepoint_due(
        &mut self,
        code: &crate::bytecode::FnCode,
        pc: usize,
        regs: &mut RegSlice,
    ) -> bool {
        let Some(table) = code.dead_temps.get() else {
            return true;
        };
        (table.release_due(pc, regs) && self.vm_release_dying_owners(table, pc, regs))
            || pyrust_core::has_pending_hook_work()
    }

    /// Release the temporaries that died on the way into `pc` holding a value
    /// that can own another object (issue #3639). The others hold ints, floats,
    /// strings or nothing, and a later full safepoint releases them. Returns
    /// `true` when the hint is [`crate::bytecode::ReleaseHint::ALWAYS`]: the
    /// full safepoint must release every dead temporary instead.
    #[inline(never)]
    fn vm_release_dying_owners(
        &mut self,
        table: &crate::bytecode::SafepointTable,
        pc: usize,
        regs: &mut RegSlice,
    ) -> bool {
        let hint = table.release_hint(pc);
        let mut mask = hint & 0xFFFF;
        if mask == 0 {
            return true;
        }
        let base = (hint >> 16) as usize;
        while mask != 0 {
            let reg = base + mask.trailing_zeros() as usize;
            if reg < regs.len() && regs[reg].may_hold_references() {
                // The register is cleared before the value drops; a drop only
                // queues callbacks and never re-enters Python.
                drop(std::mem::replace(&mut regs[reg], Value::unset()));
            }
            mask &= mask - 1;
        }
        self.cold.safepoint_visits = self.cold.safepoint_visits.wrapping_add(1);
        if self.cold.safepoint_visits.is_multiple_of(64) {
            self.vm_disarm_idle_safepoint();
        }
        false
    }

    /// Per-step `weakref` / `__del__` safepoint, run only while live weakrefs or
    /// constructed instances of `__del__` classes exist (issues #3190, #3341,
    /// #3380).
    ///
    /// CPython releases an object the moment its last reference goes away. Here
    /// a dead temporary register can still hold that reference (directly, or
    /// through a container, bound method or generator), so dead temporaries are
    /// released first; then every queued weakref callback and finalizer runs,
    /// before the next instruction executes.
    ///
    /// Between two steps of one frame only a temporary the instruction just
    /// touched can have died, which `SafepointTable::release_due` checks;
    /// the VM loop skips this call when it is clear. `stale` means the frame's
    /// temporaries may have been left unreleased (the safepoint was just
    /// switched on), so every dead temporary of the frame is released once.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn vm_dead_temp_safepoint(
        &mut self,
        code: &crate::bytecode::FnCode,
        pc: usize,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        num_locals: u32,
        stale: bool,
        iters: &mut ItersBuf,
    ) {
        let table = code
            .dead_temps
            .get_or_init(|| build_safepoint_table(code, num_locals as usize, regs_len));
        // A frame at its first instruction has no temporaries yet.
        if (stale && pc != 0) || table.may_release(pc) {
            // SAFETY: `regs_ptr`/`regs_len` come directly from the active
            // `RegSlice` of the suspended VM loop frame; no aliasing
            // `&mut [Value]` exists concurrently.
            let regs = unsafe { std::slice::from_raw_parts_mut(regs_ptr.as_ptr(), regs_len) };
            // Values are moved out first and dropped together afterwards, so a
            // drop (which may queue callbacks) never observes a half-updated
            // register file.
            let mut released: smallvec::SmallVec<[Value; 4]> = smallvec::SmallVec::new();
            table.for_each_dead_temp(pc, |reg| {
                if let Some(v) = regs.get_mut(reg as usize)
                    && !v.is_unset()
                {
                    released.push(std::mem::replace(v, Value::unset()));
                }
            });
            // The iterators of loops left early (`break`) die with them
            // (#3739). A loop-free trampolined callee runs on its caller's
            // slot buffer: only a buffer sized for this code is its own.
            let mut released_iters: smallvec::SmallVec<[IterState; 1]> = smallvec::SmallVec::new();
            let num_iters = usize::from(code.num_iters);
            if iters.len() == num_iters {
                table.for_each_dead_iter(pc, num_iters, |slot| {
                    if let Some(state) = iters[slot].take() {
                        released_iters.push(state);
                    }
                });
            }
            drop(released);
            drop(released_iters);
        }
        let mut ran_callbacks = false;
        if pyrust_core::has_pending_hook_work() {
            ran_callbacks = true;
            // The objects died with the instruction just executed: a warning
            // their finalizer issues (`ResourceWarning: unclosed file`, issue
            // #4044) names its line, not the last call's.
            if let Some(last) = pc.checked_sub(1) {
                let line = code.line_at(last);
                if line != 0 {
                    pyrust_core::set_current_vm_line(line);
                }
            }
            if pyrust_core::has_pending_weakref_callbacks() {
                self.drain_pending_weakref_callbacks();
            }
            if pyrust_core::has_pending_finalizers() {
                self.run_pending_finalizers();
            }
            // An allocation the VM does not poll (a dict display, a native
            // constructor) made a collection due: the dispatcher runs it
            // right after this safepoint (U14e).
            self.poll_gc_due();
        }
        // Deciding that the safepoint can be switched off costs several
        // thread-local lookups, so do it only now and then: a stale bit merely
        // keeps the cheap inline gate armed a little longer.
        self.cold.safepoint_visits = self.cold.safepoint_visits.wrapping_add(1);
        if ran_callbacks || stale || self.cold.safepoint_visits.is_multiple_of(64) {
            self.vm_disarm_idle_safepoint();
        }
    }

    /// Switch the `weakref` / `__del__` safepoint off once nothing is left that
    /// could make a weakref callback or finalizer due.
    #[cold]
    #[inline(never)]
    fn vm_disarm_idle_safepoint(&mut self) {
        if self.vm_hooks_flags & VM_HOOK_SAFEPOINT == 0 {
            return;
        }
        let finalizers_idle = pyrust_core::live_finalizable_instances() == 0
            && !pyrust_core::has_pending_finalizers();
        if finalizers_idle && !pyrust_core::finalizers_armed() {
            // Frame-exit polling was only on for generators that may need
            // closing (#3739); without a `__del__` class it can stop too.
            self.vm_hooks_flags &= !VM_HOOK_FINALIZER_ARMED;
        }
        if finalizers_idle
            && !pyrust_core::has_live_weakrefs()
            && !pyrust_core::has_pending_weakref_callbacks()
        {
            // Nothing left that could become due: stop diverting the VM loop
            // until the next weakref or finalizable instance is created.
            self.vm_hooks_flags &= !VM_HOOK_SAFEPOINT;
        }
    }

    /// Frame-exit safepoint: run weakref callbacks and finalizers made due by
    /// the registers the frame just released, and arm a collection made due.
    #[cold]
    #[inline(never)]
    pub(crate) fn drain_frame_exit_hooks(&mut self) {
        if pyrust_core::has_pending_weakref_callbacks() {
            self.drain_pending_weakref_callbacks();
        }
        if pyrust_core::has_pending_finalizers() {
            self.run_pending_finalizers();
        }
        self.poll_gc_due();
    }

    /// Drain and invoke all queued weakref death callbacks.
    ///
    /// Exceptions raised inside a weakref callback are not propagated; they go
    /// to `sys.unraisablehook` with the callback as the object, as CPython
    /// 3.12's `handle_callback` reports them.
    #[cold]
    #[inline(never)]
    pub(crate) fn drain_pending_weakref_callbacks(&mut self) {
        // Loop because invoking one callback may drop additional objects and
        // enqueue further weakref callbacks.
        while pyrust_core::has_pending_weakref_callbacks() {
            let pending = pyrust_core::take_pending_weakref_callbacks();
            for (wrapper, callback) in pending {
                let arg = [ExpandedCallArg {
                    name: None,
                    value: wrapper,
                }];
                self.call_reporting_unraisable(callback, &arg);
            }
        }
        self.sync_vm_hooks_flags();
    }

    /// Invoke a trace or profile callback under the CPython re-entrancy guard.
    #[cold]
    #[inline(never)]
    fn invoke_hook_callback(
        &mut self,
        hook: Value,
        frame: Value,
        event: &'static str,
        arg: Value,
        is_trace: bool,
    ) -> Result<Value> {
        let tid = crate::interpreter::current_os_thread_ident();
        let prev_in_progress = self.features().sys_mut().set_tracing_in_progress(tid, true);
        self.sync_vm_hooks_flags();

        let call_args = [
            ExpandedCallArg {
                name: None,
                value: frame,
            },
            ExpandedCallArg {
                name: None,
                value: Value::string(event),
            },
            ExpandedCallArg {
                name: None,
                value: arg,
            },
        ];
        let result = self.call_function_expanded(hook, &call_args);

        {
            let mut state = self.features().sys_mut();
            state.set_tracing_in_progress(tid, prev_in_progress);
            if result.is_err() {
                // CPython 3.12: an exception escaping a trace or profile
                // function immediately clears that hook for the current thread.
                if is_trace {
                    state.set_trace_func(tid, Value::none());
                } else {
                    state.set_profile_func(tid, Value::none());
                }
            }
        }
        self.sync_vm_hooks_flags();
        result
    }

    /// Out-of-line per-step hook dispatcher called at the top of the VM loop
    /// only when `self.vm_hooks_flags != 0`.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn vm_dispatch_step_hooks(
        &mut self,
        code: &crate::bytecode::FnCode,
        pc: usize,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        num_locals: u32,
        stale: bool,
        iters: &mut ItersBuf,
    ) -> Result<Option<crate::interpreter::TraceLineJump>> {
        if self.vm_hooks_flags & VM_HOOK_SAFEPOINT != 0 {
            self.vm_dead_temp_safepoint(code, pc, regs_ptr, regs_len, num_locals, stale, iters);
        }
        // After the dead temporaries were released, so a cycle only they
        // still referenced is garbage by now.
        if self.vm_hooks_flags & VM_HOOK_GC != 0 {
            self.vm_gc_step();
        }

        if self.vm_hooks_flags & VM_HOOK_TRACE != 0 && !code.is_inlined_comp {
            let (trace_pc, back_edge) = match rotated_for_header_pc(code, pc) {
                Some(header) => (header, true),
                None => (pc, false),
            };
            let cur_line = code.line_at(trace_pc);
            if cur_line != 0
                && let Some(jump) =
                    self.vm_emit_line_trace(code, cur_line, pc, trace_pc, back_edge)?
            {
                return Ok(Some(jump));
            }
        }
        if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
            self.vm_monitor_step(code, pc, regs_ptr, regs_len, iters)?;
        }
        if self.vm_hooks_flags & VM_HOOK_TRACEMALLOC != 0 {
            self.vm_tracemalloc_step(code, pc, regs_ptr, regs_len);
        }
        if self.vm_hooks_flags & VM_HOOK_THREADING != 0 {
            self.vm_threading_safepoint()?;
        }
        Ok(None)
    }

    /// Cold per-step allocation sampler for `_tracemalloc` / `tracemalloc`.
    /// Runs only while `tracemalloc.is_tracing()` is true; inspects live
    /// registers in the current frame for newly created heap objects and
    /// records their approximate size and Python stack traceback.
    #[cold]
    #[inline(never)]
    fn vm_tracemalloc_step(
        &mut self,
        code: &crate::bytecode::FnCode,
        pc: usize,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
    ) {
        let Some(mut tm) = self.features().try_tracemalloc_peek_mut() else {
            return;
        };
        if !tm.tracing {
            return;
        }
        let limit = tm.traceback_limit.max(1);
        // SAFETY: `regs_ptr`/`regs_len` come directly from the active
        // `RegSlice` of the suspended VM loop frame.
        let regs = unsafe { std::slice::from_raw_parts(regs_ptr.as_ptr(), regs_len) };

        let mut cached_tb: Option<(Vec<(String, i64)>, usize)> = None;
        let line_pc = pc.saturating_sub(1);
        let cur_line = {
            let l = code.line_at(line_pc);
            if l != 0 {
                l as i64
            } else {
                let l2 = code.line_at(pc);
                if l2 != 0 {
                    l2 as i64
                } else {
                    code.first_lineno as i64
                }
            }
        };

        for val in regs {
            if val.is_unset() {
                continue;
            }
            let Some(approx_size) = tracemalloc_heap_size(val) else {
                continue;
            };
            let oid = val.object_id().as_int().unwrap_or(0);
            if oid == 0 || tm.ignored_objects.contains(&oid) {
                continue;
            }
            if let Some(existing) = tm.tracked_objects.get_mut(&oid) {
                let old_size = existing.size;
                if approx_size != old_size {
                    existing.size = approx_size;
                    if approx_size > old_size {
                        tm.current_memory =
                            tm.current_memory.saturating_add(approx_size - old_size);
                    } else {
                        tm.current_memory =
                            tm.current_memory.saturating_sub(old_size - approx_size);
                    }
                    if tm.current_memory > tm.peak_memory {
                        tm.peak_memory = tm.current_memory;
                    }
                }
                continue;
            }
            let (frames, total_nframe) = cached_tb
                .get_or_insert_with(|| self.capture_tracemalloc_frames(code, cur_line, limit));
            tm.tracked_objects.insert(
                oid,
                crate::interpreter::TracemallocRecord {
                    domain: 0,
                    size: approx_size,
                    frames: frames.clone(),
                    total_nframe: *total_nframe,
                },
            );
            tm.current_memory = tm.current_memory.saturating_add(approx_size);
            if tm.current_memory > tm.peak_memory {
                tm.peak_memory = tm.current_memory;
            }
        }
    }

    /// Capture `(frames, total_nframe)` for the current VM stack up to `limit`
    /// frames, most recent frame first (matching CPython's `tracemalloc`).
    #[cold]
    #[inline(never)]
    pub(crate) fn capture_tracemalloc_frames(
        &self,
        current_code: &crate::bytecode::FnCode,
        cur_line: i64,
        limit: usize,
    ) -> (Vec<(String, i64)>, usize) {
        let mut all_frames: Vec<(String, i64)> = Vec::new();
        let top_file = if !current_code.filename.is_empty() {
            current_code.filename.to_string()
        } else {
            self.cold
                .script_filename
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "<unknown>".to_string())
        };
        all_frames.push((top_file, cur_line.max(1)));

        // Walk outer visible frames starting at depth 1 (depth 0 is `current_code`).
        let mut depth = 1usize;
        while let Some(view_idx) = self.visible_view_index_for_depth(depth) {
            let view = &self.vm_frame_views[view_idx];
            let (filename, lineno) = self.tracemalloc_view_location(view_idx, view);
            all_frames.push((filename, lineno.max(1)));
            depth += 1;
        }
        let total = all_frames.len();
        all_frames.truncate(limit.max(1));
        (all_frames, total)
    }

    fn tracemalloc_view_location(
        &self,
        view_idx: usize,
        view: &crate::interpreter::VmFrameView,
    ) -> (String, i64) {
        let filename = if let Some(func) = view.function() {
            func.precompiled_code
                .as_ref()
                .and_then(|rc| rc.downcast_ref::<crate::bytecode::FnCode>())
                .map(|c| c.filename.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    self.cold
                        .script_filename
                        .as_ref()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "<unknown>".to_string())
                })
        } else if let Some(gen_ptr) = view.gen_frame() {
            // SAFETY: active view on `vm_frame_views`.
            let gf = unsafe { gen_ptr.as_ref() };
            if !gf.code.filename.is_empty() {
                gf.code.filename.to_string()
            } else {
                "<unknown>".to_string()
            }
        } else if let Some(filename) = view.script_filename() {
            filename.to_string()
        } else {
            self.cold
                .script_filename
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "<unknown>".to_string())
        };
        let lineno = self.resolve_view_lineno(view_idx, false, 0);
        (filename, lineno)
    }
}

/// Approximate heap allocation size in bytes for `tracemalloc` tracking.
/// Returns `None` for immediates (`None`, `bool`, small `int`, `float`).
fn tracemalloc_heap_size(val: &Value) -> Option<usize> {
    match val.kind() {
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::Float(_)
        | ValueKind::NotImplemented
        | ValueKind::Ellipsis
        | ValueKind::BuiltinFunction(_) => None,
        ValueKind::BigInt(bi) => Some(32 + bi.bits() as usize / 8),
        ValueKind::Str(s) => {
            if s.len() <= 5 {
                None
            } else {
                Some(49 + s.len())
            }
        }
        ValueKind::Bytes(b) => Some(33 + b.len()),
        ValueKind::List(items) => Some(56 + items.len() * 8),
        ValueKind::Tuple(items) => {
            if items.is_empty() {
                None
            } else {
                Some(40 + items.len() * 8)
            }
        }
        ValueKind::Dict(d) => Some(232 + d.len() * 24),
        ValueKind::Set(s) => Some(216 + s.len() * 16),
        ValueKind::Complex(_, _) => Some(32),
        ValueKind::PyInstance(inst) => Some(64 + inst.borrow().attrs.len() * 24),
        ValueKind::BuiltinObject { ops, state } => {
            let base = 56usize;
            let extra = ops.len(state).unwrap_or(0);
            Some(base + extra)
        }
        ValueKind::UserFunction(_) | ValueKind::PyClass(_) | ValueKind::Generator(_) => Some(128),
        _ => None,
    }
}

impl Interpreter {
    /// Emit a `'line'` trace event for the innermost active frame if it has a
    /// non-`None` `f_trace` and `f_trace_lines == true` and the line changed
    /// (or jumped backward in a loop).  Returns `Some(jump)` when the trace
    /// callback reassigned `frame.f_lineno`.
    #[cold]
    #[inline(never)]
    fn vm_emit_line_trace(
        &mut self,
        code: &crate::bytecode::FnCode,
        cur_line: u32,
        actual_pc: usize,
        trace_pc: usize,
        back_edge: bool,
    ) -> Result<Option<crate::interpreter::TraceLineJump>> {
        let Some(view_index) = self.visible_view_index_for_depth(0) else {
            return Ok(None);
        };
        let Some((frame, local_trace)) =
            self.prepare_line_trace_frame(view_index, cur_line, trace_pc, back_edge)
        else {
            return Ok(None);
        };
        pyrust_core::set_current_vm_line(cur_line);
        let prev_ctx =
            self.cold
                .active_trace_context
                .replace(crate::interpreter::ActiveTraceContext {
                    frame: frame.clone(),
                    event: crate::interpreter::ActiveTraceEvent::Line,
                    view_index,
                    code_ptr: code,
                    current_pc: actual_pc,
                    jump: None,
                });
        let call_res =
            self.invoke_hook_callback(local_trace, frame.clone(), "line", Value::none(), true);
        let finished_ctx = std::mem::replace(&mut self.cold.active_trace_context, prev_ctx);
        let ret = call_res?;
        // CPython 3.12: a non-None return value from a local trace function
        // replaces `frame.f_trace`; returning None preserves the existing one.
        if !ret.is_none() {
            self.set_frame_trace_for_vm(&frame, None, ret);
        }
        Ok(finished_ctx.and_then(|ctx| ctx.jump))
    }

    /// Emit `'call'` trace and/or profile hooks and the `sys.monitoring`
    /// `PY_START` event on Python function frame entry.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_function_call(&mut self, code: &crate::bytecode::FnCode) -> Result<()> {
        self.vm_hook_frame_entry(code, FrameEntryKind::Start)
    }

    /// Emit the frame-entry hooks of a function or generator frame: the
    /// trace / profile `'call'` events (CPython's highest-priority tools), then
    /// the `sys.monitoring` `PY_START` / `PY_RESUME` / `PY_THROW` event.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_frame_entry(
        &mut self,
        code: &crate::bytecode::FnCode,
        entry: FrameEntryKind,
    ) -> Result<()> {
        if self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_PROFILE) != 0 {
            self.vm_hook_trace_profile_call(code)?;
        }
        if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
            self.vm_monitor_frame_entry(code, entry)?;
        }
        Ok(())
    }

    /// Emit the frame-exit hooks of a function or generator frame: the trace /
    /// profile `'return'` events, then the `sys.monitoring` `PY_RETURN` /
    /// `PY_YIELD` / `PY_UNWIND` event. An error replaces the frame's result.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_function_return(
        &mut self,
        code: &crate::bytecode::FnCode,
        exit: FrameExitKind<'_>,
    ) -> Result<()> {
        if self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_PROFILE) != 0 {
            self.vm_hook_trace_profile_return(code, exit.trace_value())?;
        }
        if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
            self.vm_monitor_frame_exit(code, exit)?;
        }
        Ok(())
    }

    /// Emit `'call'` trace and/or profile hooks on Python function or generator
    /// frame entry.
    fn vm_hook_trace_profile_call(&mut self, code: &crate::bytecode::FnCode) -> Result<()> {
        if code.is_inlined_comp {
            return Ok(());
        }
        let Some(view_index) = self.visible_view_index_for_depth(0) else {
            return Ok(());
        };
        let first_line = if code.first_lineno != 0 {
            code.first_lineno as i64
        } else {
            code.line_at(0) as i64
        };
        let frame = self.build_frame_object_at_view_with_code(view_index, first_line, Some(code));

        let tid = crate::interpreter::current_os_thread_ident();
        if self.vm_hooks_flags & VM_HOOK_TRACE != 0 {
            let global_trace = self.features().sys_with(|state| state.trace_func_for(tid));
            if !global_trace.is_none() {
                let prev_ctx = self.cold.active_trace_context.replace(
                    crate::interpreter::ActiveTraceContext {
                        frame: frame.clone(),
                        event: crate::interpreter::ActiveTraceEvent::Call,
                        view_index,
                        code_ptr: code,
                        current_pc: 0,
                        jump: None,
                    },
                );
                let call_res = self.invoke_hook_callback(
                    global_trace,
                    frame.clone(),
                    "call",
                    Value::none(),
                    true,
                );
                self.cold.active_trace_context = prev_ctx;
                let local_trace = call_res?;
                self.set_frame_trace_for_vm(&frame, Some(view_index), local_trace);
            }
        }

        if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
            let profile_func = self
                .features()
                .sys_with(|state| state.profile_func_for(tid));
            if !profile_func.is_none() {
                self.invoke_hook_callback(profile_func, frame, "call", Value::none(), false)?;
            }
        }
        Ok(())
    }

    /// Emit `'return'` trace and/or profile hooks on Python function or
    /// generator frame exit (`ret_val` is `None` when unwinding on exception).
    fn vm_hook_trace_profile_return(
        &mut self,
        code: &crate::bytecode::FnCode,
        ret_val: Option<&Value>,
    ) -> Result<()> {
        if code.is_inlined_comp {
            return Ok(());
        }
        let Some(view_index) = self.visible_view_index_for_depth(0) else {
            return Ok(());
        };
        let arg = ret_val.cloned().unwrap_or_else(Value::none);

        if self.vm_hooks_flags & VM_HOOK_TRACE != 0
            && let Some((frame, local_trace)) = self.active_frame_local_trace(view_index)
        {
            let prev_ctx =
                self.cold
                    .active_trace_context
                    .replace(crate::interpreter::ActiveTraceContext {
                        frame: frame.clone(),
                        event: crate::interpreter::ActiveTraceEvent::Return,
                        view_index,
                        code_ptr: code,
                        current_pc: 0,
                        jump: None,
                    });
            let call_res =
                self.invoke_hook_callback(local_trace, frame.clone(), "return", arg.clone(), true);
            self.cold.active_trace_context = prev_ctx;
            let ret = call_res?;
            if !ret.is_none() {
                self.set_frame_trace_for_vm(&frame, None, ret);
            }
        }

        if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
            let tid = crate::interpreter::current_os_thread_ident();
            let profile_func = self
                .features()
                .sys_with(|state| state.profile_func_for(tid));
            if !profile_func.is_none() {
                let frame = self.build_frame_object_at_view(view_index, 0);
                self.invoke_hook_callback(profile_func, frame, "return", arg, false)?;
            }
        }
        Ok(())
    }

    /// Emit `'exception'` trace event when an exception is raised or propagates
    /// into a traced frame.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_exception(&mut self, err: &PyError, raise_line: u32) -> Result<()> {
        let Some(view_index) = self.visible_view_index_for_depth(0) else {
            return Ok(());
        };
        let Some((frame, local_trace, exc_tuple)) =
            self.prepare_exception_trace_event(view_index, err, raise_line)?
        else {
            return Ok(());
        };
        let prev_ctx =
            self.cold
                .active_trace_context
                .replace(crate::interpreter::ActiveTraceContext {
                    frame: frame.clone(),
                    event: crate::interpreter::ActiveTraceEvent::Exception,
                    view_index,
                    code_ptr: std::ptr::null(),
                    current_pc: 0,
                    jump: None,
                });
        let call_res =
            self.invoke_hook_callback(local_trace, frame.clone(), "exception", exc_tuple, true);
        self.cold.active_trace_context = prev_ctx;
        let ret = call_res?;
        if !ret.is_none() {
            self.set_frame_trace_for_vm(&frame, None, ret);
        }
        Ok(())
    }

    /// Implement `frame.f_lineno = val` from inside a `sys.settrace` `'line'`
    /// callback (CPython 3.12 `frame_setlineno`, issue #3960).
    #[cold]
    #[inline(never)]
    pub(crate) fn frame_set_lineno(&mut self, target: &Value, val: Value) -> Result<()> {
        use num_traits::{Signed, ToPrimitive};

        // CPython validates exact int (`PyLong_CheckExact`, rejecting `bool`)
        // before checking whether a trace function is active.
        enum LineArg {
            InRange(i64),
            TooSmall(String),
            TooLarge(String),
        }
        let line_arg = match val.kind() {
            ValueKind::Int(n) => LineArg::InRange(n),
            ValueKind::BigInt(bi) => match bi.to_i64() {
                Some(n) => LineArg::InRange(n),
                None if bi.is_negative() => LineArg::TooSmall(bi.to_string()),
                None => LineArg::TooLarge(bi.to_string()),
            },
            _ => return Err(pyrust_core::value_err!("lineno must be an integer")),
        };

        let Some(ctx) = self.cold.active_trace_context.as_ref() else {
            return Err(pyrust_core::value_err!(
                "f_lineno can only be set in a trace function"
            ));
        };
        if !target.is_identical_to(&ctx.frame) {
            return Err(pyrust_core::value_err!("can't jump from unreachable code"));
        }
        match ctx.event {
            crate::interpreter::ActiveTraceEvent::Call => {
                return Err(pyrust_core::value_err!(
                    "can't jump from the 'call' trace event of a new frame"
                ));
            }
            crate::interpreter::ActiveTraceEvent::Return
            | crate::interpreter::ActiveTraceEvent::Exception => {
                return Err(pyrust_core::value_err!(
                    "can only jump from a 'line' trace event"
                ));
            }
            crate::interpreter::ActiveTraceEvent::Line => {}
        }

        let code_ptr = ctx.code_ptr;
        let current_pc = ctx.current_pc;
        let view_index = ctx.view_index;
        if code_ptr.is_null() {
            return Err(pyrust_core::value_err!("can't jump from unreachable code"));
        }
        // SAFETY: `code_ptr` borrows the active `FnCode` from the enclosing
        // `vm_dispatch_step_hooks` Rust stack frame while the trace callback runs.
        let code: &crate::bytecode::FnCode = unsafe { &*code_ptr };

        let target_line = match line_arg {
            LineArg::TooSmall(s) => {
                return Err(pyrust_core::value_err!(
                    "line {s} comes before the current code block"
                ));
            }
            LineArg::TooLarge(s) => {
                return Err(pyrust_core::value_err!(
                    "line {s} comes after the current code block"
                ));
            }
            LineArg::InRange(n) => n,
        };

        let (jump, actual_line) = analyze_trace_jump(code, current_pc, target_line)?;

        // Update frame's visible `f_lineno` / `f_lasti` immediately and suppress
        // a duplicate `'line'` event when execution resumes at `jump.target_pc`.
        self.update_trace_cache_after_jump(view_index, target, actual_line, jump.target_pc);

        if let Some(ctx) = self.cold.active_trace_context.as_mut() {
            ctx.current_pc = jump.target_pc;
            match ctx.jump.as_mut() {
                Some(prev) => {
                    prev.target_pc = jump.target_pc;
                    for slot in jump.clear_iter_slots {
                        if !prev.clear_iter_slots.contains(&slot) {
                            prev.clear_iter_slots.push(slot);
                        }
                    }
                    prev.end_except_pops =
                        prev.end_except_pops.saturating_add(jump.end_except_pops);
                    prev.exc_ctx_pops = prev.exc_ctx_pops.saturating_add(jump.exc_ctx_pops);
                }
                None => {
                    ctx.jump = Some(jump);
                }
            }
        }
        Ok(())
    }

    /// Execute a compiled script/`exec`/`eval` code object with `'call'` and
    /// `'return'` trace/profile hooks when active (zero overhead when hooks
    /// are inactive).
    pub(crate) fn run_script_bytecode_with_hooks(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs_slice: RegSlice,
        cells_slice: CellSlice,
    ) -> Result<Value> {
        let call_hook_res = if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            self.vm_hook_function_call(code)
        } else {
            Ok(())
        };
        let vm_result = match call_hook_res {
            Ok(()) => self.run_bytecode_with_cells(code, regs_slice, cells_slice),
            Err(e) => Err(e),
        };
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            let exit = match &vm_result {
                Ok(value) => FrameExitKind::Return(value),
                Err(err) => FrameExitKind::Unwind(err),
            };
            match self.vm_hook_function_return(code, exit) {
                Ok(()) => vm_result,
                Err(e) => Err(e),
            }
        } else {
            vm_result
        }
    }

    /// Emit `'c_call'` profile event before invoking a built-in function.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_c_call(&mut self, builtin_fn: &Value) -> Result<()> {
        if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 {
            return Ok(());
        }
        let tid = crate::interpreter::current_os_thread_ident();
        let profile_func = self
            .features()
            .sys_with(|state| state.profile_func_for(tid));
        if profile_func.is_none() {
            return Ok(());
        }
        let frame = self.build_frame_object(0, 0);
        self.invoke_hook_callback(profile_func, frame, "c_call", builtin_fn.clone(), false)?;
        Ok(())
    }

    /// Emit `'c_return'` or `'c_exception'` profile event after invoking a
    /// built-in function.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_hook_c_return_or_exc(
        &mut self,
        builtin_fn: &Value,
        succeeded: bool,
    ) -> Result<()> {
        if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 {
            return Ok(());
        }
        let tid = crate::interpreter::current_os_thread_ident();
        let profile_func = self
            .features()
            .sys_with(|state| state.profile_func_for(tid));
        if profile_func.is_none() {
            return Ok(());
        }
        let frame = self.build_frame_object(0, 0);
        let event = if succeeded { "c_return" } else { "c_exception" };
        self.invoke_hook_callback(profile_func, frame, event, builtin_fn.clone(), false)?;
        Ok(())
    }
}

/// Normal-flow outgoing CFG edges of `insns[pc]` (excludes exception edges).
fn trace_jump_normal_successors(
    insns: &[crate::bytecode::Insn],
    pc: usize,
) -> smallvec::SmallVec<[usize; 2]> {
    use crate::bytecode::Insn;
    let n = insns.len();
    let mut out = smallvec::SmallVec::new();
    let target = |off: i32| -> Option<usize> {
        let t = pc as isize + 1 + off as isize;
        (t >= 0 && (t as usize) < n).then_some(t as usize)
    };
    let next = (pc + 1 < n).then_some(pc + 1);
    match &insns[pc] {
        Insn::Return(_)
        | Insn::ReturnNone
        | Insn::RaiseAssert(_)
        | Insn::RaiseValue(_)
        | Insn::RaiseFrom(_, _)
        | Insn::RaiseReRaise
        | Insn::RaiseExceptStarResidual(_) => {}
        Insn::Jump(off) => {
            if let Some(t) = target(*off) {
                out.push(t);
            }
        }
        Insn::JumpIfFalse(_, off)
        | Insn::JumpIfTrue(_, off)
        | Insn::JumpIfNotInt(_, off)
        | Insn::JumpIfNotSeq(_, off)
        | Insn::JumpIfIterNotIntRange(_, off)
        | Insn::JumpIfIterNotIndexedSeq(_, off)
        | Insn::JumpIfIterNotPairCursor(_, off)
        | Insn::JumpIfIterNotEnumerate(_, off)
        | Insn::JumpIfIterNotIntRangeExact(_, off)
        | Insn::JumpIfNotBuiltinLen(_, off)
        | Insn::LenSeqOrExit(_, _, off)
        | Insn::CmpJumpIfFalse(_, _, _, off)
        | Insn::CmpJumpIfTrue(_, _, _, off)
        | Insn::CmpJumpIfFalseConst(_, _, _, off)
        | Insn::CmpJumpIfTrueConst(_, _, _, off)
        | Insn::CountCmpJumpTrue(_, _, _, _, off)
        | Insn::CountCmpJumpFalse(_, _, _, _, off)
        | Insn::ForIter(_, _, off)
        | Insn::ForIterBack(_, _, off)
        | Insn::ForIterBackInt(_, _, off)
        | Insn::CallInlineBinOp(_, off)
        | Insn::MatchExcept(_, off)
        | Insn::MatchExceptStar(_, off)
        | Insn::TypeIsGlobalJump { offset: off, .. } => {
            if let Some(nx) = next {
                out.push(nx);
            }
            if let Some(t) = target(*off) {
                out.push(t);
            }
        }
        Insn::GetItemSeqIntOrExit(_, _, _, off) => {
            if let Some(nx) = next {
                out.push(nx);
            }
            if let Some(t) = target(i32::from(*off)) {
                out.push(t);
            }
        }
        _ => {
            if let Some(nx) = next {
                out.push(nx);
            }
        }
    }
    out
}

/// Validate a `frame.f_lineno = target_line` jump on `code` from `current_pc`
/// and return `(TraceLineJump, actual_line)` (#3960).
#[cold]
#[inline(never)]
fn analyze_trace_jump(
    code: &crate::bytecode::FnCode,
    current_pc: usize,
    target_line: i64,
) -> Result<(crate::interpreter::TraceLineJump, u32)> {
    use crate::bytecode::Insn;
    let insns = &code.insns;
    let n = insns.len();
    if n == 0 || current_pc >= n {
        return Err(pyrust_core::value_err!("can't jump from unreachable code"));
    }

    // 1. Bounds check against the function's line table runs.
    let runs = code.lineno_table.runs();
    let mut min_line = u32::MAX;
    let mut max_line = 0u32;
    for &(start_pc, line) in runs {
        if line != 0 && (start_pc as usize) < n {
            min_line = min_line.min(line);
            max_line = max_line.max(line);
        }
    }
    if max_line == 0 {
        return Err(pyrust_core::value_err!(
            "line {target_line} comes after the current code block"
        ));
    }
    if target_line < i64::from(min_line) {
        return Err(pyrust_core::value_err!(
            "line {target_line} comes before the current code block"
        ));
    }
    if target_line > i64::from(max_line) {
        return Err(pyrust_core::value_err!(
            "line {target_line} comes after the current code block"
        ));
    }
    let target_line_u32 = target_line as u32;

    // 2. Unified static CFG analysis computing per-PC `(visited, except_depth,
    //    handler_region, setup_depth, push_ctx_depth)`.
    //    Pass 1 runs normal control flow from pc = 0 (at except_depth = 0).
    //    Pass 2 runs from each exception handler entry (at outer_depth + 1),
    //    and when a handler executes `EndExcept`, its successor drops back down
    //    to `except_depth - 1` (so normal post-try/post-with code reachable only
    //    after `EndExcept` is properly classified at `except_depth = 0`).
    let mut visited = vec![false; n];
    let mut except_depth = vec![0u16; n];
    let mut handler_region = vec![0u32; n];
    let mut setup_depth = vec![0u16; n];
    let mut push_ctx_depth = vec![0u16; n];
    let mut queue = std::collections::VecDeque::new();

    visited[0] = true;
    queue.push_back(0usize);
    while let Some(pc) = queue.pop_front() {
        let sd = match insns[pc] {
            Insn::SetupExcept(_) => setup_depth[pc].saturating_add(1),
            Insn::PopExcept => setup_depth[pc].saturating_sub(1),
            _ => setup_depth[pc],
        };
        let pd = match insns[pc] {
            Insn::PushExcContext(_) => push_ctx_depth[pc].saturating_add(1),
            Insn::PopExcContext => push_ctx_depth[pc].saturating_sub(1),
            _ => push_ctx_depth[pc],
        };
        for succ in trace_jump_normal_successors(insns, pc) {
            if !visited[succ] {
                visited[succ] = true;
                setup_depth[succ] = sd;
                push_ctx_depth[succ] = pd;
                queue.push_back(succ);
            }
        }
    }

    // Collect all exception handler entry PCs along with the outer depth of the
    // protected region that jumps to them.
    let mut handler_entries: Vec<(usize, u16, u16, u16)> = Vec::new();
    let mut add_handler = |hp: usize, outer_ed: u16, outer_sd: u16, outer_pd: u16| {
        if hp < n && !handler_entries.iter().any(|&(h, ..)| h == hp) {
            handler_entries.push((hp, outer_ed, outer_sd, outer_pd));
        }
    };
    for (pc, &h) in code.exc_table.iter().enumerate() {
        if h != crate::bytecode::EXC_NO_HANDLER {
            let hp = h as usize;
            let (ed, sd, pd) = if visited[pc] {
                (except_depth[pc], setup_depth[pc], push_ctx_depth[pc])
            } else {
                (0, 0, 0)
            };
            add_handler(hp, ed, sd, pd);
        }
    }
    for (pc, insn) in insns.iter().enumerate() {
        if let Insn::SetupExcept(off) = insn {
            let hp = pc as isize + 1 + *off as isize;
            if hp >= 0 && (hp as usize) < n {
                let (ed, sd, pd) = if visited[pc] {
                    (except_depth[pc], setup_depth[pc], push_ctx_depth[pc])
                } else {
                    (0, 0, 0)
                };
                add_handler(hp as usize, ed, sd, pd);
            }
        }
    }

    let mut next_region_id = 1u32;
    let mut post_end_except_seeds: Vec<(usize, u16, u16, u16)> = Vec::new();
    for &(entry, outer_ed, outer_sd, outer_pd) in &handler_entries {
        if visited[entry] {
            continue;
        }
        let region_id = next_region_id;
        next_region_id += 1;
        visited[entry] = true;
        except_depth[entry] = outer_ed.saturating_add(1);
        handler_region[entry] = region_id;
        setup_depth[entry] = outer_sd;
        push_ctx_depth[entry] = outer_pd;
        queue.push_back(entry);
        while let Some(pc) = queue.pop_front() {
            let sd = match insns[pc] {
                Insn::SetupExcept(_) => setup_depth[pc].saturating_add(1),
                Insn::PopExcept => setup_depth[pc].saturating_sub(1),
                _ => setup_depth[pc],
            };
            let pd = match insns[pc] {
                Insn::PushExcContext(_) => push_ctx_depth[pc].saturating_add(1),
                Insn::PopExcContext => push_ctx_depth[pc].saturating_sub(1),
                _ => push_ctx_depth[pc],
            };
            if matches!(insns[pc], Insn::EndExcept) {
                let next_ed = except_depth[pc].saturating_sub(1);
                for succ in trace_jump_normal_successors(insns, pc) {
                    if !visited[succ] {
                        post_end_except_seeds.push((succ, next_ed, sd, pd));
                    }
                }
                continue;
            }
            for succ in trace_jump_normal_successors(insns, pc) {
                if !visited[succ] {
                    visited[succ] = true;
                    except_depth[succ] = except_depth[pc];
                    handler_region[succ] = handler_region[pc];
                    setup_depth[succ] = sd;
                    push_ctx_depth[succ] = pd;
                    queue.push_back(succ);
                }
            }
        }
    }

    // Propagate normal code reachable after `EndExcept` (e.g. `return x` after
    // an unconditional `raise` inside `try:` or after tail-duplicated `with`).
    for (seed, ed, sd, pd) in post_end_except_seeds {
        if visited[seed] {
            continue;
        }
        visited[seed] = true;
        except_depth[seed] = ed;
        handler_region[seed] = 0;
        setup_depth[seed] = sd;
        push_ctx_depth[seed] = pd;
        queue.push_back(seed);
        while let Some(pc) = queue.pop_front() {
            let sd = match insns[pc] {
                Insn::SetupExcept(_) => setup_depth[pc].saturating_add(1),
                Insn::PopExcept => setup_depth[pc].saturating_sub(1),
                _ => setup_depth[pc],
            };
            let pd = match insns[pc] {
                Insn::PushExcContext(_) => push_ctx_depth[pc].saturating_add(1),
                Insn::PopExcContext => push_ctx_depth[pc].saturating_sub(1),
                _ => push_ctx_depth[pc],
            };
            for succ in trace_jump_normal_successors(insns, pc) {
                if !visited[succ] {
                    visited[succ] = true;
                    except_depth[succ] = except_depth[pc];
                    handler_region[succ] = handler_region[pc];
                    setup_depth[succ] = sd;
                    push_ctx_depth[succ] = pd;
                    queue.push_back(succ);
                }
            }
        }
    }

    // 4. Locate candidate PCs for `target_line_u32` (or the next line for blank/comment lines).
    let is_back_edge_insn = |pc: usize| {
        matches!(
            insns[pc],
            Insn::ForIterBack(_, _, _) | Insn::ForIterBackInt(_, _, _)
        )
    };
    let mut candidates: Vec<(usize, u32)> = Vec::new();
    for &(start_pc, line) in runs {
        let pc = start_pc as usize;
        if line == target_line_u32 && pc < n && !is_back_edge_insn(pc) {
            candidates.push((pc, line));
        }
    }
    if candidates.is_empty() {
        // Blank or comment line within the code block: jump to the next executable line.
        let mut next_line = u32::MAX;
        for &(start_pc, line) in runs {
            let pc = start_pc as usize;
            if line > target_line_u32 && pc < n && !is_back_edge_insn(pc) {
                next_line = next_line.min(line);
            }
        }
        if next_line == u32::MAX {
            return Err(pyrust_core::value_err!(
                "line {target_line} comes after the current code block"
            ));
        }
        for &(start_pc, line) in runs {
            let pc = start_pc as usize;
            if line == next_line && pc < n && !is_back_edge_insn(pc) {
                candidates.push((pc, line));
            }
        }
    }

    let cur_ed = except_depth[current_pc];
    let cur_reg = handler_region[current_pc];
    let (target_pc, actual_line) = candidates
        .iter()
        .copied()
        .find(|&(pc, _)| except_depth[pc] == cur_ed && handler_region[pc] == cur_reg)
        .or_else(|| candidates.first().copied())
        .ok_or_else(|| {
            pyrust_core::value_err!("line {target_line} comes after the current code block")
        })?;

    // 5. Block-safety validation (never corrupt VM exception/iterator/with state).
    // (a) Cannot jump into an exception handler from outside or from a different handler.
    let tgt_ed = except_depth[target_pc];
    if tgt_ed > cur_ed || (tgt_ed > 0 && handler_region[target_pc] != cur_reg) {
        return Err(pyrust_core::value_err!(
            "can't jump into an 'except' block as there's no exception"
        ));
    }
    let end_except_pops = cur_ed.saturating_sub(tgt_ed);

    // (b) PushExcContext / PopExcContext nesting.
    if push_ctx_depth[target_pc] > push_ctx_depth[current_pc] {
        return Err(pyrust_core::value_err!(
            "can't jump into an 'except' block as there's no exception"
        ));
    }
    let exc_ctx_pops = push_ctx_depth[current_pc].saturating_sub(push_ctx_depth[target_pc]);

    // (c) `with` / `async with` bodies (whose exception handler begins with
    //     the `__exit__` load `LoadSpecialForWith { proto: 1, .. }` (#4033) or
    //     `GetAttrForWith(..., 1 | 4)` for `__exit__` / `__aexit__`).
    if !code.exc_table.is_empty() {
        for &(h, ..) in &handler_entries {
            let scan_end = (h + 5).min(n);
            let is_with_handler = insns[h..scan_end].iter().any(|insn| {
                matches!(
                    insn,
                    Insn::GetAttrForWith(_, _, _, 1 | 4)
                        | Insn::LoadSpecialForWith { proto: 1, .. }
                )
            });
            if !is_with_handler {
                continue;
            }
            if let Some(first) = code.exc_table.iter().position(|&entry| entry as usize == h) {
                let in_with = |pc: usize| pc >= first && pc < h;
                if in_with(target_pc) && !in_with(current_pc) {
                    return Err(pyrust_core::value_err!("incompatible stacks"));
                }
            }
        }
    }

    // (d) `for` loop bodies: reject jumping in; record exited iterator slots when jumping out.
    let mut clear_iter_slots: smallvec::SmallVec<[u8; 4]> = smallvec::SmallVec::new();
    for (h, insn) in insns.iter().enumerate() {
        if let Insn::ForIter(_, slot, exit_off) = insn {
            let exit_pc = (h as isize + 1 + *exit_off as isize).clamp(0, n as isize) as usize;
            let body_start = h + 1;
            if body_start < exit_pc {
                let in_body = |pc: usize| pc >= body_start && pc < exit_pc;
                if in_body(target_pc) && !in_body(current_pc) {
                    return Err(pyrust_core::value_err!(
                        "can't jump into the body of a for loop"
                    ));
                }
                if in_body(current_pc) && !in_body(target_pc) && !clear_iter_slots.contains(slot) {
                    clear_iter_slots.push(*slot);
                }
            }
        }
    }

    // (e) Unoptimized dynamic SetupExcept / PopExcept handler stack.
    if code.exc_table.is_empty() && setup_depth[target_pc] != setup_depth[current_pc] {
        return Err(pyrust_core::value_err!(
            "can't jump into or out of a try block"
        ));
    }

    Ok((
        crate::interpreter::TraceLineJump {
            target_pc,
            clear_iter_slots,
            end_except_pops,
            exc_ctx_pops,
        },
        actual_line,
    ))
}
