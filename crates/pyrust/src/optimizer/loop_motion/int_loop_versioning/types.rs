// ─── Int-loop versioning types, policies, and small opcode helpers ────────────
//
// Out-of-line int specialization for innermost counted loops, per
// ARCHITECTURE.md rule 29.
//
// A module-scope loop body executes `SyncModuleGlobal` after every fast-local
// assignment so that live namespace aliases observe each iteration.  Rule 29
// permits deferring those syncs to the loop exits only when every operation in
// the loop is a proven non-reentrant primitive.  That proof cannot be purely
// static — a namespace-mirror write (rule 27) can rebind any module fast-local
// to an arbitrary object between loop entries — so this pass emits a
// runtime-guarded out-of-line copy instead of rewriting the loop in place.
//
// Supported shapes:
// - Inverted while loops (`CmpJump*` / `JumpIf*` header + matching back-edge).
// - Bottom-tested loops (`while True: body; if c: break`): the body opens the
//   region and a conditional back-edge returns to its first instruction.
// - `for … in range(…)` (int-range cursor) and `for … in <list|tuple>`
//   (indexed-seq cursor with per-iteration `JumpIfNotInt` side exits).
// - `for a, b in <enumerate|zip|dict.items()>` (#3683): a guarded native pair
//   cursor fills the two `Unpack` registers directly, with per-iteration
//   `JumpIfNotInt` side exits on the elements the body uses as ints.
// - Straight-line linear accumulations over constant `range(…)` folded into a
//   closed-form copy guarded by `JumpIfIterNotIntRangeExact`.
// - `while i < len(seq):` headers guarded by `JumpIfNotBuiltinLen` +
//   `LenSeqOrExit` with `CountCmpJump*` latch fusion.
// - Canonical sequence subscripts lowered to `GetItemSeqIntOrExit` side exits
//   with `JumpIfNotSeq` entry guards on invariant base registers (#3729).

const INT_LOOP_MAX_REGION: usize = 48;
const INT_LOOP_MAX_GUARDS: usize = 8;
/// `LoadGlobal len` + `Move` + `Call` — the instructions a `len(seq)` loop
/// bound occupies ahead of the comparison that tests it.
const INT_LOOP_LEN_HEADER_TRIPLE: usize = 3;

struct IntLoopVersioningResult {
    insns: Vec<Insn>,
    /// Exclusive end of the source-derived main stream. Instructions after
    /// this boundary are out-of-line fast copies and must never participate in
    /// source-origin matching, even when they are structurally identical to an
    /// instruction emitted by the compiler.
    source_prefix_len: usize,
}

/// The compile-time closed form of a counted loop whose body is a proven
/// linear accumulation over a constant `range`.
///
/// Every field is derived from the `(start, stop, step)` triple in `guard`, so
/// the copy this describes is correct exactly when that guard matches at
/// runtime.  Nothing here depends on the *provenance* of the range: the
/// argument trace only proposes a triple, and the runtime guard confirms the
/// iterator really is it.
struct ClosedForm {
    /// Exact iterator state the copy is specialized for.
    guard: IntRangeExactGuard,
    /// The loop variable, and the last value the range yields into it.  The
    /// original loop leaves that value bound after a non-empty run.
    var: Reg,
    var_final: i64,
    /// `(accumulator, total delta)` in first-write order, matching the order
    /// the exit stub's deferred syncs publish them.
    acc_deltas: Vec<(Reg, i64)>,
    /// Constant-pool slots allocated once the candidate search releases the
    /// pool: `var_final` first, then one per accumulator delta.
    const_slots: Vec<u16>,
}

/// The single typed policy for instructions admitted by the int-loop region
/// walk. Admission consumes this classification instead of matching `Insn`
/// independently, and the len-hoist proof is an exhaustive method on the same
/// enum. Adding a new eligible opcode therefore requires an explicit safety
/// decision before the code compiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntLoopRegionInsn {
    Copy {
        dst: Reg,
        src: Reg,
    },
    LoadConst {
        dst: Reg,
        idx: u16,
    },
    Binary {
        dst: Reg,
        lhs: Reg,
        op: BinaryOp,
        rhs: Reg,
    },
    BinaryImm {
        dst: Reg,
        src: Reg,
        op: BinaryOp,
        imm: i16,
    },
    BinaryConst {
        dst: Reg,
        src: Reg,
        op: BinaryOp,
        idx: u16,
    },
    Compare {
        lhs: Reg,
        op: BinaryOp,
        rhs: Reg,
        offset: i32,
    },
    CompareConst {
        lhs: Reg,
        op: BinaryOp,
        idx: u16,
        offset: i32,
    },
    Truthiness {
        reg: Reg,
        offset: i32,
    },
    Jump {
        offset: i32,
    },
    Subscript {
        dst: Reg,
        obj: Reg,
        idx: Reg,
    },
    Sync {
        reg: Reg,
        name_idx: u16,
    },
    /// `Unpack(base, src, 2)`: admitted only as the instruction immediately
    /// after a pair loop's `ForIter`, where the guarded pair cursor stores the
    /// two elements straight into `base`/`base + 1` without materialising or
    /// iterating a tuple.
    PairUnpack {
        base: Reg,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LenHoistSafety {
    ProvenNonMutating,
    SequenceRegisterWrite,
}

impl IntLoopRegionInsn {
    /// Classify the additional invariant required to cache `len(seq)`. The
    /// region walk separately checks the int operators/constants and rewrites
    /// `Subscript` to `GetItemSeqIntOrExit`; every represented operation is
    /// consequently non-reentrant and non-mutating except that a destination
    /// write may replace the sequence register itself.
    fn len_hoist_safety(self, seq: Reg) -> LenHoistSafety {
        let writes_seq = match self {
            Self::Copy { dst, .. }
            | Self::LoadConst { dst, .. }
            | Self::Binary { dst, .. }
            | Self::BinaryImm { dst, .. }
            | Self::BinaryConst { dst, .. }
            | Self::Subscript { dst, .. } => dst == seq,
            Self::PairUnpack { base, .. } => base == seq || base.checked_add(1) == Some(seq),
            Self::Compare { .. }
            | Self::CompareConst { .. }
            | Self::Truthiness { .. }
            | Self::Jump { .. }
            | Self::Sync { .. } => false,
        };
        if writes_seq {
            LenHoistSafety::SequenceRegisterWrite
        } else {
            LenHoistSafety::ProvenNonMutating
        }
    }
}

fn classify_int_loop_region_insn(insn: &Insn) -> Option<IntLoopRegionInsn> {
    Some(match *insn {
        Insn::Move(dst, src) => IntLoopRegionInsn::Copy { dst, src },
        Insn::LoadConst(dst, idx) => IntLoopRegionInsn::LoadConst { dst, idx },
        Insn::BinOp(dst, lhs, op, rhs) | Insn::BinOpInPlace(dst, lhs, op, rhs) => {
            IntLoopRegionInsn::Binary { dst, lhs, op, rhs }
        }
        Insn::BinOpImm(dst, src, op, imm, _) => IntLoopRegionInsn::BinaryImm { dst, src, op, imm },
        Insn::BinOpConst(dst, src, op, idx, _) => {
            IntLoopRegionInsn::BinaryConst { dst, src, op, idx }
        }
        Insn::CmpJumpIfFalse(lhs, op, rhs, offset) | Insn::CmpJumpIfTrue(lhs, op, rhs, offset) => {
            IntLoopRegionInsn::Compare {
                lhs,
                op,
                rhs,
                offset,
            }
        }
        Insn::CmpJumpIfFalseConst(lhs, op, idx, offset)
        | Insn::CmpJumpIfTrueConst(lhs, op, idx, offset) => IntLoopRegionInsn::CompareConst {
            lhs,
            op,
            idx,
            offset,
        },
        Insn::JumpIfFalse(reg, offset) | Insn::JumpIfTrue(reg, offset) => {
            IntLoopRegionInsn::Truthiness { reg, offset }
        }
        Insn::Jump(offset) => IntLoopRegionInsn::Jump { offset },
        Insn::GetItem(dst, obj, idx) => IntLoopRegionInsn::Subscript { dst, obj, idx },
        Insn::SyncModuleGlobal(reg, name_idx) => IntLoopRegionInsn::Sync { reg, name_idx },
        Insn::Unpack(base, _, 2) => IntLoopRegionInsn::PairUnpack { base },
        _ => return None,
    })
}

enum IntLoopCandidateKind {
    /// Inverted while loop: conditional header, conditional back-edge.
    Inverted,
    /// Bottom-tested loop with no separate header: the region opens with the
    /// first body instruction and closes with a conditional back-edge to it
    /// (`while True: body; if c: break` once its `break` test was threaded
    /// into the back-edge).  Every iteration re-enters the head, so no exit
    /// is a "first test" whose deferred syncs may be skipped.
    BottomTested,
    /// `for … in <iterable>`: `ForIter` header, unconditional back-edge;
    /// the guard block additionally checks the iterator slot's kind.
    ForIter { slot: u8 },
    /// `while <i> < len(<seq>):` — a header the loop re-evaluates in full
    /// on every iteration, so `pass_loop_inversion` cannot collapse its
    /// back-edge and the region opens with the call triple rather than
    /// with a comparison.
    LenHeaderWhile {
        /// Call base the header's `LoadGlobal` writes; also the register
        /// the comparison reads the length from.
        callee: Reg,
        /// The register holding the sequence. Hoisted copies reject any
        /// region instruction that writes it.
        seq: Reg,
        /// Name-table slot of `"len"`, for the guard block's re-load.
        name_idx: u16,
    },
}

/// One out-of-line copy of a candidate region, reached through its own
/// iterator-kind guard chain.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IntLoopFastVariant {
    /// No iterator guard: the inverted-while copy.
    Plain,
    /// `for … in range(…)`: the canonical machine-int cursor always yields
    /// an `int`, so the loop variable needs no per-iteration guard.
    IntRange,
    /// `for … in <list|tuple>`: the element type is a per-iteration fact,
    /// so the copy opens with a `JumpIfNotInt` side exit on the loop
    /// variable.
    IndexedSeq,
    /// `for … in range(<int constants>)` with a provably linear body: the
    /// copy is the loop's closed form, so it runs in constant time no
    /// matter how many iterations the range describes.  Its guard pins the
    /// exact cursor state, not just the kind.
    ClosedForm,
    /// `for a, b in <enumerate|zip|dict.items()>`: a guarded native pair
    /// cursor fills the `Unpack` registers directly; the copy guards each
    /// element register the body reads as an int with a `JumpIfNotInt` side
    /// exit right after the unpack (#3683, #3727).
    PairCursor,
    /// `for i, x in enumerate(…)`: guarded by `JumpIfIterNotEnumerate` so the
    /// first unpacked element is proven to be an exact `int` counter and omits
    /// its per-iteration `JumpIfNotInt` side exit (#3727).
    EnumerateCursor,
}

/// A `for a, b in …` loop whose `ForIter` is immediately followed by
/// `Unpack(base, dst, 2)`.
struct IntLoopPairUnpack {
    /// Target base register of the rewritten `Unpack` in the fast copy: either
    /// the original scratch `base` or the first of two consecutive fast locals
    /// (`local_0`, `local_0 + 1`) when unpacking straight into fast locals.
    fast_base: Reg,
    /// First original instruction after the prefix of eliminated moves/syncs.
    /// Side exits from per-iteration `JumpIfNotInt` resume here (`head + 2`
    /// when not direct-unpacking; the first body instruction after the prefix
    /// when direct-unpacking).
    side_exit_resume: usize,
    /// Whether element 0 (`fast_base`) is consumed as an int by the fast copy.
    first_needs_int: bool,
    /// Whether element 1 (`fast_base + 1`) is consumed as an int by the fast
    /// copy.
    second_needs_int: bool,
    /// Old indices of dead temp `Move` instructions inside
    /// `side_exit_resume..back` that the fast copy omits.
    dead_moves: Vec<usize>,
}

/// A back-edge counter update fused into the loop's comparison jump as
/// `CountCmpJump{True,False}`.
///
/// Covers inverted/bottom-tested loops (`BinOpImm`/`BinOpConst` + `CmpJump*`)
/// as well as `len`-header loops (`BinOpImm`/`BinOpConst` + rotated header
/// comparison against the guarded entry length).
struct IntLoopCountedLatch {
    /// Old index of the `BinOpImm`/`BinOpConst` update the fusion consumes.
    step_pc: usize,
    var: Reg,
    op: BinaryOp,
    stop: Reg,
    imm: i16,
    /// Whether the fused latch jumps back on a true comparison.
    jump_when_true: bool,
    /// Jump offset in the original stream (recomputed during fast-copy emission).
    orig_off: i32,
}

/// An interior `continue` counter update (`BinOpImm`/`BinOpConst` + optional
/// `SyncModuleGlobal`s + `Jump -> head`) threaded through the loop header's
/// comparison into `CountCmpJump{True,False} -> body` + `Jump -> exit`.
struct IntLoopContinueLatch {
    /// Old index of the `BinOpImm`/`BinOpConst` update the fusion consumes.
    step_pc: usize,
    /// Old index of the `Jump -> head` that closes the `continue` path.
    jump_pc: usize,
    var: Reg,
    op: BinaryOp,
    stop: Reg,
    imm: i16,
    /// Whether the fused latch jumps to the loop body on a true comparison.
    jump_when_true: bool,
    /// Original target of the header's loop-exit branch.
    exit_target: usize,
}

struct IntLoopCandidate {
    kind: IntLoopCandidateKind,
    head: usize,
    back: usize,
    guards: Vec<Reg>,
    /// Invariant subscript base registers guarded once at loop entry with
    /// `JumpIfNotSeq` ahead of the variant chain so non-sequence containers
    /// (dicts, custom mappings, sequence subclasses) divert directly to the
    /// unversioned loop without per-iteration `GetItemSeqIntOrExit` side exits
    /// (#3729).
    seq_guards: Vec<Reg>,
    /// Deferred syncs the exit stubs publish, in first-write order.  A sync
    /// the region reads from a scratch copy source is published from the fast
    /// local it was copied into (see `stub_sync_sources`).
    syncs: Vec<(Reg, u16)>,
    /// Present for a `for a, b in …` pair loop.
    pair: Option<IntLoopPairUnpack>,
    /// `(tmp_reg, const_idx)`: the back-edge compares against a constant
    /// pool slot; the guard block materialises it once into `tmp_reg` so
    /// the fused `CountCmpJump*` can use the register form.
    const_fuse: Option<(Reg, u16)>,
    /// One appended fast copy per entry, in guard-chain order.
    variants: Vec<IntLoopFastVariant>,
    /// Present when the body folds to a closed form; drives the
    /// `IntLoopFastVariant::ClosedForm` copy at the head of the guard chain.
    closed_form: Option<ClosedForm>,
    /// Present when the back-edge counter update fuses with the loop's
    /// comparison into `CountCmpJump{True,False}`.
    counted_latch: Option<IntLoopCountedLatch>,
    /// Interior `continue` paths whose counter updates fuse with the loop's
    /// header comparison into `CountCmpJump{True,False}` + `Jump -> exit`,
    /// sorted by ascending `step_pc` (disjoint `[step_pc..=jump_pc]` ranges).
    continue_latches: Vec<IntLoopContinueLatch>,
}

impl IntLoopCandidate {
    /// Instructions each variant's guard chain contributes (after any shared
    /// sequence-base guards).
    fn per_variant_guard_len(&self) -> usize {
        self.shape_guard_len() + self.guards.len() + usize::from(self.const_fuse.is_some()) + 1
    }

    /// Instructions the guard block contributes ahead of the original head.
    fn guard_block_len(&self) -> usize {
        self.seq_guards.len() + self.variants.len() * self.per_variant_guard_len()
    }

    /// Guard-block instructions the candidate's *shape* contributes, ahead
    /// of the per-register `JumpIfNotInt` chain.
    fn shape_guard_len(&self) -> usize {
        match self.kind {
            IntLoopCandidateKind::Inverted | IntLoopCandidateKind::BottomTested => 0,
            IntLoopCandidateKind::ForIter { .. } => 1,
            // `LoadGlobal len` + value guard + native length read.
            IntLoopCandidateKind::LenHeaderWhile { .. } => 3,
        }
    }

    /// Index of the comparison that decides whether the loop body runs.
    /// It is the region's first instruction except for a `len` header,
    /// whose call triple precedes it.
    fn header(&self) -> usize {
        match self.kind {
            IntLoopCandidateKind::LenHeaderWhile { .. } => self.head + INT_LOOP_LEN_HEADER_TRIPLE,
            _ => self.head,
        }
    }
}

/// A fast-copy entry: either a rewritten copy of the original instruction
/// at some old index, or a synthesized guard whose failure edge is the
/// deferred-sync side-exit stub for the given old index.
enum IntLoopFastEntry {
    Copied(usize, Insn),
    SideExit(usize, Insn),
}

/// Jump target of an instruction, as an absolute index.
#[inline]
fn int_loop_target(i: usize, insn: &Insn) -> Option<usize> {
    let off = insn_jump_off(insn)?;
    Some((i as i64 + 1 + off as i64) as usize)
}

/// Whether `insn` writes register `r`.  Whitelisted region instructions report
/// their real destination; anything else is assumed to clobber.
#[inline]
fn int_loop_writes_reg(insn: &Insn, r: Reg) -> bool {
    match insn {
        Insn::Jump(..)
        | Insn::JumpIfFalse(..)
        | Insn::JumpIfTrue(..)
        | Insn::CmpJumpIfFalse(..)
        | Insn::CmpJumpIfTrue(..)
        | Insn::CmpJumpIfFalseConst(..)
        | Insn::CmpJumpIfTrueConst(..)
        | Insn::SyncModuleGlobal(..) => false,
        Insn::LoadConst(dst, _)
        | Insn::Move(dst, _)
        | Insn::BinOp(dst, ..)
        | Insn::BinOpInPlace(dst, ..)
        | Insn::BinOpImm(dst, ..)
        | Insn::BinOpConst(dst, ..)
        | Insn::GetItem(dst, ..)
        | Insn::ForIter(dst, ..) => *dst == r,
        Insn::Unpack(base, _, 2) => *base == r || base.checked_add(1) == Some(r),
        // Outside the region whitelist: assume it clobbers.
        _ => true,
    }
}

#[inline]
fn int_loop_const_is_int(consts: &[Value], idx: u16) -> bool {
    consts
        .get(idx as usize)
        .is_some_and(|v| !v.is_unset() && matches!(v.kind(), ValueKind::Int(_)))
}

#[inline]
fn int_loop_cmp_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

/// Signed additive delta for a self-updating `BinOpImm(v, v, Add|Sub, imm)` or
/// `BinOpConst(v, v, Add|Sub, cidx)` counter step when the delta fits in `i16`.
///
/// Rejects `Sub` of `i16::MIN` (whose negation `+32768` overflows `i16`).
#[inline]
fn int_loop_latch_step(insn: &Insn, consts: &[Value]) -> Option<(Reg, i16)> {
    match *insn {
        Insn::BinOpImm(dst, src, op, imm, _) if dst == src => {
            let step = match op {
                BinaryOp::Add => Some(imm),
                BinaryOp::Sub => imm.checked_neg(),
                _ => None,
            }?;
            Some((dst, step))
        }
        Insn::BinOpConst(dst, src, op, cidx, _) if dst == src => {
            let raw = consts
                .get(cidx as usize)
                .filter(|v| !v.is_unset())
                .and_then(Value::as_int)?;
            let step_i64 = match op {
                BinaryOp::Add => Some(raw),
                BinaryOp::Sub => raw.checked_neg(),
                _ => None,
            }?;
            let step = i16::try_from(step_i64).ok()?;
            Some((dst, step))
        }
        _ => None,
    }
}

/// Swap operand order of an exact-int comparison (`lhs op rhs` == `rhs flipped lhs`).
#[inline]
fn flip_int_cmp_op(op: BinaryOp) -> Option<BinaryOp> {
    match op {
        BinaryOp::Eq => Some(BinaryOp::Eq),
        BinaryOp::Ne => Some(BinaryOp::Ne),
        BinaryOp::Lt => Some(BinaryOp::Gt),
        BinaryOp::Le => Some(BinaryOp::Ge),
        BinaryOp::Gt => Some(BinaryOp::Lt),
        BinaryOp::Ge => Some(BinaryOp::Le),
        _ => None,
    }
}

/// Int-family-closed operations that cannot raise on int operands.
#[inline]
fn int_loop_arith_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
    )
}

/// Division-family ops additionally require a known non-zero divisor, so they
/// are admitted only in immediate/constant form.
#[inline]
fn int_loop_imm_arith_op(op: &BinaryOp, imm: i16) -> bool {
    int_loop_arith_op(op) || (matches!(op, BinaryOp::FloorDiv | BinaryOp::Mod) && imm != 0)
}

#[inline]
fn int_loop_const_arith_op(consts: &[Value], op: &BinaryOp, idx: u16) -> bool {
    int_loop_arith_op(op)
        || (matches!(op, BinaryOp::FloorDiv | BinaryOp::Mod)
            && consts
                .get(idx as usize)
                .and_then(|v| if v.is_unset() { None } else { v.as_int() })
                .is_some_and(|value| value != 0))
}

/// Replace the single jump offset carried by `insn` with `off`.
fn replace_jump_offset(insn: Insn, off: i32) -> Insn {
    use Insn::*;
    match insn {
        Jump(_) => Jump(off),
        JumpIfFalse(r, _) => JumpIfFalse(r, off),
        JumpIfTrue(r, _) => JumpIfTrue(r, off),
        JumpIfNotInt(r, _) => JumpIfNotInt(r, off),
        JumpIfNotSeq(r, _) => JumpIfNotSeq(r, off),
        JumpIfIterNotIntRange(s2, _) => JumpIfIterNotIntRange(s2, off),
        JumpIfIterNotIndexedSeq(s2, _) => JumpIfIterNotIndexedSeq(s2, off),
        JumpIfIterNotPairCursor(s2, _) => JumpIfIterNotPairCursor(s2, off),
        JumpIfIterNotEnumerate(s2, _) => JumpIfIterNotEnumerate(s2, off),
        JumpIfIterNotIntRangeExact(guard, _) => JumpIfIterNotIntRangeExact(guard, off),
        GetItemSeqIntOrExit(dst, obj, idx, _) => GetItemSeqIntOrExit(
            dst,
            obj,
            idx,
            i16::try_from(off).expect("GetItemSeqIntOrExit side-exit offset fits i16"),
        ),
        JumpIfNotBuiltinLen(r, _) => JumpIfNotBuiltinLen(r, off),
        LenSeqOrExit(dst, seq, _) => LenSeqOrExit(dst, seq, off),
        CmpJumpIfFalse(a, op, b, _) => CmpJumpIfFalse(a, op, b, off),
        CmpJumpIfTrue(a, op, b, _) => CmpJumpIfTrue(a, op, b, off),
        CmpJumpIfFalseConst(a, op, c, _) => CmpJumpIfFalseConst(a, op, c, off),
        CmpJumpIfTrueConst(a, op, c, _) => CmpJumpIfTrueConst(a, op, c, off),
        CountCmpJumpTrue(v, op, s, imm, _) => CountCmpJumpTrue(v, op, s, imm, off),
        CountCmpJumpFalse(v, op, s, imm, _) => CountCmpJumpFalse(v, op, s, imm, off),
        CallInlineBinOp(desc, _) => CallInlineBinOp(desc, off),
        ForIter(dst, slot, _) => ForIter(dst, slot, off),
        ForIterBack(dst, slot, _) => ForIterBack(dst, slot, off),
        ForIterBackInt(dst, slot, _) => ForIterBackInt(dst, slot, off),
        SetupExcept(_) => SetupExcept(off),
        MatchExcept(r, _) => MatchExcept(r, off),
        MatchExceptStar(desc, _) => MatchExceptStar(desc, off),
        other => other,
    }
}
