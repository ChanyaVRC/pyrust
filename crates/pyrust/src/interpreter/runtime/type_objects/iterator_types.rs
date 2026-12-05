// The concrete `builtins` iterator types (`list_iterator`, `range_iterator`,
// `dict_keyiterator`, `callable_iterator`, `iterator`, …) as real class
// objects (issue #3852).
//
// PyRust stores every built-in iterator in shared `GeneratorCell` storage, so
// these types used to surface as `BuiltinFunction` name tokens.  Each is now a
// lazily-built `PyClass` singleton with `object` as its only base, exactly the
// shape of CPython's static `PyTypeObject`s: not subclassable, not
// instantiable ("cannot create '<tp_name>' instances"), and with a class
// dictionary holding the slot wrappers / method descriptors CPython 3.12.3
// defines for the type (`NativeIteratorClass::class_methods`).
//
// The class-level descriptors are type-qualified `BuiltinFunction` sentinels
// (`list_iterator.__next__`) dispatched by the unregistered-descriptor adapter
// onto `Interpreter::call_native_iterator_unbound`, which validates the
// receiver's concrete type before running the iterator's own protocol.  None
// of this is reached by `for` loops, `next()` or `iter()`.

// Thread-local justification:
// (a) Why `thread_local!`: the iterator type singletons are `!Send`
//     `Rc<RefCell<PyClass>>` values, like every other built-in class object.
//     Each sits behind a lazy `OnceCell` so a program that never asks for an
//     iterator's type allocates none of them.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one thread
//     share the immutable built-in type objects; separate threads build their
//     own independent singletons.
pyrust_core::gil_local! {
    static BUILTIN_ITERATOR_TYPE_CLASSES:
        [std::cell::OnceCell<Rc<RefCell<PyClass>>>; BUILTIN_ITERATOR_TYPE_COUNT] =
        const { [const { std::cell::OnceCell::new() }; BUILTIN_ITERATOR_TYPE_COUNT] };
}

fn builtin_iterator_type_index(kind: NativeIteratorClass) -> usize {
    kind.builtin_type_index()
        .expect("only the issue #3852 iterator types live in this table")
}

/// This thread's class singleton for one of the `builtins` iterator types,
/// built (and registered for constructor dispatch) on first use.
pub(crate) fn builtin_iterator_type_singleton(kind: NativeIteratorClass) -> Rc<RefCell<PyClass>> {
    let index = builtin_iterator_type_index(kind);
    BUILTIN_ITERATOR_TYPE_CLASSES.with(|cells| {
        let cell = &cells[index];
        if let Some(class) = cell.get() {
            return Rc::clone(class);
        }
        let class = build_builtin_iterator_type_class(kind);
        let class = Rc::clone(cell.get_or_init(|| class));
        super::register_lazy_class_dispatch(&class, cannot_create_iterator_ctor_for(index));
        class
    })
}

/// Non-initializing identity check: which `builtins` iterator type `class`
/// is, if any.
pub(crate) fn builtin_iterator_type_of_class(
    class: &Rc<RefCell<PyClass>>,
) -> Option<NativeIteratorClass> {
    let ptr = Rc::as_ptr(class);
    BUILTIN_ITERATOR_TYPE_CLASSES.with(|cells| {
        NativeIteratorClass::BUILTIN_ITERATOR_TYPES
            .into_iter()
            .zip(cells.iter())
            .find_map(|(kind, cell)| {
                cell.get()
                    .is_some_and(|built| Rc::as_ptr(built) == ptr)
                    .then_some(kind)
            })
    })
}

/// Register every already-built iterator type in the primitive constructor
/// table (`register_lazy_class_dispatch` covers types built later).
pub(crate) fn for_each_materialized_builtin_iterator_type(
    mut register: impl FnMut(&Rc<RefCell<PyClass>>, crate::builtin_registry::BuiltinDispatchFn),
) {
    BUILTIN_ITERATOR_TYPE_CLASSES.with(|cells| {
        for (index, cell) in cells.iter().enumerate() {
            if let Some(class) = cell.get() {
                register(class, cannot_create_iterator_ctor_for(index));
            }
        }
    });
}

#[cold]
#[inline(never)]
fn build_builtin_iterator_type_class(kind: NativeIteratorClass) -> Rc<RefCell<PyClass>> {
    let object = super::OBJECT_CLASS.with(Rc::clone);
    let name = kind.class_name();
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    for method in kind.class_methods() {
        attrs.insert(
            (*method).to_string(),
            Value::builtin_function(super::registered_builtin_method_name(name, method)),
        );
    }
    attrs.insert("__doc__".to_string(), Value::none());
    let mut class = PyClass::new(name, name, Some(Rc::clone(&object)), attrs);
    class.non_subclassable_name = Some(name);
    let class = Rc::new(RefCell::new(class));
    object
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    class
}

fn cannot_create_iterator_ctor_for(index: usize) -> crate::builtin_registry::BuiltinDispatchFn {
    const CTORS: [crate::builtin_registry::BuiltinDispatchFn; BUILTIN_ITERATOR_TYPE_COUNT] = [
        cannot_create_iterator_ctor::<0>,
        cannot_create_iterator_ctor::<1>,
        cannot_create_iterator_ctor::<2>,
        cannot_create_iterator_ctor::<3>,
        cannot_create_iterator_ctor::<4>,
        cannot_create_iterator_ctor::<5>,
        cannot_create_iterator_ctor::<6>,
        cannot_create_iterator_ctor::<7>,
        cannot_create_iterator_ctor::<8>,
        cannot_create_iterator_ctor::<9>,
        cannot_create_iterator_ctor::<10>,
        cannot_create_iterator_ctor::<11>,
        cannot_create_iterator_ctor::<12>,
        cannot_create_iterator_ctor::<13>,
        cannot_create_iterator_ctor::<14>,
        cannot_create_iterator_ctor::<15>,
        cannot_create_iterator_ctor::<16>,
        cannot_create_iterator_ctor::<17>,
        cannot_create_iterator_ctor::<18>,
    ];
    CTORS[index]
}

/// CPython leaves `tp_new` unset on these types, so calling one raises
/// `TypeError: cannot create '<tp_name>' instances`.
fn cannot_create_iterator_ctor<const INDEX: usize>(
    _interp: &mut Interpreter,
    _args: &[ExpandedCallArg],
) -> Result<Value> {
    Err(PyError::named(
        "TypeError",
        format!(
            "cannot create '{}' instances",
            NativeIteratorClass::BUILTIN_ITERATOR_TYPES[INDEX].class_name()
        ),
    ))
}
