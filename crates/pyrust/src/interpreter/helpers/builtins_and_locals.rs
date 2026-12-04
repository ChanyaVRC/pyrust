/// Return the `__doc__` string for a built-in type or exception class by name.
/// Returns `None` if the name is not a known built-in; callers should return
/// `Value::none()` in that case to match CPython's behaviour for unknown types.
pub(crate) fn builtin_class_doc(name: &str) -> Option<&'static str> {
    Some(match name {
        // object
        "object" => {
            "The base class of the class hierarchy.\n\nWhen called, it accepts no arguments and returns a new featureless\ninstance that has no instance attributes and cannot be given any.\n"
        }
        // Primitive types
        "int" => {
            "int([x]) -> integer\nint(x, base=10) -> integer\n\nConvert a number or string to an integer, or return 0 if no arguments\nare given.  If x is a number, return x.__int__().  For floating point\nnumbers, this truncates towards zero.\n\nIf x is not a number or if base is given, then x must be a string,\nbytes, or bytearray instance representing an integer literal in the\ngiven base.  The literal can be preceded by '+' or '-' and be surrounded\nby whitespace.  The base defaults to 10.  Valid bases are 0 and 2-36.\nBase 0 means to interpret the base from the string as an integer literal.\n>>> int('0b100', base=0)\n4"
        }
        "str" => {
            "str(object='') -> str\nstr(bytes_or_buffer[, encoding[, errors]]) -> str\n\nCreate a new string object from the given object. If encoding or\nerrors is specified, then the object must expose a data buffer\nthat will be decoded using the given encoding and error handler.\nOtherwise, returns the result of object.__str__() (if defined)\nor repr(object).\nencoding defaults to sys.getdefaultencoding().\nerrors defaults to 'strict'."
        }
        "list" => {
            "Built-in mutable sequence.\n\nIf no argument is given, the constructor creates a new empty list.\nThe argument must be an iterable if specified."
        }
        "dict" => {
            "dict() -> new empty dictionary\ndict(mapping) -> new dictionary initialized from a mapping object's\n    (key, value) pairs\ndict(iterable) -> new dictionary initialized as if via:\n    d = {}\n    for k, v in iterable:\n        d[k] = v\ndict(**kwargs) -> new dictionary initialized with the name=value pairs\n    in the keyword argument list.  For example:  dict(one=1, two=2)"
        }
        "tuple" => {
            "Built-in immutable sequence.\n\nIf no argument is given, the constructor returns an empty tuple.\nIf iterable is specified the tuple is initialized from iterable's items.\n\nIf the argument is a tuple, the return value is the same object."
        }
        "set" => {
            "set() -> new empty set object\nset(iterable) -> new set object\n\nBuild an unordered collection of unique elements."
        }
        "frozenset" => {
            "frozenset() -> empty frozenset object\nfrozenset(iterable) -> frozenset object\n\nBuild an immutable unordered collection of unique elements."
        }
        "bytes" => {
            "bytes(iterable_of_ints) -> bytes\nbytes(string, encoding[, errors]) -> bytes\nbytes(bytes_or_buffer) -> immutable copy of bytes_or_buffer\nbytes(int) -> bytes object of size given by the parameter initialized with null bytes\nbytes() -> empty bytes object\n\nConstruct an immutable array of bytes from:\n  - an iterable yielding integers in range(256)\n  - a text string encoded using the specified encoding\n  - any object implementing the buffer API.\n  - an integer"
        }
        "memoryview" => "Create a new memoryview object which references the given object.",
        "float" => "Convert a string or number to a floating point number, if possible.",
        "bool" => {
            "bool(x) -> bool\n\nReturns True when the argument x is true, False otherwise.\nThe builtins True and False are the only two instances of the class bool.\nThe class bool is a subclass of the class int, and cannot be subclassed."
        }
        "complex" => {
            "Create a complex number from a real part and an optional imaginary part.\n\nThis is equivalent to (real + imag*1j) where imag defaults to 0."
        }
        // Descriptor types (issue #3816)
        "property" => {
            "Property attribute.\n\n  fget\n    function to be used for getting an attribute value\n  fset\n    function to be used for setting an attribute value\n  fdel\n    function to be used for del'ing an attribute\n  doc\n    docstring\n\nTypical use is to define a managed attribute x:\n\nclass C(object):\n    def getx(self): return self._x\n    def setx(self, value): self._x = value\n    def delx(self): del self._x\n    x = property(getx, setx, delx, \"I'm the 'x' property.\")\n\nDecorators make defining new properties or modifying existing ones easy:\n\nclass C(object):\n    @property\n    def x(self):\n        \"I am the 'x' property.\"\n        return self._x\n    @x.setter\n    def x(self, value):\n        self._x = value\n    @x.deleter\n    def x(self):\n        del self._x"
        }
        "staticmethod" => {
            "staticmethod(function) -> method\n\nConvert a function to be a static method.\n\nA static method does not receive an implicit first argument.\nTo declare a static method, use this idiom:\n\n     class C:\n         @staticmethod\n         def f(arg1, arg2, argN):\n             ...\n\nIt can be called either on the class (e.g. C.f()) or on an instance\n(e.g. C().f()). Both the class and the instance are ignored, and\nneither is passed implicitly as the first argument to the method.\n\nStatic methods in Python are similar to those found in Java or C++.\nFor a more advanced concept, see the classmethod builtin."
        }
        "classmethod" => {
            "classmethod(function) -> method\n\nConvert a function to be a class method.\n\nA class method receives the class as implicit first argument,\njust like an instance method receives the instance.\nTo declare a class method, use this idiom:\n\n  class C:\n      @classmethod\n      def f(cls, arg1, arg2, argN):\n          ...\n\nIt can be called either on the class (e.g. C.f()) or on an instance\n(e.g. C().f()).  The instance is ignored except for its class.\nIf a class method is called for a derived class, the derived class\nobject is passed as the implied first argument.\n\nClass methods are different than C++ or Java static methods.\nIf you want those, see the staticmethod builtin."
        }
        "super" => {
            "super() -> same as super(__class__, <first argument>)\nsuper(type) -> unbound super object\nsuper(type, obj) -> bound super object; requires isinstance(obj, type)\nsuper(type, type2) -> bound super object; requires issubclass(type2, type)\nTypical use to call a cooperative superclass method:\nclass C(B):\n    def meth(self, arg):\n        super().meth(arg)\nThis works for class methods too:\nclass C(B):\n    @classmethod\n    def cmeth(cls, arg):\n        super().cmeth(arg)\n"
        }
        // Exception classes
        "BaseException" => "Common base class for all exceptions",
        "Exception" => "Common base class for all non-exit exceptions.",
        "ArithmeticError" => "Base class for arithmetic errors.",
        "LookupError" => "Base class for lookup errors.",
        "ValueError" => "Inappropriate argument value (of correct type).",
        "TypeError" => "Inappropriate argument type.",
        "NameError" => "Name not found globally.",
        "UnboundLocalError" => "Local name referenced before assignment.",
        "AttributeError" => "Attribute not found.",
        "KeyError" => "Mapping key not found.",
        "IndexError" => "Sequence index out of range.",
        "OverflowError" => "Result too large to be represented.",
        "ZeroDivisionError" => "Second argument to a division or modulo operation was zero.",
        "FloatingPointError" => "Floating point operation failed.",
        "RuntimeError" => "Unspecified run-time error.",
        "RecursionError" => "Recursion limit exceeded.",
        "NotImplementedError" => "Method or function hasn't been implemented yet.",
        "AssertionError" => "Assertion failed.",
        "StopIteration" => "Signal the end from iterator.__next__().",
        "EOFError" => "Read beyond end of file.",
        "MemoryError" => "Out of memory.",
        "ImportError" => "Import can't find module, or can't find name in module.",
        "ModuleNotFoundError" => "Module not found.",
        "UnicodeError" => "Unicode related error.",
        "UnicodeEncodeError" => "Unicode encoding error.",
        "UnicodeDecodeError" => "Unicode decoding error.",
        "UnicodeTranslateError" => "Unicode translation error.",
        "BufferError" => "Buffer error.",
        "ReferenceError" => "Weak ref proxy used after referent went away.",
        "SystemError" => {
            "Internal error in the Python interpreter.\n\nPlease report this to the Python maintainer, along with the traceback,\nthe Python version, and the hardware/OS platform and version."
        }
        "StopAsyncIteration" => "Signal the end from iterator.__anext__().",
        "SyntaxError" => "Invalid syntax.",
        "IndentationError" => "Improper indentation.",
        "TabError" => "Improper mixture of spaces and tabs.",
        "OSError" => "Base class for I/O related errors.",
        "FileNotFoundError" => "File not found.",
        "FileExistsError" => "File already exists.",
        "BlockingIOError" => "I/O operation would block.",
        "ChildProcessError" => "Child process error.",
        "InterruptedError" => "Interrupted by signal.",
        "IsADirectoryError" => "Operation doesn't support directories.",
        "NotADirectoryError" => "Operation only works on directories.",
        "PermissionError" => "Not enough permissions.",
        "ProcessLookupError" => "Process not found.",
        "TimeoutError" => "Timeout expired.",
        "ConnectionError" => "Connection error.",
        "BrokenPipeError" => "Broken pipe.",
        "ConnectionAbortedError" => "Connection aborted.",
        "ConnectionRefusedError" => "Connection refused.",
        "ConnectionResetError" => "Connection reset.",
        "UnsupportedOperation" => "Operation not supported on this file type.",
        "Warning" => "Base class for warning categories.",
        "UserWarning" => "Base class for warnings generated by user code.",
        "DeprecationWarning" => "Base class for warnings about deprecated features.",
        "PendingDeprecationWarning" => {
            "Base class for warnings about features which will be deprecated\nin the future."
        }
        "RuntimeWarning" => "Base class for warnings about dubious runtime behavior.",
        "SyntaxWarning" => "Base class for warnings about dubious syntax.",
        "ResourceWarning" => "Base class for warnings about resource usage.",
        "FutureWarning" => {
            "Base class for warnings about constructs that will change semantically\nin the future."
        }
        "ImportWarning" => "Base class for warnings about probable mistakes in module imports.",
        "UnicodeWarning" => {
            "Base class for warnings about Unicode related problems, mostly\nrelated to conversion problems."
        }
        "BytesWarning" => {
            "Base class for warnings about bytes and buffer related problems, mostly\nrelated to conversion from str or comparing to str."
        }
        "EncodingWarning" => "Base class for warnings about encodings.",
        "SystemExit" => "Request to exit from the interpreter.",
        "GeneratorExit" => "Request that a generator exit.",
        "KeyboardInterrupt" => "Program interrupted by user.",
        "BaseExceptionGroup" => "A combination of multiple unrelated exceptions.",
        "ExceptionGroup" => "A combination of multiple unrelated exceptions.",
        "module" => {
            "Create a module object.\n\nThe name must be a string; the optional doc argument can have any type."
        }
        _ => return None,
    })
}

/// Borrowing counterpart of [`key_to_value`].
///
/// Live dict/set walks hold their key order in a snapshot they keep or borrow
/// the backing mapping directly; reading through it avoids copying the whole
/// `PyKey` enum once per yielded item.
#[inline]
pub(crate) fn key_ref_to_value(key: &PyKey) -> Value {
    match key {
        PyKey::Int(v) => Value::int(*v),
        PyKey::Str(v) => v.clone(),
        PyKey::Bool(v) => Value::bool_(*v),
        PyKey::None => Value::none(),
        PyKey::Ellipsis => Value::ellipsis(),
        PyKey::NotImplemented => Value::not_implemented(),
        PyKey::Float(v) => Value::float_from_bits(*v),
        PyKey::Object { value, .. } => value.clone(),
        _ => key_ref_to_value_cold(key),
    }
}

#[cold]
#[inline(never)]
fn key_ref_to_value_cold(key: &PyKey) -> Value {
    key_to_value(key.clone())
}

pub(crate) fn key_to_value(key: PyKey) -> Value {
    match key {
        PyKey::Int(v) => Value::int(v),
        PyKey::BigInt(v) => Value::bigint(*v),
        PyKey::Float(v) => Value::float_from_bits(v),
        PyKey::Str(v) => v,
        PyKey::Bool(v) => Value::bool_(v),
        PyKey::None => Value::none(),
        PyKey::Ellipsis => Value::ellipsis(),
        PyKey::NotImplemented => Value::not_implemented(),
        PyKey::FrozenSet(key) => pyrust_builtins::frozenset::frozenset_key(key),
        PyKey::Tuple(items) => Value::tuple(items.into_iter().map(key_to_value).collect()),
        PyKey::Bytes(rc) => Value::bytes((*rc).clone()),
        PyKey::Complex(re, im) => Value::complex(re, im),
        PyKey::Object { value, .. } => value,
    }
}

/// Merge the registers of a single VM frame view into `dict`,
/// dereferencing the view's raw pointer.  Used by
/// [`snapshot_current_locals`].
///
/// SAFETY: `view.regs_ptr` / `view.regs_len` describe a VM frame's
/// register slice.  `Interpreter::vm_frame_views` is pushed
/// immediately before each `run_bytecode_inner` invocation and
/// popped immediately after.  Push/pop sites:
///   * `program_execution::try_exec_vm_script_with_index` — `FrameKind::Script`
///     for the module/script body.
///   * `calls::call_user_function_expanded` — `FrameKind::Function`
///     for both the simple and variadic user-function call paths.
///   * `execution::resume_generator_with_exc` — `FrameKind::Function` for
///     each generator resume (the frame view's regs pointer comes
///     from the heap-allocated `GeneratorFrame::regs`, which is
///     stable across yields).
///
/// Class-body evaluation (`Insn::MakeClass`) publishes a `FrameKind::Class`
/// view so that `locals()` inside a class body returns the partially-built
/// class attrs dict (issue #487).
///
/// The slice is read-only here.
fn merge_frame_view_into_dict(view: &VmFrameView, dict: &mut PyDict) {
    // Stable iteration order: walk the fastlocal slot table sorted by
    // slot index, mirroring the compiler's name-allocation order.
    let mut by_slot: Vec<(usize, &String)> = view
        .local_index()
        .iter()
        .map(|(name, &slot)| (slot as usize, name))
        .collect();
    by_slot.sort_by_key(|(slot, _)| *slot);
    for (slot, name) in by_slot {
        if slot >= view.regs_len {
            continue;
        }
        // SAFETY: `view.regs_ptr` is a NonNull pointer to the frame's
        // register file; `slot < view.regs_len` is enforced above.
        //
        // No aliasing UB: as of PR #646, every `run_bytecode*` function
        // accepts `RegSlice` (raw pointer + len) instead of `&mut [Value]`.
        // `RegSlice` carries no LLVM `noalias` attribute, so no exclusive
        // borrow on the allocation is live when this code runs — even in
        // case (c) below where the script frame is the "current" frame.
        //
        // Cases for the frame being read:
        //   (a) A suspended outer frame (e.g. the Script frame when
        //       `locals()` / `globals()` fires from inside a nested
        //       function or class body): the outer frame's `RegSlice`
        //       is on the stack but carries no noalias.  No write races
        //       this read (interpreter is single-threaded).
        //   (b) The current innermost function/class frame — suspended
        //       inside `call_function_expanded` while the builtin runs.
        //       Same reasoning: `RegSlice`, no noalias, no concurrent
        //       writes.
        //   (c) The current Script frame when `locals()` is called at
        //       module scope.  The script frame's dispatch loop holds a
        //       `RegSlice` for the same allocation; forming `&Value` here
        //       does not alias an `&mut [Value]` and is sound.  (This
        //       was the residual UB in the previous `&mut [Value]` design,
        //       now closed by the `RegSlice` change in issue #547.)
        //
        // The `&Value` from `as_ref()` lives only for the duration of the
        // `.clone()` call and does not escape this loop body.
        let val = unsafe { view.regs_ptr.add(slot).as_ref() };
        if !val.is_unset() {
            dict.insert(PyKey::str_from(name), val.clone());
        }
    }
}

/// Locate the class-state stack entry corresponding to `view`. Function frames
/// may sit between nested class frames, so the VM-frame index itself is not the
/// class-stack index; count only Class views below the target.
fn active_class_index_for_view(interp: &Interpreter, view: &VmFrameView) -> Option<usize> {
    let mut class_index = 0;
    for candidate in &interp.vm_frame_views {
        if std::ptr::eq(candidate, view) {
            return (candidate.kind() == FrameKind::Class).then_some(class_index);
        }
        if candidate.kind() == FrameKind::Class {
            class_index += 1;
        }
    }
    None
}

fn merge_class_frame_view_into_dict(
    view: &VmFrameView,
    store_order: &[crate::bytecode::Reg],
    qualname_was_deleted: bool,
    dict: &mut PyDict,
) -> Vec<Option<String>> {
    let local_index = view.local_index();
    let mut slot_names = vec![None; view.regs_len];
    for (name, &slot) in local_index.iter() {
        if let Some(target) = slot_names.get_mut(slot as usize) {
            *target = Some(name.clone());
        }
    }

    let insert_slot = |dict: &mut PyDict, slot: crate::bytecode::Reg| {
        let slot = slot as usize;
        let Some(name) = slot_names.get(slot).and_then(Option::as_deref) else {
            return;
        };
        if slot >= view.regs_len {
            return;
        }
        // SAFETY: identical to merge_frame_view_into_dict: this Class view is
        // live for the duration of its run_bytecode invocation, and RegSlice
        // carries no exclusive-reference aliasing promise.
        let value = unsafe { view.regs_ptr.add(slot).as_ref() };
        if !value.is_unset() {
            dict.insert(PyKey::str_from(name), value.clone());
        }
    };

    // __qualname__ is pre-injected second but intentionally absent from the
    // final-attrs store-order trace. Materialize it immediately after the
    // still-live __module__ seed (or first if __module__ was deleted), then
    // replay the runtime store order for every other key.
    let module_slot = local_index.get("__module__").copied();
    let qualname_slot = local_index.get("__qualname__").copied();
    if qualname_was_deleted {
        for &slot in store_order {
            insert_slot(dict, slot);
        }
        return slot_names;
    }
    let mut qualname_inserted = false;
    if store_order.first().copied() != module_slot {
        if let Some(slot) = qualname_slot {
            insert_slot(dict, slot);
        }
        qualname_inserted = true;
    }
    for &slot in store_order {
        insert_slot(dict, slot);
        if Some(slot) == module_slot && !qualname_inserted {
            if let Some(slot) = qualname_slot {
                insert_slot(dict, slot);
            }
            qualname_inserted = true;
        }
    }
    if !qualname_inserted && let Some(slot) = qualname_slot {
        insert_slot(dict, slot);
    }
    slot_names
}

/// Return `(co_name, co_filename)` for an active `FrameKind::Class` view.
pub(crate) fn class_frame_identity(
    interp: &Interpreter,
    view: &VmFrameView,
) -> Option<(std::sync::Arc<str>, std::sync::Arc<str>)> {
    let class_index = active_class_index_for_view(interp, view)?;
    let active = interp.cold.class_annotation_scopes.get(class_index)?;
    Some((active.class_name.clone(), active.filename.clone()))
}

/// Return the persistent live dict for one active class frame, materializing
/// it from fastlocals only on the first introspection. Later stores synchronize
/// through RecordClassStore; syntactic deletes operate on this dict directly.
pub(crate) fn class_frame_locals_value(interp: &Interpreter, view: &VmFrameView) -> Value {
    let class_index = active_class_index_for_view(interp, view)
        .expect("Class VmFrameView missing from the active frame stack");
    let active = interp
        .cold
        .class_annotation_scopes
        .get(class_index)
        .expect("class frame/state stacks out of sync");
    let mut live_namespace = active.live_namespace.borrow_mut();
    if live_namespace.is_none() {
        let mut dict = PyDict::default();
        let slot_names = merge_class_frame_view_into_dict(
            view,
            interp
                .cold
                .class_store_order
                .get(class_index)
                .expect("class frame/store-order stacks out of sync"),
            active.qualname_was_deleted,
            &mut dict,
        );
        *live_namespace = Some(LiveClassNamespace {
            value: Value::dict(dict),
            slot_names,
        });
    }
    live_namespace.as_ref().unwrap().value.clone()
}

/// Return the Python object backing the innermost non-module frame's locals.
/// Class frames have a persistent live dict; function frames retain snapshot
/// semantics. Module callers keep their existing synchronized provider path.
/// An inlined list / set / dict comprehension reports its enclosing frame's
/// namespace plus its own bindings (PEP 709).
pub(crate) fn current_locals_value(interp: &mut Interpreter) -> Value {
    match interp.vm_frame_views.last().map(VmFrameView::kind) {
        Some(FrameKind::Class) => {
            class_frame_locals_value(interp, interp.vm_frame_views.last().unwrap())
        }
        Some(FrameKind::Function) if interp.innermost_view_is_inlined_comprehension() => {
            interp.inlined_comprehension_locals()
        }
        Some(FrameKind::Function) => interp.retain_current_function_locals(),
        _ => Value::dict(snapshot_current_locals(interp)),
    }
}

/// Return the active class body's materialized namespace, if introspection has
/// exposed it. A helper function called by the class body must not inherit the
/// caller's mapping, so this is gated by the innermost VM frame kind.
pub(crate) fn active_live_class_namespace(interp: &Interpreter) -> Option<Value> {
    if !interp
        .vm_frame_views
        .last()
        .is_some_and(|view| view.kind() == FrameKind::Class)
    {
        return None;
    }
    interp
        .cold
        .class_annotation_scopes
        .last()?
        .live_namespace
        .borrow()
        .as_ref()
        .map(|namespace| namespace.value.clone())
}

/// `(code, own_env, defining_env)` — see [`frame_cell_context`].
type FrameCellContext = (Rc<crate::bytecode::FnCode>, Option<EnvRef>, EnvRef);

/// The code object, own env, and defining env of a `Function` frame view.
///
/// A natively-called or trampolined frame carries its `UserFunction`; a
/// generator resume carries a pointer to the live `GeneratorFrame` instead, and
/// the same three pieces come off that.  `own_env` is the environment holding
/// *this* frame's cells (present only when the callee needed a local env);
/// `defining_env` is the closure's captured environment, where its free
/// variables resolve.
fn frame_cell_context(view: &VmFrameView) -> Option<FrameCellContext> {
    if let Some(function) = view.function() {
        let rc = function.precompiled_code.as_ref()?;
        let code = Rc::clone(rc).downcast::<crate::bytecode::FnCode>().ok()?;
        Some((code, view.env().cloned(), Rc::clone(&function.env)))
    } else {
        // SAFETY: `gen_frame` is non-null only while the generator frame is on
        // the call stack — pushed/popped in lock-step with this view by
        // `resume_generator_with_exc` / `vm_enter_gen_drive`.  `locals()` runs
        // synchronously on that stack while the frame is suspended inside a
        // builtin call, so the pointee is alive and no `&mut GeneratorFrame`
        // to it is live (the same reasoning `build_deferred_traceback` uses).
        let gframe = unsafe { view.gen_frame()?.as_ref() };
        // A generator's cells live in the env it captured at creation, which is
        // also where its free variables resolve from.
        Some((
            Rc::clone(&gframe.code),
            Some(Rc::clone(&gframe.function.env)),
            Rc::clone(&gframe.function.env),
        ))
    }
}

/// Enumerate names whose entries in a function frame's persistent `f_locals`
/// mapping are owned by compiler state, even while their current value is
/// unbound. Arbitrary mapping-only keys are deliberately excluded.
pub(crate) fn compiler_owned_frame_local_keys(view: &VmFrameView) -> Vec<PyKey> {
    let local_index = view.local_index();
    let mut names: Vec<String> = local_index.keys().cloned().collect();
    if let Some(nonlocal_names) = view.nonlocal_names() {
        names.extend(nonlocal_names.iter().cloned());
    }

    if let Some((code, own_env, defining_env)) = frame_cell_context(view) {
        names.extend(code.cell_slots.iter().map(|slot| slot.name.to_string()));

        if defining_env.borrow().parent.is_some() {
            let declared_global = view
                .function()
                .map(|function| Rc::clone(&function.global_names))
                .or_else(|| {
                    own_env
                        .as_ref()
                        .map(|env| Rc::clone(&env.borrow().global_names))
                });
            for &candidate in code.free_var_candidates() {
                let cand_str = candidate.as_str();
                if local_index.contains_key(cand_str)
                    || declared_global
                        .as_ref()
                        .is_some_and(|globals| globals.contains(cand_str))
                {
                    continue;
                }
                if lookup_enclosing_function_value(&defining_env, cand_str).is_some() {
                    names.push(cand_str.to_owned());
                }
            }
        }
    }

    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| PyKey::str_from(&name))
        .collect()
}

/// Merge a function frame's **cell** and **free** variables into `dict`.
///
/// CPython's `locals()` for a function frame is `co_varnames` + `co_cellvars` +
/// `co_freevars`; the register walk in [`merge_frame_view_into_dict`] covers
/// only the first (issue #3024).  A cell var — a local captured by a nested
/// function — is stored in the frame's own env rather than its register file,
/// so its fastlocal slot stays unset and the register walk skips it; a free var
/// lives in an enclosing function's env entirely.
///
/// Both groups are appended after the registers, each sorted by name: that is
/// the order CPython's `dictbytype` gives `co_cellvars` / `co_freevars`, and it
/// is also the only stable order available here — `FnCode::cell_vars` is
/// collected through a `HashSet`.  Names that are unbound (a cell not yet
/// assigned, or `del`-eted) are omitted, as CPython omits an empty cell.
#[inline]
fn merge_frame_cells_into_dict(view: &VmFrameView, dict: &mut PyDict) {
    // Fast gate for plain functions with no cell slots and no non-root defining
    // namespace (module-level functions).
    if view.cells.is_empty()
        && view.gen_frame().is_none()
        && !matches!(view.function(), Some(f) if f.env.borrow().parent.is_some())
    {
        return;
    }
    merge_frame_cells_into_dict_slow(view, dict);
}

#[inline(never)]
fn merge_frame_cells_into_dict_slow(view: &VmFrameView, dict: &mut PyDict) {
    let Some((code, own_env, defining_env)) = frame_cell_context(view) else {
        return;
    };

    let cell_slice = view.cells.as_slice();
    let own_count = code.own_cell_count as usize;

    // 1. Own cell variables (`0..own_cell_count`), already sorted by name.
    for (meta, slot) in code
        .own_cell_slots()
        .iter()
        .zip(cell_slice.iter().take(own_count))
    {
        if let Some(value) = slot.get()
            && !value.is_unset()
        {
            dict.insert(PyKey::str_from(meta.name.as_str()), value);
        }
    }

    // 2. Free variables (`own_cell_count..`), already sorted by name, plus any
    // non-cell enclosing namespace captures (`__class__` or PEP 695 type params)
    // when the defining environment is non-root.
    let mut frees: smallvec::SmallVec<[(&str, Value); 4]> = smallvec::SmallVec::new();
    for (meta, slot) in code
        .free_var_slots()
        .iter()
        .zip(cell_slice.iter().skip(own_count))
    {
        if let Some(value) = slot.get()
            && !value.is_unset()
        {
            frees.push((meta.name.as_str(), value));
        }
    }
    // When the defining environment is non-root (e.g., a class method's
    // `class_env` holding `__class__`, or a PEP 695 `TypeParamEnv` holding
    // type parameters), also check non-cell namespace free variables so
    // `locals()` / `f_locals` matches `__closure__` / `co_freevars`.
    if defining_env.borrow().parent.is_some() {
        let candidates = code.free_var_candidates();
        if !candidates.is_empty() {
            let local_index = view.local_index();
            let declared_global = view
                .function()
                .map(|f| Rc::clone(&f.global_names))
                .or_else(|| own_env.map(|env| Rc::clone(&env.borrow().global_names)));
            let mut current = Some(defining_env);
            while let Some(env) = current {
                let bindings = env.borrow();
                let parent = bindings.parent.clone();
                if parent.is_none() {
                    break;
                }
                let values = bindings.namespace_values();
                for name in candidates {
                    if frees.iter().any(|(seen, _)| *seen == name.as_str())
                        || code
                            .own_cell_slots()
                            .iter()
                            .any(|m| m.name.as_str() == name.as_str())
                    {
                        continue;
                    }
                    let Some(value) = values.get(name.as_str()) else {
                        continue;
                    };
                    if value.is_unset() {
                        continue;
                    }
                    if local_index.contains_key(name.as_str())
                        || declared_global
                            .as_ref()
                            .is_some_and(|g| g.contains(name.as_str()))
                    {
                        continue;
                    }
                    frees.push((name.as_str(), value.clone()));
                }
                drop(bindings);
                current = parent;
            }
        }
    }
    frees.sort_by(|a, b| a.0.cmp(b.0));
    frees.dedup_by(|a, b| a.0 == b.0);
    for (name, value) in frees {
        dict.insert(PyKey::str_from(name), value);
    }
}

/// Take a snapshot of the innermost VM frame's local namespace. Python-visible
/// class-frame callers use [`current_locals_value`] instead so they receive the
/// persistent live dict. Falls back to the current env's `values` map when no
/// frame is published (e.g. evaluating in a non-VM context).
pub(crate) fn snapshot_current_locals(interp: &Interpreter) -> PyDict {
    match interp.vm_frame_views.last() {
        Some(view) => snapshot_view_locals(interp, view),
        None => {
            // No active VM frame: fall back to the current namespace bindings.
            let mut dict: PyDict = PyDict::default();
            for (k, v) in interp.env.borrow().namespace_values().iter() {
                dict.insert(PyKey::str_from(k), v.clone());
            }
            dict
        }
    }
}

/// Take a snapshot of one frame view's local namespace.
///
/// Function-frame introspection needs the same namespace walk `locals()`
/// performs for a suspended *outer* frame. Module and class frames route to
/// their persistent live namespace providers instead.
///
/// `#[inline]` so `locals()` keeps the single-call shape it had before the walk
/// was split out of [`snapshot_current_locals`].
#[inline]
pub(crate) fn snapshot_view_locals(interp: &Interpreter, view: &VmFrameView) -> PyDict {
    let mut dict: PyDict = PyDict::default();
    match view.kind() {
        FrameKind::Script => {
            // Module scope: include the module env (built-in
            // classes + already-spilled bindings) so the user sees the
            // same complete view as `globals()`.  The root's ordered
            // materialisation walk covers both the env bindings and the live
            // script registers, so module-scope `locals()` has exactly the
            // key order `globals()` has (issue #2903).
            //
            // The view's own root is authoritative: an outer script frame may
            // belong to a different module than the frame that is running now.
            let me = module_env(view.env().unwrap_or(&interp.env));
            let pairs = me.borrow().namespace_materialization_snapshot();
            for (name, value) in pairs {
                dict.insert(PyKey::str_from(&name), value);
            }
        }
        FrameKind::Class => {
            // Snapshot-only fallback for internal callers that explicitly ask
            // for one. Python-visible class locals use class_frame_locals_value
            // and therefore preserve identity and mutation.
            merge_frame_view_into_dict(view, &mut dict);
        }
        FrameKind::Function => {
            // Function scope: CPython's `co_varnames` + `co_cellvars` +
            // `co_freevars` — the function's own fastlocals, the locals a
            // nested function captured, and the names it reads from (or
            // declares `nonlocal` against) an enclosing scope.
            //
            // The frame view's `local_index` enumerates exactly the
            // names the compiler allocated for THIS function call, so
            // `merge_frame_view_into_dict` covers the fastlocal subset.
            // We deliberately do NOT also walk `interp.env.values`: when
            // the callee did not need its own local env (the
            // `needs_local_env == false` path in
            // `call_user_function_expanded`), `interp.env` points at
            // the function's *defining* env, and walking that would leak
            // enclosing-scope names into the snapshot.
            merge_frame_view_into_dict(view, &mut dict);
            // Cell, free, and `nonlocal` bindings (issues #486 / #3024): none
            // of them live in the register file, so the walk above cannot see
            // them.  Skipped without touching the code object for the common
            // frame that has none.
            merge_frame_cells_into_dict(view, &mut dict);
        }
    }
    dict
}

/// The `f_locals` of a function frame unwinding on an exception, captured
/// without building the dict (issue #3590).
///
/// Most caught exceptions never have `tb_frame.f_locals` read, so the frame's
/// named fast locals are cloned into a compact slot vector and the dict that
/// [`snapshot_view_locals`] would have built is produced only when the
/// traceback is materialized ([`resolve_unwound_frame_locals`]).  The values
/// are taken now, so the mapping is the one at unwind time, exactly as the
/// eager snapshot; the vector keeps only named slots, so no temporary outlives
/// the frame.
///
/// Frames whose mapping also needs cells, free variables, or the defining
/// namespace chain are left to the eager snapshot.
pub(crate) fn capture_unwound_function_locals(view: &VmFrameView) -> UnwoundLocalsCapture {
    let Some(function) = view.function() else {
        return UnwoundLocalsCapture::Snapshot;
    };
    // Same fast gate as `merge_frame_cells_into_dict`: then the mapping is
    // exactly `merge_frame_view_into_dict`'s fast-local walk.
    if !view.cells.is_empty() || function.env.borrow().parent.is_some() {
        return UnwoundLocalsCapture::Snapshot;
    }
    let local_index = &function.local_index;
    let Some(len) = local_index.values().map(|&slot| slot as usize + 1).max() else {
        return UnwoundLocalsCapture::Empty;
    };
    let len = len.min(view.regs_len);
    let mut values: smallvec::SmallVec<[Value; 4]> = smallvec::smallvec![Value::unset(); len];
    for &slot in local_index.values() {
        let slot = slot as usize;
        if slot < len {
            // SAFETY: `slot < view.regs_len` (`len` is capped by it); see
            // `merge_frame_view_into_dict` for why reading the live register
            // file through `regs_ptr` is sound here.
            values[slot] = unsafe { view.regs_ptr.add(slot).as_ref() }.clone();
        }
    }
    UnwoundLocalsCapture::Lazy(Value::builtin_object(
        UNWOUND_FRAME_LOCALS_OPS,
        Box::new(UnwoundFrameLocals::Captured {
            local_index: Rc::clone(local_index),
            values,
        }),
    ))
}

/// How [`capture_unwound_function_locals`] captured a frame's `f_locals`.
pub(crate) enum UnwoundLocalsCapture {
    /// Not eligible: snapshot the mapping eagerly.
    Snapshot,
    /// No named locals at all: the mapping is a fresh empty dict, which a
    /// traceback frame recorded with `locals: None` already builds, so
    /// nothing needs allocating now.
    Empty,
    /// Placeholder for [`resolve_unwound_frame_locals`].
    Lazy(Value),
}

/// The Python-visible `f_locals` for a traceback frame's captured locals:
/// builds (once) and returns the dict behind a
/// [`capture_unwound_function_locals`] placeholder, or clones any other value.
/// Every clone of the placeholder resolves to the same dict object.
pub(crate) fn resolve_unwound_frame_locals(locals: &Value) -> Value {
    let ValueKind::BuiltinObject { ops, state } = locals.kind() else {
        return locals.clone();
    };
    if !pyrust_core::builtin_ops_is::<UnwoundFrameLocalsOps>(ops) {
        return locals.clone();
    }
    let mut state = state.borrow_mut();
    let state = state
        .downcast_mut::<UnwoundFrameLocals>()
        .expect("unwound frame locals placeholder state");
    let dict = match state {
        UnwoundFrameLocals::Resolved(dict) => return dict.clone(),
        UnwoundFrameLocals::Captured {
            local_index,
            values,
        } => {
            // Same key order and filtering as `merge_frame_view_into_dict`.
            let mut by_slot: Vec<(usize, &String)> = local_index
                .iter()
                .map(|(name, &slot)| (slot as usize, name))
                .collect();
            by_slot.sort_by_key(|(slot, _)| *slot);
            let mut dict = PyDict::default();
            for (slot, name) in by_slot {
                if let Some(value) = values.get(slot)
                    && !value.is_unset()
                {
                    dict.insert(PyKey::str_from(name), value.clone());
                }
            }
            Value::dict(dict)
        }
    };
    *state = UnwoundFrameLocals::Resolved(dict.clone());
    dict
}

enum UnwoundFrameLocals {
    /// Named fast-local slots (unnamed ones unset) and the name table.
    Captured {
        local_index: Rc<HashMap<String, u32>>,
        values: smallvec::SmallVec<[Value; 4]>,
    },
    /// The dict every resolution returns once built.
    Resolved(Value),
}

/// Never Python-visible: the traceback builder resolves it first.
const UNWOUND_FRAME_LOCALS_OPS: &UnwoundFrameLocalsOps = &UnwoundFrameLocalsOps;

struct UnwoundFrameLocalsOps;

impl pyrust_core::BuiltinTypeOps for UnwoundFrameLocalsOps {
    fn type_name(&self) -> &'static str {
        "<unwound frame locals>"
    }
}
