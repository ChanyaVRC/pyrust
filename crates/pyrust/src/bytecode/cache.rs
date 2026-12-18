//! Bytecode-owned inline-cache protocols and their explicit public surface.

mod attr;
mod binop;
mod builtin_method;
mod global;
mod kw_call;
mod storage;
mod super_method;
mod user_dunder;

pub use attr::AttrCacheEntry;
pub(crate) use attr::{AttrCacheReceiver, ModuleCallTarget, class_metaclass_ptr};
pub use attr::{
    InlinePropGetter, NativeClassMethodCacheEntry, NativeSlotRead, NativeSlotUnset,
    PolyAttrStorage, PropertyGetCacheEntry, SetInstanceAttrCacheEntry, SlotAttrCacheEntry,
    SlotAttrStorage, TupleItemCacheEntry,
};
pub(crate) use binop::{BINOP_SPEC_THRESHOLD, BinOpCacheEntry, BinopTypeTag};
pub(crate) use builtin_method::{
    BuiltinMethodCacheEntry, NativeMethodCacheEntry, is_builtin_method_cache_site,
};
pub(crate) use global::GlobalStoreCacheEntry;
pub(crate) use global::{GlobalCacheEntry, global_cache_interest_mask};
pub use kw_call::KwCallCacheEntry;
pub use kw_call::{
    KW_SLOT_VARKW, KwCallExArgsCache, KwCallExSimpleCache, KwCallSimpleCache, KwCallVariadicCache,
};
pub(crate) use storage::{
    SiteCache, SparsePcCache, is_attr_cache_site, is_call_builtin_cache_site,
};
pub(crate) use super_method::{SuperMethodProbe, SuperMethodSite};
pub(crate) use user_dunder::{
    DefaultDictSubscriptHit, NativeComparisonDispatch, NativeComparisonHit, UserDunderCacheEntry,
    UserDunderHit, UserDunderOperand, is_user_dunder_cache_site,
};

#[cfg(test)]
mod tests;
