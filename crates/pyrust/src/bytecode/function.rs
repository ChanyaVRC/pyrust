//! Function prototype metadata and compile-time parameter binding plans.

use std::collections::HashMap;
use std::rc::Rc;

use pyrust_core::{FnColdMeta, Symbol, UserFunction, UserFunctionParam, UserFunctionParams};
use smallvec::SmallVec;

use super::{FnCode, Reg};

/// Identifies a named variable that is captured by a nested function (or kept
/// off module fastlocal registers).
pub type CellVar = Symbol;

/// Compile-time metadata for one slot in a frame's cell array (issues #452 / #2339 / #2348).
///
/// A `FnCode`'s `cell_slots` slice is partitioned into two sorted halves:
/// - `0..own_cell_count`: this scope's own cell variables (`co_cellvars`),
///   allocated fresh (`CellSlot::new_empty()`) on each call frame.
/// - `own_cell_count..`: free variables (`co_freevars`, including `nonlocal`
///   targets and transitive pass-through captures), cloned from
///   `UserFunction::closure_cells` (or captured during `MakeClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSlotMeta {
    pub name: Symbol,
    pub is_own_cell: bool,
    /// `true` when an unbound read/delete raises free-variable `NameError`
    /// (`cannot access free variable '...'`); `false` when it raises
    /// `UnboundLocalError` (own cells and PEP 709 inlined-comprehension reads
    /// of the immediately-enclosing function's locals).
    pub is_free_error: bool,
}

/// How `MakeFunction` / `MakeClass` populates one entry of a child's captured
/// cell list (1-to-1 parallel with `child.code.free_var_slots()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSource {
    /// Clone `enclosing_cells[idx]` in O(1).
    EnclosingCell(u16),
}

/// Static parameter metadata for a function prototype.  Shared via `Rc` so that
/// `MakeFunction` (which may run on every loop iteration) pays only a refcount
/// bump instead of cloning four separate `Vec`s.
///
/// `SmallVec<[_; 6]>` avoids heap allocation for the common case of functions
/// with six or fewer parameters.
#[derive(Debug, Clone)]
pub struct FnParamSpec {
    pub names: SmallVec<[Symbol; 6]>,
    pub has_default: SmallVec<[bool; 6]>,
    pub is_args: SmallVec<[bool; 6]>,
    pub is_kwargs: SmallVec<[bool; 6]>,
    pub is_keyword_only: SmallVec<[bool; 6]>,
    pub is_positional_only: SmallVec<[bool; 6]>,
}

/// Prototype for a nested function or class body.  Created at compile time,
/// instantiated into a `UserFunction` / class value at runtime via `MakeFunction`
/// / `MakeClass`.
#[derive(Debug, Clone)]
pub struct FnProto {
    /// Shared immutable cold prototype metadata (`name`, `qualname`,
    /// `local_names`, `local_index`, `global_names`, `nonlocal_names`),
    /// exposed directly via `Deref<Target = FnColdMeta>` (#4134).
    /// Every `UserFunction` built from this prototype clones this single `Rc`
    /// instead of 6 separate `Rc`s.
    pub cold_meta: Rc<FnColdMeta>,
    /// Shared param metadata — used by `MakeFunction` when defaults are present
    /// and by `dis` / optimizer passes.
    pub param_spec: Rc<FnParamSpec>,
    /// Compile-time precomputed parameter slice when the function has NO
    /// default values (`!param_spec.has_default.iter().any(|&d| d)`), #4134.
    /// `MakeFunction` clones this single `Rc` instead of allocating and
    /// building `UserFunctionParam` entries on every closure instantiation.
    pub static_params: Option<UserFunctionParams>,
    pub code: Rc<FnCode>,
    /// Precomputed bind target for each parameter (parallel to
    /// `param_spec.names`), resolved once at compile time so the call path binds
    /// positional arguments by register index instead of hashing the parameter
    /// name on every call (issue #1918).  Shared via `Rc` onto every
    /// `UserFunction` built from this prototype.
    pub param_binds: Rc<Vec<pyrust_core::ParamBind>>,
    /// Precomputed number of positional-or-keyword / positional-only parameters
    /// for `CallMemo` (#4134).
    pub memo_positional_parameter_count: u16,
    /// Precomputed VM call-trampoline eligibility/arity (#3159, #4134).
    /// Computed at prototype build time and refreshed by `optimize_fn_code`
    /// once the optimizer finalizes `code.has_exc_handlers`.
    pub trampoline_arity: u16,
    /// Precomputed self-reference register (the slot the recursive-call name
    /// binds to), or `None` when the function name has no local register slot
    /// or is a cell var.
    pub self_bind: Option<Reg>,
    /// True when a call to this function may have its result *cached and reused*
    /// for equal arguments (issue #2523).  Read by the VM's `CallMemo` result
    /// cache (`vm.rs::Insn::CallMemo`). The cache only fires for all-integer
    /// arguments and a scalar result. Derived from
    /// `interpreter::is_memo_pure_body`.
    pub is_memo_pure: bool,
    /// Names for annotation registers passed to `MakeFunction`.  Parallel to
    /// the `annots_base..+annots_n` register window: `annotation_keys[i]` is
    /// the dict key (parameter name or `"return"`) for `R[annots_base + i]`.
    /// Empty when the function has no annotations.
    /// `SmallVec<[_; 4]>` avoids heap allocation for the common case of
    /// functions with four or fewer annotated parameters.
    pub annotation_keys: SmallVec<[Symbol; 4]>,
    /// Docstring extracted from the first statement of the body if it is a
    /// bare string literal (`Stmt::Expr(Expr::Str(...))`), matching CPython's
    /// `co_consts[0]` / `__doc__` extraction.  `None` when no docstring
    /// is present.
    pub docstring: Option<String>,
    /// Shared docstring `Value` materialized once per `FnProto` and cloned via
    /// an O(1) refcount bump in `MakeFunction` (#4014), avoiding per-closure
    /// `String` allocation and matching CPython's `mk().__doc__ is mk().__doc__`
    /// identity.
    pub docstring_value: std::cell::OnceCell<pyrust_core::Value>,
    /// PEP 487 keyword argument names from the class header (e.g. `key` in
    /// `class Foo(Base, key=val)`).  Parallel to the kwarg value registers in
    /// `MakeClass` (`kwarg_base..kwarg_base+kwarg_n`).  Empty for functions.
    /// `SmallVec<[_; 2]>` avoids heap allocation for the typical case of
    /// zero to two keyword arguments in a class header.
    pub class_kwarg_names: SmallVec<[Symbol; 2]>,
    /// Capture plan for building the child's `closure_cells` in O(1) at
    /// `MakeFunction` / `MakeClass` time (1-to-1 parallel with
    /// `self.code.free_var_slots()`).
    pub closure_capture_map: SmallVec<[CaptureSource; 4]>,
}

impl std::ops::Deref for FnProto {
    type Target = FnColdMeta;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.cold_meta
    }
}

impl FnProto {
    /// Precompute an immutable `UserFunctionParams` slice when none of the
    /// prototype's parameters carry default expressions (#4134).
    pub fn compute_static_params(param_spec: &FnParamSpec) -> Option<UserFunctionParams> {
        if param_spec.has_default.iter().any(|&has_def| has_def) {
            return None;
        }
        let params: UserFunctionParams = (0..param_spec.names.len())
            .map(|i| UserFunctionParam {
                name: param_spec.names[i],
                default: None,
                is_args: param_spec.is_args[i],
                is_kwargs: param_spec.is_kwargs[i],
                is_keyword_only: param_spec.is_keyword_only[i],
                is_positional_only: param_spec.is_positional_only[i],
            })
            .collect();
        Some(params)
    }

    /// Precompute `UserFunction::memo_positional_parameter_count` from static
    /// parameter flags (#4134).
    pub fn compute_memo_positional_parameter_count(param_spec: &FnParamSpec) -> u16 {
        let mut positional_count = 0usize;
        for i in 0..param_spec.names.len() {
            if !param_spec.is_args[i] && !param_spec.is_kwargs[i] && !param_spec.is_keyword_only[i]
            {
                positional_count += 1;
            }
        }
        u16::try_from(positional_count).unwrap_or(u16::MAX)
    }

    /// Precompute `UserFunction::trampoline_arity` from static parameter flags
    /// and compiled `FnCode` metadata (#3159, #4134, #4144).
    ///
    /// - Plain positional-only / positional-or-keyword callees (no `*args`,
    ///   `**kwargs`, or keyword-only parameters) encode `n` (`< 0x8000`).
    /// - Positional `*args`-only callees (plain positional prefix `0..nfixed`
    ///   followed by `*args` as the last parameter) encode
    ///   `UserFunction::TRAMPOLINE_VARARGS_FLAG | nfixed`.
    /// - All other callees encode `UserFunction::TRAMPOLINE_INELIGIBLE`.
    pub fn compute_trampoline_arity(param_spec: &FnParamSpec, code: &FnCode) -> u16 {
        let n = param_spec.names.len();
        // A `global` declaration does not disqualify a callee (#3423): the
        // trampoline swaps in the callee's defining env and publishes its
        // function frame view exactly like a native call, which is all
        // `active_frame_declares_global` consults.
        if code.is_generator
            || code.is_coroutine
            || code.has_exc_handlers
            || code.has_own_cells()
            || n > code.num_regs as usize
        {
            return UserFunction::TRAMPOLINE_INELIGIBLE;
        }
        let has_non_plain_param = (0..n).any(|i| {
            param_spec.is_args[i] || param_spec.is_kwargs[i] || param_spec.is_keyword_only[i]
        });
        if !has_non_plain_param {
            u16::try_from(n)
                .ok()
                .filter(|&arity| arity < UserFunction::TRAMPOLINE_VARARGS_FLAG)
                .unwrap_or(UserFunction::TRAMPOLINE_INELIGIBLE)
        } else if n >= 1
            && param_spec.is_args[n - 1]
            && !(0..n - 1).any(|i| {
                param_spec.is_args[i] || param_spec.is_kwargs[i] || param_spec.is_keyword_only[i]
            })
        {
            let nfixed = n - 1;
            u16::try_from(nfixed)
                .ok()
                .filter(|&arity| arity < UserFunction::TRAMPOLINE_ARITY_MASK)
                .map_or(UserFunction::TRAMPOLINE_INELIGIBLE, |arity| {
                    UserFunction::TRAMPOLINE_VARARGS_FLAG | arity
                })
        } else {
            UserFunction::TRAMPOLINE_INELIGIBLE
        }
    }

    /// Recompute `trampoline_arity` after `self.code` is replaced by the
    /// optimizer (which computes the exact `has_exc_handlers` flag) and verify
    /// sequential `ParamBind::Reg(0..n)` parameter slots (#4144).
    #[inline]
    pub fn refresh_trampoline_arity(&mut self) {
        let n = self.param_spec.names.len();
        let sequential_reg_binds = self.param_binds.len() == n
            && self
                .param_binds
                .iter()
                .enumerate()
                .all(|(i, b)| *b == pyrust_core::ParamBind::Reg(i as u32));
        self.trampoline_arity = if sequential_reg_binds {
            Self::compute_trampoline_arity(&self.param_spec, &self.code)
        } else {
            UserFunction::TRAMPOLINE_INELIGIBLE
        };
    }

    /// Return the shared docstring `Value` for `MakeFunction` (`Value::none()`
    /// when no docstring is present). Materializes the `Value` once per
    /// `FnProto` so repeated closures share the same `str` object (#4014).
    #[inline]
    pub fn docstring_value(&self) -> pyrust_core::Value {
        let Some(doc) = self.docstring.as_ref() else {
            return pyrust_core::Value::none();
        };
        self.docstring_value
            .get_or_init(|| pyrust_core::Value::string(doc.clone()))
            .clone()
    }
}

/// Resolve each parameter's static bind target once at compile time
/// (issue #1918 / #452).  A parameter that is captured as a cell var binds
/// directly into `cells[cell_idx]` via `ParamBind::Cell(cell_idx)`; otherwise
/// it binds into its register slot; a parameter with no local slot (an unused
/// variadic placeholder) binds to nothing.
///
/// Mirrors the per-call decision the binding loop used to make, hoisted out of
/// the hot path so the call only does a direct `match` on the precomputed slot.
pub fn compute_param_binds(
    param_spec: &FnParamSpec,
    local_index: &HashMap<String, Reg>,
    own_cell_slots: &[CellSlotMeta],
) -> Vec<pyrust_core::ParamBind> {
    use pyrust_core::ParamBind;
    param_spec
        .names
        .iter()
        .map(|&name| {
            if let Some(cell_idx) = own_cell_slots.iter().position(|slot| slot.name == name) {
                ParamBind::Cell(cell_idx as u16)
            } else if let Some(&reg) = local_index.get(name.as_str()) {
                ParamBind::Reg(reg)
            } else {
                ParamBind::None
            }
        })
        .collect()
}

/// Resolve the self-reference register for recursive calls once at compile
/// time: the slot the function's own name binds to, unless that name is a cell
/// var or has no local register.
pub fn compute_self_bind(
    name: &str,
    local_index: &HashMap<String, Reg>,
    own_cell_slots: &[CellSlotMeta],
) -> Option<Reg> {
    if own_cell_slots.iter().any(|c| c.name.as_str() == name) {
        None
    } else {
        local_index.get(name).copied()
    }
}
