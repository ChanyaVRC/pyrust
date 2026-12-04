/// Holder for the per-primitive `PyClass` Rc's.  Constructed once per
/// thread at startup, then cloned cheaply (Rc::clone) on every `type(x)` /
/// `resolve_builtin("int")` etc. call.
pub(crate) struct PrimitiveClasses {
    pub(crate) bool_class: Rc<RefCell<PyClass>>,
    pub(crate) bytearray_class: Rc<RefCell<PyClass>>,
    pub(crate) bytes_class: Rc<RefCell<PyClass>>,
    pub(crate) complex_class: Rc<RefCell<PyClass>>,
    pub(crate) dict_class: Rc<RefCell<PyClass>>,
    pub(crate) ellipsis_class: Rc<RefCell<PyClass>>,
    pub(crate) float_class: Rc<RefCell<PyClass>>,
    pub(crate) frozenset_class: Rc<RefCell<PyClass>>,
    pub(crate) int_class: Rc<RefCell<PyClass>>,
    pub(crate) list_class: Rc<RefCell<PyClass>>,
    pub(crate) mappingproxy_class: Rc<RefCell<PyClass>>,
    pub(crate) none_class: Rc<RefCell<PyClass>>,
    pub(crate) notimplemented_class: Rc<RefCell<PyClass>>,
    pub(crate) set_class: Rc<RefCell<PyClass>>,
    pub(crate) str_class: Rc<RefCell<PyClass>>,
    pub(crate) tuple_class: Rc<RefCell<PyClass>>,
}

/// Runtime-local spelling for the cross-crate canonical class tag. Primitive
/// layout/slot code consumes only tags for which `is_primitive()` is true.
pub(crate) type PrimitiveClassKind = pyrust_core::CanonicalClassTag;

/// The `builtins` types that are real classes in CPython but carry no
/// primitive storage variant of their own — they wrap an iterator state or an
/// opaque built-in object instead (issue #3000).
///
/// `range` is deliberately absent: it predates this group and owns a separate
/// singleton with slot-dunder attributes ([`range_class_singleton`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BuiltinTypeClass {
    Zip,
    Map,
    Filter,
    Enumerate,
    Slice,
    Reversed,
    MemoryView,
    /// Issue #3816: `property`, `staticmethod`, `classmethod` and `super`.
    /// Exact instances keep their native representation (a `property`
    /// builtin object, a kind-tagged function, a super proxy); a Python
    /// subclass instance carries one as its `__builtin_data__` backing.
    Property,
    StaticMethod,
    ClassMethod,
    Super,
}

/// The six opaque dictionary-view classes in CPython: three plain views and
/// their three OrderedDict-specific final subclasses. Unlike
/// [`BuiltinTypeClass`], none of these names is bound in the `builtins` module.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DictViewClass {
    Keys,
    Items,
    Values,
    OrderedKeys,
    OrderedItems,
    OrderedValues,
}

/// Concrete iterator classes whose public identity differs from their shared
/// generator-backed storage. CPython publishes the forward deque iterator as
/// `collections._deque_iterator`; the other two are discovered through
/// `type(iterator)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NativeIteratorClass {
    Bytearray,
    Deque,
    DequeReverse,
    /// The generic reverse-sequence cursor uses the already-public
    /// [`BuiltinTypeClass::Reversed`] singleton rather than owning another
    /// native-only class object. Keeping it in this typed provenance field
    /// distinguishes it from `list_reverseiterator` without consulting the
    /// presentation-only frame type name.
    Reversed,
}

impl NativeIteratorClass {
    /// All non-`reversed` concrete native iterator classes (bytearray + deque).
    /// `Reversed` reuses `BuiltinTypeClass::Reversed` instead.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 3] = [Self::Bytearray, Self::Deque, Self::DequeReverse];

    /// Iterator classes owned by `collections.deque` (lazily initialized).
    pub(crate) const DEQUE: [Self; 2] = [Self::Deque, Self::DequeReverse];

    pub(crate) const fn full_type_name(self) -> &'static str {
        match self {
            Self::Bytearray => "bytearray_iterator",
            Self::Deque => "collections._deque_iterator",
            Self::DequeReverse => "collections._deque_reverse_iterator",
            Self::Reversed => "reversed",
        }
    }

    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Bytearray => "bytearray_iterator",
            Self::Deque => "_deque_iterator",
            Self::DequeReverse => "_deque_reverse_iterator",
            Self::Reversed => "reversed",
        }
    }

    pub(crate) const fn module(self) -> &'static str {
        match self {
            Self::Bytearray => "builtins",
            Self::Deque | Self::DequeReverse => "collections",
            Self::Reversed => "builtins",
        }
    }

    pub(crate) fn singleton(self) -> Rc<RefCell<PyClass>> {
        match self {
            Self::Reversed => BuiltinTypeClass::Reversed.singleton(),
            Self::Bytearray => BYTEARRAY_ITERATOR_CLASS.with(Rc::clone),
            Self::Deque => DEQUE_ITERATOR_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_deque_iterator_classes)[0])),
            Self::DequeReverse => DEQUE_ITERATOR_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_deque_iterator_classes)[1])),
        }
    }

    pub(crate) fn from_class(class: &Rc<RefCell<PyClass>>) -> Option<Self> {
        let ptr = Rc::as_ptr(class);
        if ptr == Rc::as_ptr(&BuiltinTypeClass::Reversed.singleton()) {
            return Some(Self::Reversed);
        }
        if BYTEARRAY_ITERATOR_CLASS.with(|candidate| ptr == Rc::as_ptr(candidate)) {
            return Some(Self::Bytearray);
        }
        DEQUE_ITERATOR_CLASSES.with(|cell| {
            let classes = cell.get()?;
            Self::DEQUE
                .into_iter()
                .zip(classes)
                .find_map(|(kind, candidate)| (ptr == Rc::as_ptr(candidate)).then_some(kind))
        })
    }
}

impl DictViewClass {
    pub(crate) const PLAIN: [Self; 3] = [Self::Keys, Self::Items, Self::Values];
    pub(crate) const ORDERED: [Self; 3] =
        [Self::OrderedKeys, Self::OrderedItems, Self::OrderedValues];
    pub(crate) const ALL: [Self; 6] = [
        Self::Keys,
        Self::Items,
        Self::Values,
        Self::OrderedKeys,
        Self::OrderedItems,
        Self::OrderedValues,
    ];

    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Keys => pyrust_builtins::dict_views::DICT_KEYS_TYPE_NAME,
            Self::Items => pyrust_builtins::dict_views::DICT_ITEMS_TYPE_NAME,
            Self::Values => pyrust_builtins::dict_views::DICT_VALUES_TYPE_NAME,
            Self::OrderedKeys => pyrust_builtins::dict_views::ODICT_KEYS_TYPE_NAME,
            Self::OrderedItems => pyrust_builtins::dict_views::ODICT_ITEMS_TYPE_NAME,
            Self::OrderedValues => pyrust_builtins::dict_views::ODICT_VALUES_TYPE_NAME,
        }
    }

    pub(crate) const fn is_set_like(self) -> bool {
        matches!(
            self,
            Self::Keys | Self::Items | Self::OrderedKeys | Self::OrderedItems
        )
    }

    pub(crate) const fn is_ordered(self) -> bool {
        matches!(
            self,
            Self::OrderedKeys | Self::OrderedItems | Self::OrderedValues
        )
    }

    pub(crate) const fn view_kind(self) -> pyrust_builtins::dict_views::DictViewKind {
        match self {
            Self::Keys | Self::OrderedKeys => pyrust_builtins::dict_views::DictViewKind::Keys,
            Self::Items | Self::OrderedItems => pyrust_builtins::dict_views::DictViewKind::Items,
            Self::Values | Self::OrderedValues => pyrust_builtins::dict_views::DictViewKind::Values,
        }
    }

    pub(crate) const fn from_view(
        kind: pyrust_builtins::dict_views::DictViewKind,
        ordered: bool,
    ) -> Self {
        match (kind, ordered) {
            (pyrust_builtins::dict_views::DictViewKind::Keys, false) => Self::Keys,
            (pyrust_builtins::dict_views::DictViewKind::Items, false) => Self::Items,
            (pyrust_builtins::dict_views::DictViewKind::Values, false) => Self::Values,
            (pyrust_builtins::dict_views::DictViewKind::Keys, true) => Self::OrderedKeys,
            (pyrust_builtins::dict_views::DictViewKind::Items, true) => Self::OrderedItems,
            (pyrust_builtins::dict_views::DictViewKind::Values, true) => Self::OrderedValues,
        }
    }

    pub(crate) fn from_class_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.class_name() == name)
    }

    pub(crate) fn from_class(class: &Rc<RefCell<PyClass>>) -> Option<Self> {
        let ptr = Rc::as_ptr(class);
        if let Some(kind) = DICT_VIEW_CLASSES.with(|classes| {
            Self::PLAIN
                .into_iter()
                .zip(classes)
                .find_map(|(kind, candidate)| (ptr == Rc::as_ptr(candidate)).then_some(kind))
        }) {
            return Some(kind);
        }
        ODICT_VIEW_CLASSES.with(|cell| {
            let classes = cell.get()?;
            Self::ORDERED
                .into_iter()
                .zip(classes)
                .find_map(|(kind, candidate)| (ptr == Rc::as_ptr(candidate)).then_some(kind))
        })
    }

    pub(crate) fn singleton(self) -> Rc<RefCell<PyClass>> {
        match self {
            Self::Keys => DICT_VIEW_CLASSES.with(|classes| Rc::clone(&classes[0])),
            Self::Items => DICT_VIEW_CLASSES.with(|classes| Rc::clone(&classes[1])),
            Self::Values => DICT_VIEW_CLASSES.with(|classes| Rc::clone(&classes[2])),
            Self::OrderedKeys => ODICT_VIEW_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_odict_view_classes)[0])),
            Self::OrderedItems => ODICT_VIEW_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_odict_view_classes)[1])),
            Self::OrderedValues => ODICT_VIEW_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_odict_view_classes)[2])),
        }
    }
}

impl BuiltinTypeClass {
    /// Every member, in the order the per-thread singleton array stores them.
    pub(crate) const ALL: [Self; 11] = [
        Self::Zip,
        Self::Map,
        Self::Filter,
        Self::Enumerate,
        Self::Slice,
        Self::Reversed,
        Self::MemoryView,
        Self::Property,
        Self::StaticMethod,
        Self::ClassMethod,
        Self::Super,
    ];

    /// Members whose native layout may be inherited by a Python subclass.
    /// `slice` and `memoryview` are deliberately absent because CPython does
    /// not set `Py_TPFLAGS_BASETYPE` on them.
    pub(crate) const SUBCLASSABLE: [Self; 9] = [
        Self::Zip,
        Self::Map,
        Self::Filter,
        Self::Enumerate,
        Self::Reversed,
        Self::Property,
        Self::StaticMethod,
        Self::ClassMethod,
        Self::Super,
    ];

    /// The descriptor types of issue #3816, whose class dictionaries carry
    /// native method and member descriptors rather than iterator slots.
    pub(crate) const fn is_descriptor_type(self) -> bool {
        matches!(
            self,
            Self::Property | Self::StaticMethod | Self::ClassMethod | Self::Super
        )
    }

    /// Inverse of [`Self::class_name`].
    pub(crate) fn from_class_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.class_name() == name)
    }

    /// The Python-visible class name, which is also this type's `builtins`
    /// binding and its constructor's key in the builtin registry.
    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Map => "map",
            Self::Filter => "filter",
            Self::Enumerate => "enumerate",
            Self::Slice => "slice",
            Self::Reversed => "reversed",
            Self::MemoryView => "memoryview",
            Self::Property => "property",
            Self::StaticMethod => "staticmethod",
            Self::ClassMethod => "classmethod",
            Self::Super => "super",
        }
    }

    pub(crate) const fn tag(self) -> pyrust_core::BuiltinTypeClassTag {
        match self {
            Self::Zip => pyrust_core::BuiltinTypeClassTag::Zip,
            Self::Map => pyrust_core::BuiltinTypeClassTag::Map,
            Self::Filter => pyrust_core::BuiltinTypeClassTag::Filter,
            Self::Enumerate => pyrust_core::BuiltinTypeClassTag::Enumerate,
            Self::Slice => pyrust_core::BuiltinTypeClassTag::Slice,
            Self::Reversed => pyrust_core::BuiltinTypeClassTag::Reversed,
            Self::MemoryView => pyrust_core::BuiltinTypeClassTag::MemoryView,
            Self::Property => pyrust_core::BuiltinTypeClassTag::Property,
            Self::StaticMethod => pyrust_core::BuiltinTypeClassTag::StaticMethod,
            Self::ClassMethod => pyrust_core::BuiltinTypeClassTag::ClassMethod,
            Self::Super => pyrust_core::BuiltinTypeClassTag::Super,
        }
    }

    pub(crate) const fn from_tag(tag: pyrust_core::BuiltinTypeClassTag) -> Self {
        match tag {
            pyrust_core::BuiltinTypeClassTag::Zip => Self::Zip,
            pyrust_core::BuiltinTypeClassTag::Map => Self::Map,
            pyrust_core::BuiltinTypeClassTag::Filter => Self::Filter,
            pyrust_core::BuiltinTypeClassTag::Enumerate => Self::Enumerate,
            pyrust_core::BuiltinTypeClassTag::Slice => Self::Slice,
            pyrust_core::BuiltinTypeClassTag::Reversed => Self::Reversed,
            pyrust_core::BuiltinTypeClassTag::MemoryView => Self::MemoryView,
            pyrust_core::BuiltinTypeClassTag::Property => Self::Property,
            pyrust_core::BuiltinTypeClassTag::StaticMethod => Self::StaticMethod,
            pyrust_core::BuiltinTypeClassTag::ClassMethod => Self::ClassMethod,
            pyrust_core::BuiltinTypeClassTag::Super => Self::Super,
        }
    }

    /// CPython gives `zip` / `map` / `filter` / `enumerate` / `reversed` the
    /// `Py_TPFLAGS_BASETYPE` flag, so they may be subclassed; `slice` and
    /// `memoryview` do not have it and raise `TypeError: type '<name>' is not
    /// an acceptable base type`.
    const fn non_subclassable_name(self) -> Option<&'static str> {
        match self {
            Self::Slice => Some("slice"),
            Self::MemoryView => Some("memoryview"),
            _ => None,
        }
    }

    /// This thread's `PyClass` singleton.
    pub(crate) fn singleton(self) -> Rc<RefCell<PyClass>> {
        BUILTIN_TYPE_CLASSES.with(|classes| Rc::clone(&classes[self as usize]))
    }

    /// Whether `class` is exactly this thread's singleton, without touching
    /// its reference count.
    #[inline]
    pub(crate) fn is_singleton(self, class: &Rc<RefCell<PyClass>>) -> bool {
        BUILTIN_TYPE_CLASSES.with(|classes| Rc::ptr_eq(&classes[self as usize], class))
    }
}

/// Classify a primitive class by its immutable interpreter-owned tag.
///
/// Unlike reading `PyClass::name`, this remains correct if Python-visible
/// metadata is changed internally, and a user class named `list`/`int`/etc.
/// can never be mistaken for the corresponding built-in.
#[inline]
pub(crate) fn primitive_class_kind(class: &Rc<RefCell<PyClass>>) -> Option<PrimitiveClassKind> {
    class
        .borrow()
        .canonical_tag
        .filter(|tag| tag.is_primitive())
}
