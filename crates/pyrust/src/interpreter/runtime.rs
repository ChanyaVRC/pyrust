// Runtime domain boundaries are documented in `runtime/ARCHITECTURE.md`.

mod program_execution {
    use super::{
        CallDepthGuard, CellSlice, CellsBuf, EnvRef, Environment, ExpandedCallArg, HashMap,
        IntMaxStrDigitsExecutionGuard, Interpreter, PyDict, PyError, PyKey, Rc, RegSlice, RegsBuf,
        Result, Stmt, StrKey, Value, ValueKind, VmFrameView, cached_builtins_module,
        chained_exc_frames, exception_str_with_dispatch, format_exc_chain_prefix,
        format_exception_group_traceback, intern_string, is_exception_group_value, module_env,
        render_instance_repr, smallvec,
    };
    include!("runtime/program_execution.rs");
}
pub(crate) use program_execution::{
    NameModeProgram, incomplete_input_error, is_incomplete_input, lex_parse_to_exc,
    needs_implied_dedent, resolve_compile_error, resolve_compile_stage, resolve_frame_source_line,
    unclosed_block_error,
};

mod value_protocols {
    use super::{
        ExpandedCallArg, Interpreter, PyError, PyInstance, Rc, RefCell, Result, Value, ValueKind,
        builtin_data_backing, class_is_subclass_of, compare_values, compare_values_with_op,
        effective_builtin_receiver, invoke_class_method, lookup_class_attr,
        metaclass_dunder_for_call, value_type_name_str,
    };
    include!("runtime/value_protocols.rs");
}
pub(crate) use value_protocols::{
    BUF_FULL_RO, acquire_buffer_view, acquire_writable_buffer, coerce_numeric,
    coerce_subclass_backing, extract_buffer_bytes, is_primitive_builtin_slot,
    lookup_value_special_method, normalize_complex_slot_result, normalize_float_slot_result,
    normalize_int_slot_result, release_memoryview_with_interp, slot_is_callable,
    slot_is_descriptor, slot_is_dispatchable, slot_supports_descriptor_get,
    try_extract_buffer_bytes, try_extract_simple_buffer_bytes,
};
use value_protocols::{
    OperatorCachePlan, OperatorDunderPlan, coerce_operand_backing, defaultdict_setitem_cache_plan,
    is_not_implemented, operator_dunder_cache_plan,
};

mod formatting {
    use super::{
        ExpandedCallArg, HashMap, Interpreter, PyBigInt, PyClass, PyError, PyInstance, PyKey, Rc,
        RefCell, Result, Value, ValueKind, ascii_repr_interp, bigint_to_float_or_overflow,
        builtin_data_backing, effective_builtin_receiver, exception_str_with_dispatch,
        extract_str_value, find_immutable_primitive_base, float_to_bigint, full_type_name_str,
        intern_string, invoke_class_method, is_exception_class, is_percent_format_mapping,
        is_str_or_str_subclass, lookup_class_attr, lookup_class_attr_owner,
        lookup_value_special_method, metaclass_dunder_for_call, native_iterator_class,
        normalize_float_slot_result, object_class_singleton, render_instance_repr,
        try_value_to_float, value_type_name_str,
    };
    include!("runtime/formatting.rs");
}
pub(crate) use formatting::{
    CallBuiltinCacheEntry, FmtSpecCacheEntry, apply_format_spec, apply_format_spec_named,
    format_bin_i64, format_oct_i64, render_builtin_subclass_repr, render_instance_str,
    render_key_repr, render_value_repr,
};
use formatting::{format_dunder_owner, format_dunder_spec_arg};

mod exceptions {
    use super::{
        ExcClassKinds, ExpandedCallArg, Interpreter, PyClass, PyError, PyInstance, PyToPrimitive,
        Rc, RefCell, Result, Value, ValueKind, builtin_data_backing, canonical_class_by_tag,
        class_is_builtin_exception_subclass, class_is_subclass_of, classify_exception_class,
        exception_keyword_schema, instantiate_attribute_error,
        instantiate_base_layout_exception_expanded,
        instantiate_base_layout_exception_returning_pending, instantiate_exception,
        instantiate_exception_with_arg, instantiate_import_error, instantiate_name_error,
        instantiate_os_error, instantiate_unicode_decode_error, instantiate_unicode_encode_error,
        instantiate_unparsed_os_error, invoke_class_method, is_exception_class,
        is_stop_iteration_error, lookup_class_attr, lookup_exc_class, lookup_value_special_method,
        oserror_parse_constructor_args, oserror_uses_init, parse_exception_keywords,
        reject_keyword_args_expanded, render_key_repr, render_value_repr,
        try_instantiate_exception_with_kinds, value_to_bigint, value_type_name_str,
    };
    include!("runtime/exceptions.rs");
}
use exceptions::{
    ExceptionSlotPolicy, exception_native_field_get, exception_native_field_store,
    exception_slot_policy, render_instance_repr,
};
pub(crate) use exceptions::{
    ascii_repr_interp, exception_repr_with_dispatch, exception_str_with_dispatch,
    is_sequence_iter_terminator,
};

mod call_state {
    use super::{Cell, Interpreter};
    include!("runtime/call_state.rs");
}
use call_state::{
    CallDepthGuard, IntMaxStrDigitsExecutionGuard, call_depth, call_depth_cell, max_call_depth,
};
pub(crate) use call_state::{
    get_call_depth, get_int_max_str_digits, get_recursion_limit, set_int_max_str_digits,
    set_recursion_limit,
};

fn enter_int_max_str_digits_guard(
    interpreter: &Interpreter,
) -> call_state::IntMaxStrDigitsExecutionGuard {
    IntMaxStrDigitsExecutionGuard::enter(interpreter)
}

/// Tells whether a class is a layout of the C-API layer (a `PyType_FromSpec`
/// type): such a class is never layout-compatible with a Python one. The C-API
/// layer registers it (the runtime may not depend on `builtin_modules`).
#[cfg(feature = "capi")]
pub(crate) static FOREIGN_LAYOUT_ANCHOR: std::sync::OnceLock<ClassPredicate> =
    std::sync::OnceLock::new();

#[cfg(feature = "capi")]
type ClassPredicate = fn(&Rc<RefCell<PyClass>>) -> bool;

#[path = "runtime/threading_rt.rs"]
pub(crate) mod threading_rt;
#[cfg(feature = "capi")]
pub(crate) use threading_rt::SavedGil;
pub(crate) use threading_rt::{
    GilState, NativeLock, current_os_native_id, current_os_thread_ident,
    current_thread_is_daemon_worker,
};

mod calls {
    use super::classes::{PrimitiveLayout, classify_primitive_layout, primitive_layout_for_class};
    use super::execution::{
        VM_HOOK_FINALIZER_ARMED, VM_HOOK_FRAME_EVENTS, VM_HOOK_PROFILE, VM_HOOK_SAFEPOINT, vm_read,
    };
    use super::{
        CallDepthGuard, CellSlice, CellsBuf, ExpandedArgBuf, ExpandedCallArg, FnCode,
        GeneratorFrame, GeneratorKind, InstanceAttrs, Interpreter, PyClass, PyDict, PyError,
        PyInstance, PyKey, Rc, RefCell, RegSlice, RegsBuf, Result, UserFunction, Value, ValueKind,
        VmFrameView, allocate_frame_cells, bind_class_level_method_wrapper, call_depth,
        call_descriptor_get, call_slot_value_unbound, class_chain_new_slot_wrapped,
        class_is_subclass_of, classify_exception_class, instantiate_base_layout_exception_expanded,
        instantiate_base_layout_exception_returning_pending,
        instantiate_stop_iteration_exception_expanded,
        instantiate_stop_iteration_exception_returning_pending, invoke_class_method,
        is_primitive_class, lookup_class_attr, mapping_entries_for_expansion, max_call_depth,
        object_class_singleton, slot_is_descriptor, smallvec, type_class_singleton,
        value_type_name_str,
    };
    include!("runtime/calls.rs");
}
use calls::{
    KwCallMappingMerge, callable_error_name, duplicate_keyword_error,
    keyword_mapping_operand_error, star_operand_error,
};
pub(crate) use calls::{
    NativeInitPlan, PlainClassPlan, install_native_init_fast, install_native_init_planner,
    install_native_new_fast, install_native_new_kw_fast,
};

mod call_dispatch {
    use super::{
        ExpandedCallArg, Interpreter, Rc, Result, Value, ValueKind, invoke_class_method,
        lookup_class_attr, primitive_class_dispatch,
    };
    include!("runtime/call_dispatch.rs");
}

mod classes {
    use super::{
        ActiveClassAnnotationScopes, CellSlice, CellsBuf, EnvRef, Environment, ExpandedArgBuf,
        ExpandedCallArg, FrameKind, HashMap, HashSet, IndexMap, Interpreter, PrimitiveClassKind,
        PyClass, PyDict, PyError, PyKey, Rc, RefCell, RegSlice, RegsBuf, Result, UserFunction,
        UserFunctionParam, Value, ValueKind, VmFrameView, Weak, class_is_subclass_of,
        class_mro_items, invoke_class_method, lookup_class_attr, make_instance_layout_descriptor,
        make_slot_member_descriptor, metaclass_of, object_class_singleton, primitive_class_kind,
        smallvec, type_class_singleton, value_class, value_type_name_str, vm_read,
    };
    include!("runtime/classes.rs");
}
pub(crate) use classes::{
    install_generic_subclass_hook, install_typing_union_hook, typing_union_hook,
};

mod builtin_methods {
    use super::collection_ops::{
        SetOp, dict_entries_from_value, is_set_comparison_operand, set_binary_op,
        set_has_object_key, set_items_from_value, set_subset_cmp,
        value_iterable_needs_runtime_key_semantics,
    };
    use super::execution::VM_HOOK_PROFILE;
    use super::{
        AnextAwaitable, AsyncGenASend, BinaryOp, CanonicalSlot, ExpandedArgBuf, ExpandedCallArg,
        GeneratorKind, GetItemIter, IndexMap, Interpreter, IteratorPickleSurface, NativeIterFrame,
        NativeIteratorClass, PrimitiveClassKind, PrintOptions, PyBigInt, PyClass, PyDict, PyError,
        PyInstance, PyKey, PySet, PyToPrimitive, Rc, RefCell, RegSlice, Result, Value, ValueKind,
        apply_format_spec, apply_format_spec_named, bind_class_level_method_wrapper,
        builtin_data_backing, builtin_iterator_has_length_hint, builtin_iterator_pickle_surface,
        c3_linearize_classes, call_bytes_method_coerced_prevalidated, call_module_init,
        call_module_repr, canonical_class_by_tag, class_descriptor_display_name,
        class_direct_subclasses, class_has_builtin_type_metadata, class_is_subclass_of,
        class_mro_items, class_suppresses_instance_dict, coerce_bytes_join_item,
        coerce_bytes_subclass_arg, coerce_bytes_subclass_join_iterable,
        coerce_bytes_subclass_method_args, coerce_bytes_subclass_method_kwargs,
        coerce_str_subclass_arg, coerce_str_subclass_join_iterable,
        coerce_str_subclass_method_args, coerce_subclass_backing, dict_view_class_by_name,
        dispatch_property_method, effective_builtin_receiver, eval_builtin_unary,
        extract_optional_string, format_dunder_owner, format_dunder_spec_arg, full_type_name_str,
        generic_alias_class_singleton, hash_value_with_interp, invoke_class_method,
        is_getitem_iterator, is_mutable_container_builtin_type_name,
        is_ordered_dict_class_or_subclass, is_primitive_class, is_reversed_iterator,
        is_subclassable_builtin_type_name, is_unhashable_builtin_type_name, lookup_class_attr,
        make_iterator, native_iterator_class, native_iterator_object_method_arity,
        object_class_singleton, object_method_arity_error, ordered_dict_owner,
        primitive_class_by_name, primitive_class_kind, reject_keyword_args_expanded,
        render_builtin_subclass_repr, render_instance_repr, type_class_singleton, value_class,
        value_from_bigint, value_is_canonical_slot, value_to_bigint, value_type_name_str,
        values_are_identical,
    };
    include!("runtime/builtin_methods.rs");
}
pub(crate) use builtin_methods::{
    DirectBoundMethod, DirectBoundNativeRoute, DirectContainerMethod, DirectNativeMethod,
    NativeClassMethodCachePlan, adapt_builtin_subclass_method, bind_builtin_attribute,
    bind_builtin_class_special, bind_cached_native_class_method, bind_descriptor_type_slot,
    builtin_callable_metadata, builtin_callable_presentation, default_instance_state, dir_names,
    install_classmethod_generic_alias, install_native_class_getitem, is_builtin_callable_adapter,
    is_builtin_class_getitem_sentinel, is_class_bound_any_callable, is_descriptor_type_method,
    is_descriptor_type_registry_name, is_object_protocol_method,
    is_unoverridden_defaultdict_getitem_class, is_unoverridden_defaultdict_setitem_class,
    make_builtin_generic_alias, primitive_owned_object_dunder, py_mapping_check,
    try_construct_canonical_default_factory,
};

mod collection_keys {
    use super::collection_ops::{is_setlike_view, set_comparison_len, set_has_object_key};
    use super::iteration::{
        LiveDictViewItem, LiveKeyCursor, OrderedIterationWatch, advance_live_key_cursor,
        ordered_iteration_watch, ordered_mapping_guard_outcome,
    };
    use super::{
        Interpreter, PyClass, PyDict, PyError, PyKey, PySet, Rc, RefCell, Result, Value, ValueKind,
        bind_class_level_method_wrapper, builtin_data_backing, call_descriptor_get,
        call_slot_value_unbound, class_hash_inherits_builtin_none, coerce_numeric,
        coerce_subclass_backing, invoke_class_method, lookup_class_attr, py_hash_bigint,
        py_hash_float, py_hash_int, range_len, slot_supports_descriptor_get, values_are_identical,
    };
    include!("runtime/collection_keys.rs");
}
pub(crate) use collection_keys::hash_value_with_interp;
use collection_keys::{
    exact_dict_pure_key_probe, exact_set_pure_key_contains, key_contains_object,
    value_needs_slow_hash,
};

mod collection_ops {
    use super::{
        BinaryOp, Interpreter, PyDict, PyKey, PySet, Result, Value, ValueKind,
        builtin_data_backing, key_contains_object, mapping_pairs_via_protocol,
        value_needs_slow_hash, value_type_name_str,
    };
    include!("runtime/collection_ops.rs");
}
use collection_ops::mapping_entries_for_expansion;

mod fast_path {
    use super::builtin_methods::{
        BuiltinContainerKind, ResolvedMethodCallShape, iterator_direct_method_keyword_error,
    };
    use super::execution::{VM_HOOK_FRAME_EVENTS, VM_HOOK_PROFILE, vm_read};
    use super::{
        BigRangeState, BinaryOp, CallBuiltinCacheEntry, CellSlice, ExpandedCallArg, GeneratorKind,
        GlobalCacheEntry, GlobalResolutionCache, GlobalStoreCacheEntry, Interpreter, IterState,
        LiveDictViewItem, MemoKey, NativeClassMethodCachePlan, OperatorCachePlan,
        OperatorDunderPlan, OrderedIterationWatch, PyDict, PyError, PyKey, Rc,
        ReadAttributeCachePlan, ReadMethodCachePlan, RegSlice, Result, StrKey, UserFunction, Value,
        ValueKind, WriteAttributeCachePlan, active_live_class_namespace, bind_builtin_attribute,
        bind_cached_native_class_method, comp_read_is_free, defaultdict_setitem_cache_plan,
        exact_dict_pure_key_probe, exact_set_pure_key_contains, fast_zero_arg_super_first_arg_ref,
        float_divmod, indexed_sequence_item, invoke_class_method, live_collection_len,
        live_dict_view_item, operator_dunder_cache_plan, ordered_mapping_guard_outcome, py_mod_i64,
        read_attribute_cache_plan, read_method_cache_plan, resolve_zero_arg_super_class_uncached,
        resolve_zero_arg_super_first_arg, super_plain_method, unbound_binding_error,
        value_from_bigint, write_attribute_cache_plan,
    };
    include!("runtime/fast_path.rs");
}

mod expressions {
    use super::builtin_methods::i64_range_contains;
    use super::collection_ops::{
        SetOp, bitor_operand_type_name, dict_clone_from_value, dict_entries_from_value,
        intersection_scan_order, is_mapping_proxy, set_binary_op, set_has_object_key,
        set_items_from_value, set_subset_cmp, set_subtract_in_place,
    };
    use super::fast_path::{
        try_exact_dict_set_item, try_exec_defaultdict_setitem_cached, try_tagged_int_unary,
    };
    use super::{
        BinaryOp, ExpandedCallArg, Interpreter, IterFallback, PyBigInt, PyDict, PyError, PyKey,
        PySet, PyToPrimitive, Rc, RegSlice, ResolvedIterSlot, Result, UnaryOp, Value, ValueKind,
        builtin_data_backing, class_is_subclass_of, coerce_bytes_subclass_arg,
        coerce_operand_backing, coerce_str_subclass_arg, compare_values_with_op,
        effective_builtin_receiver, invoke_class_method, is_async_generator_value,
        is_builtin_class_getitem_sentinel, is_coroutine_value, is_not_implemented,
        is_type_alias_class, lookup_class_attr, make_builtin_generic_alias, make_getitem_iterator,
        make_slice_value, metaclass_dunder, metaclass_dunder_for_call, normalize_index,
        normalize_index_write, range_len, resolve_iter_fallback, resolve_metaclass_iter_slot,
        resolve_value_iter_slot, slot_is_dispatchable, type_class_singleton,
        validate_iterator_result, value_type_name_str, values_are_identical, vm_read,
    };
    include!("runtime/expr.rs");
}
use expressions::bigint_to_float_or_overflow;
pub(crate) use expressions::{
    SumAccumulator, bigint_divmod_floor, binary_op_to_numeric_cmp, dispatch_numeric_binop,
    eval_builtin_unary, value_from_bigint, value_to_bigint,
};

mod attributes {
    use super::{
        ClassSlotQuestion, ExceptionSlotPolicy, ExpandedCallArg, GeneratorKind, Interpreter,
        PyClass, PyDict, PyError, PyInstance, PyKey, Rc, RefCell, Result, StrKey, UserFunction,
        UserFunctionKind, Value, ValueKind, adapt_builtin_subclass_method,
        bind_builtin_class_special, bind_descriptor_type_slot, builtin_callable_metadata,
        builtin_class_doc, call_slot_value_unbound, canonical_class_by_tag,
        class_chain_new_slot_wrapped, class_has_custom_getattribute,
        class_hash_inherits_builtin_none, class_is_builtin_exception_subclass,
        class_is_subclass_of, class_slot_answer, class_suppresses_instance_dict,
        descriptor_get_slot_raw_call, effective_builtin_receiver, exception_native_field_get,
        exception_native_field_store, exception_slot_policy, full_type_name_str,
        invoke_class_method, is_custom_getattribute, is_descriptor_type_method,
        is_descriptor_type_registry_name, is_type_alias_class, is_typevar_class, lookup_class_attr,
        metaclass_dunder, metaclass_of, mro_has_unslotted_ancestor, mro_slot_allows,
        native_iterator_class, object_class_singleton, paramspec_proxy_readonly_attr_error,
        paramspec_readonly_attr_error, primitive_owned_object_dunder, replace_instance_dict,
        type_alias_parameters, type_alias_readonly_attr_error, type_class_singleton,
        typevar_readonly_attr_error, typevartuple_readonly_attr_error, value_class,
        value_type_name_str,
    };
    include!("runtime/attributes.rs");
}
pub(crate) use attributes::{
    ReadAttributeCachePlan, ReadMethodCachePlan, WriteAttributeCachePlan, call_descriptor_get,
    class_descriptor_display_name, class_supports_weakref, dispatch_property_method,
    instance_write_attribute_plan, read_attribute_cache_plan, read_method_cache_plan,
    super_plain_method, write_attribute_cache_plan,
};
use attributes::{class_direct_subclasses, class_has_builtin_type_metadata, class_mro_items};

mod namespaces {
    use super::{
        CachedImportModuleRegistry, CachedModuleClass, CellSlice, CollectionMutationState,
        ENV_POOL_MAX, EnvRef, Environment, ExpandedCallArg, FrameKind, HashMap, InstanceAttrs,
        Interpreter, InterpreterColdState, MODULE_CLASS_CACHE_SLOT_COUNT, ModuleClassCache,
        ModuleClassCacheSlot, ModuleMutationState, PathBuf, PyClass, PyDict, PyError, PyInstance,
        PyKey, PyModule, Rc, RefCell, RegSlice, Result, StrKey, Value, ValueKind,
        active_live_class_namespace, cached_builtins_module, drop_deleted_binding,
        env_assign_local, get_int_max_str_digits, invoke_class_method, is_cached_builtins_module,
        lookup_class_attr, lookup_name_in_env, lookup_name_in_env_as_free, lookup_name_in_module,
        lookup_value_special_method, module_env, module_type_singleton, object_class_singleton,
        set_int_max_str_digits, unbound_binding_error, values_are_identical, vm_read,
    };
    include!("runtime/namespaces.rs");
}
pub(crate) use namespaces::{GlobalResolutionCache, bump_global_struct_version, comp_read_is_free};

mod standard_streams {
    use super::{
        Interpreter, PyError, Result, Value, ValueKind, acquire_writable_buffer,
        try_extract_buffer_bytes,
    };
    use pyrust_builtins::file::StdioHost as _;
    include!("runtime/standard_streams.rs");
}

mod truthiness {
    use super::{
        Interpreter, Rc, Result, Value, ValueKind, builtin_data_backing, coerce_numeric,
        invoke_class_method, is_primitive_builtin_slot, lookup_class_attr,
        metaclass_dunder_for_call,
    };
    include!("runtime/truthiness.rs");
}

mod slicing {
    use super::{
        Interpreter, PyBigInt, PyBigIntSign, PyToPrimitive, Result, Value, ValueKind,
        value_to_bigint,
    };
    include!("runtime/slicing.rs");
}
pub(crate) use slicing::make_slice_value;

mod pattern_matching {
    use super::{Interpreter, Result, Value, ValueKind, class_is_subclass_of, value_type_name_str};
    include!("runtime/pattern_matching.rs");
}

mod iteration {
    use super::{
        AnextAwaitable, AsyncGenASend, BuiltinTypeClass, ExpandedArgBuf, ExpandedCallArg,
        GenDriving, GeneratorCell, GeneratorFrame, Interpreter, NativeIteratorClass, PyBigInt,
        PyBigIntSign, PyClass, PyError, PyInstance, PyKey, Rc, RefCell, Result, Value, ValueKind,
        bind_class_level_method_wrapper, builtin_data_backing, call_descriptor_get,
        call_slot_value_unbound, class_is_subclass_of, effective_builtin_receiver,
        effective_user_iter, full_type_name_str, i64_range_native_cursor_safe,
        instance_builtin_data, invoke_class_method, is_coroutine_value,
        is_inherited_builtin_iter_sentinel, is_sequence_iter_terminator, is_stop_iteration_error,
        key_ref_to_value, key_to_value, lookup_class_attr, lookup_value_special_method,
        metaclass_dunder, metaclass_dunder_for_call, range_len, slot_supports_descriptor_get,
        swallow_stop_iteration, value_class, value_from_bigint, value_to_bigint,
        value_type_name_str,
    };
    include!("runtime/iteration.rs");
}
pub(crate) use iteration::{
    BigRangeIter, BigRangeState, CallableIter, ConsumerIterator, EnumerateIter, FilterIter,
    GetItemIter, IterCacheBuf, IterFallback, IterSrcBuf, IterState, IteratorCopy,
    IteratorPickleSurface, ItersBuf, LiveDictViewItem, LoopIteratorAdvance, MapIter,
    NativeIterFrame, OrderedIterationWatch, ProviderGenOp, ProviderIterator, ProviderIteratorGenFn,
    RangeIter, ResolvedIterSlot, ZipIter, builtin_iterator_has_length_hint,
    builtin_iterator_pickle_reduce, builtin_iterator_pickle_setstate,
    builtin_iterator_pickle_surface, copy_iterator_object, copy_provider_iterator,
    getitem_iterator_reduce, getitem_iterator_setstate, indexed_sequence_item, is_getitem_iterator,
    is_plain_generator_value, is_reversed_iterator, iter_values, iterator_retained_values,
    live_collection_len, live_dict_view_item, make_getitem_iterator, make_iterator,
    make_reversed_dict_iter, make_reversed_getitem_iterator, make_reversed_mapping_snapshot_iter,
    make_reversed_range_iterator, make_reversed_sequence_iterator,
    native_bytearray_iterator_setstate, native_iterator_class, native_iterator_object_method_arity,
    native_iterator_reduce, object_method_arity_error, ordered_mapping_guard_outcome,
    resolve_iter_fallback, resolve_metaclass_iter_slot, resolve_value_iter_slot,
    restore_reduced_iterator_position, reversed_iterator_reduce, reversed_iterator_setstate,
    set_iterator_retained_values, setstate_ssize_index, validate_iterator_result,
    value_has_length_hint, wrapper_arity_error,
};

mod type_objects {
    use super::{
        AnextAwaitable, AsyncGenASend, BUILTIN_ITERATOR_TYPE_COUNT, BigRangeIter, BuiltinTypeClass,
        CallableIter, EnumerateIter, ExpandedCallArg, FilterIter, GetItemIter, IndexMap,
        InstanceAttrs, Interpreter, MapIter, NativeIterFrame, NativeIteratorClass,
        ProviderIterator, PyClass, PyError, PyInstance, RangeIter, Rc, RefCell, Result,
        UserFunctionKind, Value, ValueKind, ZipIter, builtin_type_class_by_name,
        class_is_subclass_of, function_type_singleton, generic_alias_class_singleton,
        install_native_class_getitem, method_type_singleton, module_type_singleton,
        primitive_class_for_value, type_class_singleton, value_type_name_str,
    };
    include!("runtime/type_objects.rs");
}
pub(crate) use pyrust_builtins::ordered_mapping::owner as ordered_dict_owner;
#[cfg(test)]
pub(crate) use type_objects::typing_class_singletons_initialized;
pub(crate) use type_objects::{
    OpaqueTypeClass, builtin_iterator_type_of_class, builtin_iterator_type_singleton,
    for_each_materialized_builtin_iterator_type, for_each_materialized_opaque_type,
    is_opaque_builtin_type_class, opaque_type_new, opaque_type_token, type_token_value,
    union_type_class_method,
};
pub(crate) use type_objects::{
    full_type_name_str, initialize_typevar_attr, is_paramspec_args_class, is_paramspec_class,
    is_paramspec_kwargs_class, is_type_alias_class, is_typevar_class, is_typevartuple_class,
    make_instance_layout_descriptor, make_paramspec_args_instance, make_paramspec_kwargs_instance,
    make_slot_member_descriptor, make_type_alias_from_syntax, make_type_param_from_syntax,
    make_typevar_instance, paramspec_args_class_singleton, paramspec_class_singleton,
    paramspec_kwargs_class_singleton, paramspec_proxy_readonly_attr_error,
    paramspec_readonly_attr_error, type_alias_class_singleton, type_alias_parameters,
    type_alias_readonly_attr_error, type_alias_union, typevar_class_singleton,
    typevar_readonly_attr_error, typevartuple_class_singleton, typevartuple_readonly_attr_error,
    value_class, value_class_object,
};

#[inline]
pub(crate) fn is_ordered_dict_class_or_subclass(class: &Rc<RefCell<PyClass>>) -> bool {
    pyrust_builtins::ordered_mapping::class_policy(class).is_some()
}

mod execution {
    use super::fast_path::{
        BuiltinCallProbe, BuiltinVectorcallDispatch, LoopFastOutcome, MemoCallProbe,
        PositionalCallCacheProbe, SubscriptInstanceCacheProbe, UserDunderSite,
        advance_loop_fast_state, build_string_fast, dict_reserve_hint, fill_user_dunder_cache,
        iter_slot_is_enumerate, iter_slot_is_indexed_sequence, iter_slot_is_int_range,
        iter_slot_is_int_range_exact, iter_slot_is_pair_cursor, kw_call_user_target,
        list_reserve_hint, probe_subscript_instance_cache, try_builtin_sequence_len,
        try_constant_compare_fast, try_exact_dict_get_item, try_indexed_sequence_int_element,
        try_inline_leaf_binop, try_integer_compare_fast, try_scalar_truthiness_fast,
        try_tagged_int_unary, value_is_builtin_len, value_is_exact_seq, value_passes_int_guard,
    };
    use super::{
        CallDepthGuard, CellSlice, EnvRef, ExpandedCallArg, GeneratorCell, Interpreter,
        IterCacheBuf, IterState, ItersBuf, KwCallMappingMerge, LoopIteratorAdvance, MemoKey,
        PyClass, PyError, Rc, RefCell, RegSlice, Result, Value, ValueKind, VmFrameCache,
        VmFrameView, bump_global_struct_version, call_depth_cell, callable_error_name,
        duplicate_keyword_error, extract_stop_iteration_value, initialize_typevar_attr,
        is_generator_send_method, is_plain_generator_value, is_stop_iteration_error,
        keyword_mapping_operand_error, lookup_class_attr, make_slice_value,
        make_type_alias_from_syntax, make_type_param_from_syntax, max_call_depth,
        star_operand_error, unbound_binding_error, value_class_object, value_type_name_str,
    };
    include!("runtime/vm.rs");
    include!("runtime/vm/tests.rs");
    include!("runtime/vm/user_dunder_tests.rs");
    include!("runtime/vm/for_iter_next_tests.rs");
    include!("runtime/vm/for_iter_back_int_tests.rs");
}
pub(crate) use execution::{
    AnextAwaitable, AsyncGenASend, CoroStep, ExcSavedState, GenDriveFrame, GeneratorFrame, RegsBuf,
    TrampFrame, generator_state_gc_hooks,
};
use execution::{GenDriving, vm_read};

// `sys.monitoring` (PEP 669) event dispatch, reached only from cold VM hooks
// while `VM_HOOK_MONITOR` is armed (issue #3859).
mod monitoring {
    use super::execution::{FrameEntryKind, FrameExitKind, VM_HOOK_MONITOR};
    use super::{
        CellSlice, ExpandedCallArg, Interpreter, IterState, ItersBuf, PyError, Rc, RegSlice,
        Result, Value, ValueKind, instantiate_exception, is_coroutine_value,
        is_plain_generator_value, lookup_class_attr, lookup_exc_class, value_class_object,
        value_type_name_str, values_are_identical,
    };
    include!("runtime/monitoring.rs");
}

mod generator_protocols {
    use super::{
        AnextAwaitable, AsyncGenASend, CoroStep, ExpandedCallArg, GenDriving, GeneratorCell,
        GeneratorFrame, GeneratorKind, GetItemIter, Interpreter, IteratorPickleSurface,
        NativeIterFrame, NativeIteratorClass, PyError, Rc, Result, Value, ValueKind,
        builtin_iterator_pickle_reduce, builtin_iterator_pickle_setstate,
        builtin_iterator_pickle_surface, class_is_builtin_exception_subclass, class_is_subclass_of,
        full_type_name_str, getitem_iterator_reduce, getitem_iterator_setstate,
        instance_builtin_data, instantiate_exception, invoke_class_method, is_getitem_iterator,
        is_reversed_iterator, lookup_class_attr, lookup_exc_class, metaclass_dunder,
        native_bytearray_iterator_setstate, native_iterator_class,
        native_iterator_object_method_arity, native_iterator_reduce, object_method_arity_error,
        reversed_iterator_reduce, reversed_iterator_setstate, setstate_ssize_index,
        value_has_length_hint, value_type_name_str, wrapper_arity_error,
    };
    include!("runtime/generator_protocols.rs");
}
use generator_protocols::extract_stop_iteration_value;
pub(crate) use generator_protocols::{
    is_async_generator_value, is_coroutine_value, is_generator_send_method,
    is_stop_iteration_error, swallow_stop_iteration,
};

mod introspection {
    use super::{
        EnvRef, ExpandedCallArg, FrameKind, GeneratorFrame, Interpreter, PendingCatchLocals,
        PyDict, PyError, PyKey, Rc, RefCell, Result, StrKey, UnwoundLocalsCapture, UserFunction,
        UserFunctionKind, Value, ValueKind, VmFrameCache, VmFrameView, builtin_data_backing,
        cached_builtins_module, capture_unwound_function_locals, class_frame_identity,
        class_frame_locals_value, compiler_owned_frame_local_keys, is_builtin_callable_adapter,
        lookup_class_attr, lookup_enclosing_function_value, module_env, resolve_frame_source_line,
        resolve_unwound_frame_locals, snapshot_view_locals, value_class, value_type_name_str,
        values_are_identical,
    };
    include!("runtime/introspection.rs");
}
pub(crate) use introspection::{
    apply_co_consts_to_fncode, build_code_lines_and_positions, fncode_body_eq,
    lookup_pyrust_co_code, register_pyrust_co_code,
};

#[cfg(test)]
mod ownership_tests {
    include!("runtime/ownership_tests.rs");
}
