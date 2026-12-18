//! Bytecode data-model facade.
//!
//! Ownership follows independent reasons to change: `function` owns function
//! prototypes and parameter plans, `instruction` owns register operands and
//! opcodes, `cache` owns bytecode-local specialization state, and `code`
//! owns compiled code objects plus source/traceback provenance. Cross-boundary
//! API remains explicit here so callers keep the existing `crate::bytecode`
//! paths without flattening the child modules internally.

mod cache;
mod code;
mod function;
pub(crate) mod insn_meta;
mod instruction;
#[cfg(any(debug_assertions, test))]
pub(crate) mod validate;

pub use cache::{
    AttrCacheEntry, InlinePropGetter, KW_SLOT_VARKW, KwCallCacheEntry, KwCallExArgsCache,
    KwCallExSimpleCache, KwCallSimpleCache, KwCallVariadicCache, NativeClassMethodCacheEntry,
    NativeSlotRead, NativeSlotUnset, PolyAttrStorage, PropertyGetCacheEntry,
    SetInstanceAttrCacheEntry, SlotAttrCacheEntry, SlotAttrStorage, TupleItemCacheEntry,
};
pub(crate) use cache::{
    AttrCacheReceiver, BINOP_SPEC_THRESHOLD, BinOpCacheEntry, BinopTypeTag,
    BuiltinMethodCacheEntry, DefaultDictSubscriptHit, GlobalCacheEntry, GlobalStoreCacheEntry,
    ModuleCallTarget, NativeComparisonDispatch, NativeComparisonHit, NativeMethodCacheEntry,
    SiteCache, SparsePcCache, SuperMethodProbe, SuperMethodSite, UserDunderCacheEntry,
    UserDunderHit, UserDunderOperand, class_metaclass_ptr, global_cache_interest_mask,
    is_attr_cache_site, is_builtin_method_cache_site, is_call_builtin_cache_site,
    is_user_dunder_cache_site,
};
pub use code::FnCode;
pub(crate) use code::{
    ColTable, EXC_NO_HANDLER, LinenoTable, MAX_FRAME_REGS, ReleaseHint, SafepointTable,
    intern_const_pool, python_visible_consts,
};
pub use function::{
    CaptureSource, CellSlotMeta, CellVar, FnParamSpec, FnProto, compute_param_binds,
    compute_self_bind,
};
pub(crate) use instruction::push_desc;
pub use instruction::{
    CallExArgsDesc, CallInlineBinOpDesc, CallMethodExpandedDesc, CallMethodKwDesc,
    CallSuperMethodDesc, DescIdx, DictGetAddStoreDesc, DictKeyKindHint, DictMergeKwCallDesc, Insn,
    InsnDesc, IntRangeExactGuard, KwCallName, ListExtendCallDesc, MakeClassDesc, MakeFunctionDesc,
    MatchClassPositionalDesc, MatchExceptStarDesc, NO_ARGS_SPLAT, NO_ASSERT_MSG, NO_CLASS_LOCAL,
    NO_KWARGS, NO_METACLASS, Reg, SetItemKwCallDesc,
};

#[cfg(test)]
mod ownership_tests {
    const CHILD_MODULES: &[(&str, &str, &str)] = &[
        (
            "function",
            include_str!("bytecode/function.rs"),
            "pub struct FnProto",
        ),
        (
            "instruction",
            include_str!("bytecode/instruction.rs"),
            "pub enum Insn",
        ),
        (
            "insn_meta",
            include_str!("bytecode/insn_meta.rs"),
            "pub(crate) struct InsnEffects",
        ),
        (
            "validate",
            include_str!("bytecode/validate.rs"),
            "pub(crate) fn validate_bytecode_invariants",
        ),
        (
            "code",
            include_str!("bytecode/code.rs"),
            "pub struct FnCode",
        ),
    ];

    const CACHE_FACADE: &str = include_str!("bytecode/cache.rs");
    const CACHE_CHILD_MODULES: &[(&str, &str, &str)] = &[
        (
            "attr",
            include_str!("bytecode/cache/attr.rs"),
            "pub enum AttrCacheEntry",
        ),
        (
            "kw_call",
            include_str!("bytecode/cache/kw_call.rs"),
            "pub enum KwCallCacheEntry",
        ),
        (
            "binop",
            include_str!("bytecode/cache/binop.rs"),
            "pub(crate) enum BinOpCacheEntry",
        ),
        (
            "global",
            include_str!("bytecode/cache/global.rs"),
            "pub(crate) enum GlobalCacheEntry",
        ),
        (
            "tests",
            include_str!("bytecode/cache/tests.rs"),
            "fn global_cache_entries_guard_namespace_and_shared_module_mutation",
        ),
    ];

    #[test]
    fn child_modules_keep_explicit_ownership_boundaries() {
        for (module, source, owned_item) in CHILD_MODULES {
            assert!(
                source.contains(owned_item),
                "bytecode::{module} must continue to own {owned_item}"
            );
            assert!(
                !source.contains("::*"),
                "bytecode::{module} must use explicit imports and re-exports"
            );
            assert!(
                !source.contains("include!("),
                "bytecode::{module} must remain a real Rust module, not an include fragment"
            );
        }
    }

    #[test]
    fn cache_facade_uses_real_children_and_explicit_reexports() {
        // `include_str!` embeds the checkout's line endings, so a CRLF
        // working copy (Windows CI) must not fail the multi-line pattern.
        let cache_facade = CACHE_FACADE.replace("\r\n", "\n");
        for declaration in [
            "mod attr;",
            "mod binop;",
            "mod global;",
            "mod kw_call;",
            "#[cfg(test)]\nmod tests;",
        ] {
            assert!(
                cache_facade.contains(declaration),
                "bytecode::cache facade must declare the real child module: {declaration}"
            );
        }
        for reexport in [
            "pub use attr::AttrCacheEntry;",
            "pub(crate) use binop::{BINOP_SPEC_THRESHOLD, BinOpCacheEntry, BinopTypeTag};",
            "pub(crate) use global::{GlobalCacheEntry, global_cache_interest_mask};",
            "pub use kw_call::KwCallCacheEntry;",
        ] {
            assert!(
                CACHE_FACADE.contains(reexport),
                "bytecode::cache facade must retain the explicit re-export: {reexport}"
            );
        }
        for declaration in [
            "pub enum AttrCacheEntry",
            "pub enum KwCallCacheEntry",
            "pub(crate) enum BinOpCacheEntry",
            "pub(crate) enum GlobalCacheEntry",
        ] {
            assert!(
                !CACHE_FACADE.contains(declaration),
                "cache protocol declarations belong to real child modules: {declaration}"
            );
        }
        assert!(
            !CACHE_FACADE.contains("::*"),
            "bytecode::cache facade must use explicit re-exports"
        );
        assert!(
            !CACHE_FACADE.contains("include!("),
            "bytecode::cache facade must declare real Rust child modules"
        );

        for (module, source, owned_item) in CACHE_CHILD_MODULES {
            assert!(
                source.contains(owned_item),
                "bytecode::cache::{module} must continue to own {owned_item}"
            );
            assert!(
                !source.contains("::*"),
                "bytecode::cache::{module} must use explicit imports"
            );
            assert!(
                !source.contains("include!("),
                "bytecode::cache::{module} must remain a real Rust module"
            );
        }
    }

    #[test]
    fn fn_code_keeps_one_final_resolution_cache_per_global_name() {
        let source = include_str!("bytecode/code.rs");
        assert!(
            source.contains("pub(crate) global_cache: RefCell<Vec<GlobalCacheEntry>>"),
            "FnCode must retain the unified per-name LoadGlobal cache"
        );
        assert!(
            !source.contains("pub(crate) builtin_cache:"),
            "builtin fallback is a GlobalCacheEntry variant, not a parallel cache"
        );
    }
}
