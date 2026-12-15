/// Return the errno-specific OSError subclass `Rc` for a given errno value,
/// mirroring CPython 3.12's `_Py_errnomap` table in `Objects/exceptions.c`.
/// Returns `None` when the errno has no mapped subclass (plain `OSError` is
/// used in that case).  Only called when the constructor class is exactly
/// `OSError`; subclasses are never remapped.
fn oserror_subclass_for_errno(errno: i64) -> Option<Rc<RefCell<PyClass>>> {
    pyrust_core::errno_to_oserror_class(errno).and_then(lookup_exc_class)
}

/// Read the integer value CPython uses for `OSError` `winerror` argument
/// conversion (`PyLong_Check` + `PyLong_AsLong`, where `long` is 32-bit
/// signed on Windows).
#[cfg(windows)]
fn oserror_parse_winerror_long(value: &Value) -> Result<Option<i32>> {
    let integer = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => value.clone(),
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            let int_class = canonical_class_by_tag(pyrust_core::CanonicalClassTag::Int);
            if !class_is_subclass_of(&class, &int_class) {
                return Ok(None);
            }
            let Some(backing) = builtin_data_backing(value) else {
                return Ok(None);
            };
            backing
        }
        _ => return Ok(None),
    };
    let Some(code) = value_to_bigint(&integer).and_then(|n| n.to_i32()) else {
        return Err(pyrust_core::overflow_err!(
            "Python int too large to convert to C long"
        ));
    };
    Ok(Some(code))
}

/// Read the integer value CPython uses for exact `OSError` errno remapping.
///
/// `PyLong_Check` accepts bool and int subclasses, but this lookup must not run
/// an arbitrary `__index__` method. PyRust stores an int subclass's immutable
/// base value in `__builtin_data__`, so verify its canonical ancestry before
/// reading that backing and leave every other object untouched.
fn oserror_remap_errno(value: &Value) -> Option<i64> {
    let integer = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => value.clone(),
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            let int_class = canonical_class_by_tag(pyrust_core::CanonicalClassTag::Int);
            if !class_is_subclass_of(&class, &int_class) {
                return None;
            }
            builtin_data_backing(value)?
        }
        _ => return None,
    };
    value_to_bigint(&integer).and_then(|integer| integer.to_i64())
}

/// The structured state `OSError`'s constructor derives from its positional
/// arguments (CPython 3.12 `oserror_parse_args` + `oserror_init`).
pub(crate) struct OsErrorFields {
    /// `errno` / `strerror` are set together, only for 2..=5 arguments;
    /// `None` here is the C `NULL` (an absent native slot), not Python `None`.
    errno_and_strerror: Option<(Value, Value)>,
    /// A real (non-`None`) `filename`, and then the optional `filename2`.
    filename: Option<Value>,
    filename2: Option<Value>,
    /// The Windows-only 4th positional argument (`winerror`); `None` is the C
    /// `NULL` (slot absent), distinct from `Some(Value::none())`.
    #[cfg(windows)]
    winerror: Option<Value>,
    /// The final `args` tuple contents.
    args: Vec<Value>,
}

/// Parse `OSError(*args)` the way `OSError_new` / `OSError_init` do.
///
/// Two to five positional arguments populate `errno`, `strerror`, `filename`,
/// `winerror` (Windows only), and `filename2`.  On Windows, when the 4th
/// argument (`winerror`) is an integer (`PyLong_Check`), `errno` (and
/// `args[0]`) is overwritten with `winerror_to_errno(winerror)`.  Whenever a
/// real `filename` is supplied, `args` shrinks to `(errno, strerror)`; any
/// other argument count (0, 1, or more than 5) leaves every field unset and
/// `args` untouched.  A `None` filename also keeps `args` whole and drops
/// `filename2`.
pub(crate) fn oserror_parse_constructor_args(args: &[Value]) -> Result<OsErrorFields> {
    let mut fields = OsErrorFields {
        errno_and_strerror: None,
        filename: None,
        filename2: None,
        #[cfg(windows)]
        winerror: None,
        args: args.to_vec(),
    };
    if !(2..=5).contains(&args.len()) {
        return Ok(fields);
    }
    #[cfg(windows)]
    let myerrno = if let Some(winerror_arg) = args.get(3) {
        fields.winerror = Some(winerror_arg.clone());
        if let Some(code) = oserror_parse_winerror_long(winerror_arg)? {
            let mapped = Value::int(pyrust_core::winerror_to_errno(code as u32));
            fields.args[0] = mapped.clone();
            mapped
        } else {
            args[0].clone()
        }
    } else {
        args[0].clone()
    };
    #[cfg(not(windows))]
    let myerrno = args[0].clone();
    let strerror = args[1].clone();
    fields.errno_and_strerror = Some((myerrno, strerror));
    if let Some(filename) = args.get(2).filter(|filename| !filename.is_none()) {
        fields.filename = Some(filename.clone());
        fields.filename2 = args
            .get(4)
            .filter(|filename2| !filename2.is_none())
            .cloned();
        fields.args.truncate(2);
    }
    Ok(fields)
}

impl OsErrorFields {
    /// Write the parsed state onto an instance's native slots, as
    /// `oserror_init` does: `args`, `errno`, `strerror` (and `winerror` on
    /// Windows) are always replaced (cleared when the arguments carried none),
    /// while `filename` and `filename2` are only ever set — re-initialising
    /// with fewer arguments keeps the earlier ones.
    pub(crate) fn store(self, attrs: &mut InstanceAttrs) {
        attrs.insert_slot("args", Value::tuple(self.args));
        match self.errno_and_strerror {
            Some((errno, strerror)) => {
                attrs.insert_slot("errno", errno);
                attrs.insert_slot("strerror", strerror);
            }
            None => {
                attrs.shift_remove_slot("errno");
                attrs.shift_remove_slot("strerror");
            }
        }
        #[cfg(windows)]
        match self.winerror {
            Some(winerror) => {
                attrs.insert_slot("winerror", winerror);
            }
            None => {
                attrs.shift_remove_slot("winerror");
            }
        }
        if let Some(filename) = self.filename {
            attrs.insert_slot("filename", filename);
        }
        if let Some(filename2) = self.filename2 {
            attrs.insert_slot("filename2", filename2);
        }
    }
}

/// The constructor arguments that rebuild `exception` (`BaseException.__reduce__`,
/// `copy`, `pickle`): its `args` tuple, except that an `OSError` with a
/// `filename` gets it (and `filename2`) re-attached, since the constructor
/// strips both from `args` (CPython `OSError_reduce`).
pub(crate) fn exception_reduce_args(exception: &Rc<RefCell<PyInstance>>) -> Value {
    let inst = exception.borrow();
    let args = inst
        .attrs
        .get_slot("args")
        .cloned()
        .unwrap_or_else(|| Value::tuple(Vec::new()));
    let Some(items) = args.as_tuple() else {
        return args;
    };
    let Some(filename) = inst
        .attrs
        .get_slot("filename")
        .filter(|filename| !filename.is_none())
    else {
        return args;
    };
    if items.len() < 2 || !classify_exception_class(&inst.class).os_error {
        return args;
    }
    let mut rebuilt = vec![items[0].clone(), items[1].clone(), filename.clone()];
    if let Some(filename2) = inst
        .attrs
        .get_slot("filename2")
        .filter(|filename2| !filename2.is_none())
    {
        rebuilt.push(Value::none());
        rebuilt.push(filename2.clone());
    }
    Value::tuple(rebuilt)
}

/// The native-slot state CPython's `AttributeError.__getstate__` and
/// `ImportError.__getstate__` add to an exception's pickled `__dict__`:
/// `name` and `args` for `AttributeError` (never `obj`, which may not be
/// picklable), and whichever of `name` / `path` / `name_from` are set for
/// `ImportError`.  An unset (`None`) field is left out, as in CPython where the
/// C member is `NULL`.
pub(crate) fn exception_native_reduce_state(
    exception: &Rc<RefCell<PyInstance>>,
) -> Vec<(&'static str, Value)> {
    let inst = exception.borrow();
    let kinds = classify_exception_class(&inst.class);
    let fields: &[&'static str] = if kinds.attribute_error {
        &["name", "args"]
    } else if kinds.import_error {
        &["name", "path", "name_from"]
    } else {
        return Vec::new();
    };
    fields
        .iter()
        .filter_map(|field| {
            let value = inst.attrs.get_slot(field)?;
            // `args` is always present; the keyword fields only when set.
            (*field == "args" || !value.is_none()).then(|| (*field, value.clone()))
        })
        .collect()
}

/// Whether `OSError` leaves argument parsing to `__init__` for this class:
/// CPython's `oserror_use_init` is true when a subclass overrides `__init__`
/// without also overriding `__new__`.  Such classes allocate an empty
/// instance in `__new__`; only `OSError.__init__` (reached through
/// `super().__init__(...)`) ever parses.
pub(crate) fn oserror_uses_init(kinds: &ExcClassKinds) -> bool {
    kinds.has_user_init && !kinds.has_user_new
}

/// Allocate an exception instance registered with the cyclic collector, so an
/// exception → traceback → frame-locals cycle holding it can be freed (U14d),
/// returning whether the allocation made an automatic collection due (U14e).
fn tracked_exception_returning_pending(
    class: Rc<RefCell<PyClass>>,
    attrs: InstanceAttrs,
) -> (Value, bool) {
    let instance = Rc::new(RefCell::new(PyInstance { class, attrs }));
    let pending = pyrust_core::gc_track_returns_pending(&instance);
    (Value::py_instance(instance), pending)
}

/// Allocate an exception instance registered with the cyclic collector, so an
/// exception → traceback → frame-locals cycle holding it can be freed (U14d).
fn tracked_exception(class: Rc<RefCell<PyClass>>, attrs: InstanceAttrs) -> Value {
    tracked_exception_returning_pending(class, attrs).0
}

/// Allocate an `OSError`-family instance whose arguments are parsed later by
/// `OSError.__init__` (see [`oserror_uses_init`]): empty `args`, every
/// structured field unset (reads as `None`).
pub(crate) fn instantiate_unparsed_os_error(class: Rc<RefCell<PyClass>>) -> Value {
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, _)| {
        Value::py_instance_exc_base_tracked(
            class,
            args_key,
            traceback_key,
            Value::tuple(Vec::new()),
            6,
        )
        .0
    })
}

/// The keyword-only constructor fields of the built-in exception families that
/// accept any (`NameError`, `ImportError`, `AttributeError`), with the base
/// class name CPython quotes in diagnostics.  `None` for every other class.
pub(crate) fn exception_keyword_schema(
    kinds: &ExcClassKinds,
) -> Option<(&'static str, &'static [&'static str])> {
    if kinds.name_error {
        Some(("NameError", &["name"]))
    } else if kinds.import_error {
        Some(("ImportError", &["name", "path", "name_from"]))
    } else if kinds.attribute_error {
        Some(("AttributeError", &["name", "obj"]))
    } else {
        None
    }
}

/// Parse keyword-only constructor arguments the way CPython's
/// `PyArg_ParseTupleAndKeywords(empty_tuple, kwds, "|$OO:Name", ...)` does in
/// `AttributeError_init`, `NameError_init` and `ImportError_init`.
///
/// `owner` is the base class name CPython puts in every diagnostic (even for a
/// subclass).  Returns one slot per `allowed` name, in `allowed` order; a
/// positional argument entry in `args` is skipped.
pub(crate) fn parse_exception_keywords(
    owner: &str,
    allowed: &[&str],
    args: &[ExpandedCallArg],
) -> Result<Vec<Option<Value>>> {
    let given = args.iter().filter(|arg| arg.name.is_some()).count();
    let mut found: Vec<Option<Value>> = vec![None; allowed.len()];
    if given == 0 {
        return Ok(found);
    }
    if given > allowed.len() {
        return Err(pyrust_core::type_err!(
            "{owner}() takes at most {} keyword argument{} ({given} given)",
            allowed.len(),
            if allowed.len() == 1 { "" } else { "s" }
        ));
    }
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        match allowed.iter().position(|candidate| *candidate == name) {
            Some(slot) => found[slot] = Some(arg.value.clone()),
            None => {
                return Err(pyrust_core::type_err!(
                    "'{name}' is an invalid keyword argument for {owner}()"
                ));
            }
        }
    }
    Ok(found)
}

// Thread-local justification:
// (a) Why `gil_local!`: holds `!Send` `Rc<str>` key handles that every
//     exception constructed under the GIL clones without atomic refcounts.
// (b) Multi-interpreter / multi-threaded impact: Python threads of one GIL
//     group share the handles (they alias the group's interned key strings);
//     independent interpreters on other OS threads own their own pair.
pyrust_core::gil_local! {
    /// Shared key handles for the C-style slots built-in exceptions start with
    /// (`args`, `__traceback__`, and `StopIteration`'s `value`), so
    /// constructing an exception does not look the names up in the
    /// attribute-key interner each time (issues #3426, #3918).
    static BASE_EXCEPTION_SLOT_KEYS: (Rc<str>, Rc<str>, Rc<str>) = (
        pyrust_core::intern_attr_key("args"),
        pyrust_core::intern_attr_key("__traceback__"),
        pyrust_core::intern_attr_key("value"),
    );
}

/// Slot storage for a freshly allocated `BaseException` instance: `args`, plus
/// `__traceback__` initialised to `None` as CPython 3.12 does at `__new__`
/// time.  The VM overwrites the latter once the exception is caught.
///
/// `capacity` is the number of slots the caller expects the instance to end
/// up with, so a family that adds its own attributes does not reallocate.
fn base_exception_attrs(args: Value, capacity: usize) -> InstanceAttrs {
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, _)| {
        InstanceAttrs::from_native_slots(
            [
                (Rc::clone(args_key), args),
                (Rc::clone(traceback_key), Value::none()),
            ],
            capacity,
        )
    })
}

/// `true` when `name` is a built-in exception class whose layout carries
/// nothing beyond `BaseException`'s own `args` + `__traceback__` slots and
/// defines no custom `__new__` / `__init__` (plain `ValueError`, `KeyError`,
/// `TypeError`, `RuntimeError`, ...).
#[inline]
pub(crate) fn is_builtin_base_layout_exception_name(name: &'static str) -> bool {
    matches!(
        name,
        "BaseException"
            | "Exception"
            | "ArithmeticError"
            | "OverflowError"
            | "ZeroDivisionError"
            | "FloatingPointError"
            | "LookupError"
            | "IndexError"
            | "KeyError"
            | "RuntimeError"
            | "RecursionError"
            | "NotImplementedError"
            | "TypeError"
            | "ValueError"
            | "AssertionError"
            | "EOFError"
            | "MemoryError"
            | "UnicodeError"
            | "BufferError"
            | "ReferenceError"
            | "SystemError"
            | "StopAsyncIteration"
            | "GeneratorExit"
            | "KeyboardInterrupt"
            | "Warning"
            | "UserWarning"
            | "DeprecationWarning"
            | "PendingDeprecationWarning"
            | "RuntimeWarning"
            | "SyntaxWarning"
            | "ResourceWarning"
            | "FutureWarning"
            | "ImportWarning"
            | "UnicodeWarning"
            | "BytesWarning"
            | "EncodingWarning"
    )
}

/// `true` when `kinds` belongs exclusively to the `StopIteration` built-in
/// exception family (`args`, `__traceback__`, and `value` only — no other
/// built-in family adds attributes or argument validation).
#[inline]
pub(crate) fn is_stop_iteration_layout_only(kinds: &ExcClassKinds) -> bool {
    kinds.stop_iteration
        && !(kinds.syntax_error
            || kinds.os_error
            || kinds.system_exit
            || kinds.unicode_decode_error
            || kinds.unicode_encode_error
            || kinds.unicode_translate_error
            || kinds.name_error
            || kinds.import_error
            || kinds.attribute_error
            || kinds.base_exception_group)
}

/// Pack all-positional [`ExpandedCallArg`]s straight into a tuple without an
/// intermediate `SmallVec` copy for the common 0- to 3-argument shapes
/// (issue #3918).
fn tuple_from_expanded_positional(args: &[ExpandedCallArg]) -> Value {
    match args {
        [] => Value::tuple_from_slice(&[]),
        [a] => Value::tuple_from_slice(std::slice::from_ref(&a.value)),
        [a, b] => Value::tuple_pair(a.value.clone(), b.value.clone()),
        [a, b, c] => Value::tuple_triple(a.value.clone(), b.value.clone(), c.value.clone()),
        _ => Value::tuple(args.iter().map(|arg| arg.value.clone()).collect()),
    }
}

/// Allocate an instance of an exception class that carries nothing beyond
/// `BaseException`'s own state ([`ExcClassKinds::has_base_layout_only`]),
/// packing `args` straight into its `args` tuple and reporting whether the
/// tracked allocation made an automatic GC collection due (U14d/U14e).
pub(crate) fn instantiate_base_layout_exception_returning_pending(
    class: Rc<RefCell<PyClass>>,
    args: &[Value],
) -> (Value, bool) {
    let args_tuple = Value::tuple_from_slice(args);
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, _)| {
        Value::py_instance_exc_base_tracked(class, args_key, traceback_key, args_tuple, 2)
    })
}

/// [`instantiate_base_layout_exception_returning_pending`] for an already
/// keyword-free `&[ExpandedCallArg]` slice, skipping any intermediate copy.
pub(crate) fn instantiate_base_layout_exception_expanded(
    class: Rc<RefCell<PyClass>>,
    args: &[ExpandedCallArg],
) -> (Value, bool) {
    let args_tuple = tuple_from_expanded_positional(args);
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, _)| {
        Value::py_instance_exc_base_tracked(class, args_key, traceback_key, args_tuple, 2)
    })
}

/// Allocate an instance of an exception class that carries nothing beyond
/// `BaseException`'s own state ([`ExcClassKinds::has_base_layout_only`]),
/// packing `args` straight into its `args` tuple (issue #3918).
pub(crate) fn instantiate_base_layout_exception(
    class: Rc<RefCell<PyClass>>,
    args: &[Value],
) -> Value {
    instantiate_base_layout_exception_returning_pending(class, args).0
}

/// Allocate a `StopIteration`-layout exception (`args`, `__traceback__`, and
/// `value = args[0] if args else None`) directly from `args`, reporting
/// whether the tracked allocation made an automatic GC collection due
/// (issue #3918).
pub(crate) fn instantiate_stop_iteration_exception_returning_pending(
    class: Rc<RefCell<PyClass>>,
    args: &[Value],
) -> (Value, bool) {
    let value = args.first().cloned().unwrap_or_else(Value::none);
    let args_tuple = Value::tuple_from_slice(args);
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, value_key)| {
        Value::py_instance_exc_stop_iter_tracked(
            class,
            args_key,
            traceback_key,
            value_key,
            args_tuple,
            value,
        )
    })
}

/// [`instantiate_stop_iteration_exception_returning_pending`] for an already
/// keyword-free `&[ExpandedCallArg]` slice, skipping any intermediate copy.
pub(crate) fn instantiate_stop_iteration_exception_expanded(
    class: Rc<RefCell<PyClass>>,
    args: &[ExpandedCallArg],
) -> (Value, bool) {
    let value = args
        .first()
        .map_or_else(Value::none, |arg| arg.value.clone());
    let args_tuple = tuple_from_expanded_positional(args);
    BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, value_key)| {
        Value::py_instance_exc_stop_iter_tracked(
            class,
            args_key,
            traceback_key,
            value_key,
            args_tuple,
            value,
        )
    })
}

/// [`instantiate_exception`] for exactly one argument.  The interpreter's own
/// raises (`KeyError(key)`, a named error with its message) take this path,
/// which builds the `args` tuple without an intermediate vector.
pub(crate) fn instantiate_exception_with_arg(class: Rc<RefCell<PyClass>>, arg: Value) -> Value {
    let kinds = classify_exception_class(&class);
    if kinds.has_base_layout_only() {
        return instantiate_base_layout_exception(class, &[arg]);
    }
    if is_stop_iteration_layout_only(&kinds) {
        return instantiate_stop_iteration_exception_returning_pending(class, &[arg]).0;
    }
    instantiate_exception_with_kinds(class, vec![arg], &kinds)
}

pub(crate) fn instantiate_exception(class: Rc<RefCell<PyClass>>, args: Vec<Value>) -> Value {
    // Classify the class against the special built-in exception families in
    // one non-cloning MRO walk (issue #1967). StopIteration is matched against
    // its canonical singleton during that same walk, preserving real subclass
    // handling without granting `.value` to an unrelated same-named class.
    let kinds = classify_exception_class(&class);
    instantiate_exception_with_kinds(class, args, &kinds)
}

/// Like [`instantiate_exception`] but takes a pre-computed [`ExcClassKinds`].
/// `construct_exception_instance` already classifies the class once to handle
/// keyword args / argument validation; threading that result through here
/// avoids a second redundant MRO classification walk per constructed exception.
pub(crate) fn instantiate_exception_with_kinds(
    class: Rc<RefCell<PyClass>>,
    args: Vec<Value>,
    kinds: &ExcClassKinds,
) -> Value {
    try_instantiate_exception_with_kinds(class, args, kinds)
        .expect("internal instantiate_exception_with_kinds called with invalid winerror")
}

/// Fallible counterpart of [`instantiate_exception_with_kinds`] for Python
/// constructor paths (`OSError(..., winerror)` may raise `OverflowError` on
/// Windows when `winerror` does not fit in a C `long`).
pub(crate) fn try_instantiate_exception_with_kinds(
    class: Rc<RefCell<PyClass>>,
    args: Vec<Value>,
    kinds: &ExcClassKinds,
) -> Result<Value> {
    // The common case (`ValueError`, `KeyError`, `TypeError`, a user subclass
    // of them, ...) carries nothing beyond `BaseException`'s own state, so
    // the argument vector becomes the `args` tuple directly and no family
    // check below applies (issue #3426).
    if kinds.has_base_layout_only() {
        return Ok(
            BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, _)| {
                Value::py_instance_exc_base_tracked(
                    class,
                    args_key,
                    traceback_key,
                    Value::tuple(args),
                    2,
                )
                .0
            }),
        );
    }
    if is_stop_iteration_layout_only(kinds) {
        let value = args.first().cloned().unwrap_or_else(Value::none);
        return Ok(
            BASE_EXCEPTION_SLOT_KEYS.with(|(args_key, traceback_key, value_key)| {
                Value::py_instance_exc_stop_iter_tracked(
                    class,
                    args_key,
                    traceback_key,
                    value_key,
                    Value::tuple(args),
                    value,
                )
                .0
            }),
        );
    }
    // Every family below adds at least one attribute to the two base slots.
    let mut attrs = base_exception_attrs(Value::tuple(args.clone()), 4);
    // CPython 3.12: StopIteration.__init__ sets self.value = args[0] if args else None.
    let is_stop_iteration = kinds.stop_iteration;
    let is_syntax_error = kinds.syntax_error;
    // OSError is the canonical name; IOError and EnvironmentError are aliases that
    // share the same Rc, so checking for "OSError" in the chain suffices.
    let is_os_error = kinds.os_error;
    let is_system_exit = kinds.system_exit;
    // Decode wins over encode wins over translate, matching the original
    // short-circuiting precedence.
    let is_unicode_decode_error = kinds.unicode_decode_error;
    let is_unicode_encode_error = !is_unicode_decode_error && kinds.unicode_encode_error;
    let is_unicode_translate_error =
        !is_unicode_decode_error && !is_unicode_encode_error && kinds.unicode_translate_error;
    // CPython 3.12: NameError (and its subclass UnboundLocalError) have a `.name`
    // attribute.  User-constructed instances (`NameError('msg')`) have `name = None`.
    // Interpreter-raised instances set the name via `instantiate_name_error` instead.
    let is_name_error = kinds.name_error;
    // CPython 3.12: ImportError (and its subclass ModuleNotFoundError) have `.name`
    // and `.path` attributes.  User-constructed instances (`ImportError('msg')`) have
    // both set to `None`.  Interpreter-raised instances set them via
    // `instantiate_import_error` instead.
    let is_import_error = kinds.import_error;
    // CPython 3.12: AttributeError has `.name` and `.obj` attributes.
    // User-constructed instances (`AttributeError('msg')`) have both set to `None`.
    // Interpreter-raised instances set them via `instantiate_attribute_error` instead.
    let is_attribute_error = kinds.attribute_error;
    // PEP 654 (Python 3.11+): BaseExceptionGroup / ExceptionGroup.
    // Both have `.message` (str) and `.exceptions` (tuple of exceptions).
    let is_base_exception_group = kinds.base_exception_group;
    // Pass `&str` keys (not `String`): `insert` interns the key into a shared
    // `Rc<str>`, so a temporary `String` per key per raise would be allocated
    // only to be dropped immediately.
    if is_stop_iteration {
        let val = args.first().cloned().unwrap_or_else(Value::none);
        attrs.insert_slot("value", val);
    } else if is_system_exit {
        // CPython 3.12 SystemExit.__init__: code = args[0] if 1 arg, tuple(args) if
        // multiple args, None if no args.  For the multi-arg case CPython sets
        // self.code = self.args (the same object), so clone the already-inserted
        // args tuple to share the same obj_id and preserve `e.code is e.args`.
        let code = match args.len() {
            0 => Value::none(),
            1 => args[0].clone(),
            _ => attrs.get_slot("args").cloned().unwrap_or_else(Value::none),
        };
        attrs.insert_slot("code", code);
    } else if is_syntax_error {
        // CPython 3.12 SyntaxError.__init__: always initialise all structured
        // attributes.  With 1 arg: msg = args[0], rest = None.  With 2 args
        // where args[1] is a sequence of at least 4 elements, unpack:
        //   (filename, lineno, offset, text[, end_lineno, end_offset])
        // CPython accepts any sequence (tuple OR list) for args[1]; it iterates
        // and unpacks it.  Callers are responsible for raising TypeError when
        // args[1] is a non-sequence or has the wrong number of elements
        // (call_class_expanded validates before reaching here).
        let msg = args.first().cloned().unwrap_or_else(Value::none);
        let mut filename = Value::none();
        let mut lineno = Value::none();
        let mut offset = Value::none();
        let mut text = Value::none();
        let mut end_lineno = Value::none();
        let mut end_offset = Value::none();
        if args.len() >= 2 {
            // Accept both tuple and list — CPython's SyntaxError.__init__ iterates
            // the second argument regardless of its concrete type.
            let items_opt: Option<Vec<Value>> = args[1]
                .as_tuple()
                .map(|s| s.to_vec())
                .or_else(|| args[1].as_list().map(|s| s.to_vec()));
            if let Some(items) = items_opt {
                if items.len() >= 4 {
                    filename = items[0].clone();
                    lineno = items[1].clone();
                    offset = items[2].clone();
                    text = items[3].clone();
                }
                if items.len() >= 6 {
                    end_lineno = items[4].clone();
                    end_offset = items[5].clone();
                }
            }
        }
        attrs.insert_slot("msg", msg);
        attrs.insert_slot("filename", filename);
        attrs.insert_slot("lineno", lineno);
        attrs.insert_slot("offset", offset);
        attrs.insert_slot("text", text);
        attrs.insert_slot("end_lineno", end_lineno);
        attrs.insert_slot("end_offset", end_offset);
        // CPython 3.12 also initialises print_file_and_line (always None for
        // user-constructed instances; only set by the C compile-phase injector).
        attrs.insert_slot("print_file_and_line", Value::none());
    } else if is_os_error {
        // CPython 3.12 `OSError_new` + `oserror_init` for a class that parses
        // its arguments in `__new__` (see `oserror_parse_constructor_args`).
        let parsed = oserror_parse_constructor_args(&args)?;
        let effective_errno = parsed
            .errno_and_strerror
            .as_ref()
            .map(|(errno, _)| errno.clone());
        parsed.store(&mut attrs);
        // `OSError.__new__` remaps to an errno-specific subclass when called
        // as exactly `OSError(errno, strerror[, ...])` with 2..=5 arguments
        // and an integer errno (after Windows `winerror_to_errno` translation).
        // Single-arg calls (e.g. `OSError(2)`) are NOT remapped, and neither
        // are subclasses (FileNotFoundError, ...).
        if (2..=5).contains(&args.len())
            && class.borrow().builtin_exception_name == Some("OSError")
            && let Some(errno_val) = effective_errno.as_ref()
            && let Some(errno_int) = oserror_remap_errno(errno_val)
            && let Some(subclass) = oserror_subclass_for_errno(errno_int)
        {
            return Ok(tracked_exception(subclass, attrs));
        }
    } else if is_unicode_decode_error || is_unicode_encode_error || is_unicode_translate_error {
        // CPython 3.12: UnicodeDecodeError(encoding, object, start, end, reason)
        //               UnicodeEncodeError(encoding, object, start, end, reason)
        //               UnicodeTranslateError(object, start, end, reason)
        // Arg count validation is done in call_class_expanded before reaching here.
        // We set attributes from args when the right number are present.
        unicode_exc_set_attrs(
            &mut attrs,
            &args,
            is_unicode_decode_error || is_unicode_encode_error,
        );
    }
    if is_name_error {
        // CPython 3.12: user-constructed NameError (and UnboundLocalError) instances
        // always have a `.name` attribute, defaulting to `None`.  Interpreter-raised
        // instances set the name via `instantiate_name_error` with the actual identifier.
        attrs.insert_slot("name", Value::none());
    }
    if is_import_error {
        // CPython 3.12: user-constructed ImportError (and ModuleNotFoundError) instances
        // always have `.name` and `.path` attributes, both defaulting to `None`.
        // Interpreter-raised instances set them via `instantiate_import_error`.
        // `ImportError_init` records `msg` only for the one-argument form.
        let msg = match args.as_slice() {
            [only] => only.clone(),
            _ => Value::none(),
        };
        attrs.insert_slot("msg", msg);
        attrs.insert_slot("name", Value::none());
        attrs.insert_slot("path", Value::none());
        attrs.insert_slot("name_from", Value::none());
    }
    if is_attribute_error {
        // CPython 3.12: user-constructed AttributeError instances always have `.name`
        // and `.obj` attributes, both defaulting to `None`.  Interpreter-raised
        // instances set them via `instantiate_attribute_error` with the actual values.
        attrs.insert_slot("name", Value::none());
        attrs.insert_slot("obj", Value::none());
    }
    if is_base_exception_group {
        // PEP 654: BaseExceptionGroup(message, exceptions).
        // Set `.message` = args[0] (str) and `.exceptions` = args[1] as a tuple.
        // args[0] defaults to "" and args[1] defaults to an empty tuple on bad input,
        // but CPython validates in __new__; we set what we have.
        let message = args
            .first()
            .cloned()
            .unwrap_or_else(|| Value::string(String::new()));
        let exceptions_raw = args.get(1).cloned().unwrap_or_else(|| Value::tuple(vec![]));
        // Normalise the exceptions to a tuple (accept list too).
        let exceptions = if exceptions_raw.as_tuple().is_some() {
            exceptions_raw
        } else if let Some(lst) = exceptions_raw.as_list() {
            Value::tuple(lst.to_vec())
        } else {
            Value::tuple(vec![])
        };
        attrs.insert_slot("message", message);
        attrs.insert_slot("exceptions", exceptions);
    }
    Ok(tracked_exception(class, attrs))
}

/// Instantiate an `OSError` (or subclass) with the structured attributes that
/// CPython 3.12 sets when an OS error is raised from a real OS operation:
/// `errno`, `strerror`, `filename`, `filename2`, and (on Windows, when set)
/// `winerror`.
///
/// The `args` tuple matches CPython 3.12: `(errno, strerror)` when `filename`
/// is set or `winerror` is `None`, and `(errno, strerror, None, winerror, None)`
/// on Windows when `winerror` is set without a `filename`.  The `class` must
/// already be the correct subclass (`FileNotFoundError`, `PermissionError`, …).
pub(crate) fn instantiate_os_error(
    class: Rc<RefCell<PyClass>>,
    errno: i64,
    strerror: String,
    filename: Option<String>,
    filename2: Option<String>,
    winerror: Option<i64>,
) -> Value {
    let mut attrs = InstanceAttrs::new();
    let errno_val = Value::int(errno);
    let strerror_val = Value::string(strerror);
    #[cfg(windows)]
    let args_vec = if filename.is_none()
        && let Some(we) = winerror
    {
        vec![
            errno_val.clone(),
            strerror_val.clone(),
            Value::none(),
            Value::int(we),
            Value::none(),
        ]
    } else {
        vec![errno_val.clone(), strerror_val.clone()]
    };
    #[cfg(not(windows))]
    let args_vec = vec![errno_val.clone(), strerror_val.clone()];
    attrs.insert_slot("args", Value::tuple(args_vec));
    attrs.insert_slot("errno", errno_val);
    attrs.insert_slot("strerror", strerror_val);
    attrs.insert_slot(
        "filename",
        filename.map(Value::string).unwrap_or_else(Value::none),
    );
    attrs.insert_slot(
        "filename2",
        filename2.map(Value::string).unwrap_or_else(Value::none),
    );
    #[cfg(windows)]
    if let Some(we) = winerror {
        attrs.insert_slot("winerror", Value::int(we));
    }
    #[cfg(not(windows))]
    let _ = winerror;
    tracked_exception(class, attrs)
}

/// Instantiate an `ImportError` or `ModuleNotFoundError` with `.name`, `.path`,
/// and `.name_from` instance attributes, matching CPython 3.12 `ImportError.__init__`.
///
/// `class_name` must be `"ImportError"` or `"ModuleNotFoundError"`.
/// `message` becomes `args[0]` and `.msg`.
/// `module_name` is stored as `.name`; `path` as `.path`; `name_from` as `.name_from`.
pub(crate) fn instantiate_import_error(
    class: Rc<RefCell<PyClass>>,
    message: String,
    module_name: Option<String>,
    path: Option<String>,
    name_from: Option<String>,
) -> Value {
    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot("args", Value::tuple(vec![Value::string(&message)]));
    attrs.insert_slot("msg", Value::string(message));
    attrs.insert_slot(
        "name",
        module_name.map(Value::string).unwrap_or_else(Value::none),
    );
    attrs.insert_slot("path", path.map(Value::string).unwrap_or_else(Value::none));
    attrs.insert_slot(
        "name_from",
        name_from.map(Value::string).unwrap_or_else(Value::none),
    );
    tracked_exception(class, attrs)
}

/// Instantiate a `NameError` or `UnboundLocalError` with the `.name` instance
/// attribute set, matching CPython 3.12 parity.
///
/// CPython 3.12: when the interpreter raises `NameError` for a missing
/// identifier, it stores the identifier string as `self.name`.  User-
/// constructed instances (e.g. `NameError('msg')`) have `name = None`.
/// `UnboundLocalError.name` is always `None` in CPython 3.12.
///
/// `name` is stored as `.name`; pass `None` for `UnboundLocalError` or when
/// the identifier is not available.
pub(crate) fn instantiate_name_error(
    class: Rc<RefCell<PyClass>>,
    message: String,
    name: Option<String>,
) -> Value {
    let mut attrs = base_exception_attrs(Value::tuple(vec![Value::string(message)]), 3);
    let name_val = match name {
        Some(n) => Value::string(n),
        None => Value::none(),
    };
    attrs.insert_slot("name", name_val);
    tracked_exception(class, attrs)
}

/// Instantiate an `AttributeError` with the `.name` and `.obj` instance
/// attributes set, matching CPython 3.12 parity.
///
/// CPython 3.12: when the interpreter raises `AttributeError` for a missing
/// attribute, it stores the attribute name as `self.name` and the receiver
/// object as `self.obj`.  User-constructed instances (e.g.
/// `AttributeError('msg')`) have both set to `None`.
///
/// `name` is stored as `.name`; pass `None` when not available.
/// `obj` is stored as `.obj`; pass `None` when not available.
pub(crate) fn instantiate_attribute_error(
    class: Rc<RefCell<PyClass>>,
    message: String,
    name: Option<String>,
    obj: Option<Value>,
) -> Value {
    let mut attrs = base_exception_attrs(Value::tuple(vec![Value::string(message)]), 4);
    attrs.insert_slot("name", name.map(Value::string).unwrap_or_else(Value::none));
    attrs.insert_slot("obj", obj.unwrap_or_else(Value::none));
    tracked_exception(class, attrs)
}

/// Set the five Unicode-exception structured attributes (`encoding`, `object`,
/// `start`, `end`, `reason`) on an already-allocated `attrs` map from a
/// positional argument list.
///
/// Used by both `instantiate_exception` (for user-constructed calls) and
/// `base_exception_init` (for `super().__init__(...)` in subclasses).
///
/// `has_encoding` is `true` for `UnicodeDecodeError`/`UnicodeEncodeError`
/// (which take 5 args: encoding, object, start, end, reason) and `false`
/// for `UnicodeTranslateError` (4 args: object, start, end, reason).
///
/// If the arg count doesn't match the expected signature, this function is a
/// no-op — arg count validation is the caller's responsibility.
pub(crate) fn unicode_exc_set_attrs(attrs: &mut InstanceAttrs, args: &[Value], has_encoding: bool) {
    if has_encoding {
        if args.len() != 5 {
            return;
        }
        attrs.insert_slot("encoding", args[0].clone());
        attrs.insert_slot("object", args[1].clone());
        attrs.insert_slot("start", args[2].clone());
        attrs.insert_slot("end", args[3].clone());
        attrs.insert_slot("reason", args[4].clone());
    } else {
        if args.len() != 4 {
            return;
        }
        attrs.insert_slot("encoding", Value::none());
        attrs.insert_slot("object", args[0].clone());
        attrs.insert_slot("start", args[1].clone());
        attrs.insert_slot("end", args[2].clone());
        attrs.insert_slot("reason", args[3].clone());
    }
}

/// Instantiate a `UnicodeDecodeError` with its five structured attributes set
/// from the raw Rust data produced by an internal decoding operation (e.g.
/// `bytes.decode()`).  Used by the VM when materialising a
/// `PyError::UnicodeDecodeError` variant.
pub(crate) fn instantiate_unicode_decode_error(
    class: Rc<RefCell<PyClass>>,
    encoding: String,
    object: Vec<u8>,
    start: usize,
    end: usize,
    reason: String,
) -> Value {
    let enc_val = Value::string(&encoding);
    let obj_val = Value::bytes(object);
    let start_val = Value::int(start as i64);
    let end_val = Value::int(end as i64);
    let reason_val = Value::string(&reason);
    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot(
        "args",
        Value::tuple(vec![
            enc_val.clone(),
            obj_val.clone(),
            start_val.clone(),
            end_val.clone(),
            reason_val.clone(),
        ]),
    );
    attrs.insert_slot("__traceback__", Value::none());
    attrs.insert_slot("encoding", enc_val);
    attrs.insert_slot("object", obj_val);
    attrs.insert_slot("start", start_val);
    attrs.insert_slot("end", end_val);
    attrs.insert_slot("reason", reason_val);
    tracked_exception(class, attrs)
}

/// Instantiate a `UnicodeEncodeError` with its five structured attributes set
/// from the raw Rust data produced by an internal encoding operation (e.g.
/// `str.encode()`).  Used by the VM when materialising a
/// `PyError::UnicodeEncodeError` variant.
pub(crate) fn instantiate_unicode_encode_error(
    class: Rc<RefCell<PyClass>>,
    encoding: String,
    object: String,
    start: usize,
    end: usize,
    reason: String,
) -> Value {
    let enc_val = Value::string(&encoding);
    let obj_val = Value::string(&object);
    let start_val = Value::int(start as i64);
    let end_val = Value::int(end as i64);
    let reason_val = Value::string(&reason);
    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot(
        "args",
        Value::tuple(vec![
            enc_val.clone(),
            obj_val.clone(),
            start_val.clone(),
            end_val.clone(),
            reason_val.clone(),
        ]),
    );
    attrs.insert_slot("__traceback__", Value::none());
    attrs.insert_slot("encoding", enc_val);
    attrs.insert_slot("object", obj_val);
    attrs.insert_slot("start", start_val);
    attrs.insert_slot("end", end_val);
    attrs.insert_slot("reason", reason_val);
    tracked_exception(class, attrs)
}

/// Ordered list of `(python_name, class_rc)` pairs for all 31 built-in
/// exception classes, built once per thread.  Both `install_exception_builtins`
/// and `ExcClasses::from_cache` clone the `Rc`s from here instead of
/// reconstructing the exception hierarchy on every `Interpreter::default()`.
type ExcClassEntry = (&'static str, Rc<RefCell<PyClass>>);

#[cold]
fn build_exc_classes() -> Vec<ExcClassEntry> {
    // CPython 3.12 hierarchy (single-inheritance model):
    //   BaseException
    //     Exception
    //       ArithmeticError → OverflowError, ZeroDivisionError, FloatingPointError
    //       LookupError → IndexError, KeyError
    //       ValueError → UnicodeError → UnicodeEncodeError / UnicodeDecodeError
    //       RuntimeError → RecursionError, NotImplementedError
    //       TypeError, NameError → UnboundLocalError
    //       AssertionError, AttributeError, EOFError, StopIteration, SyntaxError
    //         → IndentationError → TabError
    //       MemoryError, ImportError → ModuleNotFoundError
    //       OSError → BlockingIOError, ChildProcessError, FileExistsError,
    //                 FileNotFoundError, InterruptedError, IsADirectoryError,
    //                 NotADirectoryError, PermissionError, ProcessLookupError,
    //                 TimeoutError, io.UnsupportedOperation
    //                 ConnectionError → BrokenPipeError, ConnectionAbortedError,
    //                                   ConnectionRefusedError, ConnectionResetError
    //       Warning → UserWarning, DeprecationWarning, PendingDeprecationWarning,
    //                 RuntimeWarning, SyntaxWarning, ResourceWarning, FutureWarning,
    //                 ImportWarning, UnicodeWarning, BytesWarning, EncodingWarning
    //     SystemExit, GeneratorExit, KeyboardInterrupt (direct BaseException children)
    let mk = |name: &'static str, base: Option<Rc<RefCell<PyClass>>>| {
        let mut class_data = PyClass::new(name, name, base.clone(), IndexMap::new());
        class_data.builtin_exception_name = Some(name);
        let class = Rc::new(RefCell::new(class_data));
        if let Some(b) = base {
            b.borrow()
                .subclasses
                .borrow_mut()
                .push(Rc::downgrade(&class));
        }
        class
    };
    let base_exception = mk("BaseException", None);
    // Install `add_note` (Python 3.11+ — issue #1067) on BaseException so that
    // every exception subclass inherits it via `lookup_class_attr`.
    {
        const ADD_NOTE_NAME: &str = "BaseException.add_note";
        base_exception.borrow_mut().attrs.insert(
            "add_note".to_string(),
            Value::builtin_function(ADD_NOTE_NAME),
        );
    }
    // Issue #1112: install `BaseException.__init__` so that `super().__init__(…)`
    // in a user-defined exception subclass resolves via MRO lookup and updates
    // `.args` (and `.value` for StopIteration) on the already-constructed instance.
    base_exception.borrow_mut().attrs.insert(
        "__init__".to_string(),
        Value::builtin_function("BaseException.__init__"),
    );
    base_exception.borrow_mut().attrs.insert(
        "__setstate__".to_string(),
        Value::builtin_function("BaseException.__setstate__"),
    );
    // Issue #1441: install `with_traceback` on BaseException so every exception
    // subclass inherits it.  Sets __traceback__ and returns self.
    base_exception.borrow_mut().attrs.insert(
        "with_traceback".to_string(),
        Value::builtin_function("BaseException.with_traceback"),
    );
    // Issue #2361: install `__reduce__`/`__reduce_ex__` so every exception
    // subclass reduces to `(type, args[, __dict__])` — matching CPython and
    // making `copy`/`deepcopy` drop the traceback (#2360).
    base_exception.borrow_mut().attrs.insert(
        "__reduce__".to_string(),
        Value::builtin_function("BaseException.__reduce__"),
    );
    base_exception.borrow_mut().attrs.insert(
        "__reduce_ex__".to_string(),
        Value::builtin_function("BaseException.__reduce_ex__"),
    );
    let exception = mk("Exception", Some(Rc::clone(&base_exception)));
    // The built-in families whose constructors take keyword-only fields or
    // split parsing between `__new__` and `__init__` own those slots, so
    // `super().__init__(...)` / `OSError.__new__(cls, ...)` in user subclasses
    // follow CPython 3.12 rather than `BaseException`'s.
    let install_slot = |class: &Rc<RefCell<PyClass>>, slot: &str, builtin: &'static str| {
        class
            .borrow_mut()
            .attrs
            .insert(slot.to_string(), Value::builtin_function(builtin));
    };
    let install_exc_fields = |class: &Rc<RefCell<PyClass>>,
                              owner_name: &'static str,
                              fields: &[(
        pyrust_builtins::native_field_descriptor::NativeFieldKind,
        &'static str,
        Option<&'static str>,
    )]| {
        use pyrust_builtins::native_field_descriptor::{
            NativeFieldDomain, native_field_descriptor_in_domain,
        };
        let mut built = Vec::with_capacity(fields.len());
        for &(kind, attr_name, doc) in fields {
            built.push((
                attr_name,
                native_field_descriptor_in_domain(
                    kind,
                    NativeFieldDomain::Exception,
                    attr_name,
                    owner_name,
                    class,
                    doc,
                ),
            ));
        }
        let mut borrowed = class.borrow_mut();
        for (attr_name, desc) in built {
            borrowed.attrs.insert(attr_name.to_string(), desc);
        }
    };
    {
        use pyrust_builtins::native_field_descriptor::NativeFieldKind::{Getset, Member};
        install_exc_fields(
            &base_exception,
            "BaseException",
            &[
                (Member, "__suppress_context__", None),
                (Getset, "args", None),
                (Getset, "__traceback__", None),
                (Getset, "__context__", Some("exception context")),
                (Getset, "__cause__", Some("exception cause")),
            ],
        );
        let dict_desc = pyrust_builtins::numeric_attrs_descriptor::owned_getset_descriptor(
            "__dict__",
            "BaseException",
            &base_exception,
            None,
        );
        base_exception
            .borrow_mut()
            .attrs
            .insert("__dict__".to_string(), dict_desc);
    }
    let arithmetic_error = mk("ArithmeticError", Some(Rc::clone(&exception)));
    let lookup_error = mk("LookupError", Some(Rc::clone(&exception)));
    let runtime_error = mk("RuntimeError", Some(Rc::clone(&exception)));
    let type_error = mk("TypeError", Some(Rc::clone(&exception)));
    let value_error = mk("ValueError", Some(Rc::clone(&exception)));
    let name_error = mk("NameError", Some(Rc::clone(&exception)));
    let assertion_error = mk("AssertionError", Some(Rc::clone(&exception)));
    let stop_iteration = mk("StopIteration", Some(Rc::clone(&exception)));
    let attribute_error = mk("AttributeError", Some(Rc::clone(&exception)));
    let syntax_error = mk("SyntaxError", Some(Rc::clone(&exception)));
    let memory_error = mk("MemoryError", Some(Rc::clone(&exception)));
    let import_error = mk("ImportError", Some(Rc::clone(&exception)));
    let os_error = mk("OSError", Some(Rc::clone(&exception)));
    install_slot(&name_error, "__init__", "NameError.__init__");
    install_slot(&attribute_error, "__init__", "AttributeError.__init__");
    install_slot(&import_error, "__init__", "ImportError.__init__");
    install_slot(&os_error, "__init__", "OSError.__init__");
    install_slot(&os_error, "__new__", "OSError.__new__");
    {
        use pyrust_builtins::native_field_descriptor::NativeFieldKind::{Getset, Member};
        install_exc_fields(&name_error, "NameError", &[(Member, "name", Some("name"))]);
        install_exc_fields(
            &stop_iteration,
            "StopIteration",
            &[(Member, "value", Some("generator return value"))],
        );
        install_exc_fields(
            &attribute_error,
            "AttributeError",
            &[
                (Member, "name", Some("attribute name")),
                (Member, "obj", Some("object")),
            ],
        );
        install_exc_fields(
            &syntax_error,
            "SyntaxError",
            &[
                (Member, "msg", Some("exception msg")),
                (Member, "filename", Some("exception filename")),
                (Member, "lineno", Some("exception lineno")),
                (Member, "offset", Some("exception offset")),
                (Member, "text", Some("exception text")),
                (Member, "end_lineno", Some("exception end lineno")),
                (Member, "end_offset", Some("exception end offset")),
                (
                    Member,
                    "print_file_and_line",
                    Some("exception print_file_and_line"),
                ),
            ],
        );
        install_exc_fields(
            &import_error,
            "ImportError",
            &[
                (Member, "msg", Some("exception message")),
                (Member, "name", Some("module name")),
                (Member, "path", Some("module path")),
                (Member, "name_from", Some("name imported from module")),
            ],
        );
        install_exc_fields(
            &os_error,
            "OSError",
            &[
                (Member, "errno", Some("POSIX exception code")),
                (Member, "strerror", Some("exception strerror")),
                (Member, "filename", Some("exception filename")),
                (Member, "filename2", Some("second exception filename")),
                #[cfg(windows)]
                (Member, "winerror", Some("Win32 exception code")),
                (Getset, "characters_written", None),
            ],
        );
    }
    let overflow_error = mk("OverflowError", Some(Rc::clone(&arithmetic_error)));
    let zero_division_error = mk("ZeroDivisionError", Some(Rc::clone(&arithmetic_error)));
    let floating_point_error = mk("FloatingPointError", Some(Rc::clone(&arithmetic_error)));
    let index_error = mk("IndexError", Some(Rc::clone(&lookup_error)));
    let key_error = mk("KeyError", Some(Rc::clone(&lookup_error)));
    let recursion_error = mk("RecursionError", Some(Rc::clone(&runtime_error)));
    let not_implemented_error = mk("NotImplementedError", Some(Rc::clone(&runtime_error)));
    let unbound_local_error = mk("UnboundLocalError", Some(Rc::clone(&name_error)));
    let unicode_error = mk("UnicodeError", Some(Rc::clone(&value_error)));
    let module_not_found_error = mk("ModuleNotFoundError", Some(Rc::clone(&import_error)));
    let file_not_found_error = mk("FileNotFoundError", Some(Rc::clone(&os_error)));
    let file_exists_error = mk("FileExistsError", Some(Rc::clone(&os_error)));
    let blocking_io_error = mk("BlockingIOError", Some(Rc::clone(&os_error)));
    let child_process_error = mk("ChildProcessError", Some(Rc::clone(&os_error)));
    let interrupted_error = mk("InterruptedError", Some(Rc::clone(&os_error)));
    let is_a_directory_error = mk("IsADirectoryError", Some(Rc::clone(&os_error)));
    let not_a_directory_error = mk("NotADirectoryError", Some(Rc::clone(&os_error)));
    let permission_error = mk("PermissionError", Some(Rc::clone(&os_error)));
    let process_lookup_error = mk("ProcessLookupError", Some(Rc::clone(&os_error)));
    let timeout_error = mk("TimeoutError", Some(Rc::clone(&os_error)));
    let connection_error = mk("ConnectionError", Some(Rc::clone(&os_error)));
    let broken_pipe_error = mk("BrokenPipeError", Some(Rc::clone(&connection_error)));
    let connection_aborted_error = mk("ConnectionAbortedError", Some(Rc::clone(&connection_error)));
    let connection_refused_error = mk("ConnectionRefusedError", Some(Rc::clone(&connection_error)));
    let connection_reset_error = mk("ConnectionResetError", Some(Rc::clone(&connection_error)));
    // CPython: io.UnsupportedOperation inherits from both OSError and ValueError
    // (multiple inheritance: `(OSError, ValueError)`).  Primary base is OSError
    // and extra base is ValueError, matching CPython's `__bases__` and MRO.
    // The class is registered under both "io.UnsupportedOperation" (the dotted
    // name used by raise sites) and "UnsupportedOperation" (the bare name
    // printed in tracebacks).
    let mut unsupported_attrs = IndexMap::new();
    unsupported_attrs.insert("__module__".to_string(), Value::string("io"));
    let unsupported_operation = Rc::new(RefCell::new(PyClass {
        extra_bases: vec![Rc::clone(&value_error)],
        builtin_exception_name: Some("UnsupportedOperation"),
        ..PyClass::new(
            "UnsupportedOperation",
            "UnsupportedOperation",
            Some(Rc::clone(&os_error)),
            unsupported_attrs,
        )
    }));
    os_error
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&unsupported_operation));
    value_error
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&unsupported_operation));
    // Python 3.3+: IOError and EnvironmentError (and WindowsError on Windows)
    // are aliases for OSError.
    let io_error = Rc::clone(&os_error);
    let environment_error = Rc::clone(&os_error);
    #[cfg(windows)]
    let windows_error = Rc::clone(&os_error);
    let indentation_error = mk("IndentationError", Some(Rc::clone(&syntax_error)));
    let tab_error = mk("TabError", Some(Rc::clone(&indentation_error)));
    let warning = mk("Warning", Some(Rc::clone(&exception)));
    let user_warning = mk("UserWarning", Some(Rc::clone(&warning)));
    let deprecation_warning = mk("DeprecationWarning", Some(Rc::clone(&warning)));
    let pending_deprecation_warning = mk("PendingDeprecationWarning", Some(Rc::clone(&warning)));
    let runtime_warning = mk("RuntimeWarning", Some(Rc::clone(&warning)));
    let syntax_warning = mk("SyntaxWarning", Some(Rc::clone(&warning)));
    let resource_warning = mk("ResourceWarning", Some(Rc::clone(&warning)));
    let future_warning = mk("FutureWarning", Some(Rc::clone(&warning)));
    let import_warning = mk("ImportWarning", Some(Rc::clone(&warning)));
    let unicode_warning = mk("UnicodeWarning", Some(Rc::clone(&warning)));
    let bytes_warning = mk("BytesWarning", Some(Rc::clone(&warning)));
    let encoding_warning = mk("EncodingWarning", Some(Rc::clone(&warning)));
    let unicode_encode_error = mk("UnicodeEncodeError", Some(Rc::clone(&unicode_error)));
    let unicode_decode_error = mk("UnicodeDecodeError", Some(Rc::clone(&unicode_error)));
    let unicode_translate_error = mk("UnicodeTranslateError", Some(Rc::clone(&unicode_error)));
    {
        use pyrust_builtins::native_field_descriptor::NativeFieldKind::Member;
        const UNICODE_FIELDS: &[(
            pyrust_builtins::native_field_descriptor::NativeFieldKind,
            &str,
            Option<&str>,
        )] = &[
            (Member, "encoding", Some("exception encoding")),
            (Member, "object", Some("exception object")),
            (Member, "start", Some("exception start")),
            (Member, "end", Some("exception end")),
            (Member, "reason", Some("exception reason")),
        ];
        install_exc_fields(&unicode_encode_error, "UnicodeEncodeError", UNICODE_FIELDS);
        install_exc_fields(&unicode_decode_error, "UnicodeDecodeError", UNICODE_FIELDS);
        install_exc_fields(
            &unicode_translate_error,
            "UnicodeTranslateError",
            UNICODE_FIELDS,
        );
    }
    let buffer_error = mk("BufferError", Some(Rc::clone(&exception)));
    let reference_error = mk("ReferenceError", Some(Rc::clone(&exception)));
    let system_error = mk("SystemError", Some(Rc::clone(&exception)));
    let stop_async_iteration = mk("StopAsyncIteration", Some(Rc::clone(&exception)));
    let eof_error = mk("EOFError", Some(Rc::clone(&exception)));
    let system_exit = mk("SystemExit", Some(Rc::clone(&base_exception)));
    {
        use pyrust_builtins::native_field_descriptor::NativeFieldKind::Member;
        install_exc_fields(
            &system_exit,
            "SystemExit",
            &[(Member, "code", Some("exception code"))],
        );
    }
    let generator_exit = mk("GeneratorExit", Some(Rc::clone(&base_exception)));
    let keyboard_interrupt = mk("KeyboardInterrupt", Some(Rc::clone(&base_exception)));
    // PEP 654 (Python 3.11+): BaseExceptionGroup and ExceptionGroup.
    // BaseExceptionGroup(message, exceptions) — accepts any BaseException subclass.
    // ExceptionGroup(message, exceptions)    — only accepts Exception subclasses;
    //   inherits from both BaseExceptionGroup (primary) and Exception (extra base).
    let base_exception_group = mk("BaseExceptionGroup", Some(Rc::clone(&base_exception)));
    // PEP 654: install `derive`, `subgroup`, and `split` on BaseExceptionGroup
    // so every group subclass inherits them.  These are intercepted in
    // `call_function_expanded` (they need interpreter access to call user
    // predicates / a subclass's overridden `derive`).
    {
        let mut beg = base_exception_group.borrow_mut();
        beg.attrs.insert(
            "derive".to_string(),
            Value::builtin_function("BaseExceptionGroup.derive"),
        );
        beg.attrs.insert(
            "subgroup".to_string(),
            Value::builtin_function("BaseExceptionGroup.subgroup"),
        );
        beg.attrs.insert(
            "split".to_string(),
            Value::builtin_function("BaseExceptionGroup.split"),
        );
    }
    {
        use pyrust_builtins::native_field_descriptor::NativeFieldKind::Member;
        install_exc_fields(
            &base_exception_group,
            "BaseExceptionGroup",
            &[
                (Member, "message", Some("exception message")),
                (Member, "exceptions", Some("nested exceptions")),
            ],
        );
    }
    install_native_class_getitem(&base_exception_group);
    // ExceptionGroup uses multiple inheritance: primary base = BaseExceptionGroup,
    // extra base = Exception.  Build it manually so we can set extra_bases.
    let exception_group = Rc::new(RefCell::new(PyClass {
        extra_bases: vec![Rc::clone(&exception)],
        builtin_exception_name: Some("ExceptionGroup"),
        ..PyClass::new(
            "ExceptionGroup",
            "ExceptionGroup",
            Some(Rc::clone(&base_exception_group)),
            IndexMap::new(),
        )
    }));
    {
        // CPython 3.12: `ExceptionGroup` is a heap exception type with a
        // `__weakref__` getset_descriptor, enabling `weakref.ref(ExceptionGroup(...))`.
        let weakref_desc =
            pyrust_builtins::native_field_descriptor::native_field_descriptor_in_domain(
                pyrust_builtins::native_field_descriptor::NativeFieldKind::Getset,
                pyrust_builtins::native_field_descriptor::NativeFieldDomain::InstanceLayout,
                "__weakref__",
                "ExceptionGroup",
                &exception_group,
                None,
            );
        exception_group
            .borrow_mut()
            .attrs
            .insert("__weakref__".to_string(), weakref_desc);
    }
    base_exception_group
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&exception_group));
    exception
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&exception_group));
    vec![
        ("BaseException", base_exception),
        ("Exception", exception),
        ("ArithmeticError", arithmetic_error),
        ("OverflowError", overflow_error),
        ("ZeroDivisionError", zero_division_error),
        ("FloatingPointError", floating_point_error),
        ("LookupError", lookup_error),
        ("IndexError", index_error),
        ("KeyError", key_error),
        ("RuntimeError", runtime_error),
        ("RecursionError", recursion_error),
        ("NotImplementedError", not_implemented_error),
        ("TypeError", type_error),
        ("ValueError", value_error),
        ("NameError", name_error),
        ("UnboundLocalError", unbound_local_error),
        ("AssertionError", assertion_error),
        ("EOFError", eof_error),
        ("StopIteration", stop_iteration),
        ("AttributeError", attribute_error),
        ("SyntaxError", syntax_error),
        ("IndentationError", indentation_error),
        ("TabError", tab_error),
        ("MemoryError", memory_error),
        ("ImportError", import_error),
        ("ModuleNotFoundError", module_not_found_error),
        ("UnicodeError", unicode_error),
        ("UnicodeEncodeError", unicode_encode_error),
        ("UnicodeDecodeError", unicode_decode_error),
        ("UnicodeTranslateError", unicode_translate_error),
        ("BufferError", buffer_error),
        ("ReferenceError", reference_error),
        ("SystemError", system_error),
        ("StopAsyncIteration", stop_async_iteration),
        ("OSError", os_error),
        ("IOError", io_error),
        ("EnvironmentError", environment_error),
        #[cfg(windows)]
        ("WindowsError", windows_error),
        ("FileNotFoundError", file_not_found_error),
        ("FileExistsError", file_exists_error),
        ("BlockingIOError", blocking_io_error),
        ("ChildProcessError", child_process_error),
        ("InterruptedError", interrupted_error),
        ("IsADirectoryError", is_a_directory_error),
        ("NotADirectoryError", not_a_directory_error),
        ("PermissionError", permission_error),
        ("ProcessLookupError", process_lookup_error),
        ("TimeoutError", timeout_error),
        ("ConnectionError", connection_error),
        ("BrokenPipeError", broken_pipe_error),
        ("ConnectionAbortedError", connection_aborted_error),
        ("ConnectionRefusedError", connection_refused_error),
        ("ConnectionResetError", connection_reset_error),
        ("io.UnsupportedOperation", Rc::clone(&unsupported_operation)),
        ("UnsupportedOperation", unsupported_operation),
        ("Warning", warning),
        ("UserWarning", user_warning),
        ("DeprecationWarning", deprecation_warning),
        ("PendingDeprecationWarning", pending_deprecation_warning),
        ("RuntimeWarning", runtime_warning),
        ("SyntaxWarning", syntax_warning),
        ("ResourceWarning", resource_warning),
        ("FutureWarning", future_warning),
        ("ImportWarning", import_warning),
        ("UnicodeWarning", unicode_warning),
        ("BytesWarning", bytes_warning),
        ("EncodingWarning", encoding_warning),
        ("SystemExit", system_exit),
        ("GeneratorExit", generator_exit),
        ("KeyboardInterrupt", keyboard_interrupt),
        ("BaseExceptionGroup", base_exception_group),
        ("ExceptionGroup", exception_group),
    ]
}

// Thread-local justification:
// (a) Why `thread_local!`: Holds `!Send` `Rc<RefCell<PyClass>>` objects for
//     the full built-in exception hierarchy so `Interpreter::default()` and
//     `lookup_exc_class` avoid rebuilding ~70 classes per invocation.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread share the built-in exception class objects (mutations on a
//     built-in exception class would be visible on the same thread); separate
//     threads own independent hierarchies.
pyrust_core::gil_local! {
    /// Per-GIL-group cache of all built-in exception class `Rc`s.
    /// Built once per group, on the first raise, catch, or name lookup that
    /// needs one; each `Interpreter` then clones the `Rc`s (O(1)
    /// reference-count bumps) instead of allocating fresh
    /// `Rc<RefCell<PyClass>>` objects for the full hierarchy.
    ///
    /// A `OnceCell` rather than a lazy initializer so startup can be asserted
    /// to leave it empty (issue #3294).
    static EXC_CLASS_CACHE: std::cell::OnceCell<Vec<ExcClassEntry>> =
        const { std::cell::OnceCell::new() };
}

fn with_exc_class_cache<R>(read: impl FnOnce(&[ExcClassEntry]) -> R) -> R {
    EXC_CLASS_CACHE.with(|cache| read(cache.get_or_init(build_exc_classes)))
}

/// Whether the active GIL group has built the built-in exception hierarchy yet.
#[cfg(test)]
pub(crate) fn exc_class_cache_is_initialized() -> bool {
    EXC_CLASS_CACHE.with(|cache| cache.get().is_some())
}

/// Exception names bound in `builtins`, in the order they are published
/// there (issue #2918): `EXC_CLASS_CACHE` order, minus the dotted registry
/// keys and the classes that belong to another module's namespace
/// (`io.UnsupportedOperation`).
///
/// Kept as a static table so `builtins` can describe its deferred exception
/// slots without building a single class (issue #3294).
pub(crate) const BUILTINS_EXCEPTION_NAMES: &[&str] = &[
    "BaseException",
    "Exception",
    "ArithmeticError",
    "OverflowError",
    "ZeroDivisionError",
    "FloatingPointError",
    "LookupError",
    "IndexError",
    "KeyError",
    "RuntimeError",
    "RecursionError",
    "NotImplementedError",
    "TypeError",
    "ValueError",
    "NameError",
    "UnboundLocalError",
    "AssertionError",
    "EOFError",
    "StopIteration",
    "AttributeError",
    "SyntaxError",
    "IndentationError",
    "TabError",
    "MemoryError",
    "ImportError",
    "ModuleNotFoundError",
    "UnicodeError",
    "UnicodeEncodeError",
    "UnicodeDecodeError",
    "UnicodeTranslateError",
    "BufferError",
    "ReferenceError",
    "SystemError",
    "StopAsyncIteration",
    "OSError",
    "IOError",
    "EnvironmentError",
    #[cfg(windows)]
    "WindowsError",
    "FileNotFoundError",
    "FileExistsError",
    "BlockingIOError",
    "ChildProcessError",
    "InterruptedError",
    "IsADirectoryError",
    "NotADirectoryError",
    "PermissionError",
    "ProcessLookupError",
    "TimeoutError",
    "ConnectionError",
    "BrokenPipeError",
    "ConnectionAbortedError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "Warning",
    "UserWarning",
    "DeprecationWarning",
    "PendingDeprecationWarning",
    "RuntimeWarning",
    "SyntaxWarning",
    "ResourceWarning",
    "FutureWarning",
    "ImportWarning",
    "UnicodeWarning",
    "BytesWarning",
    "EncodingWarning",
    "SystemExit",
    "GeneratorExit",
    "KeyboardInterrupt",
    "BaseExceptionGroup",
    "ExceptionGroup",
];

/// Fixed slot indices in [`build_exc_classes`] (both precede platform-gated
/// entries such as `WindowsError`).
const EXC_KEY_ERROR_IDX: usize = 8;
const EXC_STOP_ITERATION_IDX: usize = 18;

/// Look up the canonical built-in `KeyError` class in O(1) from
/// `EXC_CLASS_CACHE` (staying lazy behind the same `OnceCell` so startup
/// pays zero cost when no exception is raised).
#[inline]
pub(crate) fn lookup_key_error_class() -> Rc<RefCell<PyClass>> {
    with_exc_class_cache(|cache| {
        let (name, cls) = &cache[EXC_KEY_ERROR_IDX];
        debug_assert_eq!(*name, "KeyError");
        Rc::clone(cls)
    })
}

/// `true` when `class` and every ancestor along its single-base chain are
/// unmodified (`mutation_version == 0`, no custom metatype, no extra bases).
#[inline]
pub(crate) fn is_builtin_exc_chain_unmodified(class: &Rc<RefCell<PyClass>>) -> bool {
    let borrowed = class.borrow();
    if borrowed.mutation_version.get() != 0
        || borrowed.metatype.is_some()
        || !borrowed.extra_bases.is_empty()
    {
        return false;
    }
    match &borrowed.base {
        None => true,
        Some(parent) => is_builtin_exc_chain_unmodified(parent),
    }
}

/// `true` when `class` is the exact canonical built-in `StopIteration` class
/// and neither it nor its ancestors (`Exception`, `BaseException`) have been
/// mutated or given a custom metatype.  Uses `OnceCell::get` so it never
/// initializes `EXC_CLASS_CACHE` on its own.
#[inline]
pub(crate) fn is_canonical_stop_iteration_class(class: &Rc<RefCell<PyClass>>) -> bool {
    let is_canonical = EXC_CLASS_CACHE.with(|cache| {
        cache.get().is_some_and(|entries| {
            let (name, cls) = &entries[EXC_STOP_ITERATION_IDX];
            debug_assert_eq!(*name, "StopIteration");
            Rc::ptr_eq(cls, class)
        })
    });
    is_canonical && is_builtin_exc_chain_unmodified(class)
}

/// Look up a built-in exception class by name, using the thread-local cache.
/// Triggers `EXC_CLASS_CACHE` initialisation on the very first call.
pub(crate) fn lookup_exc_class(name: &str) -> Option<Rc<RefCell<PyClass>>> {
    with_exc_class_cache(|cache| {
        cache
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, cls)| Rc::clone(cls))
    })
}

/// Build the `ExcClasses` map from the thread-local cache.  Called once
/// per interpreter (lazily, on first exception raise or class lookup).
///
/// Insertion ordered (issue #2918): `EXC_CLASS_CACHE` is an ordered `Vec`
/// declaring the hierarchy roots first, and `BUILTINS_EXCEPTION_NAMES` pins
/// the same order for the `builtins` namespace.
pub(crate) fn build_exc_class_map() -> ExcClassMap {
    with_exc_class_cache(|cache| {
        let mut map = indexmap::IndexMap::with_capacity_and_hasher(
            cache.len(),
            pyrust_core::PyHasher::default(),
        );
        for (name, cls) in cache {
            map.insert(*name, Rc::clone(cls));
        }
        map
    })
}
