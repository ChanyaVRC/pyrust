#[cfg(test)]
mod tests {
    use std::alloc::alloc;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use indexmap::IndexMap;

    use crate::environment::Environment;
    use crate::object_model::ModuleMutationState;
    use crate::pool::{drain_free_list, pool_b_len, pool_opaque_len, take_thread_exit_drains};

    use super::{
        BuiltinState, BuiltinTypeOps, COLLECTION_MUTATION_STATES, CachedConstructionPlan,
        CanonicalClassTag, FnColdMeta, FrozenSetKey, GeneratorCell, InstanceAttrs,
        LazyModuleAttrSource, LazyModuleAttrs, LazyModuleSlotVisitor, MemberSlotId, ModuleAttrs,
        NANBOX_HEAP_POINTER_ALIGNMENT, OpaqueSlot, PAYLOAD_MASK, PyClass, PyDict, PyInstance,
        PyKey, PyModule, PySet, PySetProbeSnapshot, STR_CODEPOINT_LEN_SHIFT, STR_CODEPOINT_LEN_TAG,
        STR_MAX_BYTE_LEN, STR_OWNED_HEADER_SIZE, STR_RC_MAX, STR_RC_ONE, STR_SLICE_LAYOUT_SIZE,
        SetInner, SetProbeEntry, StrKey, StrSegment, TAG_LIST_BITS, UserFunction, UserFunctionKind,
        UserFunctionParam, UserFunctionParams, Value, ValueKind, builtin_type_name,
        cesu8_codepoints, cesu8_prev_codepoint, encode_nanbox_heap_pointer, error_type_name,
        float_bits_as_exact_i64, for_each_edge, gc_traverse_value_referents, gc_value_node,
        hash_secret_from_seed, instance_backing_for_repr, map_str_segments, next_fn_id,
        observed_collection_count, opaque_layout, push_codepoint, py_hash_bytes, py_hash_nan,
        py_hash_pykey, py_hash_str, range_len, siphash13_keyed, str_codepoint_count,
        str_codepoint_offset, str_codepoint_prefix, str_has_surrogates, str_is_inline_bits,
        str_segments, strong_count, try_nanbox_heap_pointer_payload,
        try_nanbox_owned_string_layout, uncached_utf8_byte_offset, utf8_codepoint_count,
    };

    include!("nanbox.rs");
    include!("dict_probe.rs");
    include!("dict_probe_journal.rs");
    include!("containers.rs");
    include!("keys.rs");
    include!("key_hasher.rs");
    include!("siphash.rs");
    include!("strings.rs");
    include!("objects.rs");
    include!("gc_traverse.rs");
    include!("gc_dict_tracking.rs");
}
