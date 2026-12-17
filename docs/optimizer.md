# PyRust Optimizer Architecture

PyRust optimizes every compiled `FnCode` (and recursively every nested `FnProto`) through a two-stage pipeline backed by a single exhaustive instruction-metadata table and structural invariant verifiers:

```text
  FnCode (from compiler)
    │
    ▼
  ┌─────────────────────────────────────────────────────────────────────┐
  │ Stage A: SSA Mid-Level IR (crates/pyrust/src/mir/)                  │
  │   lower_fncode_to_mir ─▶ verify_mir ─▶ run_mir_passes_with_ctx      │
  │   ─▶ verify_mir ─▶ lower_mir_to_fncode                              │
  └─────────────────────────────────────────────────────────────────────┘
    │  (optimized register bytecode + exact lineno/col tables)
    ▼
  ┌─────────────────────────────────────────────────────────────────────┐
  │ Stage B: Post-Lowering Bytecode Backend (crates/pyrust/src/optimizer)│
  │   BytecodeStream (lockstep lineno/col) + BytecodeCtx (cached CFG)   │
  │   ─▶ fusion / motion / cleanup / loop versioning / exc_table /      │
  │      for-loop rotation / pool compaction                            │
  │   ─▶ validate_bytecode_invariants (debug builds)                    │
  └─────────────────────────────────────────────────────────────────────┘
```

The pipeline is **single-shot**: if `optimize_fn_code` sees any late-stage guarded opcode (`is_late_stage_guard_insn`, e.g. when re-entering on a cached `FnCode`), it validates invariants (in debug builds) and returns the function unchanged.

---

## Single Source of Truth & Structural Verification

- **`crates/pyrust/src/bytecode/insn_meta.rs`**: Exhaustive, wildcard-free metadata for every `Insn` and `InsnDesc` variant (`for_each_read`, `for_each_write`, `insn_effects` / `InsnEffects`, `jump_offset`, pool-index visitors, descriptor tag checking). Adding a new opcode forces compile-time classification in one place instead of drifting across passes.
  - Shared by the bytecode optimizer (`optimizer/effects.rs`, `optimizer/register_analysis/`), MIR lowering (`mir/lower_bytecode/emit_ops.rs`), structural verification (`bytecode/validate.rs`), and the VM's dead-temporary safepoint table builder (`interpreter/runtime/vm/hooks.rs`, `FnCode::dead_temps`).
- **`crates/pyrust/src/mir/verify.rs` (`verify_mir`)**: Runs in debug builds both right after SSA construction and right after the MIR pass suite. Checks CFG/predecessor consistency, Cranelift-style block-parameter arity on every edge, single assignment, and dominance of all SSA uses.
- **`crates/pyrust/src/bytecode/validate.rs` (`validate_bytecode_invariants`)**: Runs in debug builds at the end of `optimize_fn_code` (zero release overhead). Verifies frame register bounds (`num_locals <= num_regs <= MAX_FRAME_REGS`), descriptor indices and variant tags, register bounds on every operand, jump-target and rotated-loop bounds, constant/name/cell/iter/proto pool indices, `lineno_table` / `col_table` / `exc_table` alignment, and reachable exception-handler stack balance.
- **`BytecodeCtx::debug_assert_consistent`**: In debug builds, verifies after each bytecode pass that cached CFG summaries (`is_jump_target`, `has_back_edges`, `has_uncond_back_edge`, `has_setup_except`, `has_except`, `has_multi_block`, `terminator_count`) and lazy `handler_stacks` match a fresh recomputation.

---

## Stage A: SSA MIR (`crates/pyrust/src/mir/`)

### 1. SSA Construction (`mir/ssa/`)

- `cfg.rs`: Builds basic blocks and compacts reachable blocks with exception nesting depth (`exc_depth`).
- `analysis.rs`: Computes `definitely_bound` and backward liveness dataflow, pins canonical named locals (`0..num_locals`) and exception-escaping temps, and places Cranelift-style block parameters (`MirBlock::params`) on dominance frontiers (`DominatorTree::dominance_frontiers`) only when a register is both live and definitely bound.
- `construct.rs` & `lift.rs`: Renames bytecode into SSA `MirOp`s (`Const`, `Copy`, `BinOp`, `UnaryOp`, `LoadLocal`/`StoreLocal`, `LoadGlobal`/`StoreGlobal`, `LoadCell`/`StoreCell`, `GetAttr`/`SetAttr`, `GetItem`/`SetItem`, `Call`, `BuildTuple`, `BuildList`, and typed `SideEffectInsn` for specialized Python 3.12 opcodes such as `CallMethod`, `Yield*`, `Unpack*`, `MakeFunction`, `MakeClass`). Flushes named-local SSA stacks across re-entrant ops whenever `aliased_locals` applies (module/class/exec frames).

### 2. Shared Analysis Cache (`MirPipelineCtx`)

`MirPipelineCtx` (`mir/passes/mod.rs`) caches:
- `MirFn::val_types` validity (initialized valid directly from SSA construction via `MirPipelineCtx::with_valid_types()`),
- lazy Reverse Postorder (`rpo`) traversal order,
- lazy `DominatorTree`, and
- CFG reachability (`cfg_pruned`).

Passes return fine-grained mutation flags (`PassChange { values_changed, cfg_changed }`) so non-mutating passes never trigger redundant type inference or dominator recomputation.

### 3. Ordered SSA MIR Passes (`run_mir_passes_with_ctx`)

| # | Pass | File | Responsibility |
|---|------|------|----------------|
| 1 | **SCCP** | `passes/sccp.rs` | Wegman–Zadeck Sparse Conditional Constant Propagation over the SSA lattice (`Top` / `Const(Value)` / `Bottom`). Evaluates `BinOp`, `UnaryOp`, and known-pure `str` `CallMethod` calls (`passes/str_method_fold.rs`, enforcing the 4 KiB expanding-method output cap and immutable-return guard), folds constant block parameters, simplifies constant `Branch` terminators, and prunes unreachable blocks. |
| 2 | **ConstFold #1** | `passes/const_fold.rs` | Single RPO scan folding `BinOp`, `UnaryOp`, pure `str` `CallMethod` calls (via `str_method_fold.rs`), and single-use literal `BuildTuple` (lengths `1..=16`, including `Ellipsis` and folded `str` method results such as `("a".upper(), "b".upper())`). Uses canonical `pyrust_core::NumericOps` / `compiler::fold_binop` (`i64` → `BigInt` overflow-safe). |
| 3 | **CopyProp #1** | `passes/copy_prop.rs` | Eliminates `MirOp::Copy` and trivial single-predecessor / identical-argument block parameters. |
| 4 | **Reassociate** | `passes/reassociate.rs` | Type-proven integer constant reassociation (`(x + c1) + c2 → x + (c1 + c2)`). |
| 5 | **ConstFold #2** | `passes/const_fold.rs` | Conditional re-fold (runs only if stages 2–4 mutated IR). |
| 6 | **Algebraic Simplify** | `passes/algebraic.rs` | Type-proven identities (`int`/`float`/`str`, e.g. `x + 0`, `x * 1`, `not (not b)` for proven `bool`) without altering Python dunder or `bool`-to-`int` semantics. |
| 7 | **CopyProp #2** | `passes/copy_prop.rs` | Conditional cleanup if Algebraic created copies or CopyProp #1 hit its round cap. |
| 8 | **CSE / GVN** | `passes/cse.rs` | Dominator-tree-scoped Global Value Numbering for proven-pure expressions. |
| 9 | **CopyProp #3** | `passes/copy_prop.rs` | Conditional cleanup if CSE created copies or prior CopyProp hit its cap. |
| 10 | **ConstBranchElim** | `passes/branch_elim.rs` | Replaces constant or degenerate (`then_bb == else_bb` with pure truthy cond) `Terminator::Branch` with `Terminator::Jump` and prunes unreachable blocks. |
| 11 | **DCE #1** | `passes/dce.rs` | Fixpoint elimination of dead pure SSA instructions and zero-use block parameters, maintaining `val_types` validity for surviving values. |
| 12 | **CopyProp #4** | `passes/copy_prop.rs` | Conditional cleanup if branch elimination or DCE removed CFG edges. |
| 13 | **DCE #2** | `passes/dce.rs` | Conditional cleanup if CopyProp #4 mutated IR or DCE #1 hit its cap. |
| 14 | **Post-DCE Tuple Cleanup** | `passes/const_fold.rs` + `passes/dce.rs` | Runs only if a `MirOp::BuildTuple` survives DCE; catches literal tuples whose element `use_count` dropped to `1` once DCE stripped dead block-parameter phis, then sweeps newly-dead element constants. |

### 4. Register Bytecode Lowering (`mir/lower_bytecode/`)

1. **`layout.rs` (`loop_aware_layout`)**: Dominator RPO block order placing every natural loop contiguously with loop exits after the loop body.
2. **`liveness.rs` & `coalesce.rs` & `regalloc.rs`**: Exact SSA liveness extended across loop back-edges, linear-scan temporary allocation (`num_locals..`), and zero-copy coalescing for canonical locals, `ForIter` loop targets, named-local phis, and dying `Call` callees.
3. **`de_ssa.rs`**: Cycle-safe parallel-copy sequentialization (`emit_parallel_copies`) and critical-edge trampolines for Cranelift block parameters.
4. **`emit.rs`, `emit_ops.rs`, `emit_term.rs`**:
   - **Multi-use `elided_const`**: Any `MirOp::Const` whose every SSA use is the RHS of a `MirOp::BinOp` (`lhs != rhs`) is omitted as a `LoadConst` and lowered directly into `BinOpConst` (or `BinOpImm` for `i16` in-place ints).
   - **Windowed emission & op-to-window retargeting (`try_emit_windowed_insn`, `emit_window_operands`)**: Retargets trailing single-use producers directly into contiguous scratch windows for `Call`, `CallMethod`, `CallKw`, `CallMethodKw`, `BuildTuple`, `BuildList`, `BuildDict`, etc., avoiding redundant `Move`s.
   - **`Call` base forwarding**: Forwards single-use call results directly from the call base slot into an immediately consuming instruction/branch when safe (respecting multi-use and `PopExcept` barriers).
   - Preserves exact per-instruction `lineno_table` and PEP 657 `col_table` spans.

---

## Stage B: Post-Lowering Bytecode Backend (`crates/pyrust/src/optimizer/`)

### Module Structure

```text
crates/pyrust/src/optimizer.rs
├── pipeline.rs, pipeline/driver.rs         # Top-level driver & ordered pass schedule
├── constant_folding.rs                     # jump_threading, comparison_jump_fusion,
│                                           # branch_folding, dead_code
├── control_flow.rs                         # compaction (BytecodeStream/SourceLocs),
│                                           # ctx (BytecodeCtx), exception_regions,
│                                           # exception_table, cross_jumping, string_concat,
│                                           # type_is_fusion, builtin_call_fusion,
│                                           # for_loop_rotation, fusion_common
├── effects.rs                              # Thin wrappers over bytecode::insn_meta
├── elimination.rs                          # dead_stores (cascading fixpoint DSE), pre/**
├── inlining.rs                             # leaf_binop (guarded leaf-call inlining)
├── loop_motion.rs                          # licm, peepholes (not_invert, exit_inline),
│                                           # int_loop_versioning/**
├── propagation.rs                          # copy, loop_inversion, backedge_threading,
│                                           # constant_pool (desc/const compaction, trivial_nop)
└── register_analysis.rs                    # reads, writes, liveness
```

### Lockstep Source Tracking & Cached CFG

- **`BytecodeStream` / `SourceLocs` (`control_flow/compaction.rs`)**: Carries dense per-PC `(linenos, cols)` vectors in lockstep with `Vec<Insn>` through every compaction and rewrite (`compact_with_locs`, `SourceLocsBuilder`), replacing the legacy post-hoc LCS source-table alignment.
- **`BytecodeCtx` (`control_flow/ctx.rs`)**: Caches linear-scan CFG summaries (`is_jump_target`, `has_back_edges`, `has_uncond_back_edge`, `has_setup_except`, `has_except`, `has_multi_block`, `terminator_count`) and lazily computes active exception-handler stacks (`handler_stacks`) across passes, invalidating only when a pass mutates control flow or instruction count.

### Ordered Bytecode Passes (`pipeline/driver.rs`)

| # | Pass | Responsibility |
|---|------|----------------|
| 1 | `pass_thread_jumps` | Flattens jump-to-jump chains to their final non-jump target. |
| 2 | `pass_cmpjump_fusion` (#1) | Fuses `BinOp` / `BinOpConst` comparison + `JumpIfFalse` / `JumpIfTrue` into `CmpJumpIf*` / `CmpJumpIf*Const`. |
| 3 | `pass_not_invert` | Absorbs `UnaryOp(Not)` into a following conditional jump by inverting branch sense. |
| 4 | `pass_cmpjump_fusion` (#2) | Fuses new `BinOp + JumpIf*` pairs exposed by `pass_not_invert`. |
| 5 | `pass_const_branch_elim` | Folds `LoadConst + JumpIf*` / `LoadConst + CmpJumpIf*Const` exposed by `not`-inversion or cmp-jump fusion into unconditional `Jump`s. |
| 6 | `pass_concat_merge` | Merges multi-operand string `+` chains into a single `Concat` instruction. |
| 7 | `pass_exit_inline` | Inlines tiny return/exit blocks reached by unconditional jumps to reduce branch traffic. |
| 8 | `pass_licm` | Hoists loop-invariant pure expressions and guards out of natural loops. |
| 9 | `pass_pre` | Partial Redundancy Elimination across diamonds and loops (`elimination/pre/`). |
| 10 | `pass_dead_code` | Removes unreachable instructions via CFG BFS (respecting exception handler targets). |
| 11 | `pass_dead_store_elim` (#1) | Single-invocation cascading fixpoint dead-store elimination for dead temp `LoadConst` / `LoadNone` / `Move` chains (enforcing `move_src_initialized` so `UnboundLocalError` is never elided). |
| 12 | `pass_cross_jump` | Tail-merges identical block suffixes while preserving exception regions, lines, and PEP 657 carets. |
| 13 | `pass_copy_prop_tracked` | Propagates remaining post-lowering `Move` aliases within basic blocks and reports whether any substitution occurred. |
| 14 | `pass_dead_store_elim` (#2) | Conditional cleanup run only if `pass_cross_jump` or `pass_copy_prop_tracked` mutated the stream. |
| 15 | `pass_thread_loop_exit_backedges` | Closes `while True:` loops with top/bottom `break` checks into a single conditional back-edge. |
| 16 | `pass_loop_inversion` | Converts top-tested `while` loops into guard + bottom-tested loops. |
| 17 | `pass_trivial_nop` | Removes zero-offset `Jump(0)` and self-copy `Move(r, r)` residue. |
| 18 | `pass_inline_leaf_binop` | Guarded inlining of trivial leaf binary-op functions (`CallInlineBinOp`). |
| 19 | `pass_int_loop_version` | Specializes hot integer-arithmetic loops and closed-form recurrences with guarded fast paths and deopt fallbacks (`loop_motion/int_loop_versioning/`). |
| 20 | `build_exc_table_with_locs` | Builds the CPython 3.11-style zero-cost per-PC `exc_table` from balanced `SetupExcept`/`PopExcept` regions and strips those block-setup instructions in lockstep with `locs`. |
| 21 | `pass_type_is_fusion` | Fuses `type(arg) is T` / `type(arg) is not T` global checks into guarded single instructions. |
| 22 | `pass_builtin_call_fusion` | Fuses guarded global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`, `chr`, `str`) and `isinstance(x, T0)` / `isinstance(x, (T0, T1))`. |
| 23 | `pass_rotate_for_loops` | Rewrites `for`-loop bottom `Jump`s in place into `ForIterBack` when sharing the header's exception handler (guarded by `has_uncond_back_edge` and no dynamic-except bail). |
| 24 | `pass_compact_descs` & `pass_compact_consts` & `intern_const_pool` | Compacts unused descriptors and constants, renumbers pool indices, and deduplicates scalar constants. |

---

## Division of Responsibilities: MIR vs. Bytecode

- **SSA MIR owns semantic, dataflow, and constant optimizations**: SCCP, arithmetic/unary/pure-`str`-method/constant-tuple folding, type-proven algebraic simplification, constant reassociation, dominator-scoped CSE/GVN, dead-branch/dead-SSA elimination, constant-RHS `BinOpConst`/`BinOpImm` selection (`elided_const`), register allocation, coalescing, and windowed operand placement.
  - Legacy bytecode passes empirically proven 100% shadowed by MIR (`pass_str_method_const_fold`, `pass_fold_const_tuple`, `pass_binop_const_fusion`, `pass_const_reg_prop`) have been retired.
- **The bytecode backend owns VM-opcode specialization, late-stage guarded speculation, and physical layout**: fused VM super-instructions (`CmpJumpIf*`, `Concat`, `CallInlineBinOp`, `TypeIsGlobal*`, fused unary builtins/`isinstance`), loop shape transforms (`pass_licm`, `pass_pre`, `pass_cross_jump`, `pass_loop_inversion`, `pass_int_loop_version`, `pass_rotate_for_loops`), zero-cost `exc_table` construction, and final pool compaction.
- **Safety invariants across both stages**:
  - Named locals (`0..num_locals`) are never assumed immutable across re-entrant Python operations (`SyncModuleGlobal`, protocol dunders, namespace mirrors).
  - Expanding `str` method constant folding enforces a strict 4 KiB output cap so untaken/dynamic branches never allocate huge compile-time constants.
  - `pass_dead_store_elim` removes a dead `Move(dst, src)` only when `src` is proven initialized in the same basic block, preserving `UnboundLocalError`.
