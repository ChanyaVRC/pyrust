// Opaque runtime types that CPython exposes as real `type` objects but that
// PyRust used to model as `BuiltinFunction(name)` type tokens: the types of
// builtin functions, descriptors, generators, frames, tracebacks, code and
// cell objects, and PEP 604 unions (issue #3753).
//
// Each one is a lazily-built `PyClass` singleton with `object` as its only
// base.  None of them is subclassable, and all but `cell`, `code` and
// `traceback` refuse construction with CPython's
// "cannot create '<tp_name>' instances".  `value_class` and the `types`
// module both resolve through `type_token_value`, so `type(len) is
// types.BuiltinFunctionType` and `isinstance(len, type(len))` hold.

/// The opaque CPython runtime types modelled as class singletons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpaqueTypeClass {
    BuiltinFunctionOrMethod,
    MethodDescriptor,
    WrapperDescriptor,
    MethodWrapper,
    ClassMethodDescriptor,
    GetSetDescriptor,
    MemberDescriptor,
    Generator,
    Coroutine,
    AsyncGenerator,
    Code,
    Cell,
    Frame,
    Traceback,
    UnionType,
}

const OPAQUE_TYPE_COUNT: usize = 15;

impl OpaqueTypeClass {
    pub(crate) const ALL: [Self; OPAQUE_TYPE_COUNT] = [
        Self::BuiltinFunctionOrMethod,
        Self::MethodDescriptor,
        Self::WrapperDescriptor,
        Self::MethodWrapper,
        Self::ClassMethodDescriptor,
        Self::GetSetDescriptor,
        Self::MemberDescriptor,
        Self::Generator,
        Self::Coroutine,
        Self::AsyncGenerator,
        Self::Code,
        Self::Cell,
        Self::Frame,
        Self::Traceback,
        Self::UnionType,
    ];

    /// CPython's `tp_name`, which is also the legacy PyRust type token and
    /// the runtime objects' `ops.type_name()`.
    pub(crate) const fn token_name(self) -> &'static str {
        match self {
            Self::BuiltinFunctionOrMethod => pyrust_builtins::bound_method::TYPE_NAME,
            Self::MethodDescriptor => pyrust_builtins::unbound_method_descriptor::TYPE_NAME,
            Self::WrapperDescriptor => "wrapper_descriptor",
            Self::MethodWrapper => pyrust_builtins::type_call_wrapper::TYPE_NAME,
            Self::ClassMethodDescriptor => {
                pyrust_builtins::classmethod::NATIVE_CLASS_METHOD_DESCRIPTOR_TYPE_NAME
            }
            Self::GetSetDescriptor => pyrust_builtins::numeric_attrs_descriptor::GETSET_TYPE_NAME,
            Self::MemberDescriptor => {
                pyrust_builtins::member_descriptor::MEMBER_DESCRIPTOR_TYPE_NAME
            }
            Self::Generator => "generator",
            Self::Coroutine => "coroutine",
            Self::AsyncGenerator => "async_generator",
            Self::Code => pyrust_builtins::code::TYPE_NAME,
            Self::Cell => pyrust_builtins::cell::TYPE_NAME,
            Self::Frame => pyrust_builtins::frame::TYPE_NAME,
            Self::Traceback => pyrust_builtins::traceback::TYPE_NAME,
            Self::UnionType => pyrust_builtins::union_type::TYPE_NAME,
        }
    }

    /// The class `__name__` / `__qualname__` (the `tp_name` after its last dot).
    const fn class_name(self) -> &'static str {
        match self {
            Self::UnionType => "UnionType",
            other => other.token_name(),
        }
    }

    const fn index(self) -> usize {
        self as usize
    }

    /// Map a legacy type token (or `ops.type_name()`) to its class.
    pub(crate) fn from_token(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.token_name() == name)
    }

    /// This thread's class singleton, built on first use.
    pub(crate) fn singleton(self) -> Rc<RefCell<PyClass>> {
        OPAQUE_TYPE_CLASSES.with(|cells| {
            let cell = &cells[self.index()];
            if let Some(class) = cell.get() {
                return Rc::clone(class);
            }
            let class = build_opaque_type_class(self);
            let class = Rc::clone(cell.get_or_init(|| class));
            super::register_lazy_class_dispatch(&class, self.constructor());
            class
        })
    }

    /// Non-initializing identity check: which opaque type `class` is, if any.
    pub(crate) fn from_class(class: &Rc<RefCell<PyClass>>) -> Option<Self> {
        let ptr = Rc::as_ptr(class);
        OPAQUE_TYPE_CLASSES.with(|cells| {
            Self::ALL.into_iter().find(|kind| {
                cells[kind.index()]
                    .get()
                    .is_some_and(|built| Rc::as_ptr(built) == ptr)
            })
        })
    }

    fn constructor(self) -> crate::builtin_registry::BuiltinDispatchFn {
        match self {
            Self::Cell => cell_type_ctor,
            Self::Code => code_type_ctor,
            Self::Traceback => traceback_type_ctor,
            Self::BuiltinFunctionOrMethod => {
                cannot_create_ctor::<{ Self::BuiltinFunctionOrMethod as usize }>
            }
            Self::MethodDescriptor => cannot_create_ctor::<{ Self::MethodDescriptor as usize }>,
            Self::WrapperDescriptor => cannot_create_ctor::<{ Self::WrapperDescriptor as usize }>,
            Self::MethodWrapper => cannot_create_ctor::<{ Self::MethodWrapper as usize }>,
            Self::ClassMethodDescriptor => {
                cannot_create_ctor::<{ Self::ClassMethodDescriptor as usize }>
            }
            Self::GetSetDescriptor => cannot_create_ctor::<{ Self::GetSetDescriptor as usize }>,
            Self::MemberDescriptor => cannot_create_ctor::<{ Self::MemberDescriptor as usize }>,
            Self::Generator => cannot_create_ctor::<{ Self::Generator as usize }>,
            Self::Coroutine => cannot_create_ctor::<{ Self::Coroutine as usize }>,
            Self::AsyncGenerator => cannot_create_ctor::<{ Self::AsyncGenerator as usize }>,
            Self::Frame => cannot_create_ctor::<{ Self::Frame as usize }>,
            Self::UnionType => cannot_create_ctor::<{ Self::UnionType as usize }>,
        }
    }
}

// Thread-local justification:
// (a) Why `thread_local!`: the opaque type singletons are `!Send`
//     `Rc<RefCell<PyClass>>` values, like every other built-in class object.
//     Each sits behind a lazy `OnceCell` so programs that never ask for one
//     of these types allocate nothing.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one thread
//     share the immutable built-in type objects; separate threads build their
//     own independent singletons.
pyrust_core::gil_local! {
    static OPAQUE_TYPE_CLASSES: [std::cell::OnceCell<Rc<RefCell<PyClass>>>; OPAQUE_TYPE_COUNT] =
        const { [const { std::cell::OnceCell::new() }; OPAQUE_TYPE_COUNT] };
}

/// CPython 3.12.3 `types.GeneratorType` class-level `getset_descriptor` specs.
const GENERATOR_NATIVE_FIELDS: &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "__name__",
        Some("name of the generator"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "__qualname__",
        Some("qualified name of the generator"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "gi_yieldfrom",
        Some("object being iterated by yield from, or None"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "gi_running",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "gi_frame",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "gi_suspended",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Generator,
        "gi_code",
        None,
    ),
];

/// CPython 3.12.3 `types.CoroutineType` class-level member and getset descriptors.
const COROUTINE_NATIVE_FIELDS: &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_origin",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "__name__",
        Some("name of the coroutine"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "__qualname__",
        Some("qualified name of the coroutine"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_await",
        Some("object being awaited on, or None"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_running",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_frame",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_code",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::Coroutine,
        "cr_suspended",
        None,
    ),
];

/// CPython 3.12.3 `types.AsyncGeneratorType` class-level member and getset descriptors.
const ASYNC_GENERATOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "ag_running",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "__name__",
        Some("name of the async generator"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "__qualname__",
        Some("qualified name of the async generator"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "ag_await",
        Some("object being awaited on, or None"),
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "ag_frame",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "ag_code",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::AsyncGenerator,
        "ag_suspended",
        None,
    ),
];

/// CPython 3.12.3 descriptor-type class-level member and getset descriptors.
const METHOD_DESCRIPTOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodDescriptor,
        "__objclass__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodDescriptor,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodDescriptor,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodDescriptor,
        "__qualname__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodDescriptor,
        "__text_signature__",
        None,
    ),
];

const MEMBER_DESCRIPTOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MemberDescriptor,
        "__objclass__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MemberDescriptor,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MemberDescriptor,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::MemberDescriptor,
        "__qualname__",
        None,
    ),
];

const GETSET_DESCRIPTOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::GetSetDescriptor,
        "__objclass__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::GetSetDescriptor,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::GetSetDescriptor,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::GetSetDescriptor,
        "__qualname__",
        None,
    ),
];

const WRAPPER_DESCRIPTOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::WrapperDescriptor,
        "__objclass__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::WrapperDescriptor,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::WrapperDescriptor,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::WrapperDescriptor,
        "__qualname__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::WrapperDescriptor,
        "__text_signature__",
        None,
    ),
];

const CLASSMETHOD_DESCRIPTOR_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::ClassMethodDescriptor,
        "__objclass__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::ClassMethodDescriptor,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::ClassMethodDescriptor,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::ClassMethodDescriptor,
        "__qualname__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::ClassMethodDescriptor,
        "__text_signature__",
        None,
    ),
];

/// CPython 3.12.3 `types.MethodWrapperType` class-level member and getset descriptors.
const METHOD_WRAPPER_NATIVE_FIELDS: &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] =
    &[
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__self__",
            None,
        ),
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__doc__",
            None,
        ),
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__name__",
            None,
        ),
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__qualname__",
            None,
        ),
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__objclass__",
            None,
        ),
        pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
            pyrust_builtins::native_field_descriptor::NativeFieldDomain::MethodWrapper,
            "__text_signature__",
            None,
        ),
    ];

/// CPython 3.12.3 `types.BuiltinFunctionType` (`builtin_function_or_method`)
/// class-level member and getset descriptors.
const BUILTIN_FUNCTION_OR_METHOD_NATIVE_FIELDS:
    &[pyrust_builtins::native_field_descriptor::NativeFieldSpec] = &[
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::member(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__module__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__doc__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__name__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__qualname__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__self__",
        None,
    ),
    pyrust_builtins::native_field_descriptor::NativeFieldSpec::getset(
        pyrust_builtins::native_field_descriptor::NativeFieldDomain::BuiltinFunctionOrMethod,
        "__text_signature__",
        None,
    ),
];

fn opaque_type_native_fields(
    kind: OpaqueTypeClass,
) -> &'static [pyrust_builtins::native_field_descriptor::NativeFieldSpec] {
    match kind {
        OpaqueTypeClass::Code => pyrust_builtins::code::NATIVE_FIELDS,
        OpaqueTypeClass::Frame => pyrust_builtins::frame::NATIVE_FIELDS,
        OpaqueTypeClass::Traceback => pyrust_builtins::traceback::NATIVE_FIELDS,
        OpaqueTypeClass::Generator => GENERATOR_NATIVE_FIELDS,
        OpaqueTypeClass::Coroutine => COROUTINE_NATIVE_FIELDS,
        OpaqueTypeClass::AsyncGenerator => ASYNC_GENERATOR_NATIVE_FIELDS,
        OpaqueTypeClass::Cell => pyrust_builtins::cell::NATIVE_FIELDS,
        OpaqueTypeClass::MethodDescriptor => METHOD_DESCRIPTOR_NATIVE_FIELDS,
        OpaqueTypeClass::MemberDescriptor => MEMBER_DESCRIPTOR_NATIVE_FIELDS,
        OpaqueTypeClass::GetSetDescriptor => GETSET_DESCRIPTOR_NATIVE_FIELDS,
        OpaqueTypeClass::WrapperDescriptor => WRAPPER_DESCRIPTOR_NATIVE_FIELDS,
        OpaqueTypeClass::ClassMethodDescriptor => CLASSMETHOD_DESCRIPTOR_NATIVE_FIELDS,
        OpaqueTypeClass::MethodWrapper => METHOD_WRAPPER_NATIVE_FIELDS,
        OpaqueTypeClass::BuiltinFunctionOrMethod => BUILTIN_FUNCTION_OR_METHOD_NATIVE_FIELDS,
        OpaqueTypeClass::UnionType => pyrust_builtins::union_type::NATIVE_FIELDS,
    }
}

#[cold]
#[inline(never)]
fn build_opaque_type_class(kind: OpaqueTypeClass) -> Rc<RefCell<PyClass>> {
    let object = super::OBJECT_CLASS.with(Rc::clone);
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    match kind {
        OpaqueTypeClass::Code => {
            for (method, descriptor) in [
                ("__new__", "code.__new__"),
                ("__repr__", "code.__repr__"),
                ("__hash__", "code.__hash__"),
                ("__getattribute__", "code.__getattribute__"),
                ("__lt__", "code.__lt__"),
                ("__le__", "code.__le__"),
                ("__eq__", "code.__eq__"),
                ("__ne__", "code.__ne__"),
                ("__gt__", "code.__gt__"),
                ("__ge__", "code.__ge__"),
                ("__sizeof__", "code.__sizeof__"),
                ("co_lines", "code.co_lines"),
                ("co_positions", "code.co_positions"),
                ("replace", "code.replace"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::Frame => {
            for (method, descriptor) in [
                ("__repr__", "frame.__repr__"),
                ("__getattribute__", "frame.__getattribute__"),
                ("__setattr__", "frame.__setattr__"),
                ("__delattr__", "frame.__delattr__"),
                ("clear", "frame.clear"),
                ("__sizeof__", "frame.__sizeof__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::Traceback => {
            for (method, descriptor) in [
                ("__new__", "traceback.__new__"),
                ("__getattribute__", "traceback.__getattribute__"),
                ("__dir__", "traceback.__dir__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::Generator => {
            // `types.GeneratorType.send(gen, value)` and friends: the unbound
            // `generator.*` descriptors dispatched by the builtin-method
            // adapter (issues #1413, #3870).
            for (method, descriptor) in [
                ("__repr__", "generator.__repr__"),
                ("__getattribute__", "generator.__getattribute__"),
                ("__iter__", "generator.__iter__"),
                ("__next__", "generator.__next__"),
                ("__del__", "generator.__del__"),
                ("send", "generator.send"),
                ("throw", "generator.throw"),
                ("close", "generator.close"),
                ("__sizeof__", "generator.__sizeof__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::Coroutine => {
            for (method, descriptor) in [
                ("__repr__", "coroutine.__repr__"),
                ("__getattribute__", "coroutine.__getattribute__"),
                ("__del__", "coroutine.__del__"),
                ("__await__", "coroutine.__await__"),
                ("send", "coroutine.send"),
                ("throw", "coroutine.throw"),
                ("close", "coroutine.close"),
                ("__sizeof__", "coroutine.__sizeof__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::AsyncGenerator => {
            for (method, descriptor) in [
                ("__repr__", "async_generator.__repr__"),
                ("__getattribute__", "async_generator.__getattribute__"),
                ("__del__", "async_generator.__del__"),
                ("__aiter__", "async_generator.__aiter__"),
                ("__anext__", "async_generator.__anext__"),
                ("asend", "async_generator.asend"),
                ("athrow", "async_generator.athrow"),
                ("aclose", "async_generator.aclose"),
                ("__sizeof__", "async_generator.__sizeof__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::Cell => {
            for (method, descriptor) in [
                ("__new__", "cell.__new__"),
                ("__repr__", "cell.__repr__"),
                ("__getattribute__", "cell.__getattribute__"),
                ("__lt__", "cell.__lt__"),
                ("__le__", "cell.__le__"),
                ("__eq__", "cell.__eq__"),
                ("__ne__", "cell.__ne__"),
                ("__gt__", "cell.__gt__"),
                ("__ge__", "cell.__ge__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
            attrs.insert("__hash__".to_string(), Value::none());
        }
        OpaqueTypeClass::MethodDescriptor => {
            for (method, descriptor) in [
                ("__repr__", "method_descriptor.__repr__"),
                ("__call__", "method_descriptor.__call__"),
                ("__getattribute__", "method_descriptor.__getattribute__"),
                ("__get__", "method_descriptor.__get__"),
                ("__reduce__", "method_descriptor.__reduce__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::MemberDescriptor => {
            for (method, descriptor) in [
                ("__repr__", "member_descriptor.__repr__"),
                ("__getattribute__", "member_descriptor.__getattribute__"),
                ("__get__", "member_descriptor.__get__"),
                ("__set__", "member_descriptor.__set__"),
                ("__delete__", "member_descriptor.__delete__"),
                ("__reduce__", "member_descriptor.__reduce__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::GetSetDescriptor => {
            for (method, descriptor) in [
                ("__repr__", "getset_descriptor.__repr__"),
                ("__getattribute__", "getset_descriptor.__getattribute__"),
                ("__get__", "getset_descriptor.__get__"),
                ("__set__", "getset_descriptor.__set__"),
                ("__delete__", "getset_descriptor.__delete__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::WrapperDescriptor => {
            for (method, descriptor) in [
                ("__repr__", "wrapper_descriptor.__repr__"),
                ("__call__", "wrapper_descriptor.__call__"),
                ("__getattribute__", "wrapper_descriptor.__getattribute__"),
                ("__get__", "wrapper_descriptor.__get__"),
                ("__reduce__", "wrapper_descriptor.__reduce__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::ClassMethodDescriptor => {
            for (method, descriptor) in [
                ("__repr__", "classmethod_descriptor.__repr__"),
                ("__call__", "classmethod_descriptor.__call__"),
                (
                    "__getattribute__",
                    "classmethod_descriptor.__getattribute__",
                ),
                ("__get__", "classmethod_descriptor.__get__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::MethodWrapper => {
            for (method, descriptor) in [
                ("__repr__", "method-wrapper.__repr__"),
                ("__hash__", "method-wrapper.__hash__"),
                ("__call__", "method-wrapper.__call__"),
                ("__getattribute__", "method-wrapper.__getattribute__"),
                ("__lt__", "method-wrapper.__lt__"),
                ("__le__", "method-wrapper.__le__"),
                ("__eq__", "method-wrapper.__eq__"),
                ("__ne__", "method-wrapper.__ne__"),
                ("__gt__", "method-wrapper.__gt__"),
                ("__ge__", "method-wrapper.__ge__"),
                ("__reduce__", "method-wrapper.__reduce__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::BuiltinFunctionOrMethod => {
            for (method, descriptor) in [
                ("__repr__", "builtin_function_or_method.__repr__"),
                ("__hash__", "builtin_function_or_method.__hash__"),
                ("__call__", "builtin_function_or_method.__call__"),
                (
                    "__getattribute__",
                    "builtin_function_or_method.__getattribute__",
                ),
                ("__lt__", "builtin_function_or_method.__lt__"),
                ("__le__", "builtin_function_or_method.__le__"),
                ("__eq__", "builtin_function_or_method.__eq__"),
                ("__ne__", "builtin_function_or_method.__ne__"),
                ("__gt__", "builtin_function_or_method.__gt__"),
                ("__ge__", "builtin_function_or_method.__ge__"),
                ("__reduce__", "builtin_function_or_method.__reduce__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
        OpaqueTypeClass::UnionType => {
            attrs.insert("__module__".to_string(), Value::string("types"));
            attrs.insert(
                "__doc__".to_string(),
                Value::string("Represent a PEP 604 union type\n\nE.g. for int | str"),
            );
            for method in UNION_TYPE_CLASS_METHODS {
                attrs.insert(
                    (*method).to_string(),
                    Value::builtin_function(union_type_method_registry_name(method)),
                );
            }
            for (method, descriptor) in [
                ("__repr__", "types.UnionType.__repr__"),
                ("__getattribute__", "types.UnionType.__getattribute__"),
                ("__lt__", "types.UnionType.__lt__"),
                ("__le__", "types.UnionType.__le__"),
                ("__gt__", "types.UnionType.__gt__"),
                ("__ge__", "types.UnionType.__ge__"),
            ] {
                attrs.insert(method.to_string(), Value::builtin_function(descriptor));
            }
        }
    }
    let name = kind.class_name();
    let mut class = PyClass::new(name, name, Some(Rc::clone(&object)), attrs);
    class.non_subclassable_name = Some(kind.token_name());
    if kind == OpaqueTypeClass::UnionType {
        class.error_name = Some(kind.token_name());
    }
    let class = Rc::new(RefCell::new(class));
    if kind == OpaqueTypeClass::AsyncGenerator {
        install_native_class_getitem(&class);
    }
    let native_fields = opaque_type_native_fields(kind);
    if !native_fields.is_empty() {
        use pyrust_builtins::native_field_descriptor::native_field_descriptor_in_domain;
        let owner_name = kind.token_name();
        let built: Vec<(&'static str, Value)> = native_fields
            .iter()
            .map(|field| {
                (
                    field.attr_name,
                    native_field_descriptor_in_domain(
                        field.kind,
                        field.domain,
                        field.attr_name,
                        owner_name,
                        &class,
                        field.doc,
                    ),
                )
            })
            .collect();
        let mut borrowed = class.borrow_mut();
        for (attr, descriptor) in built {
            borrowed.attrs.insert(attr.to_string(), descriptor);
        }
    }
    object
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    class
}

/// The `types.UnionType` methods served by native `types` module functions.
pub(crate) const UNION_TYPE_CLASS_METHODS: &[&str] = &[
    "__eq__",
    "__getitem__",
    "__hash__",
    "__ne__",
    "__or__",
    "__ror__",
];

fn union_type_method_registry_name(method: &str) -> &'static str {
    match method {
        "__eq__" => "types.UnionType.__eq__",
        "__getitem__" => "types.UnionType.__getitem__",
        "__hash__" => "types.UnionType.__hash__",
        "__ne__" => "types.UnionType.__ne__",
        "__or__" => "types.UnionType.__or__",
        _ => "types.UnionType.__ror__",
    }
}

/// The `types.UnionType` class method `name`, if it has a native body.
pub(crate) fn union_type_class_method(name: &str) -> Option<Value> {
    UNION_TYPE_CLASS_METHODS
        .contains(&name)
        .then(|| Value::builtin_function(union_type_method_registry_name(name)))
}

/// The value `type(x)` reports for a runtime type token: the class singleton
/// for an opaque CPython type, otherwise the token itself.
pub(crate) fn type_token_value(name: &'static str) -> Value {
    match OpaqueTypeClass::from_token(name) {
        Some(kind) => Value::py_class(kind.singleton()),
        None => Value::builtin_function(name),
    }
}

/// The legacy token name of an opaque type class (for name-keyed protocol
/// tables), or `None` for any other class.
pub(crate) fn opaque_type_token(class: &Rc<RefCell<PyClass>>) -> Option<&'static str> {
    OpaqueTypeClass::from_class(class).map(OpaqueTypeClass::token_name)
}

/// Whether `class` is one of the opaque `builtins` type singletons (whose
/// `__module__` / `__doc__` are virtual type attributes).
pub(crate) fn is_opaque_builtin_type_class(class: &Rc<RefCell<PyClass>>) -> bool {
    OpaqueTypeClass::from_class(class).is_some_and(|kind| kind != OpaqueTypeClass::UnionType)
}

/// Register every already-built opaque class in the primitive constructor
/// table (`register_lazy_class_dispatch` covers classes built later).
pub(crate) fn for_each_materialized_opaque_type(
    mut register: impl FnMut(&Rc<RefCell<PyClass>>, crate::builtin_registry::BuiltinDispatchFn),
) {
    OPAQUE_TYPE_CLASSES.with(|cells| {
        for kind in OpaqueTypeClass::ALL {
            if let Some(class) = cells[kind.index()].get() {
                register(class, kind.constructor());
            }
        }
    });
}

fn cannot_create_ctor<const KIND: usize>(
    _interp: &mut Interpreter,
    _args: &[ExpandedCallArg],
) -> Result<Value> {
    Err(PyError::named(
        "TypeError",
        format!(
            "cannot create '{}' instances",
            OpaqueTypeClass::ALL[KIND].token_name()
        ),
    ))
}

/// `types.CellType([contents])`.
fn cell_type_ctor(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|arg| arg.name.is_some()) {
        return Err(pyrust_core::type_err!("cell() takes no keyword arguments"));
    }
    match args {
        [] => Ok(pyrust_builtins::cell::cell_empty()),
        [contents] => Ok(pyrust_builtins::cell::cell_with_value(
            contents.value.clone(),
        )),
        _ => Err(pyrust_core::type_err!(
            "cell expected at most 1 argument, got {}",
            args.len()
        )),
    }
}

/// `types.CodeType(argcount, posonlyargcount, kwonlyargcount, nlocals,
/// stacksize, flags, codestring, constants, names, varnames, filename, name,
/// qualname, firstlineno, linetable, exceptiontable, freevars=(),
/// cellvars=())` (CPython 3.12.3 `code_new`, issue #3960).
///
/// When `codestring` is a PyRust `co_code` token (e.g. rebuilding/modifying a
/// compiled function or `compile()` code object via `types.CodeType(c.co_argcount,
/// ..., c.co_code, ...)`), clones the matching `FnCode` with updated metadata,
/// constants, and names so the constructed code object is fully executable via
/// `types.FunctionType`, `f.__code__ = ...`, `exec`, and `eval`.
/// When `codestring` is empty or unrecognized raw foreign CPython bytecode,
/// constructs a valid inspectable `CodeType` preserving all 18 metadata fields
/// (executing it raises a clear error because PyRust is a register VM).
fn code_type_ctor(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|arg| arg.name.is_some()) {
        return Err(pyrust_core::type_err!("code() takes no keyword arguments"));
    }
    match args.len() {
        n if n < 16 => {
            return Err(pyrust_core::type_err!(
                "code expected at least 16 arguments, got {n}"
            ));
        }
        n if n > 18 => {
            return Err(pyrust_core::type_err!(
                "code expected at most 18 arguments, got {n}"
            ));
        }
        _ => {}
    }

    let require_index = |v: &Value| -> Result<i64> {
        match v.kind() {
            ValueKind::Int(n) => Ok(n),
            ValueKind::Bool(b) => Ok(i64::from(b)),
            _ => Err(pyrust_core::type_err!(
                "'{}' object cannot be interpreted as an integer",
                value_type_name_str(v)
            )),
        }
    };
    let require_nonneg = |v: &Value, param: &str| -> Result<i64> {
        let n = require_index(v)?;
        if n < 0 {
            return Err(pyrust_core::value_err!(
                "code: {param} must not be negative"
            ));
        }
        Ok(n)
    };
    let require_bytes = |v: &Value, pos: usize| -> Result<Vec<u8>> {
        match v.kind() {
            ValueKind::Bytes(b) => Ok(b.to_vec()),
            _ => Err(pyrust_core::type_err!(
                "code() argument {pos} must be bytes, not {}",
                value_type_name_str(v)
            )),
        }
    };
    let require_tuple = |v: &Value, pos: usize| -> Result<Vec<Value>> {
        match v.kind() {
            ValueKind::Tuple(t) => Ok(t.to_vec()),
            _ => Err(pyrust_core::type_err!(
                "code() argument {pos} must be tuple, not {}",
                value_type_name_str(v)
            )),
        }
    };
    let require_str_tuple = |v: &Value, pos: usize| -> Result<Vec<Value>> {
        let items = require_tuple(v, pos)?;
        for item in &items {
            if item.as_str().is_none() {
                return Err(pyrust_core::type_err!(
                    "name tuples must contain only strings, not '{}'",
                    value_type_name_str(item)
                ));
            }
        }
        Ok(items)
    };
    let require_str = |v: &Value, pos: usize| -> Result<String> {
        v.as_str().map(str::to_owned).ok_or_else(|| {
            pyrust_core::type_err!(
                "code() argument {pos} must be str, not {}",
                value_type_name_str(v)
            )
        })
    };

    let argcount = require_nonneg(&args[0].value, "argcount")?;
    let posonlyargcount = require_nonneg(&args[1].value, "posonlyargcount")?;
    let kwonlyargcount = require_nonneg(&args[2].value, "kwonlyargcount")?;
    let nlocals = require_nonneg(&args[3].value, "nlocals")?;
    let stacksize = require_index(&args[4].value)?;
    let flags = require_index(&args[5].value)?;
    let code_bytes = require_bytes(&args[6].value, 7)?;
    let consts = require_tuple(&args[7].value, 8)?;
    let names = require_str_tuple(&args[8].value, 9)?;
    let varnames = require_str_tuple(&args[9].value, 10)?;
    let filename = require_str(&args[10].value, 11)?;
    let name = require_str(&args[11].value, 12)?;
    let qualname = require_str(&args[12].value, 13)?;
    let firstlineno = require_index(&args[13].value)?;
    let linetable = require_bytes(&args[14].value, 15)?;
    let exceptiontable = require_bytes(&args[15].value, 16)?;
    let freevars = match args.get(16) {
        Some(arg) => require_str_tuple(&arg.value, 17)?,
        None => Vec::new(),
    };
    let cellvars = match args.get(17) {
        Some(arg) => require_str_tuple(&arg.value, 18)?,
        None => Vec::new(),
    };

    interp.emit_audit_event_with("code.__new__", |_| {
        Ok([
            args[6].value.clone(),
            args[10].value.clone(),
            args[11].value.clone(),
            Value::int(argcount),
            Value::int(posonlyargcount),
            Value::int(kwonlyargcount),
            Value::int(nlocals),
            Value::int(stacksize),
            Value::int(flags),
        ])
    })?;

    // Match PyRust's `co_code` token back to its compiled `FnCode` when
    // rebuilding/copying an existing PyRust code object.
    let (raw_code, exec_meta, template, lines, positions) = if let Some(resolved) =
        super::lookup_pyrust_co_code(&code_bytes, flags, argcount, &varnames)
    {
        let orig_fc = resolved.fncode;
        let orig_template = resolved.template;
        let orig_exec_meta = resolved.exec_meta;
        let old_firstlineno = orig_fc.first_lineno as i64;
        let mut cloned_fc = (*orig_fc).clone();
        cloned_fc.filename = std::sync::Arc::from(filename.as_str());
        cloned_fc.qualname = std::sync::Arc::from(qualname.as_str());
        cloned_fc.first_lineno = firstlineno.max(0) as u32;
        super::apply_co_consts_to_fncode(&mut cloned_fc, &consts, orig_template.is_some());
        cloned_fc.names = names
            .iter()
            .filter_map(|v| v.as_str().map(pyrust_core::Symbol::intern))
            .collect();
        cloned_fc.cached_code_object = RefCell::new(None);

        let (mut lines, mut positions) =
            super::build_code_lines_and_positions(&cloned_fc, old_firstlineno);
        let line_delta = firstlineno - old_firstlineno;
        if line_delta != 0 {
            for (_, _, ln) in &mut lines {
                if let Some(l) = ln {
                    *l += line_delta;
                }
            }
            for (ln, end_ln, _, _) in &mut positions {
                if let Some(l) = ln {
                    *l += line_delta;
                }
                if let Some(el) = end_ln {
                    *el += line_delta;
                }
            }
        }

        let new_fc = Rc::new(cloned_fc);
        let updated_meta = orig_exec_meta.and_then(|meta_rc| {
            meta_rc
                .downcast_ref::<crate::interpreter::CodeState>()
                .map(|cs| {
                    let meta: Rc<dyn std::any::Any> = Rc::new(crate::interpreter::CodeState {
                        code: Rc::clone(&new_fc),
                        mode: cs.mode,
                        local_index: Rc::clone(&cs.local_index),
                        name_mode: None,
                        origin: None,
                    });
                    meta
                })
        });
        let updated_template = orig_template.map(|tmpl| {
            let mut cloned_tmpl = (*tmpl).clone();
            cloned_tmpl.name = Rc::from(name.as_str());
            cloned_tmpl.qualname = Rc::from(qualname.as_str());
            cloned_tmpl.precompiled_code = Some(Rc::clone(&new_fc) as Rc<dyn std::any::Any>);
            Rc::new(cloned_tmpl)
        });
        (
            Some(new_fc as Rc<dyn std::any::Any>),
            updated_meta,
            updated_template,
            lines,
            positions,
        )
    } else {
        (None, None, None, Vec::new(), Vec::new())
    };

    pyrust_builtins::code::install_raw_code_body_eq(super::fncode_body_eq);
    let built = pyrust_builtins::code::CodeBuild {
        name,
        qualname,
        argcount,
        posonlyargcount,
        kwonlyargcount,
        nlocals,
        stacksize,
        varnames,
        flags,
        filename,
        firstlineno,
        consts,
        names,
        freevars,
        cellvars,
        code_bytes,
        linetable,
        exceptiontable,
        lines,
        positions,
        raw_code,
        exec_meta,
    }
    .build();
    if let Some(template) = template {
        pyrust_builtins::code::set_function_template(&built, template);
    }
    Ok(built)
}

/// `types.TracebackType(tb_next, tb_frame, tb_lasti, tb_lineno)`.
fn traceback_type_ctor(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const PARAMS: [&str; 4] = ["tb_next", "tb_frame", "tb_lasti", "tb_lineno"];
    let positional = args.iter().take_while(|arg| arg.name.is_none()).count();
    if positional > PARAMS.len() {
        return Err(pyrust_core::type_err!(
            "TracebackType() takes at most 4 arguments ({} given)",
            args.len()
        ));
    }
    let mut slots: [Option<Value>; 4] = Default::default();
    for (slot, arg) in slots.iter_mut().zip(&args[..positional]) {
        *slot = Some(arg.value.clone());
    }
    for arg in &args[positional..] {
        let name = arg.name.as_deref().unwrap_or_default();
        let Some(index) = PARAMS.iter().position(|param| *param == name) else {
            return Err(pyrust_core::type_err!(
                "'{name}' is an invalid keyword argument for TracebackType()"
            ));
        };
        if slots[index].is_some() {
            return Err(pyrust_core::type_err!(
                "argument for TracebackType() given by name ('{name}') and position ({})",
                index + 1
            ));
        }
        slots[index] = Some(arg.value.clone());
    }
    let mut values = Vec::with_capacity(PARAMS.len());
    for (index, slot) in slots.into_iter().enumerate() {
        let Some(value) = slot else {
            return Err(pyrust_core::type_err!(
                "TracebackType() missing required argument '{}' (pos {})",
                PARAMS[index],
                index + 1
            ));
        };
        values.push(value);
    }
    let [next, frame, lasti, lineno]: [Value; 4] = values
        .try_into()
        .unwrap_or_else(|_| unreachable!("four traceback fields"));
    if !next.is_none() && !pyrust_builtins::traceback::is_traceback(&next) {
        return Err(pyrust_core::type_err!(
            "expected traceback object or None, got '{}'",
            value_type_name_str(&next)
        ));
    }
    if !pyrust_builtins::frame::is_frame(&frame) {
        return Err(pyrust_core::type_err!(
            "TracebackType() argument 'tb_frame' must be frame, not {}",
            value_type_name_str(&frame)
        ));
    }
    let as_index = |value: &Value| -> Result<i64> {
        value.as_int().ok_or_else(|| {
            pyrust_core::type_err!(
                "'{}' object cannot be interpreted as an integer",
                value_type_name_str(value)
            )
        })
    };
    let lasti = as_index(&lasti)?;
    let lineno = as_index(&lineno)?;
    Ok(pyrust_builtins::traceback::traceback_node(
        frame, next, lineno, lasti,
    ))
}

/// Dispatch `code.__new__`, `traceback.__new__`, or `cell.__new__` (issue #3870).
pub(crate) fn opaque_type_new(
    owner: &str,
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(pyrust_core::type_err!(
            "{owner}.__new__(): not enough arguments"
        ));
    };
    let expected = match owner {
        "code" => OpaqueTypeClass::Code,
        "traceback" => OpaqueTypeClass::Traceback,
        "cell" => OpaqueTypeClass::Cell,
        _ => {
            return Err(PyError::runtime(format!(
                "internal: unexpected opaque __new__ owner '{owner}'"
            )));
        }
    };
    let subtype_ok = match first.value.kind() {
        ValueKind::PyClass(cls) => class_is_subclass_of(cls, &expected.singleton()),
        _ => false,
    };
    if !subtype_ok {
        let actual = match first.value.kind() {
            ValueKind::PyClass(cls) => cls.borrow().name.clone(),
            _ => {
                return Err(pyrust_core::type_err!(
                    "{owner}.__new__(X): X is not a type object ({})",
                    value_type_name_str(&first.value)
                ));
            }
        };
        return Err(pyrust_core::type_err!(
            "{owner}.__new__({actual}): {actual} is not a subtype of {owner}"
        ));
    }
    let rest = &args[1..];
    match expected {
        OpaqueTypeClass::Code => code_type_ctor(interp, rest),
        OpaqueTypeClass::Traceback => traceback_type_ctor(interp, rest),
        OpaqueTypeClass::Cell => cell_type_ctor(interp, rest),
        _ => unreachable!(),
    }
}
