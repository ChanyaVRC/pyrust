// The classes and sentinels `Lib/enum.py` reads from its own module globals.
//
// CPython's source consults `Enum`, `Flag`, `ReprEnum`, `EJECT`, … at call
// time and guards on `X is not None` while those very classes are still being
// created (`Enum = Flag = EJECT = _stdlib_enums = ReprEnum = None`).  Native
// functions have no globals, so each object is recorded here the moment the
// bootstrap in `bootstrap.rs` creates it; until then the slot is `None`,
// exactly like the dummy global.

#[derive(Default)]
struct EnumState {
    module: Option<Rc<RefCell<PyModule>>>,
    enum_type: Option<ClassRc>,
    enum_dict: Option<ClassRc>,
    proto_member: Option<ClassRc>,
    property: Option<ClassRc>,
    dynamic_class_attribute: Option<ClassRc>,
    auto: Option<ClassRc>,
    member: Option<ClassRc>,
    nonmember: Option<ClassRc>,
    simple_enum_decorator: Option<ClassRc>,
    enum_: Option<ClassRc>,
    repr_enum: Option<ClassRc>,
    flag: Option<ClassRc>,
    strict: Option<Value>,
    conform: Option<Value>,
    eject: Option<Value>,
    keep: Option<Value>,
    continuous: Option<Value>,
    named_flags: Option<Value>,
    unique: Option<Value>,
    auto_null: Option<Value>,
    not_given: Option<Value>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the module's native functions need the classes and sentinels the
//     module itself created (see above) and have no globals to read them
//     from; `isinstance(value, auto)` style checks also need the exact class
//     objects of this module generation.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot, so the newest module generation's objects are the ones used.
pyrust_core::gil_local! {
    static STATE: RefCell<EnumState> = RefCell::new(EnumState::default());
}

/// Read the module state.
fn state<R>(f: impl FnOnce(&EnumState) -> R) -> R {
    STATE.with(|slot| f(&slot.borrow()))
}

/// Update the module state.
fn update_state(f: impl FnOnce(&mut EnumState)) {
    STATE.with(|slot| f(&mut slot.borrow_mut()));
}

fn required_class(pick: impl FnOnce(&EnumState) -> Option<ClassRc>, what: &str) -> Result<ClassRc> {
    state(pick).ok_or_else(|| PyError::runtime(format!("enum: {what} is not initialized")))
}

fn enum_type_class() -> Result<ClassRc> {
    required_class(|s| s.enum_type.clone(), "EnumType")
}

fn enum_dict_class() -> Result<ClassRc> {
    required_class(|s| s.enum_dict.clone(), "_EnumDict")
}

fn proto_member_class() -> Result<ClassRc> {
    required_class(|s| s.proto_member.clone(), "_proto_member")
}

fn property_class() -> Result<ClassRc> {
    required_class(|s| s.property.clone(), "property")
}

/// `Enum`, or `None` while `Enum` itself is being created.
fn enum_base() -> Option<ClassRc> {
    state(|s| s.enum_.clone())
}

/// `Flag`, or `None` before it exists.
fn flag_base() -> Option<ClassRc> {
    state(|s| s.flag.clone())
}

/// `ReprEnum`, or `None` before it exists.
fn repr_enum_base() -> Option<ClassRc> {
    state(|s| s.repr_enum.clone())
}

/// `Flag is not None and issubclass(cls, Flag)`.
fn is_flag_class(cls: &Value) -> bool {
    flag_base().is_some_and(|flag| is_subclass_of(cls, &flag))
}

/// `isinstance(value, EnumType)` (any class whose metaclass derives from it).
fn is_enum_class(value: &Value) -> bool {
    let Some(enum_type) = state(|s| s.enum_type.clone()) else {
        return false;
    };
    match value.kind() {
        ValueKind::PyClass(class) => class
            .borrow()
            .metatype
            .as_ref()
            .is_some_and(|meta| class_is_subclass_of(meta, &enum_type)),
        _ => false,
    }
}

/// `isinstance(value, <module class>)` for one of the helper classes.
fn is_instance_of_state(value: &Value, pick: impl FnOnce(&EnumState) -> Option<ClassRc>) -> bool {
    match state(pick) {
        Some(class) => is_instance_of(value, &class),
        None => false,
    }
}

/// The `FlagBoundary` member stored by `pick`, or `None` before it exists.
fn boundary_value(pick: impl FnOnce(&EnumState) -> Option<Value>) -> Value {
    state(pick).unwrap_or_else(Value::none)
}

/// The `_auto_null` sentinel.
fn auto_null() -> Value {
    state(|s| s.auto_null.clone()).unwrap_or_else(Value::none)
}

/// The `_not_given` sentinel.
fn not_given() -> Value {
    state(|s| s.not_given.clone()).unwrap_or_else(Value::none)
}
