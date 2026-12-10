/// Construct the runtime descriptor installed for a concrete `__slots__`
/// member. Class layout code owns the slot list; the type-object boundary owns
/// the native descriptor representation.
pub(crate) fn make_slot_member_descriptor(slot: &str, owner: &Rc<RefCell<PyClass>>) -> Value {
    pyrust_builtins::member_descriptor::member_descriptor(slot, owner)
}

/// Construct the runtime `getset_descriptor` installed for a heap class's
/// `__dict__` or `__weakref__` layout slot.
pub(crate) fn make_instance_layout_descriptor(
    attr_name: &'static str,
    owner: &Rc<RefCell<PyClass>>,
    doc: Option<&'static str>,
) -> Value {
    pyrust_builtins::native_field_descriptor::native_field_descriptor_in_domain(
        pyrust_builtins::native_field_descriptor::NativeFieldKind::Getset,
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::InstanceLayout,
        attr_name,
        "",
        owner,
        doc,
    )
}
