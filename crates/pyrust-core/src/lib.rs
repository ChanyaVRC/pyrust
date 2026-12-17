//! Shared runtime object model for PyRust.
//!
//! The crate root is intentionally only a public facade.  Implementation
//! details live in responsibility-oriented Rust modules so adding a private
//! helper to one domain does not silently make it available to every other
//! domain.

#[path = "core/arguments.rs"]
mod arguments;
#[path = "core/class_epoch.rs"]
mod class_epoch;
#[path = "core/cycle_guards.rs"]
mod cycle_guards;
#[path = "core/environment.rs"]
mod environment;
#[path = "core/error_macros.rs"]
mod error_macros;
#[path = "core/errors.rs"]
mod errors;
#[path = "core/gc_collect.rs"]
mod gc_collect;
#[path = "core/gc_registry.rs"]
mod gc_registry;
#[path = "core/gc_traverse.rs"]
mod gc_traverse;
#[path = "core/gil_tls.rs"]
mod gil_tls;
#[path = "core/numeric_ops/mod.rs"]
mod numeric_ops;
#[path = "core/object_identity.rs"]
mod object_identity;
#[path = "core/object_model.rs"]
mod object_model;
#[path = "core/pool.rs"]
mod pool;
#[path = "core/string_interning.rs"]
mod string_interning;
#[path = "core/symbol.rs"]
mod symbol;
#[path = "core/traceback.rs"]
mod traceback;

pub use arguments::{
    expect_arg_count, extract_fill_char, extract_int, extract_optional_int, extract_optional_str,
    extract_str,
};
pub use class_epoch::{
    bump_class_epoch, class_cache_stamp, class_cache_stamp_matches, class_epoch,
};
pub use cycle_guards::{CycleGuard, enter_repr_cycle_guard};
pub use environment::{
    BuiltinsCaptureCache, CellSlot, EnvRef, EnvValues, Environment, EnvironmentStorage, NameSet,
    NamespaceFastLocalCacheSource, NamespaceMirrorGuard, NamespaceStoreOutcome, NamespaceStoreSlot,
    is_function_capture_key, namespace_name_interest_mask,
};
pub use errors::{
    PyError, PyErrorKind, Result, SyntaxErrorInfo, SyntaxErrorPending, SyntaxTextRule,
    crt_strerror, errno_to_oserror_class, winerror_to_errno,
};
pub use gc_collect::{
    GcCollectOptions, GcCollectReport, GcCollection, gc_collect, gc_collect_begin,
    gc_collect_in_guard,
};
pub use gc_registry::{
    GC_GENERATIONS, GC_PERMANENT_GENERATION, GcCollectingGuard, GcKind, GcLink, GcOwnedLink,
    GcTracked, gc_collection_pending, gc_enter_collecting, gc_freeze, gc_freeze_count,
    gc_full_collection_allowed, gc_generation_len, gc_promote_survivors, gc_registry_poisoned,
    gc_set_enabled, gc_set_threshold0, gc_take_collection_pending, gc_threshold0, gc_track,
    gc_track_returns_pending, gc_tracked_count, gc_unfreeze, gc_young_count,
};
pub use gc_traverse::{
    GcEdgeSink, GcNodeKey, GcNodeKind, GcNodeRef, GcTraverse, GcVisitor, GeneratorGcHooks,
    install_generator_gc_hooks,
};
pub use gil_tls::{
    GilLocalKey, GilTlsGuard, HotTlsOwner, HotTlsState, active_tls, home_tls_owner, try_active_tls,
};
pub use numeric_ops::{
    NumericBinOp, NumericCmpOp, NumericOps, NumericSlot, NumericUnaryOp, bigint_divmod_floor,
    bigint_float_cmp, bigint_float_eq, bigint_to_float_or_overflow, dispatch_numeric_binop,
    dispatch_numeric_bool, dispatch_numeric_compare, dispatch_numeric_unary, float_divmod,
    int_float_cmp, int_float_eq, int_pow_promoting, numeric_eq, numeric_partial_cmp, py_mod_i64,
    value_from_bigint, value_to_bigint,
};
pub use object_model::{
    BigRangeData, BuiltinCallablePresentation, BuiltinCallablePresentationProvider,
    BuiltinRegistry, BuiltinState, BuiltinTypeClassTag, BuiltinTypeOps, BytesData,
    CachedConstructionPlan, CanonicalClassTag, CollectionMutationState, CompareValuesFn,
    DefaultsOverride, FilesystemModuleNamespace, FnColdMeta, FnNameOverrides, FrozenSetKey,
    GeneratorCell, GeneratorKind, GeneratorNames, INT_MAX_STR_DIGITS_DEFAULT,
    INT_MAX_STR_DIGITS_MIN, InlineNativeLoopStepFn, InlineNativeStateOps, InlineOpsCell,
    InlineOpsStateRc, InstanceAttrs, IntMaxStrDigitsGuard, IterValuesFn, LazyModuleAttrInit,
    LazyModuleAttrSource, LazyModuleSlotVisitor, ListInner, MemberSlotId, ModuleAttrs,
    ModuleMutationState, NativeLoopStep, NativeLoopStepFn, NativeStatePayload, Opaque, ParamBind,
    PendingAnnotations, PreMutationKeysWatch, PyBigInt, PyBigIntSign, PyClass, PyDict, PyHasher,
    PyInstance, PyKey, PyKeyHasher, PyModule, PyPow, PySet, PySetProbeSnapshot, PyToPrimitive,
    PyZero, SetInner, SortKind, StrKey, StrSegment, StrSegments, StringSlicer, TupleInner,
    UserFunction, UserFunctionAnnotations, UserFunctionDefaults, UserFunctionKind,
    UserFunctionParam, UserFunctionParams, Value, ValueKeyRef, ValueKind, WeakTarget,
    WeakValueCache, arm_finalizers, bigint_str_digits_exceed_limit, bigrange_eq, bigrange_len,
    builtin_callable_presentation, builtin_layout_type_name, builtin_ops_is, builtin_type_name,
    cesu8_codepoints, cesu8_encode_codepoint, cesu8_next_codepoint, cesu8_prev_codepoint,
    check_int_parse_digits, check_int_str_conversion, class_chain_contains_builtin_exception,
    class_chain_contains_exception, classify_sort, compare_values_via_registry, cp_is_printable,
    dict_iteration_mutation_state, dict_iteration_mutation_state_borrowed, disarm_finalizers,
    error_type_name, finalizers_armed, find_existing_plain_ref, format_unicode_decode_str,
    format_unicode_encode_str, format_unicode_translate_str, gc_generation_payload_addrs,
    gc_generation_values, gc_traverse_value_referents, gc_value_node, gc_value_payload_addr,
    get_int_max_str_digits, get_weakref_count, get_weakrefs, has_live_weakref_callbacks,
    has_live_weakrefs, has_pending_finalizers, has_pending_hook_work,
    has_pending_weakref_callbacks, hash_secret, hash_secret_from_seed,
    i64_range_native_cursor_safe, install_builtin_callable_presentation_provider,
    install_builtin_registry, install_compare_values, install_iter_values,
    int_max_str_digits_format_error, int_str_base_is_exempt, intern_attr_key,
    is_exact_memory_stream_without_finalizer, is_exception_instance, is_value_weakly_referenced,
    iter_values_via_registry, key_repr, live_finalizable_instances, lookup_builtin_ops,
    map_str_segments, next_fn_id, note_finalizable_instance, push_codepoint, py_hash_bytes,
    py_hash_ellipsis, py_hash_nan, py_hash_none, py_hash_not_implemented, py_hash_pykey,
    py_hash_str, py_value_display_name, queue_object_finalizer, range_len, register_weakref,
    release_finalizable_instance, scoped_int_max_str_digits, set_hash_secret,
    set_int_max_str_digits, siphash13_keyed, sort_float_order, str_codepoint_count,
    str_codepoint_offset, str_codepoint_prefix, str_has_surrogates, str_segments,
    take_pending_finalizers, take_pending_weakref_callbacks, unregister_weakref,
    value_may_exceed_int_str_limit, weakref_target_addr,
};
pub use string_interning::{intern_string, intern_string_value, interned_string_count};
pub use symbol::Symbol;
pub use traceback::{
    FrameGlobals, FrameInfo, captured_error_frames_len, clone_captured_error_frames,
    compute_best_suggestion, format_traceback, format_traceback_with_carets,
    get_current_vm_col_span, get_current_vm_line, get_current_vm_pc, levenshtein_chars,
    record_traceback_frame, recycle_captured_error_frames, reset_captured_error_frames,
    reset_current_vm_line, restore_captured_error_frames, set_current_vm_col_span,
    set_current_vm_line, set_current_vm_pc, take_captured_error_frames,
};

#[cfg(test)]
#[path = "core/ownership_tests.rs"]
mod ownership_tests;
