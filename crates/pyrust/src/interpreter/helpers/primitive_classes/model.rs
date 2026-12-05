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
/// `collections._deque_iterator`; the others are discovered through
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
    // Issue #3852: the remaining concrete `builtins` iterator types, each a
    // lazily-built, non-subclassable class singleton (see
    // `type_objects/iterator_types.rs`). Their frames carry no provenance tag:
    // [`Self::of_frame`] classifies a native frame from the CPython type name
    // the iterator factory stamped on it, and `native_iterator_class` maps the
    // dedicated range / callable / `__getitem__` cursor states.
    ListIterator,
    ListReverseIterator,
    TupleIterator,
    StrIterator,
    StrAsciiIterator,
    BytesIterator,
    RangeIterator,
    LongRangeIterator,
    SetIterator,
    DictKeyIterator,
    DictValueIterator,
    DictItemIterator,
    DictReverseKeyIterator,
    DictReverseValueIterator,
    DictReverseItemIterator,
    CallableIterator,
    /// The legacy `__getitem__` sequence cursor, CPython's `iterator` type.
    SequenceIterator,
    MemoryIterator,
    /// `collections.OrderedDict`'s key/value/item cursor (`odict_iterator`),
    /// whose type CPython reports under `builtins`.
    OrderedDictIterator,
}

/// Number of [`NativeIteratorClass::BUILTIN_ITERATOR_TYPES`].
pub(crate) const BUILTIN_ITERATOR_TYPE_COUNT: usize = 19;

impl NativeIteratorClass {
    /// All non-`reversed` concrete native iterator classes (bytearray + deque).
    /// `Reversed` reuses `BuiltinTypeClass::Reversed` instead.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 3] = [Self::Bytearray, Self::Deque, Self::DequeReverse];

    /// Iterator classes owned by `collections.deque` (lazily initialized).
    pub(crate) const DEQUE: [Self; 2] = [Self::Deque, Self::DequeReverse];

    /// The lazily-built `builtins` iterator types of issue #3852, in the order
    /// of their per-thread singleton cells.
    pub(crate) const BUILTIN_ITERATOR_TYPES: [Self; BUILTIN_ITERATOR_TYPE_COUNT] = [
        Self::ListIterator,
        Self::ListReverseIterator,
        Self::TupleIterator,
        Self::StrIterator,
        Self::StrAsciiIterator,
        Self::BytesIterator,
        Self::RangeIterator,
        Self::LongRangeIterator,
        Self::SetIterator,
        Self::DictKeyIterator,
        Self::DictValueIterator,
        Self::DictItemIterator,
        Self::DictReverseKeyIterator,
        Self::DictReverseValueIterator,
        Self::DictReverseItemIterator,
        Self::CallableIterator,
        Self::SequenceIterator,
        Self::MemoryIterator,
        Self::OrderedDictIterator,
    ];

    /// This type's slot in [`Self::BUILTIN_ITERATOR_TYPES`], or `None` for the
    /// bytearray / deque / `reversed` classes owned elsewhere.
    pub(crate) const fn builtin_type_index(self) -> Option<usize> {
        let index = self as usize;
        let first = Self::ListIterator as usize;
        if index >= first {
            Some(index - first)
        } else {
            None
        }
    }

    pub(crate) const fn full_type_name(self) -> &'static str {
        match self {
            Self::Deque => "collections._deque_iterator",
            Self::DequeReverse => "collections._deque_reverse_iterator",
            other => other.class_name(),
        }
    }

    pub(crate) const fn class_name(self) -> &'static str {
        match self {
            Self::Bytearray => "bytearray_iterator",
            Self::Deque => "_deque_iterator",
            Self::DequeReverse => "_deque_reverse_iterator",
            Self::Reversed => "reversed",
            Self::ListIterator => "list_iterator",
            Self::ListReverseIterator => "list_reverseiterator",
            Self::TupleIterator => "tuple_iterator",
            Self::StrIterator => "str_iterator",
            Self::StrAsciiIterator => "str_ascii_iterator",
            Self::BytesIterator => "bytes_iterator",
            Self::RangeIterator => "range_iterator",
            Self::LongRangeIterator => "longrange_iterator",
            Self::SetIterator => "set_iterator",
            Self::DictKeyIterator => "dict_keyiterator",
            Self::DictValueIterator => "dict_valueiterator",
            Self::DictItemIterator => "dict_itemiterator",
            Self::DictReverseKeyIterator => "dict_reversekeyiterator",
            Self::DictReverseValueIterator => "dict_reversevalueiterator",
            Self::DictReverseItemIterator => "dict_reverseitemiterator",
            Self::CallableIterator => "callable_iterator",
            Self::SequenceIterator => "iterator",
            Self::MemoryIterator => "memory_iterator",
            Self::OrderedDictIterator => "odict_iterator",
        }
    }

    pub(crate) const fn module(self) -> &'static str {
        match self {
            Self::Deque | Self::DequeReverse => "collections",
            _ => "builtins",
        }
    }

    /// The methods CPython 3.12.3 defines in this type's own `__dict__`, in
    /// its dictionary order (slot wrappers, then `tp_methods`). `__doc__` and
    /// the deque iterators' `__new__` are added by the class builders.
    pub(crate) const fn class_methods(self) -> &'static [&'static str] {
        const FULL: &[&str] = &[
            "__getattribute__",
            "__iter__",
            "__next__",
            "__length_hint__",
            "__reduce__",
            "__setstate__",
        ];
        const HINT_REDUCE: &[&str] = &[
            "__getattribute__",
            "__iter__",
            "__next__",
            "__length_hint__",
            "__reduce__",
        ];
        match self {
            Self::Bytearray
            | Self::ListIterator
            | Self::ListReverseIterator
            | Self::TupleIterator
            | Self::StrIterator
            | Self::StrAsciiIterator
            | Self::BytesIterator
            | Self::RangeIterator
            | Self::LongRangeIterator
            | Self::SequenceIterator
            | Self::Reversed => FULL,
            Self::Deque
            | Self::DequeReverse
            | Self::SetIterator
            | Self::DictKeyIterator
            | Self::DictValueIterator
            | Self::DictItemIterator => HINT_REDUCE,
            // CPython's reverse dict iterators inherit `object.__getattribute__`.
            Self::DictReverseKeyIterator
            | Self::DictReverseValueIterator
            | Self::DictReverseItemIterator => {
                &["__iter__", "__next__", "__length_hint__", "__reduce__"]
            }
            Self::CallableIterator | Self::OrderedDictIterator => {
                &["__getattribute__", "__iter__", "__next__", "__reduce__"]
            }
            // `memory_iterator` has no reducer of its own: `object.__reduce__`
            // refuses it.
            Self::MemoryIterator => &["__getattribute__", "__iter__", "__next__"],
        }
    }

    /// Whether `method` is defined by this type itself rather than inherited
    /// from `object`.
    pub(crate) fn defines_method(self, method: &str) -> bool {
        self.class_methods().contains(&method)
    }

    /// Classify one of issue #3852's frame-backed iterators by the CPython type
    /// name its constructor stamped on the frame.
    pub(crate) fn from_frame_type_name(name: &str) -> Option<Self> {
        Some(match name {
            "list_iterator" => Self::ListIterator,
            "list_reverseiterator" => Self::ListReverseIterator,
            "tuple_iterator" => Self::TupleIterator,
            "str_iterator" => Self::StrIterator,
            "str_ascii_iterator" => Self::StrAsciiIterator,
            "bytes_iterator" => Self::BytesIterator,
            "set_iterator" => Self::SetIterator,
            "dict_keyiterator" => Self::DictKeyIterator,
            "dict_valueiterator" => Self::DictValueIterator,
            "dict_itemiterator" => Self::DictItemIterator,
            "dict_reversekeyiterator" => Self::DictReverseKeyIterator,
            "dict_reversevalueiterator" => Self::DictReverseValueIterator,
            "dict_reverseitemiterator" => Self::DictReverseItemIterator,
            "memory_iterator" => Self::MemoryIterator,
            "odict_iterator" => Self::OrderedDictIterator,
            _ => return None,
        })
    }

    /// The `builtins` iterator type whose `tp_name` is `name`, for the
    /// type-qualified unbound descriptors (`list_iterator.__next__`).
    pub(crate) fn builtin_iterator_type_by_name(name: &str) -> Option<Self> {
        Self::BUILTIN_ITERATOR_TYPES
            .into_iter()
            .find(|kind| kind.class_name() == name)
    }

    /// Any concrete iterator class other than the public `reversed` type, by
    /// its full `tp_name` (`bytearray_iterator`,
    /// `collections._deque_iterator`, `list_iterator`, …). Drives the
    /// slot-wrapper / method-descriptor presentation of their class-level
    /// descriptors.
    pub(crate) fn concrete_iterator_type_by_full_name(name: &str) -> Option<Self> {
        match name {
            "bytearray_iterator" => Some(Self::Bytearray),
            "collections._deque_iterator" => Some(Self::Deque),
            "collections._deque_reverse_iterator" => Some(Self::DequeReverse),
            _ => Self::builtin_iterator_type_by_name(name),
        }
    }

    /// The concrete class of a native frame: its typed provenance when it has
    /// one, otherwise the type its stamped CPython name denotes.
    #[inline]
    pub(crate) fn of_frame(frame: &NativeIterFrame) -> Option<Self> {
        frame
            .class
            .or_else(|| Self::from_frame_type_name(frame.type_name))
    }

    pub(crate) fn singleton(self) -> Rc<RefCell<PyClass>> {
        match self {
            Self::Reversed => BuiltinTypeClass::Reversed.singleton(),
            Self::Bytearray => BYTEARRAY_ITERATOR_CLASS.with(Rc::clone),
            Self::Deque => DEQUE_ITERATOR_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_deque_iterator_classes)[0])),
            Self::DequeReverse => DEQUE_ITERATOR_CLASSES
                .with(|cell| Rc::clone(&cell.get_or_init(build_deque_iterator_classes)[1])),
            builtin => crate::interpreter::builtin_iterator_type_singleton(builtin),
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
        DEQUE_ITERATOR_CLASSES
            .with(|cell| {
                let classes = cell.get()?;
                Self::DEQUE
                    .into_iter()
                    .zip(classes)
                    .find_map(|(kind, candidate)| (ptr == Rc::as_ptr(candidate)).then_some(kind))
            })
            .or_else(|| crate::interpreter::builtin_iterator_type_of_class(class))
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
