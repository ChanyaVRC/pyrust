//! Register operands and the executable instruction schema.

use crate::ast::{BinaryOp, UnaryOp};

pub type Reg = u32;

/// Index into [`crate::bytecode::FnCode::descs`] for cold wide-operand
/// instructions whose payload lives out-of-line so [`Insn`] stays 16 bytes.
pub type DescIdx = u32;

/// Sentinel `Reg` used by [`Insn::LoadClassName`] when a class-body LOAD_NAME
/// has no compiler-allocated fastlocal slot. No real register can have this
/// value.
pub const NO_CLASS_LOCAL: Reg = Reg::MAX;

/// Sentinel `Reg` marking an absent `**kw` mapping in [`CallExArgsDesc`].
/// No real register is ever allocated at `u32::MAX`, so it can never collide
/// with a live operand.
pub const NO_KWARGS: Reg = Reg::MAX;

/// Sentinel `Reg` marking an absent `*args` splat in [`CallExArgsDesc`]
/// (double-splat `f(<pos…>, **d)` calls).
pub const NO_ARGS_SPLAT: Reg = Reg::MAX;

/// Sentinel `Reg` marking an absent assertion message in [`Insn::RaiseAssert`]
/// (`assert cond` with no message expression).
pub const NO_ASSERT_MSG: Reg = Reg::MAX;

/// Sentinel `Reg` marking an absent explicit `metaclass=` in [`MakeClassDesc`].
pub const NO_METACLASS: Reg = Reg::MAX;

/// Compile-time knowledge about the exact key-table kind for `BuildDict`.
/// Dynamic expressions remain `Unknown` and receive CPython's runtime key
/// scan; literals with a statically decisive key avoid that repeated scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DictKeyKindHint {
    Unknown,
    Unicode,
    General,
}

/// The exact machine-int range cursor state [`Insn::JumpIfIterNotIntRangeExact`]
/// admits. Stored in [`crate::bytecode::FnCode::descs`] so the rare closed-form
/// guard does not widen or over-align `Insn`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IntRangeExactGuard {
    /// Iterator slot the guard inspects.
    pub slot: u8,
    /// Required cursor position — the range's `start`, so a matching slot has
    /// not yet been stepped.
    pub start: i64,
    pub stop: i64,
    pub step: i64,
}

/// How a `DictMergeKwCall` / `SetItemKwCall` recovers the callee's qualified
/// name for the `… got multiple values for keyword argument …` error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KwCallName {
    /// The callee value lives in register `R[reg]` (direct `f(**a, **b)` call);
    /// the error uses its `<module>.<qualname>`.
    Callee(Reg),
    /// Method call `obj.m(**a, **b)`: the receiver is in `R[obj]` and the method
    /// name is `names[name_idx]`.  The error uses `<module>.<class>.<method>`
    /// derived from the receiver's class.
    Method { obj: Reg, name_idx: u16 },
}

/// Out-of-line descriptor for [`Insn::CallInlineBinOp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallInlineBinOpDesc {
    pub callee: Reg,
    pub dst: Reg,
    pub a: Reg,
    pub op: BinaryOp,
    pub b: Reg,
    pub proto: u16,
}

/// Out-of-line descriptor for [`Insn::CallMethodExpanded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallMethodExpandedDesc {
    pub dst: Reg,
    pub obj: Reg,
    pub name_idx: u16,
    pub pos_list: Reg,
    pub kw_dict: Reg,
}

/// Out-of-line descriptor for [`Insn::CallExArgs`].
///
/// Covers both double-splat calls (`args_splat == NO_ARGS_SPLAT`, `nkw == 0`)
/// and positional-splat calls (`f(<pos…>, *args, kw=v…[, **kw])`, with
/// `kwargs == NO_KWARGS` when no `**kw` is present).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallExArgsDesc {
    pub func: Reg,
    pub npos: u8,
    pub nkw: u8,
    pub kwnames_idx: u16,
    pub args_splat: Reg,
    pub kwargs: Reg,
}

/// Out-of-line descriptor for [`Insn::CallMethodKw`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallMethodKwDesc {
    pub dst: Reg,
    pub obj: Reg,
    pub name_idx: u16,
    pub args_base: Reg,
    pub total: u8,
    pub nkw: u8,
    pub kwnames_idx: u16,
}

/// Out-of-line descriptor for [`Insn::CallSuperMethod`].
///
/// When `fused_super_name_idx` is `None`, `func` and `recv` are the two
/// registers the paired [`Insn::LoadSuperMethod`] wrote; `nargs` positional
/// arguments follow in `R[args_base .. args_base + nargs]`.
///
/// When `fused_super_name_idx` is `Some(super_name_idx)`, the optimizer fused
/// `LoadGlobal(super_name_idx) + LoadSuperMethod + [Move] + CallSuperMethod`
/// into a single instruction: `func` and `recv` are unused and the VM resolves
/// `super`, `__class__`, `self`, and the target method in one step (#4246).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallSuperMethodDesc {
    pub dst: Reg,
    pub func: Reg,
    pub recv: Reg,
    pub args_base: Reg,
    pub nargs: u8,
    pub name_idx: u16,
    pub fused_super_name_idx: Option<u16>,
}

/// Out-of-line descriptor for [`Insn::MatchClassPositional`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MatchClassPositionalDesc {
    /// First register of the result window: `n` positional values, then `nkw`
    /// keyword-attribute values, then one trailing boolean "all attributes
    /// found" flag (`false` means the class pattern fails to match).
    pub dst_base: Reg,
    pub subj: Reg,
    pub cls: Reg,
    pub n: u32,
    /// Number of keyword attribute names in `consts[kwnames_idx]`.
    pub nkw: u32,
    pub kwnames_idx: u16,
}

impl MatchClassPositionalDesc {
    /// Total registers written starting at `dst_base` (values + found flag).
    #[inline]
    pub fn window_len(&self) -> u32 {
        self.n + self.nkw + 1
    }

    /// Register receiving the "all attributes found" flag.
    #[inline]
    pub fn found_reg(&self) -> Reg {
        self.dst_base + self.n + self.nkw
    }
}

/// Out-of-line descriptor for [`Insn::MakeFunction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MakeFunctionDesc {
    pub dst: Reg,
    pub proto_idx: u16,
    pub defs_base: Reg,
    pub defs_n: u32,
    pub annots_base: Reg,
    pub annots_n: u32,
}

/// Out-of-line descriptor for [`Insn::MatchExceptStar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MatchExceptStarDesc {
    pub type_reg: Reg,
    pub src_group: Reg,
    pub matched_dst: Reg,
}

/// Out-of-line descriptor for [`Insn::MakeClass`].
///
/// `meta_reg == NO_METACLASS` selects default `type` class creation; any other
/// register selects metaclass-driven creation (`__prepare__` + metaclass call).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MakeClassDesc {
    pub dst: Reg,
    pub proto_idx: u16,
    pub bases_base: Reg,
    pub bases_n: u32,
    pub name_idx: u16,
    pub kwarg_base: Reg,
    pub kwarg_n: u32,
    pub meta_reg: Reg,
}

/// Out-of-line descriptor for [`Insn::ListExtendCall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListExtendCallDesc {
    pub list: Reg,
    pub src: Reg,
    pub name: KwCallName,
}

/// Out-of-line descriptor for [`Insn::DictMergeKwCall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DictMergeKwCallDesc {
    pub dict: Reg,
    pub src: Reg,
    pub name: KwCallName,
}

/// Out-of-line descriptor for [`Insn::SetItemKwCall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetItemKwCallDesc {
    pub dict: Reg,
    pub key: Reg,
    pub val: Reg,
    pub name: KwCallName,
}

/// Out-of-line descriptor for [`Insn::DictGetAddStore`].
///
/// Fuses `d[k] = d.get(k, default) + delta` (#4210). When `delta_const_idx ==
/// u16::MAX`, `delta` is the inline immediate `delta_imm`; otherwise `delta` is
/// `consts[delta_const_idx]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DictGetAddStoreDesc {
    pub dict_reg: Reg,
    pub key_reg: Reg,
    pub default_reg: Reg,
    pub method_name_idx: u16,
    pub delta_const_idx: u16,
    pub delta_imm: i16,
}

/// Compile-time template for a constant-string-key dict literal
/// ([`Insn::BuildConstKeyDict`]).
///
/// Each entry pairs an exact `str` [`pyrust_core::Value`] with its precomputed
/// [`pyrust_core::PyKeyHasher`] bucket hash. `all_distinct` is `true` when no
/// two keys compare equal, enabling the VM's zero-hash, zero-equality
/// `fill_distinct_prehashed_str_keys` fast path.
#[derive(Debug, Clone)]
pub struct ConstKeyDictTemplate {
    pub keys: Box<[(pyrust_core::Value, u64)]>,
    pub all_distinct: bool,
}

impl ConstKeyDictTemplate {
    pub fn from_str_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        let iter = keys.into_iter();
        let mut entries: Vec<(pyrust_core::Value, u64)> = Vec::with_capacity(iter.size_hint().0);
        let mut all_distinct = true;
        for s in iter {
            let hash = pyrust_core::PyKeyHasher::hash_str(s);
            if all_distinct
                && entries
                    .iter()
                    .any(|(prev, prev_h)| *prev_h == hash && prev.as_str() == Some(s))
            {
                all_distinct = false;
            }
            entries.push((pyrust_core::Value::string(s), hash));
        }
        Self {
            keys: entries.into_boxed_slice(),
            all_distinct,
        }
    }
}

impl PartialEq for ConstKeyDictTemplate {
    fn eq(&self, other: &Self) -> bool {
        self.all_distinct == other.all_distinct
            && self.keys.len() == other.keys.len()
            && self
                .keys
                .iter()
                .zip(other.keys.iter())
                .all(|((ak, ah), (bk, bh))| ah == bh && ak.as_str() == bk.as_str())
    }
}

impl Eq for ConstKeyDictTemplate {}

impl std::hash::Hash for ConstKeyDictTemplate {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.all_distinct.hash(state);
        self.keys.len().hash(state);
        for (k, h) in &self.keys {
            h.hash(state);
            k.as_str().unwrap_or("").hash(state);
        }
    }
}

/// Side-table entry stored in [`crate::bytecode::FnCode::descs`] for cold
/// wide-operand instructions so [`Insn`] stays compact (`16 B`, `align = 4`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InsnDesc {
    IntRangeExactGuard(IntRangeExactGuard),
    CallInlineBinOp(CallInlineBinOpDesc),
    CallMethodExpanded(CallMethodExpandedDesc),
    CallExArgs(CallExArgsDesc),
    CallMethodKw(CallMethodKwDesc),
    CallSuperMethod(CallSuperMethodDesc),
    MatchClassPositional(MatchClassPositionalDesc),
    MakeFunction(MakeFunctionDesc),
    MatchExceptStar(MatchExceptStarDesc),
    MakeClass(MakeClassDesc),
    ListExtendCall(ListExtendCallDesc),
    DictMergeKwCall(DictMergeKwCallDesc),
    SetItemKwCall(SetItemKwCallDesc),
    ConstKeyDict(std::rc::Rc<ConstKeyDictTemplate>),
    DictGetAddStore(DictGetAddStoreDesc),
}

impl InsnDesc {
    #[inline(always)]
    pub(crate) fn as_int_range_exact_guard(&self) -> &IntRangeExactGuard {
        match self {
            Self::IntRangeExactGuard(d) => d,
            _ => unreachable!("descriptor mismatch: expected IntRangeExactGuard"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_call_inline_binop(&self) -> &CallInlineBinOpDesc {
        match self {
            Self::CallInlineBinOp(d) => d,
            _ => unreachable!("descriptor mismatch: expected CallInlineBinOp"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_call_method_expanded(&self) -> &CallMethodExpandedDesc {
        match self {
            Self::CallMethodExpanded(d) => d,
            _ => unreachable!("descriptor mismatch: expected CallMethodExpanded"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_call_ex_args(&self) -> &CallExArgsDesc {
        match self {
            Self::CallExArgs(d) => d,
            _ => unreachable!("descriptor mismatch: expected CallExArgs"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_call_method_kw(&self) -> &CallMethodKwDesc {
        match self {
            Self::CallMethodKw(d) => d,
            _ => unreachable!("descriptor mismatch: expected CallMethodKw"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_call_super_method(&self) -> &CallSuperMethodDesc {
        match self {
            Self::CallSuperMethod(d) => d,
            _ => unreachable!("descriptor mismatch: expected CallSuperMethod"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_match_class_positional(&self) -> &MatchClassPositionalDesc {
        match self {
            Self::MatchClassPositional(d) => d,
            _ => unreachable!("descriptor mismatch: expected MatchClassPositional"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_make_function(&self) -> &MakeFunctionDesc {
        match self {
            Self::MakeFunction(d) => d,
            _ => unreachable!("descriptor mismatch: expected MakeFunction"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_match_except_star(&self) -> &MatchExceptStarDesc {
        match self {
            Self::MatchExceptStar(d) => d,
            _ => unreachable!("descriptor mismatch: expected MatchExceptStar"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_make_class(&self) -> &MakeClassDesc {
        match self {
            Self::MakeClass(d) => d,
            _ => unreachable!("descriptor mismatch: expected MakeClass"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_list_extend_call(&self) -> &ListExtendCallDesc {
        match self {
            Self::ListExtendCall(d) => d,
            _ => unreachable!("descriptor mismatch: expected ListExtendCall"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_dict_merge_kw_call(&self) -> &DictMergeKwCallDesc {
        match self {
            Self::DictMergeKwCall(d) => d,
            _ => unreachable!("descriptor mismatch: expected DictMergeKwCall"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_set_item_kw_call(&self) -> &SetItemKwCallDesc {
        match self {
            Self::SetItemKwCall(d) => d,
            _ => unreachable!("descriptor mismatch: expected SetItemKwCall"),
        }
    }

    #[inline]
    pub(crate) fn const_key_dict<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        Self::ConstKeyDict(std::rc::Rc::new(ConstKeyDictTemplate::from_str_keys(keys)))
    }

    #[inline(always)]
    pub(crate) fn as_const_key_dict(&self) -> &ConstKeyDictTemplate {
        match self {
            Self::ConstKeyDict(t) => t,
            _ => unreachable!("descriptor mismatch: expected ConstKeyDict"),
        }
    }

    #[inline(always)]
    pub(crate) fn as_dict_get_add_store(&self) -> &DictGetAddStoreDesc {
        match self {
            Self::DictGetAddStore(d) => d,
            _ => unreachable!("descriptor mismatch: expected DictGetAddStore"),
        }
    }
}

/// Append `desc` to a function's descriptor pool and return its [`DescIdx`].
#[inline]
pub(crate) fn push_desc(descs: &mut Vec<InsnDesc>, desc: InsnDesc) -> DescIdx {
    let idx = DescIdx::try_from(descs.len()).expect("FnCode descriptor pool exceeded u32::MAX");
    descs.push(desc);
    idx
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Insn {
    /// R[dst] = consts[idx]
    LoadConst(Reg, u16),
    /// R[dst] = lookup name through env chain
    LoadGlobal(Reg, u16),
    /// Class-body LOAD_NAME. Before `f_locals` escapes this clones the
    /// compiler-known fastlocal `R[local]`, or goes directly to module/builtins
    /// when `local == NO_CLASS_LOCAL`; afterwards it first reads the live class
    /// namespace dict. A missing binding falls through to module/builtins.
    LoadClassName(Reg, Reg, u16),
    /// names[name_idx] = R[src]  (write to module / enclosing env)
    StoreGlobal(u16, Reg),
    /// R[dst] = read a **function-scope cell variable** (own cell or captured
    /// freevar / `nonlocal`) directly from `cells[cell_idx]` in O(1)
    /// (issues #452 / #2339 / #2348).  The second operand is an index into the
    /// active frame's `CellSlot` slice (parallel to `FnCode::cell_slots`), NOT
    /// an index into `FnCode::names`.
    LoadCell(Reg, u16),
    /// `cells[cell_idx] = R[src]` — write a **function-scope cell variable**
    /// (own cell or `nonlocal`) directly into `cells[cell_idx]` in O(1)
    /// (issues #452 / #2339 / #2348).  The first operand is an index into the
    /// active frame's `CellSlot` slice, NOT `FnCode::names`.
    StoreCell(u16, Reg),
    /// Clear `cells[cell_idx]` (issues #452 / #2348).  When `raise_if_missing`
    /// is true (source `del x`), an already-empty cell raises
    /// `UnboundLocalError` (own cell) or free-variable `NameError` (freevar).
    /// When false (PEP 3110 `except E as e:` cleanup), clearing an already-empty
    /// cell is an idempotent no-op.
    DeleteCell(u16, bool),
    /// Class-body `LOAD_CLASSDEREF` (issue #452): read a variable captured from
    /// an enclosing function scope inside a class body.  Checks the live class
    /// namespace dict first (when `f_locals` / metaclass `__prepare__` mapping
    /// has materialized), then reads `cells[cell_idx]`, raising free-variable
    /// `NameError` if empty (never falling back to module globals).
    LoadClassDeref(Reg, u16),
    /// R[dst] = None
    LoadNone(Reg),
    /// R[dst] = R[src]
    Move(Reg, Reg),
    /// R[dst] = R[lhs] op R[rhs]
    BinOp(Reg, Reg, BinaryOp, Reg),
    /// R[dst] = R[lhs] op= R[rhs]  (tries __i<op>__ before __<op>__)
    BinOpInPlace(Reg, Reg, BinaryOp, Reg),
    /// R[dst] = R[lhs] op consts[const_idx]  (fuses LoadConst + BinOp)
    ///
    /// The trailing `bool` is `is_aug`: `true` when this fused op originated from
    /// an augmented assignment (`x op= c`), in which case the VM applies in-place
    /// `__i<op>__` / mutable-container semantics; `false` for a plain binary
    /// expression that was const-folded, in which case it must behave exactly like
    /// `BinOp` (non-mutating `__<op>__`).  This flag replaces the old `dst == lhs`
    /// heuristic, which mis-fired because `ensure_dst` reuses the lhs temp for
    /// plain binary ops too (issue #1874).
    BinOpConst(Reg, Reg, BinaryOp, u16, bool),
    /// R[dst] = R[lhs] op imm  (carries a small signed integer directly, no const-pool lookup)
    /// Emitted instead of BinOpConst when the constant fits in i16::MIN..=i16::MAX.
    /// The trailing `bool` is `is_aug`; see `BinOpConst`.
    BinOpImm(Reg, Reg, BinaryOp, i16, bool),
    /// R[dst] = unary_op(R[src])
    UnaryOp(Reg, UnaryOp, Reg),
    /// R[dst] = `isinstance(R[subj], (str, bytes, dict, set, frozenset))`
    ///
    /// PEP 634 §3: these five types are excluded from sequence-pattern
    /// matching (str/bytes are text sequences; dict/set/frozenset support
    /// `len()` but not integer indexing).  Emitted once per `Pattern::Sequence`
    /// arm in place of the `5×LoadGlobal + BuildTuple + Call(isinstance)`
    /// sequence so that a `match` inside a tight loop pays a single
    /// allocation-free type check instead of rebuilding the exclusion tuple on
    /// every iteration (issue #1789).  Subclasses are honoured (a `dict`
    /// subclass instance is excluded; a `list` subclass instance is not).
    MatchSeqExcluded(Reg, Reg),
    /// R[dst] = `isinstance(R[subj], collections.abc.Mapping)` — the
    /// mapping-pattern type gate (PEP 634 §3).  Emitted once per
    /// `Pattern::Mapping` arm before any per-key membership test so that a
    /// non-mapping subject (int, str, list, set, …) fails the match instead of
    /// raising on `key in subj` (issue #1879).  In pyrust the only built-in
    /// mapping is `dict`; subclasses are honoured (a `dict` subclass instance
    /// matches).  Mirrors `MatchSeqExcluded` but with inverted polarity (true
    /// means "is a mapping", so codegen jumps to fail on false).
    MatchMapping(Reg, Reg),
    /// R[dst] = R[obj].names[name_idx]
    GetAttr(Reg, Reg, u16),
    /// Like GetAttr but converts any lookup failure to the TypeError CPython
    /// raises for the (a)synchronous context-manager / async-iterator protocols.
    /// The trailing `u8` selects which message:
    ///   0 = `with` `__enter__`  — "does not support the context manager protocol"
    ///   1 = `with` `__exit__`   — adds " (missed __exit__ method)"
    ///   2 = `async for` `__aiter__` — "'async for' requires an object with
    ///        __aiter__ method, got X"
    ///   3 = `async with` `__aenter__` — "does not support the asynchronous
    ///        context manager protocol"
    ///   4 = `async with` `__aexit__`  — adds " (missed __aexit__ method)"
    ///   5 = `async for` `__anext__`  — "'async for' received an object from
    ///        __aiter__ that does not implement __anext__: X"
    GetAttrForWith(Reg, Reg, u16, u8),
    /// First half of a fused synchronous `with` special-method call (#4033):
    /// the `__enter__` / `__exit__` load that [`Insn::GetAttrForWith`] would
    /// make, without allocating the bound method.
    ///
    /// - Resolved: when frame-event hooks are off, `R[obj]` is a user instance,
    ///   and this site's attribute cache holds a valid class-attribute entry
    ///   for `names[name_idx]` (same class, class stamp unchanged, no
    ///   instance-dict shadow) that is a plain Python function, then `R[dst]`
    ///   = `R[obj]` (the receiver) and `R[method]` = that function.
    /// - Generic: otherwise exactly `GetAttrForWith(dst, obj, name_idx,
    ///   proto)` (`proto` is 0 for `__enter__`, 1 for `__exit__`) and
    ///   `R[method]` = `None`.
    ///
    /// `R[method]` holds a Python function only in the resolved form, which is
    /// how the paired [`Insn::CallSpecialForWith`] tells the two apart.
    LoadSpecialForWith {
        dst: Reg,
        method: Reg,
        obj: Reg,
        name_idx: u16,
        proto: u8,
    },
    /// R[obj].names[name_idx] = R[val]
    SetAttr(Reg, u16, Reg),
    /// del R[obj].names[name_idx]
    DeleteAttr(Reg, u16),
    /// R[dst] = R[obj][R[idx]]
    GetItem(Reg, Reg, Reg),
    /// Deopting form of `GetItem` for the int-loop versioning pass: when
    /// R[obj] is a canonical `list`/`tuple`, R[idx] is a built-in integer in
    /// `0..len`, and the element read out is itself an `int`,
    /// `R[dst] = R[obj][R[idx]]`; otherwise jump and leave R[dst] unchanged.
    ///
    /// The element-type half is the same per-iteration fact a `JumpIfNotInt`
    /// on R[dst] would establish, folded in because both share this
    /// instruction as their deopt target.
    ///
    /// Emitted only inside an out-of-line specialized loop copy, whose jump
    /// target is a side-exit stub that flushes the deferred module syncs and
    /// resumes the original loop at this very subscript.  Reading a canonical
    /// sequence element is a pure, non-reentrant copy, so re-executing the
    /// original `GetItem` after a deopt observes exactly the same state — and
    /// negative, out-of-range, non-int, `dict`, user-`__getitem__`, and unset
    /// operands all raise (or run user code) on the original path with their
    /// own source line and PEP 657 caret span.
    ///
    /// The side-exit offset is `i16` so this hot specialized opcode remains
    /// inline within the 16-byte `Insn` budget (`INT_LOOP_MAX_REGION = 48`
    /// keeps the stub distance well within `i16::MAX`).
    GetItemSeqIntOrExit(Reg, Reg, Reg, i16),
    /// R[dst] = R[obj][R[base] : R[base+1] : R[base+2]]  (rvalue slice read).
    /// CPython's BINARY_SLICE analogue: reads the three contiguous bound
    /// registers (start, stop, step; `None` = absent) and slices `obj` directly,
    /// without materialising a `slice` object for built-in sequences (#1964).
    /// User `__getitem__` / BuiltinObject paths still receive a real `slice`.
    GetSlice(Reg, Reg, Reg),
    /// R[obj][R[idx]] = R[val]
    SetItem(Reg, Reg, Reg),
    /// del R[obj][R[idx]]
    DeleteItem(Reg, Reg),
    /// del names[name_idx] from current env
    DeleteName(u16),
    /// PEP 695: push a fresh child environment (parented to the current one)
    /// that holds the type parameters of a generic `def` / `class`.  Subsequent
    /// `StoreGlobal` for a type-param name binds it here instead of in the
    /// enclosing namespace, and a generic function/class created while this
    /// scope is active captures it so its body can still resolve the type
    /// parameter lazily — yet the name never leaks into the enclosing scope
    /// (mirrors CPython's hidden type-param/annotation scope).  Paired with
    /// `PopTypeParamEnv`.
    PushTypeParamEnv,
    /// PEP 695: pop the type-parameter environment pushed by `PushTypeParamEnv`,
    /// restoring the enclosing environment.  Emitted after the generic object is
    /// built (and its `__type_params__` populated) but before the def/class name
    /// is bound in the enclosing scope.
    PopTypeParamEnv,
    /// Clear local register (del for a fastlocal).
    ///
    /// `name_idx` is the real index into `FnCode::names`, including for
    /// compiler-generated PEP 3110 cleanup so an exposed class namespace can
    /// remove the corresponding key. `raise_if_missing` is true for a source
    /// `del name`; it is false for except-as cleanup, which is idempotent when
    /// nested handlers reuse the same local slot.
    DeleteLocal(Reg, u16, bool),
    /// pc += offset  (offset 0 = next instruction)
    Jump(i32),
    /// Jump when Python's canonical truth-value protocol reports false.
    JumpIfFalse(Reg, i32),
    /// Jump when Python's canonical truth-value protocol reports true.
    JumpIfTrue(Reg, i32),
    /// Compare, apply canonical truth-value conversion to the result, and jump
    /// when false (exact scalar comparisons retain their allocation-free path).
    CmpJumpIfFalse(Reg, BinaryOp, Reg, i32),
    /// Compare, apply canonical truth-value conversion to the result, and jump
    /// when true.
    CmpJumpIfTrue(Reg, BinaryOp, Reg, i32),
    /// Constant-RHS form of `CmpJumpIfFalse`.
    CmpJumpIfFalseConst(Reg, BinaryOp, u16, i32),
    /// Constant-RHS form of `CmpJumpIfTrue`.
    CmpJumpIfTrueConst(Reg, BinaryOp, u16, i32),
    /// Jump when R[reg] is not an exact built-in integer representable as i64.
    ///
    /// Emitted only by the optimizer's int-loop versioning pass as the entry
    /// guard for an out-of-line specialized loop copy; any value that fails the
    /// guard (bool, out-of-i64 BigInt, str, user object, unset, …) runs the
    /// original in-place loop unchanged, so the guard never changes Python
    /// semantics.
    JumpIfNotInt(Reg, i32),
    /// Jump when R[reg] is not an exact built-in `list` or `tuple`.
    ///
    /// Emitted only by the optimizer's int-loop versioning pass as the entry
    /// guard for an out-of-line loop copy that rewrites `GetItem` to
    /// `GetItemSeqIntOrExit`: checking the invariant subscript base once at
    /// loop entry prevents `dict`s, custom mappings, `bytes`/`str`, and
    /// `list`/`tuple` subclasses with custom `__getitem__` from entering the
    /// fast copy and side-exiting on every iteration (#3729).
    JumpIfNotSeq(Reg, i32),
    /// Fused counted-loop back-edge: R[var] = R[var] + imm, then jump when
    /// `R[var] op R[stop]` is true.
    ///
    /// Exact semantics of the `BinOpImm(var, var, Add, imm, true)` (or
    /// normalized `Sub` with negated immediate) +
    /// `CmpJumpIfTrue(var, op, stop, off)` pair it replaces, including
    /// int→BigInt overflow promotion; the VM arm delegates to the same
    /// helpers those two instructions use.
    CountCmpJumpTrue(Reg, BinaryOp, Reg, i16, i32),
    /// As `CountCmpJumpTrue` but jumps when the comparison is false
    /// (the `BinOpImm` + `CmpJumpIfFalse` pair).
    CountCmpJumpFalse(Reg, BinaryOp, Reg, i16, i32),
    /// Jump when iterator slot `slot` does not currently hold the canonical
    /// machine-int `range` cursor state.
    ///
    /// Emitted only by the int-loop versioning pass as the entry guard for an
    /// out-of-line `for … in range(…)` copy: a canonical int-range cursor is
    /// advanced without invoking any Python-visible protocol, so a body of
    /// proven non-reentrant int operations can defer its module syncs to the
    /// loop exits.  Any other iterator (BigInt range, list, generator, user
    /// object, empty slot) diverts to the original in-place loop unchanged.
    JumpIfIterNotIntRange(u8, i32),
    /// Jump when iterator slot `slot` does not currently hold the canonical
    /// list/tuple index cursor.
    ///
    /// The sibling entry guard of `JumpIfIterNotIntRange` for the second
    /// iterator kind the versioning pass admits: stepping an index cursor over
    /// a canonical `list`/`tuple` clones one element and bumps a counter,
    /// invoking no Python-visible protocol.  Unlike a machine-int range the
    /// element *type* is a per-iteration fact, so the specialized copy pairs
    /// this entry guard with a `JumpIfNotInt` side exit on the loop variable.
    JumpIfIterNotIndexedSeq(u8, i32),
    /// Jump when iterator slot `slot` does not currently hold a guarded native
    /// *pair* cursor: `enumerate` over a built-in element or range iterator, a
    /// non-strict two-source `zip` over unguarded element iterators, or an
    /// unmutated plain `dict.items()` walk.
    ///
    /// The entry guard for an out-of-line `for a, b in …` copy (#3683): each
    /// of these cursors steps without invoking any Python-visible protocol
    /// and cannot raise while nothing mutates its source, and the copy's
    /// `ForIter` stores the pair straight into the registers of the
    /// `Unpack(base, dst, 2)` that follows it.  Element types are
    /// per-iteration facts, proven by `JumpIfNotInt` side exits after the
    /// unpack.
    JumpIfIterNotPairCursor(u8, i32),
    /// Jump when iterator slot `slot` does not currently hold a guarded native
    /// `enumerate` pair cursor (`IterState::EnumerateElements`).
    ///
    /// Stricter sibling of `JumpIfIterNotPairCursor` (#3727): `EnumerateIter`
    /// normalizes its starting index through `__index__` (converting `bool` to
    /// exact `int`) and increments via exact `int`/`BigInt`, so the first
    /// unpacked element is proven to be an exact `int` on every iteration and
    /// needs no per-iteration `JumpIfNotInt` side exit.
    JumpIfIterNotEnumerate(u8, i32),
    /// Jump unless the iterator slot holds the canonical machine-int `range`
    /// cursor in *exactly* the state the descriptor guard describes — same
    /// `stop`, same `step`, and a cursor still parked at `start`.
    ///
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::IntRangeExactGuard`).
    JumpIfIterNotIntRangeExact(DescIdx, i32),
    /// Jump when R[reg] is not the canonical built-in `len`.
    ///
    /// The entry guard for a `while i < len(xs):` loop copy that reads the
    /// sequence length natively instead of calling `len`.  The optimizer only
    /// ever proposes that copy after seeing `LoadGlobal len` in the header, but
    /// a module-level `def len` / `len = …` / `builtins.len = …` rebinding —
    /// or a namespace-mirror write between loop entries (rule 27) — makes the
    /// name resolve to something else entirely.  Like
    /// `JumpIfIterNotIntRangeExact`, the guard reads the *value* the header
    /// just loaded rather than trusting the name, so any rebinding simply runs
    /// the original loop with its real call.
    JumpIfNotBuiltinLen(Reg, i32),
    /// Deopting native `len()` for the int-loop versioning pass: when R[seq] is
    /// a canonical `list`/`tuple`/`str`/`bytes`, `R[dst] = len(R[seq])`;
    /// otherwise jump and leave R[dst] unchanged.
    ///
    /// Emitted in the entry guard block for an out-of-line specialized loop,
    /// after the header's `LoadGlobal len` and its value guard. The optimizer
    /// reuses the result only after the typed region-admission policy proves
    /// that no copied operation can resize or replace the sequence. Mutating
    /// and protocol-reaching bodies retain the original per-iteration call. On any
    /// other operand shape (user `__len__`, `dict`, `set`, a `range` whose
    /// length overflows `i64`, an unset slot), the jump resumes the original
    /// loop at its `LoadGlobal`, so the real `len` owns the raise, protocol
    /// dispatch, and diagnostics.
    LenSeqOrExit(Reg, Reg, i32),
    /// Guarded numeric leaf-call inlining site (emitted only by the
    /// optimizer, always immediately before the original call sequence it
    /// specializes, which stays in place as the deopt path).
    ///
    /// Operands live in `FnCode::descs[idx]` (`InsnDesc::CallInlineBinOp`);
    /// the skip offset stays inline so control-flow patching needs no table
    /// lookup.
    CallInlineBinOp(DescIdx, i32),
    /// R[func_reg] = call(R[func_reg], R[func_reg+1..func_reg+1+argc]); result in R[func_reg]
    Call(Reg, u8),
    /// Marks a call to a statically memo-pure callee. The VM may reuse a cached
    /// scalar result for supported integer arguments; otherwise it executes
    /// identically to `Call`. The marker never authorizes eliminating the call.
    CallMemo(Reg, u8),
    /// R[dst] = R[obj].names[name_idx](R[args_base..args_base+nargs])
    /// Dispatches directly to pyrust_builtins without going through GetAttr.
    /// Allows the VM to give mutable access to List/Dict registers.
    CallMethod {
        dst: Reg,
        obj: Reg,
        name_idx: u16,
        args_base: Reg,
        nargs: u8,
    },
    /// Like CallMethod but args are pre-built as a positional list and a kwargs dict.
    /// R[dst] = R[obj].names[name_idx](*R[pos_list], **R[kw_dict]).
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::CallMethodExpanded`).
    CallMethodExpanded(DescIdx),
    /// Keyword-argument call with no `*args` / `**kwargs` splats (issue #2382).
    /// Mirrors CPython's `KW_NAMES` + `CALL`: arguments are laid out
    /// contiguously in registers — `total` values in `R[func+1 .. func+1+total]`
    /// — and the *last* `nkw` of them are keyword arguments whose names are the
    /// strings in the constant-pool tuple `consts[kwnames_idx]` (in order).  The
    /// first `total - nkw` are positional.  Result is written back to `R[func]`.
    CallKw {
        func: Reg,
        total: u8,
        nkw: u8,
        kwnames_idx: u16,
    },
    /// Splat-expansion call `f(<pos…>, [*args][, kw=v…][, **kw])`.
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::CallExArgs`).
    ///
    /// Consolidates double-splat calls (`args_splat == NO_ARGS_SPLAT`,
    /// `nkw == 0`) and positional-splat calls (`args_splat != NO_ARGS_SPLAT`,
    /// optional `kwargs != NO_KWARGS`) under one opcode.
    CallExArgs(DescIdx),
    /// Keyword-argument method call `R[obj].name(<pos…>, k=v…)` with no
    /// `*args` / `**kwargs` splats (issue #2392).
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::CallMethodKw`).
    CallMethodKw(DescIdx),
    /// First half of a fused zero-argument `super().name(...)` call (#3424).
    ///
    /// `R[callee]` holds the value the preceding `LoadGlobal super` produced.
    /// The instruction replaces the `Call(callee, 0)` that would build the
    /// `super` object, and runs at the same point: before the call's
    /// arguments are evaluated, exactly where CPython 3.12's
    /// `LOAD_SUPER_ATTR` resolves the attribute.
    ///
    /// - Resolved: when `R[callee]` is the canonical builtin `super`, the
    ///   frame's `__class__` cell and first argument form a valid
    ///   `super(__class__, self)` on an instance, and `names[name_idx]`
    ///   resolves along the receiver's MRO after `__class__` to a plain Python
    ///   function, then `R[func]` = that function and `R[recv]` = `self`. No
    ///   `super` object and no bound method are allocated.
    /// - Generic: otherwise `R[func]` = `R[callee]()` (the real `super` object,
    ///   or whatever a rebound `super` returns, raising whatever it raises)
    ///   and `R[recv]` = `None`.
    ///
    /// `R[recv]` is a user instance only in the resolved form, which is how the
    /// paired [`Insn::CallSuperMethod`] tells the two apart.
    LoadSuperMethod {
        func: Reg,
        recv: Reg,
        callee: Reg,
        name_idx: u16,
    },
    /// Second half of a fused zero-argument `super().name(...)` call (#3424).
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::CallSuperMethod`).
    ///
    /// Resolved form (`R[recv]` is a user instance): `R[dst] =
    /// R[func](R[recv], R[args_base .. args_base + nargs])`, the call a bound
    /// method would make. Generic form: `R[dst] =
    /// R[func].names[name_idx](R[args_base .. args_base + nargs])`, identical
    /// to `CallMethod` on the `super` object.
    CallSuperMethod(DescIdx),
    /// Second half of a fused synchronous `with` special-method call (#4033),
    /// paired with [`Insn::LoadSpecialForWith`] whose `dst` is `func`.
    ///
    /// Resolved form (`R[method]` is a Python function): `R[func] =
    /// R[method](R[func], R[func + 1 .. func + 1 + argc])`, the call the bound
    /// method would make. Generic form: exactly `Call(func, argc)`.
    ///
    /// `argc` is 0 (`__enter__()`) or 3 (`__exit__(type, value, traceback)`).
    CallSpecialForWith { func: Reg, method: Reg, argc: u8 },
    /// return R[src]
    Return(Reg),
    /// return None
    ReturnNone,
    /// R[dst] = [R[base], R[base+1], ..., R[base+n-1]]
    BuildList(Reg, Reg, u32),
    /// R[dst] = a fresh empty list, pre-sized to the length hint of R[src].
    ///
    /// Emitted only for the accumulator of a single-clause, unconditional list
    /// comprehension (`[f(x) for x in src]`) where the element count equals the
    /// source length, so the result list can be reserved up front and skip the
    /// geometric-growth reallocations. The hint is read from the source register
    /// (`.0`, the comprehension's iterable parameter) using only length queries
    /// that never invoke user code; an unknown-length source reserves nothing.
    /// Semantically identical to `BuildList(dst, _, 0)` (always an empty list) —
    /// the reservation is purely a capacity optimisation.
    BuildListReserve(Reg, Reg),
    /// R[dst] = a fresh empty dict whose entry storage is reserved to the
    /// (capped) length hint of R[src].
    ///
    /// Dict analogue of [`Insn::BuildListReserve`], emitted only for the
    /// accumulator of a single-clause, unconditional dict comprehension. Only
    /// the entry storage is reserved: the CPython-modelled hash-table size
    /// metadata stays that of an empty dict, so `sys.getsizeof`/probe order are
    /// unchanged. The hint is capped so a huge lazy source (`range(10**12)`)
    /// can never allocate gigabytes before iteration starts.
    BuildDictReserve(Reg, Reg),
    /// R[dst] = (R[base], R[base+1], ..., R[base+n-1])
    BuildTuple(Reg, Reg, u32),
    /// R[dst] = R[base] ++ R[base+1] ++ ... ++ R[base+n-1]
    /// Concatenates `n` consecutive `str` registers into a single string in one
    /// pass over a preallocated buffer. Emitted only by f-string lowering
    /// (`compile_fstring`), where every operand is guaranteed to be a `str`
    /// (literals + formatted interpolations). Mirrors CPython's BUILD_STRING.
    BuildString(Reg, Reg, u8),
    /// R[dst] = format(R[src], "") — the f-string interpolation default
    /// conversion with no `!r/!s/!a` flag and no format spec. Equivalent to the
    /// `format` builtin called with an empty spec, but skips the `format` global
    /// lookup and the generic call frame. Mirrors CPython's FORMAT_VALUE with no
    /// conversion + no spec. User `__format__`/`__str__` dispatch is preserved
    /// for `PyInstance` operands (handled in the VM by delegating to the real
    /// `format` builtin for that rare case).
    FormatValue(Reg, Reg),
    /// R[dst] = format(R[src], R[spec]) — the f-string interpolation with a
    /// format spec but no `!r/!s/!a` conversion (those are lowered to a `repr`/
    /// `str`/`ascii` call before the spec is applied). `R[spec]` is the spec
    /// string register produced by the nested-f-string lowering. Equivalent to
    /// the `format` builtin called with that spec, but skips the `format` global
    /// lookup, the two-register call window, and the call-arg expansion. Mirrors
    /// CPython's FORMAT_VALUE with a spec. User `__format__` dispatch is
    /// preserved for `PyInstance` operands via `dispatch_dunder_format`.
    FormatValueSpec(Reg, Reg, Reg),
    /// R[dst] = slice(R[base], R[base+1], R[base+2])
    /// Emitted by the compiler for slice notation (a[lo:hi:step]).  Always
    /// reads exactly three registers (start, stop, step); `None` means absent.
    /// Using a dedicated instruction (rather than `BuildTuple`) removes the
    /// ambiguity that caused 3-element tuples to be misidentified as slices
    /// in `unpack_slice_key` (issue #931).
    BuildSlice(Reg, Reg),
    /// R[dst] = {R[base]: R[base+1], R[base+2]: R[base+3], ...}  (n key-value pairs)
    BuildDict(Reg, Reg, u32, DictKeyKindHint),
    /// R[base..base+n] = iter_values(R[src])
    Unpack(Reg, Reg, u32),
    /// Extended unpack: R[src] is an iterable; store first `before` elements into
    /// R[dst_base..dst_base+before-1], the middle as a list into R[dst_base+before],
    /// and the last `after` elements into R[dst_base+before+1..dst_base+before+after].
    /// Raises ValueError if len(iterable) < before + after.
    UnpackEx {
        src: Reg,
        before: u8,
        after: u32,
        dst_base: Reg,
    },
    /// iters[slot] = iter_values(R[src])
    GetIter(u8, Reg),
    /// if iters[slot] exhausted: pc += offset; else R[dst] = next(iters[slot])
    ForIter(Reg, u8, i32),
    /// Rotated `for` back-edge (#3680), produced only by the late
    /// `pass_rotate_for_loops`: the bottom of `h: ForIter(dst, slot, ->exit);
    /// body; ForIterBack(dst, slot, ->h+1); exit:`.  Behaves exactly like
    /// `Jump(->h)` followed by the header `ForIter`: if iters[slot] yields,
    /// R[dst] = next(iters[slot]) and pc = pc + offset (the body start, i.e.
    /// header + 1); when exhausted, falls through to `exit`.  The VM advances
    /// with pc already at header + 1, so errors and tracebacks are attributed
    /// to the header `ForIter`; a user-defined iterator or drivable generator
    /// is not stepped here but re-dispatches the header (pc = header).
    ForIterBack(Reg, u8, i32),
    /// `ForIterBack` fused with the body-start int side exit (#3726), produced
    /// only by the late `pass_rotate_for_loops` for a header pair
    /// `h: ForIter(dst, slot, ->exit); h+1: JumpIfNotInt(dst, ->side_exit)`
    /// (the int-loop versioning pass's `IndexedSeq` / dict-key fast copy).
    /// Behaves exactly like `ForIterBack(dst, slot, offset)` followed by that
    /// `JumpIfNotInt`: when the advanced element in R[dst] passes the int
    /// guard and no trace/profile hook is armed, it resumes at body start + 1,
    /// skipping the guard it already proved; otherwise it lands on the guard
    /// itself (body start = pc + offset), which then side-exits with the
    /// element already stored in R[dst] — the unfused state, bit for bit.
    ForIterBackInt(Reg, u8, i32),
    /// error if R[reg] is uninitialised: "cannot access local variable '<name>' ..."
    CheckLocal(Reg, u16),
    /// raise AssertionError(R[msg]), or AssertionError() when `msg == NO_ASSERT_MSG`.
    RaiseAssert(Reg),
    /// raise R[exc]  (coerces class to instance)
    RaiseValue(Reg),
    /// raise R[exc] from R[cause]  (sets __cause__ on the coerced instance)
    RaiseFrom(Reg, Reg),
    /// re-raise active exception (bare `raise`)
    RaiseReRaise,
    /// PEP 654 (#2755): re-raise the residual `except*` group in R[exc].
    /// Behaves like a *bare* re-raise of the leftover group: it keeps the
    /// group's carried traceback without prepending the epilogue frame and
    /// does not attach fresh implicit `__context__` (the residual preserves
    /// whatever `__context__` the original group already carried, and surfaces
    /// with `__suppress_context__ is True`, matching CPython).
    RaiseExceptStarResidual(Reg),
    /// Match positional sub-patterns of a class pattern.
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::MatchClassPositional`).
    MatchClassPositional(DescIdx),
    /// R[dst] = new UserFunction(fn_protos[proto_idx], defaults, annotations, env=current).
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::MakeFunction`).
    MakeFunction(DescIdx),
    /// R[dst] = load_module(names[name_idx])
    ImportModule(Reg, u16),

    /// Attribute lookup on R[mod_reg] by the name `code.names[name_idx]`, with any
    /// AttributeError re-raised as ImportError. Emitted by compile_import_from so that
    /// missing names produce `ImportError: cannot import name '<name>' from '<module>'`
    /// matching CPython 3.12. Result stored in R[dst].
    ImportFromAttr(Reg, Reg, u16),
    /// Star import: iterate R[mod].__all__ (or all non-underscore attrs when
    /// __all__ is absent) and store each name into the current scope.
    /// Implements `from module import *` at runtime.
    ImportStar(Reg),
    /// Push an exception handler; if an exception is raised before PopExcept,
    /// the active_exception is set and pc jumps to (pc_after_this_insn + offset).
    SetupExcept(i32),
    /// Pop the innermost exception handler (normal exit from try block).
    PopExcept,
    /// R[dst] = current active exception value.
    LoadExc(Reg),
    /// R[dst] = R[exc].__traceback__, materialising the deferred-traceback
    /// placeholder (issue #2351) and writing the real chain back onto the
    /// exception instance so the object the `with`-statement passes to
    /// `__exit__` is identical to the one a later `e.__traceback__` read sees
    /// (issue #2359).  Yields `None` when the exception carries no traceback.
    LoadExcTraceback(Reg, Reg),
    /// if active_exception is NOT an instance of R[type_reg]: pc += offset.
    MatchExcept(Reg, i32),
    /// PEP 654 `except*` filter.
    /// Register operands live in `FnCode::descs[idx]` (`InsnDesc::MatchExceptStar`);
    /// the no-match jump offset stays inline.
    MatchExceptStar(DescIdx, i32),
    /// Clear active_exception (end of except handler).
    EndExcept,
    /// Push R[src] onto handled_exc_stack and set active_exception = R[src].
    /// Emitted before an inlined finally block when a new raise is in progress
    /// inside an except handler, so that any raise inside the finally sees the
    /// to-be-raised exception (not the currently-handled one) as __context__.
    PushExcContext(Reg),
    /// Pop the top of handled_exc_stack and restore active_exception to the
    /// new top.  Emitted after an inlined finally block to undo PushExcContext.
    PopExcContext,
    /// R[dst] = create class (plain or metaclass-driven when `meta_reg != NO_METACLASS`).
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::MakeClass`).
    MakeClass(DescIdx),
    /// R[dst] = TypeVar / ParamSpec / TypeVarTuple (name=consts[name_idx], kind)
    /// PEP 695: construct an (initially unbounded) type parameter object for a
    /// generic def/class/alias (`TypeVar` for `T`, `ParamSpec` for `**P`,
    /// `TypeVarTuple` for `*Ts`).  For `TypeVar`, `__bound__` is `None` and
    /// `__constraints__` is `()`; any bound/constraint clause is populated
    /// lazily, after every type parameter of the enclosing def/class/alias is
    /// in scope, via `SetTypeVarAttr` (see `Compiler::emit_typevar_bound`).
    MakeTypeVar(Reg, u16, crate::ast::TypeParamKind),
    /// R[obj].names[name_idx] = R[val], bypassing TypeVar's read-only-attribute
    /// guard.  Emitted only by the compiler to populate a PEP 695 TypeVar's
    /// `__bound__` / `__constraints__` after construction.  CPython sets these
    /// fields at the C level (never through `__setattr__`), so user-level
    /// `SetAttr` / `DeleteAttr` on these names raises `AttributeError` while this
    /// internal write succeeds.
    SetTypeVarAttr(Reg, u16, Reg),
    /// R[dst] = TypeAliasType(name=consts[name_idx],
    ///                        value_thunk=R[value_reg],
    ///                        type_params=R[params_reg])
    /// PEP 695: construct a `TypeAliasType` whose zero-argument evaluator runs
    /// and caches its successful result on first `__value__` access.
    MakeTypeAlias(Reg, u16, Reg, Reg),
    /// Print R[src] if not None (REPL expression output).
    PrintExpr(Reg),
    /// R[set].insert(R[val])  — in-place add for set comprehension construction,
    /// emitted by `compile_set_comp`.  Performs `__eq__`/`__hash__` dedup in the
    /// VM, semantically equivalent to `set.add()`.
    SetAdd(Reg, Reg),
    /// Fold R[item] into the `sum` accumulator cell in R[cell] — the
    /// per-element step of a compiler-inlined `sum(<genexpr>)` (#3384).
    ///
    /// The cell is the three-slot list `[result, mode, compensation]` that
    /// `compile_genexpr_reduction` allocates in the reduction frame:
    /// `result` is always the value `sum` would return if iteration stopped
    /// now, `mode` is `False` on the int fast path (or for a start value not
    /// classified yet), the raw running float sum on the float path, and
    /// `None` in generic mode; `compensation` is the float path's Neumaier
    /// term.  The step delegates to the runtime's `SumAccumulator`, the same
    /// state machine the `sum` builtin runs, so both agree bit for bit.
    ///
    /// Like `ListAppend` it writes no register; unlike it, a generic step
    /// runs `__add__` / `__radd__` and can therefore raise or re-enter Python.
    SumStep(Reg, Reg),
    /// R[list].push(R[val])  — in-place append for variadic call construction
    ListAppend(Reg, Reg),
    /// R[list].extend(iter(R[src]))  — in-place extend
    ListExtend(Reg, Reg),
    /// Call-context list extension for one `*` operand.
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::ListExtendCall`).
    ListExtendCall(DescIdx),
    /// R[dict].update(R[src])  — in-place dict merge
    DictUpdate(Reg, Reg),
    /// R[dict].merge(R[src]) for a `**d` keyword splat in a *call* context.
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::DictMergeKwCall`).
    DictMergeKwCall(DescIdx),
    /// R[dict][R[key]] = R[val] for a named (`kw=v`) argument in a *call* context.
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::SetItemKwCall`).
    SetItemKwCall(DescIdx),
    /// Suspend the generator and yield R[src] to the caller.
    /// The result of the yield expression (sent value) is placed in R[dst].
    Yield { src: Reg, dst: Reg },
    /// PEP 380 `yield from` delegation.
    ///
    /// On each execution:
    /// 1. Reads sent value from `R[sent_reg]` (None on first call).
    /// 2. Calls `R[iter_reg].send(sent_val)` on the sub-iterator.
    /// 3. If the sub-iterator yields V: yields V to the outer caller, suspends
    ///    (pc rewinds to this instruction), and on next resume the caller's
    ///    sent value is written into `R[sent_reg]`.
    /// 4. If StopIteration with value R: writes R into `R[result_reg]`, continues.
    /// 5. Any other exception from the sub-iterator propagates outward.
    ///
    /// Throw forwarding: when the outer generator is thrown at while suspended
    /// here, the exception is forwarded to the sub-iterator via `.throw()`.
    YieldFrom {
        iter_reg: Reg,
        sent_reg: Reg,
        result_reg: Reg,
    },
    /// Resolve `R[src]` to an awaitable iterator for `await` (issue #1039).
    ///
    /// `R[dst] = GET_AWAITABLE(R[src])`:
    /// - a coroutine (an `async def` frame) is its own awaitable → returned as-is;
    /// - an object defining `__await__` → `R[dst] = R[src].__await__()`;
    /// - anything else → `TypeError: object can't be used in 'await' expression`.
    ///
    /// The compiler emits this immediately before a `YieldFrom` over `R[dst]`,
    /// reusing the PEP 380 send/throw drive machinery to suspend the awaiting
    /// coroutine until the awaitable completes.
    GetAwaitable(Reg, Reg),
    /// Record a runtime store to class-body local R[slot] for class-namespace
    /// insertion order.  Emitted **only** inside a class body, immediately after
    /// any instruction that stores into a top-level class-body local.  The VM
    /// appends slot to the active class-store-order list (if not already
    /// present), and mirrors the value into any materialized class-frame
    /// namespace, so both final attrs and later LOAD_NAME reads stay coherent.
    RecordClassStore(Reg),
    /// Record a runtime del C.name for class-namespace insertion order.
    /// Emitted only inside a class body, immediately after DeleteLocal(slot).
    /// The VM removes slot from the active class-store-order list so that the
    /// final attrs drop the entry while preserving remaining order. DeleteLocal
    /// itself removes the binding from a materialized live namespace.
    RecordClassDel(Reg),
    /// R[dst] = R[base] + R[base+1] + ... + R[base+count-1]  (string concat, one allocation)
    ///
    /// All operands must be strings; if any is not, the VM falls back to
    /// sequential `BinOp(Add)`.  `count` must be ≥ 2.
    Concat { dst: Reg, base: Reg, count: u8 },
    /// Publish a module fast-local write to the root namespace. Emitted
    /// immediately after every module-scope register store so globals aliases,
    /// environment overlap, cache generations, and filesystem-module providers
    /// remain coherent. The runtime avoids dictionary materialization when no
    /// alias or overlapping representation needs the concrete value.
    SyncModuleGlobal(Reg, u16),
    /// Remove names[name_idx] from both module env.values and module_globals_dict.
    /// Emitted at module scope for `del varname` when the name has a fastlocal
    /// register (in addition to DeleteLocal which clears the register).
    /// Does NOT raise NameError — the caller must detect unset register state.
    DeleteModuleGlobal(u16),
    /// Fused `R[dst] = (type(R[arg]) is T)` / `(type(R[arg]) is not T)` where
    /// both `type` (`names[type_name_idx]`) and `T` (`names[target_name_idx]`)
    /// are global loads (#4154).
    ///
    /// Probes both `global_cache` entries in a single `env.borrow()` with zero
    /// `PyClass` clones/drops and falls back to exact CPython evaluation order
    /// (`LoadGlobal(type)`, `vm_read(arg)`, `Call`, `LoadGlobal(T)`, `is`) on
    /// cache miss, shadowed global, unset `arg`, non-class `T`, or active
    /// frame-event hooks (`trace` / `profile` / `monitoring`).
    TypeIsGlobal {
        dst: Reg,
        arg: Reg,
        type_name_idx: u16,
        target_name_idx: u16,
        is_not: bool,
    },
    /// Fused conditional branch on `type(R[arg]) is T` / `type(R[arg]) is not T`
    /// (#4154): jumps by `offset` when `(type(R[arg]) is T) == jump_if_match`.
    TypeIsGlobalJump {
        arg: Reg,
        type_name_idx: u16,
        target_name_idx: u16,
        jump_if_match: bool,
        offset: i32,
    },
    /// R[dst] = {template.keys[0]: R[val_base], ..., template.keys[n-1]: R[val_base+n-1]}
    ///
    /// Constant-string-key dict literal whose pre-hashed string keys live in
    /// `FnCode::descs[template_idx]` (`InsnDesc::ConstKeyDict`). Emitted for
    /// splat-free dict literals with `1 <= n <= 255` where every key is an
    /// `Expr::Str` literal, avoiding key `LoadConst`s, key `Move`s, and runtime
    /// key hashing. Placed at the end of `Insn` so existing opcode
    /// discriminants stay unchanged.
    BuildConstKeyDict {
        dst: Reg,
        val_base: Reg,
        template_idx: DescIdx,
    },
    /// Fused `R[dst] = f(R[arg])` where `f` (`names[name_idx]`) is a global
    /// unary builtin (`abs`, `len`, `id`, `bool`, `ord`, `chr`, `str`, `set`)
    /// (#4163, #4210).
    ///
    /// Validates `name_idx` from `code.global_cache` in a single `env.borrow()`
    /// with zero `OpaqueSlot` allocation and zero refcount traffic, reads
    /// `&regs[arg]` in place without cloning, and falls back to exact CPython
    /// left-to-right evaluation (`LoadGlobal(name_idx)`, `vm_read(arg)`, `Call`)
    /// on cache miss, shadowed global, unset `arg`, audit/frame hooks, or
    /// non-fast operand types.
    CallGlobalUnary {
        dst: Reg,
        arg: Reg,
        name_idx: u16,
        expected_tag: u8,
    },
    /// Fused `R[dst] = isinstance(R[arg], T0)` (`t1_idx == u16::MAX`) or
    /// `R[dst] = isinstance(R[arg], (T0, T1))` where `isinstance`, `T0`, and
    /// optional `T1` are global loads (#4163).
    ///
    /// Validates `isinstance` and target `PyClass` bindings from
    /// `code.global_cache` in a single `env.borrow()` with zero `OpaqueSlot`
    /// allocation, zero `SmallTuple2` allocation, and zero `Rc<RefCell<PyClass>>`
    /// clones. Falls back to exact CPython left-to-right evaluation
    /// (`isinstance`, `arg`, `T0`, optional `T1`, `Call`) on miss, shadowed
    /// binding, unset `arg`, custom metaclass/receiver hooks, or active frame
    /// hooks.
    IsInstanceGlobal {
        dst: Reg,
        arg: Reg,
        fn_name_idx: u16,
        t0_idx: u16,
        t1_idx: u16,
    },
    /// Fused `R[dict][R[key]] = R[dict].get(R[key], R[default]) + delta` (#4210).
    ///
    /// Payload lives in `FnCode::descs[idx]` (`InsnDesc::DictGetAddStore`).
    /// For exact `dict` receivers with pure `str`/`int` keys, inline `int`/`bool`
    /// defaults and existing values, and `i64` deltas (with frame-event hooks
    /// inactive), executes in a single `RefCell` borrow, single hash, and single
    /// `raw_entry_mut_v1` probe with zero key clones. Falls back to exact 3-step
    /// Python semantics (`d.get(k, default)`, `+ delta`, `d[k] = sum`) otherwise.
    DictGetAddStore(DescIdx),
    /// Fused `R[dst] = issubclass(Cls, Base)` where `issubclass`, `Cls`, and
    /// `Base` are global loads (#4221).
    ///
    /// Validates `issubclass`, `Cls`, and `Base` bindings from
    /// `code.global_cache` in a single `env.borrow()` with zero `OpaqueSlot`
    /// allocation and zero `Rc<RefCell<PyClass>>` clones. Falls back to exact
    /// CPython left-to-right evaluation (`issubclass`, `Cls`, `Base`, `Call`)
    /// on cache miss, shadowed binding, non-class operand, metaclass
    /// `__subclasscheck__` / `abc.ABCMeta` / `Protocol` hooks, or active frame
    /// hooks.
    IsSubclassGlobal {
        dst: Reg,
        fn_name_idx: u16,
        cls_idx: u16,
        base_idx: u16,
    },
    /// Fused `R[dst] = R[func](R[arg0], R[arg1])` for `argc <= 2` (#4221).
    ///
    /// Eliminates loop-carried `Move(w0, func)` / `Move(w1, arg0)` /
    /// `Move(w2, arg1)` refcount traffic on local-bound calls while preserving
    /// exact left-to-right `UnboundLocalError` checks (`func`, then `arg0`,
    /// then `arg1`), `dst == func | arg0 | arg1` aliasing safety,
    /// `call_builtin_cache` site caching, and `settrace` / `setprofile` /
    /// `sys.monitoring` parity.
    CallReg {
        dst: u16,
        func: u16,
        arg0: u16,
        arg1: u16,
        argc: u8,
    },
}

impl Insn {
    pub(crate) const UNARY_BUILTIN_ABS: u8 = 0;
    pub(crate) const UNARY_BUILTIN_LEN: u8 = 1;
    pub(crate) const UNARY_BUILTIN_ID: u8 = 2;
    pub(crate) const UNARY_BUILTIN_BOOL: u8 = 3;
    pub(crate) const UNARY_BUILTIN_ORD: u8 = 4;
    pub(crate) const UNARY_BUILTIN_CHR: u8 = 5;
    pub(crate) const UNARY_BUILTIN_STR: u8 = 6;
    pub(crate) const UNARY_BUILTIN_SET: u8 = 7;
    pub(crate) const UNARY_BUILTIN_TYPE: u8 = 8;
    pub(crate) const UNARY_BUILTIN_RANGE: u8 = 9;
    pub(crate) const UNARY_BUILTIN_CALLABLE: u8 = 10;
}

const _: () = {
    assert!(std::mem::size_of::<Insn>() == 16, "Insn must stay 16 bytes");
    assert!(
        std::mem::align_of::<Insn>() == 4,
        "Insn must stay 4-byte aligned"
    );
};

#[cfg(test)]
mod layout_tests {
    use super::{Insn, InsnDesc};

    #[test]
    fn insn_layout_stays_16_bytes_align_4() {
        assert_eq!(
            std::mem::size_of::<Insn>(),
            16,
            "Insn must stay 16 bytes (issue #3161)"
        );
        assert_eq!(
            std::mem::align_of::<Insn>(),
            4,
            "Insn must stay 4-byte aligned (issue #3161)"
        );
        assert!(
            std::mem::size_of::<InsnDesc>() <= 40,
            "InsnDesc should stay compact (was {} B)",
            std::mem::size_of::<InsnDesc>()
        );
    }
}
