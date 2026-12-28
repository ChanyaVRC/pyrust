// Exception coercion, chaining, matching, and PEP 654 group flow.

/// Result of [`Interpreter::prepare_and_record_inframe_raise`]: either the
/// raised exception is fully coerced, context-chained, and traceback-recorded
/// for immediate handler entry, or a dynamic hook armed during user
/// construction requires falling back through the standard `PyError` path.
pub(crate) enum InframeRaiseOutcome {
    Caught(Value),
    Fallback(PyError),
}

impl Interpreter {
    /// Materialise a raw runtime error variant into its Python exception value.
    ///
    /// Non-exception transport variants (`return`, `break`, and friends) remain
    /// errors so VM control flow can propagate them unchanged.
    pub(crate) fn materialize_pyerror(
        &mut self,
        error: PyError,
    ) -> std::result::Result<Value, PyError> {
        Ok(match error.into_kind() {
            pyrust_core::PyErrorKind::Raised(value) => value,
            pyrust_core::PyErrorKind::Runtime(message) => {
                if let Some(class) = self.cold.exc_classes.get("RuntimeError") {
                    instantiate_exception_with_arg(class, Value::string(message))
                } else {
                    self.instantiate_named_exception("RuntimeError", message)?
                }
            }
            pyrust_core::PyErrorKind::Named(class, message) => {
                self.instantiate_named_exception(&class, message)?
            }
            pyrust_core::PyErrorKind::Class(class, message) => {
                if message.is_empty() {
                    instantiate_exception(class, Vec::new())
                } else {
                    instantiate_exception_with_arg(class, Value::string(message))
                }
            }
            pyrust_core::PyErrorKind::KeyError(key) => {
                let class = crate::interpreter::lookup_key_error_class();
                if crate::interpreter::is_builtin_exc_chain_unmodified(&class) {
                    let (exception, pending) = instantiate_base_layout_exception_returning_pending(
                        class,
                        std::slice::from_ref(&key),
                    );
                    if pending {
                        self.arm_gc_hook();
                    }
                    exception
                } else {
                    instantiate_exception_with_arg(class, key)
                }
            }
            pyrust_core::PyErrorKind::NameError {
                class_name,
                message,
                name,
            } => self.instantiate_name_error_exception(class_name, message, name)?,
            pyrust_core::PyErrorKind::AttributeError { message, name, obj } => {
                self.instantiate_attribute_error_exception(message, name, obj)?
            }
            pyrust_core::PyErrorKind::ImportError {
                class_name,
                message,
                module_name,
                path,
                name_from,
            } => self.instantiate_import_error_exception(
                class_name,
                message,
                module_name,
                path,
                name_from,
            )?,
            pyrust_core::PyErrorKind::OsError {
                class_name,
                errno,
                strerror,
                filename,
                filename2,
                winerror,
            } => self.instantiate_os_error_exception(
                class_name, errno, strerror, filename, filename2, winerror,
            )?,
            pyrust_core::PyErrorKind::UnicodeDecodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => self
                .instantiate_unicode_decode_error_exception(encoding, object, start, end, reason)?,
            pyrust_core::PyErrorKind::UnicodeEncodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => self
                .instantiate_unicode_encode_error_exception(encoding, object, start, end, reason)?,
            pyrust_core::PyErrorKind::Syntax(info) => {
                self.instantiate_syntax_error_exception(*info)?
            }
            other => return Err(PyError::new(other)),
        })
    }

    /// Instantiate a compile-time `SyntaxError` / `IndentationError` /
    /// `TabError` the way CPython 3.12's tokenizer and parser raise it:
    /// `args == (msg, (filename, lineno, offset, text, end_lineno,
    /// end_offset))`, which `SyntaxError.__init__` unpacks into the matching
    /// attributes (#3402).  An error that never got a location keeps
    /// `args == (msg,)`.
    fn instantiate_syntax_error_exception(
        &self,
        mut info: pyrust_core::SyntaxErrorInfo,
    ) -> Result<Value> {
        // A compiler/symtable error that never met its source (#3434).
        crate::interpreter::resolve_compile_stage(&mut info, None, None);
        let class = lookup_exc_class(info.class_name).ok_or_else(|| {
            PyError::runtime(format!(
                "built-in exception '{}' is not defined",
                info.class_name
            ))
        })?;
        let mut args = vec![Value::string(info.msg)];
        if info.lineno.is_none() && info.filename.is_none() {
            return Ok(instantiate_exception(class, args));
        }
        let int = |n: Option<i64>| n.map_or_else(Value::none, Value::int);
        let string = |s: Option<String>| s.map_or_else(Value::none, Value::string);
        let location = [
            ("filename", string(info.filename)),
            ("lineno", int(info.lineno)),
            ("offset", int(info.offset)),
            ("text", string(info.text)),
            ("end_lineno", int(info.end_lineno)),
            ("end_offset", int(info.end_offset)),
        ];
        if !info.symtable {
            args.push(Value::tuple(location.into_iter().map(|(_, v)| v).collect()));
            return Ok(instantiate_exception(class, args));
        }
        // CPython's symtable and future passes set the location as
        // attributes on an exception built from `msg` alone (#3434).
        let exception = instantiate_exception(class, args);
        if let Some(instance) = exception.as_py_instance_rc() {
            let mut instance = instance.borrow_mut();
            for (name, value) in location {
                instance.attrs.insert_slot(name, value);
            }
        }
        Ok(exception)
    }

    /// Attach implicit context before an uncaught error escapes a frame.
    pub(crate) fn escape_with_implicit_context(&mut self, error: PyError) -> PyError {
        if self.handled_exc_stack.is_empty() {
            return error;
        }
        let exception = match self.materialize_pyerror(error) {
            Ok(value) => value,
            Err(original) => return original,
        };
        self.attach_implicit_context(&exception);
        PyError::raised(exception)
    }

    /// Update an exception's Python-visible traceback slot when a handler
    /// catches it. Handler selection and stack transfer remain VM concerns.
    pub(crate) fn record_caught_exception_traceback(
        &mut self,
        exception: &Value,
        catch_lineno: u32,
        is_bare_reraise: bool,
    ) {
        self.record_caught_exception_traceback_loc(
            exception,
            crate::interpreter::introspection::CatchLocation::Resolved {
                lineno: catch_lineno,
            },
            is_bare_reraise,
        );
    }

    /// Location-aware counterpart of [`Self::record_caught_exception_traceback`]
    /// (#4150): checks the `__traceback__` slot in a single `borrow_mut` and
    /// re-arms the catching frame's parked lazy-PC placeholder in place on the
    /// common fresh-catch path before falling back to the general chain update.
    pub(crate) fn record_caught_exception_traceback_loc(
        &mut self,
        exception: &Value,
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
        is_bare_reraise: bool,
    ) {
        self.record_caught_exception_traceback_loc_hinted(
            exception,
            catch_loc,
            is_bare_reraise,
            false,
        );
    }

    /// Variant of [`Self::record_caught_exception_traceback_loc`] that skips
    /// the empty-frames probe (`try_rearm_fresh_catch_traceback`) when the
    /// caller already knows unwind frames were recorded into
    /// `CAPTURED_ERROR_FRAMES` (#4217).
    pub(crate) fn record_caught_exception_traceback_loc_hinted(
        &mut self,
        exception: &Value,
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
        is_bare_reraise: bool,
        has_captured_frames: bool,
    ) {
        let reraised = self.cold.reraised_with_traceback.take();
        let Some(instance) = exception.as_py_instance_rc() else {
            return;
        };
        if !is_bare_reraise {
            if has_captured_frames {
                let is_fresh = instance
                    .borrow()
                    .attrs
                    .get_slot("__traceback__")
                    .is_some_and(Value::is_none);
                if is_fresh {
                    let tb = self.build_deferred_traceback_loc(catch_loc);
                    let mut borrow = instance.borrow_mut();
                    if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                        *slot = tb;
                    } else {
                        borrow.attrs.insert_slot("__traceback__", tb);
                    }
                    return;
                }
            } else {
                let mut borrow = instance.borrow_mut();
                if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__")
                    && slot.is_none()
                {
                    if let Some(tb) = self.try_rearm_fresh_catch_traceback(catch_loc) {
                        *slot = tb;
                        return;
                    }
                    drop(borrow);
                    let tb = self.build_deferred_traceback_loc(catch_loc);
                    let mut borrow = instance.borrow_mut();
                    if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                        *slot = tb;
                    } else {
                        borrow.attrs.insert_slot("__traceback__", tb);
                    }
                    return;
                }
            }
        }
        let reraise_carries_traceback =
            reraised.is_some_and(|reraised| std::ptr::eq(reraised.as_ptr(), Rc::as_ptr(instance)));
        let existing = instance.borrow().attrs.get_slot("__traceback__").cloned();
        if let Some(existing) = existing {
            if let Some(traceback) = self.caught_traceback_value_loc(
                &existing,
                catch_loc,
                is_bare_reraise,
                reraise_carries_traceback,
            ) {
                let mut borrow = instance.borrow_mut();
                if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                    *slot = traceback;
                } else {
                    borrow.attrs.insert_slot("__traceback__", traceback);
                }
            }
        } else {
            let traceback = self.build_deferred_traceback_loc(catch_loc);
            instance
                .borrow_mut()
                .attrs
                .insert_slot("__traceback__", traceback);
        }
    }

    /// Resolve and, when necessary, materialise an exception's deferred
    /// traceback for protocol consumers such as `with.__exit__`.
    pub(crate) fn exception_traceback_value(&mut self, exception: &Value) -> Value {
        let Some(instance) = exception.as_py_instance_rc() else {
            return Value::none();
        };
        let stored = instance.borrow().attrs.get_cloned_or_slot("__traceback__");
        match stored {
            Some(value) => match self.materialize_deferred_traceback(&value) {
                Some(traceback) => {
                    instance
                        .borrow_mut()
                        .attrs
                        .insert_slot("__traceback__", traceback.clone());
                    traceback
                }
                None => value,
            },
            None => Value::none(),
        }
    }

    /// Construct an AssertionError and attach the active implicit context.
    pub(crate) fn prepare_assertion_error(&mut self, message: Option<Value>) -> Result<Value> {
        let class = self
            .cold
            .exc_classes
            .get("AssertionError")
            .or_else(|| lookup_exc_class("AssertionError"))
            .ok_or_else(|| {
                PyError::runtime("built-in exception 'AssertionError' is not defined".to_string())
            })?;
        let exception = instantiate_exception(class, message.into_iter().collect());
        self.attach_raise_site_context(&exception);
        Ok(exception)
    }

    /// Coerce and prepare an explicit `raise value`.
    ///
    /// Fast-paths both unmodified built-in bare exception classes (`raise
    /// ValueError`, `raise StopIteration`, ...) and already-instantiated
    /// exception instances (`raise ValueError(x)`, `raise e`) in a single
    /// `Value::kind()` decode without redundant `reset_captured_frames_if_reraise`
    /// TLS probes or second `PyInstance` borrows (#4217).
    pub(crate) fn prepare_explicit_raise(&mut self, value: Value) -> Result<Value> {
        enum FastRaiseOutcome {
            Ready(Value),
            ReturnInput,
            Fallback,
        }
        let outcome = match value.kind() {
            ValueKind::PyClass(class) => {
                if let Some(exception) = self.try_construct_fast_builtin_base_exception(class) {
                    self.reraise_is_bare = false;
                    self.cold.reraised_with_traceback = None;
                    let depth = self.handled_exc_stack.len();
                    if depth == 0 {
                        self.cold.raise_context_attached = None;
                    } else if let Some(ctx) = self.handled_exc_stack.last()
                        && let Some(inst) = exception.as_py_instance_rc()
                    {
                        inst.borrow_mut()
                            .attrs
                            .insert_slot("__context__", ctx.clone());
                        self.cold.raise_context_attached = Some((Rc::downgrade(inst), depth));
                        pyrust_core::reset_captured_error_frames();
                    }
                    FastRaiseOutcome::Ready(exception)
                } else {
                    FastRaiseOutcome::Fallback
                }
            }
            ValueKind::PyInstance(instance) => {
                let depth = self.handled_exc_stack.len();
                if depth == 0 {
                    let (is_exc, has_tb) = {
                        let borrowed = instance.borrow();
                        let is_exc = borrowed.class.borrow().builtin_exception_name.is_some()
                            || is_exception_class(&borrowed.class);
                        if !is_exc {
                            (false, false)
                        } else {
                            let has_tb = borrowed
                                .attrs
                                .get_slot("__traceback__")
                                .is_some_and(|tb| !tb.is_none());
                            (true, has_tb)
                        }
                    };
                    if !is_exc {
                        return Err(pyrust_core::type_err!(
                            "exceptions must derive from BaseException"
                        ));
                    }
                    self.reraise_is_bare = false;
                    self.cold.raise_context_attached = None;
                    if has_tb {
                        pyrust_core::reset_captured_error_frames();
                        self.cold.reraised_with_traceback = Some(Rc::downgrade(instance));
                    } else {
                        self.cold.reraised_with_traceback = None;
                    }
                    FastRaiseOutcome::ReturnInput
                } else {
                    let (is_exc, has_tb) = {
                        let mut borrowed = instance.borrow_mut();
                        let is_exc = borrowed.class.borrow().builtin_exception_name.is_some()
                            || is_exception_class(&borrowed.class);
                        if !is_exc {
                            (false, false)
                        } else {
                            if let Some(ctx) = self.handled_exc_stack.last() {
                                let is_self = matches!(
                                    ctx.kind(),
                                    ValueKind::PyInstance(ctx_inst) if Rc::ptr_eq(instance, ctx_inst)
                                );
                                if !is_self && borrowed.attrs.get_slot("__context__").is_none() {
                                    borrowed.attrs.insert_slot("__context__", ctx.clone());
                                }
                            }
                            let has_tb = borrowed
                                .attrs
                                .get_slot("__traceback__")
                                .is_some_and(|tb| !tb.is_none());
                            (true, has_tb)
                        }
                    };
                    if !is_exc {
                        return Err(pyrust_core::type_err!(
                            "exceptions must derive from BaseException"
                        ));
                    }
                    self.reraise_is_bare = false;
                    self.cold.raise_context_attached = Some((Rc::downgrade(instance), depth));
                    pyrust_core::reset_captured_error_frames();
                    self.cold.reraised_with_traceback = has_tb.then(|| Rc::downgrade(instance));
                    FastRaiseOutcome::ReturnInput
                }
            }
            _ => FastRaiseOutcome::Fallback,
        };
        match outcome {
            FastRaiseOutcome::Ready(exception) => return Ok(exception),
            FastRaiseOutcome::ReturnInput => return Ok(value),
            FastRaiseOutcome::Fallback => {}
        }
        let exception = self.coerce_to_exception(value)?;
        self.attach_raise_site_context(&exception);
        self.reraise_is_bare = false;
        self.reset_captured_frames_if_reraise(&exception);
        Ok(exception)
    }

    /// `true` when `value` is the unmodified canonical built-in `StopIteration`
    /// class (used by the zero-alloc `ForIter` `__next__` exhaustion fast exit
    /// so `runtime/vm` never queries the exception registry directly, #4150).
    #[inline]
    pub(crate) fn is_unmodified_canonical_stop_iteration(value: &Value) -> bool {
        matches!(
            value.kind(),
            ValueKind::PyClass(class) if crate::interpreter::is_canonical_stop_iteration_class(class)
        )
    }

    /// Fast bare construction of an unmodified plain base-layout or
    /// `StopIteration` built-in exception class (`raise ValueError`,
    /// `raise StopIteration`, `raise KeyError`, ...), skipping
    /// `classify_exception_class` and its TLS class-epoch check (#4150, #4217).
    #[inline]
    pub(crate) fn try_construct_fast_builtin_base_exception(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
    ) -> Option<Value> {
        #[derive(Clone, Copy)]
        enum FastBuiltinExcLayout {
            Base,
            StopIteration,
        }
        let (layout, needs_finalizer_check) = {
            let borrowed = class.borrow();
            let layout = match borrowed.builtin_exception_name {
                Some("StopIteration") => FastBuiltinExcLayout::StopIteration,
                Some(name) if crate::interpreter::is_builtin_base_layout_exception_name(name) => {
                    FastBuiltinExcLayout::Base
                }
                _ => return None,
            };
            if borrowed.mutation_version.get() != 0
                || borrowed.metatype.is_some()
                || !borrowed.extra_bases.is_empty()
                || borrowed.base.as_ref().is_some_and(|parent| {
                    !crate::interpreter::is_builtin_exc_chain_unmodified(parent)
                })
            {
                return None;
            }
            let needs_fin =
                self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FINALIZER_ARMED != 0
                    && !crate::interpreter::class_cached_no_finalizer(&borrowed);
            (layout, needs_fin)
        };
        if needs_finalizer_check {
            self.note_possible_finalizable_instance(class);
        }
        let (exception, pending) = match layout {
            FastBuiltinExcLayout::Base => {
                Value::py_instance_exc_base_pooled(Rc::clone(class), Value::empty_tuple(), 2)
            }
            FastBuiltinExcLayout::StopIteration => Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(class),
                Value::empty_tuple(),
                Value::none(),
            ),
        };
        if pending {
            self.arm_gc_hook();
        }
        Some(exception)
    }

    /// Attach implicit context (if inside an active handler) and record the
    /// caught traceback for a freshly constructed or coerced in-frame `raise`
    /// exception in a single `PyInstance::borrow_mut` on the common fresh path
    /// (#4150).
    pub(crate) fn record_inframe_raised_exception(
        &mut self,
        exception: &Value,
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
    ) {
        if self.cold.raise_context_attached.is_some() {
            self.cold.raise_context_attached = None;
        }
        self.reraise_is_bare = false;
        let Some(instance) = exception.as_py_instance_rc() else {
            return;
        };
        let mut prepended_in_place = false;
        {
            let mut borrow = instance.borrow_mut();
            let in_handler = !self.handled_exc_stack.is_empty();
            if in_handler && let Some(ctx) = self.handled_exc_stack.last() {
                let is_self = matches!(
                    ctx.kind(),
                    ValueKind::PyInstance(ctx_inst) if Rc::ptr_eq(instance, ctx_inst)
                );
                if !is_self && borrow.attrs.get_slot("__context__").is_none() {
                    borrow.attrs.insert_slot("__context__", ctx.clone());
                }
            }
            if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                if slot.is_none() {
                    if in_handler {
                        pyrust_core::reset_captured_error_frames();
                    }
                    self.cold.reraised_with_traceback = None;
                    self.cold.catch_takes_captured_frames = true;
                    self.cold.catch_parked_frames = false;
                    if let Some(tb) = self.try_rearm_fresh_catch_traceback(catch_loc) {
                        *slot = tb;
                        return;
                    }
                    drop(borrow);
                    let tb = self.build_deferred_traceback_loc(catch_loc);
                    let mut borrow = instance.borrow_mut();
                    if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                        *slot = tb;
                    } else {
                        borrow.attrs.insert_slot("__traceback__", tb);
                    }
                    if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
                        pyrust_core::reset_captured_error_frames();
                    }
                    return;
                } else if self.try_prepend_same_frame_deferred_traceback(slot, catch_loc) {
                    self.cold.reraised_with_traceback = None;
                    self.cold.catch_takes_captured_frames = false;
                    self.cold.catch_parked_frames = false;
                    prepended_in_place = true;
                }
            }
        }
        if prepended_in_place {
            pyrust_core::reset_captured_error_frames();
            return;
        }
        // Re-raise of an exception already carrying a `__traceback__` (or
        // missing a `__traceback__` slot): run full re-raise bookkeeping and
        // prepend the new catch site onto the carried chain.
        self.reset_captured_frames_if_reraise(exception);
        self.cold.catch_takes_captured_frames = true;
        self.cold.catch_parked_frames = false;
        self.record_caught_exception_traceback_loc(exception, catch_loc, false);
        if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
            pyrust_core::reset_captured_error_frames();
        }
    }

    /// Direct in-frame `raise value` preparation (#4150): coerces `value`,
    /// verifies hooks/env stayed eligible after any user class constructor,
    /// attaches `__context__`, and records the lazy-PC deferred traceback
    /// without `PyError` boxing/unboxing.
    pub(crate) fn prepare_and_record_inframe_raise(
        &mut self,
        value: Value,
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
    ) -> Result<InframeRaiseOutcome> {
        if value.as_py_instance_rc().is_some() {
            // Fast single-borrow validation + fresh-catch / same-frame
            // run-length traceback prepend for `raise ValueError(...)` /
            // `raise e` (#4150, #4225).
            enum FastRaiseOutcome {
                Fresh,
                PrependedInPlace,
                NeedsSlowReraise,
            }
            let outcome = {
                let instance = value.as_py_instance_rc().unwrap();
                let mut borrow = instance.borrow_mut();
                let is_exc = borrow.class.borrow().builtin_exception_name.is_some()
                    || is_exception_class(&borrow.class);
                if !is_exc {
                    drop(borrow);
                    return Err(pyrust_core::type_err!(
                        "exceptions must derive from BaseException"
                    ));
                }
                if self.cold.raise_context_attached.is_some() {
                    self.cold.raise_context_attached = None;
                }
                self.reraise_is_bare = false;
                let in_handler = !self.handled_exc_stack.is_empty();
                if in_handler && let Some(ctx) = self.handled_exc_stack.last() {
                    let is_self = matches!(
                        ctx.kind(),
                        ValueKind::PyInstance(ctx_inst) if Rc::ptr_eq(instance, ctx_inst)
                    );
                    if !is_self && borrow.attrs.get_slot("__context__").is_none() {
                        borrow.attrs.insert_slot("__context__", ctx.clone());
                    }
                }
                if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                    if slot.is_none() {
                        if in_handler {
                            pyrust_core::reset_captured_error_frames();
                        }
                        self.cold.reraised_with_traceback = None;
                        self.cold.catch_takes_captured_frames = true;
                        self.cold.catch_parked_frames = false;
                        if let Some(tb) = self.try_rearm_fresh_catch_traceback(catch_loc) {
                            *slot = tb;
                            FastRaiseOutcome::Fresh
                        } else {
                            drop(borrow);
                            let tb = self.build_deferred_traceback_loc(catch_loc);
                            let mut borrow = instance.borrow_mut();
                            if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                                *slot = tb;
                            } else {
                                borrow.attrs.insert_slot("__traceback__", tb);
                            }
                            if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
                                pyrust_core::reset_captured_error_frames();
                            }
                            FastRaiseOutcome::Fresh
                        }
                    } else if self.try_prepend_same_frame_deferred_traceback(slot, catch_loc) {
                        self.cold.reraised_with_traceback = None;
                        self.cold.catch_takes_captured_frames = false;
                        self.cold.catch_parked_frames = false;
                        FastRaiseOutcome::PrependedInPlace
                    } else {
                        FastRaiseOutcome::NeedsSlowReraise
                    }
                } else {
                    FastRaiseOutcome::NeedsSlowReraise
                }
            };
            match outcome {
                FastRaiseOutcome::Fresh => return Ok(InframeRaiseOutcome::Caught(value)),
                FastRaiseOutcome::PrependedInPlace => {
                    pyrust_core::reset_captured_error_frames();
                    return Ok(InframeRaiseOutcome::Caught(value));
                }
                FastRaiseOutcome::NeedsSlowReraise => {}
            }
            self.reset_captured_frames_if_reraise(&value);
            self.cold.catch_takes_captured_frames = true;
            self.cold.catch_parked_frames = false;
            self.record_caught_exception_traceback_loc(&value, catch_loc, false);
            if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
                pyrust_core::reset_captured_error_frames();
            }
            return Ok(InframeRaiseOutcome::Caught(value));
        }
        let exc = self.coerce_to_exception(value)?;
        // User `__new__` / `__init__` on a custom exception class could arm
        // trace/monitoring hooks, mutate `self.env`, or leave an escaped
        // comprehension span: fall back to the full `PyError` path if so.
        if self.vm_hooks_flags
            & (crate::interpreter::execution::VM_HOOK_TRACE
                | crate::interpreter::execution::VM_HOOK_MONITOR)
            != 0
            || self.cold.inlined_comp_escaped_span.is_some()
            || self.env.borrow().parent.is_some()
        {
            self.attach_raise_site_context(&exc);
            self.reraise_is_bare = false;
            self.reset_captured_frames_if_reraise(&exc);
            return Ok(InframeRaiseOutcome::Fallback(PyError::raised(exc)));
        }
        self.record_inframe_raised_exception(&exc, catch_loc);
        Ok(InframeRaiseOutcome::Caught(exc))
    }

    /// [`Self::attach_implicit_context`] for a VM `raise` / `assert`, noting
    /// what it attached for the catch site that runs next (#3827).
    ///
    /// The raising frame's `handle_vm_error` always runs right after the
    /// raise instruction, before any other Python code (a `sys.settrace`
    /// exception event drops the note first), and consumes the note whether
    /// it catches or not.  With nothing in between, a catch of the same
    /// exception at the same handled-exception depth would repeat the very
    /// attach done here, which is idempotent.
    fn attach_raise_site_context(&mut self, exc: &Value) {
        let depth = self.handled_exc_stack.len();
        if depth == 0 {
            self.cold.raise_context_attached = None;
            return;
        }
        self.attach_implicit_context(exc);
        self.cold.raise_context_attached = match exc.kind() {
            ValueKind::PyInstance(instance) => Some((Rc::downgrade(instance), depth)),
            _ => None,
        };
    }

    /// The catch site's half of PEP 3134 implicit chaining: attach the
    /// handled exception as `exc`'s `__context__` unless `raise_site` (the
    /// note [`Self::attach_raise_site_context`] left for this catch) shows
    /// the raise already did exactly that (#3827).
    pub(crate) fn attach_catch_site_context(
        &self,
        exc: &Value,
        raise_site: Option<(std::rc::Weak<RefCell<PyInstance>>, usize)>,
    ) {
        if self.handled_exc_stack.is_empty() {
            return;
        }
        if let Some((raised, depth)) = raise_site
            && depth == self.handled_exc_stack.len()
            && let ValueKind::PyInstance(instance) = exc.kind()
            && std::ptr::eq(raised.as_ptr(), Rc::as_ptr(instance))
        {
            return;
        }
        self.attach_implicit_context(exc);
    }

    /// Coerce and prepare `raise value from cause`.
    pub(crate) fn prepare_explicit_raise_from(
        &mut self,
        value: Value,
        cause: Value,
    ) -> Result<Value> {
        let exception = self.coerce_to_exception(value)?;
        let cause = self.coerce_to_exception_cause(cause)?;
        self.attach_raise_site_context(&exception);
        if let ValueKind::PyInstance(instance) = exception.kind() {
            let mut instance = instance.borrow_mut();
            instance.attrs.insert_slot("__cause__", cause);
            instance
                .attrs
                .insert_slot("__suppress_context__", Value::bool_(true));
        }
        self.reraise_is_bare = false;
        self.reset_captured_frames_if_reraise(&exception);
        Ok(exception)
    }

    /// Prepare an unmatched `except*` remainder as a bare re-raise while
    /// preserving the original group's context.
    pub(crate) fn prepare_exception_group_residual(&mut self, residual: &Value) {
        let original_context = self.handled_exc_stack.last().and_then(|group| {
            let ValueKind::PyInstance(instance) = group.kind() else {
                return None;
            };
            instance.borrow().attrs.get_cloned_or_slot("__context__")
        });
        if let ValueKind::PyInstance(instance) = residual.kind() {
            let mut instance = instance.borrow_mut();
            instance
                .attrs
                .insert_slot("__context__", original_context.unwrap_or_else(Value::none));
            instance
                .attrs
                .insert_slot("__suppress_context__", Value::bool_(true));
        }
        self.reraise_is_bare = true;
        self.reset_captured_frames_if_reraise(residual);
    }

    /// Enter a native `except` / `finally` clause that handles `exc`: an
    /// exception raised until [`Self::leave_native_handler`] gets `exc` as its
    /// implicit `__context__`.  Returns the mark to leave with.
    pub(crate) fn enter_native_handler(&mut self, exc: &Value) -> usize {
        let mark = self.handled_exc_stack.len();
        self.handled_exc_stack.push(exc.clone());
        mark
    }

    /// Leave the clause entered by [`Self::enter_native_handler`].
    pub(crate) fn leave_native_handler(&mut self, mark: usize) {
        self.handled_exc_stack.truncate(mark);
    }

    /// Returns true when the two `Value`s wrap the same `PyInstance`
    /// (pointer-equal), e.g. a PEP 654 exception raised again unchanged.
    pub(crate) fn values_are_same_exception(a: &Value, b: &Value) -> bool {
        match (a.kind(), b.kind()) {
            (ValueKind::PyInstance(x), ValueKind::PyInstance(y)) => Rc::ptr_eq(x, y),
            _ => false,
        }
    }

    /// PEP 3134 implicit exception chaining: if a `raise` happens inside an
    /// active `except` handler, attach the currently-handled exception as
    /// the new exception's `__context__`.  Skipped if `__context__` is
    /// already set (e.g. via prior `raise X from Y`) or if the new
    /// exception IS the currently-handled one (a bare re-raise) — both
    /// cases would create a self-referential cycle.
    pub(crate) fn attach_implicit_context(&self, exc: &Value) {
        let Some(ctx) = self.handled_exc_stack.last() else {
            return;
        };
        let ValueKind::PyInstance(inst) = exc.kind() else {
            return;
        };
        // Avoid setting context to self (bare `raise` inside an except).
        if let ValueKind::PyInstance(ctx_inst) = ctx.kind()
            && Rc::ptr_eq(inst, ctx_inst)
        {
            return;
        }
        let mut borrow = inst.borrow_mut();
        // Don't clobber an existing __context__ (already attached on a
        // previous raise that propagated through here).
        if borrow.attrs.get_slot("__context__").is_some() {
            return;
        }
        borrow.attrs.insert_slot("__context__", ctx.clone());
    }

    pub(super) fn coerce_to_exception(&mut self, value: Value) -> Result<Value> {
        // An exception instance is raised as the very value it is: no new
        // handle is minted for it on the way out.
        let is_exception_instance = match value.kind() {
            ValueKind::PyInstance(instance) => {
                let borrowed = instance.borrow();
                Some(
                    borrowed.class.borrow().builtin_exception_name.is_some()
                        || is_exception_class(&borrowed.class),
                )
            }
            _ => None,
        };
        if let Some(is_exception) = is_exception_instance {
            return if is_exception {
                Ok(value)
            } else {
                Err(pyrust_core::type_err!(
                    "exceptions must derive from BaseException"
                ))
            };
        }
        match value.kind() {
            ValueKind::PyClass(class) => {
                let class = Rc::clone(class);
                if let Some(exception) = self.try_construct_fast_builtin_base_exception(&class) {
                    return Ok(exception);
                }
                let kinds = classify_exception_class(&class);
                if !kinds.exception {
                    return Err(pyrust_core::type_err!(
                        "exceptions must derive from BaseException"
                    ));
                }
                if let Some(exception) = self.construct_bare_base_layout_exception(&class, &kinds) {
                    return Ok(exception);
                }
                // Use call_class_expanded so that user-defined __init__ is
                // invoked (e.g. `raise MyError` where MyError.__init__ has
                // default args).  Mirrors CPython's do_raise behaviour.
                self.call_class_expanded(class, &[])
            }
            _ => Err(pyrust_core::type_err!(
                "exceptions must derive from BaseException"
            )),
        }
    }

    /// `Cls()` for `raise Cls` when the generic construction would only pack
    /// an empty `args` (issue #3827): the class has no metaclass (so
    /// `type.__call__` and `object.__new__`'s abstract check are the default
    /// ones), and neither it nor an ancestor defines `__new__` / `__init__`
    /// or belongs to a built-in family with attributes of its own.  These are
    /// exactly the facts `call_class_expanded` → `default_construct` →
    /// `construct_exception_instance` re-derive before taking the same
    /// allocation, so the observable result is identical; anything else
    /// returns `None` and keeps the generic path.
    fn construct_bare_base_layout_exception(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        kinds: &ExcClassKinds,
    ) -> Option<Value> {
        if !kinds.has_base_layout_only() || kinds.has_user_new || kinds.has_user_init {
            return None;
        }
        // `default_construct` counts every exception construction for the
        // finalizer bookkeeping once a finalizer is armed (issue #3341). Share
        // the `class` borrow with the metatype check and skip the cold call
        // when `del_slot_cache` already proved no `__del__` exists at the
        // current class epoch (issue #4126).
        let needs_finalizer_check = {
            let borrowed = class.borrow();
            if borrowed.metatype.is_some() {
                return None;
            }
            self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FINALIZER_ARMED != 0
                && !crate::interpreter::class_cached_no_finalizer(&borrowed)
        };
        if needs_finalizer_check {
            self.note_possible_finalizable_instance(class);
        }
        let (exception, pending) =
            instantiate_base_layout_exception_returning_pending(Rc::clone(class), &[]);
        if pending {
            self.arm_gc_hook();
        }
        Some(exception)
    }

    /// Validate and coerce a `raise X from Y` cause value.
    ///
    /// CPython accepts `None` (clears cause) or any `BaseException` instance/
    /// subclass as cause.  A class is auto-instantiated with no args, matching
    /// CPython's `ceval.c::do_raise`.  Anything else raises
    /// `TypeError: exception causes must derive from BaseException`.
    pub(super) fn coerce_to_exception_cause(&mut self, value: Value) -> Result<Value> {
        if value.is_none() {
            return Ok(value);
        }
        match value.kind() {
            ValueKind::PyInstance(instance) => {
                let instance = Rc::clone(instance);
                if is_exception_class(&instance.borrow().class) {
                    Ok(Value::py_instance(instance))
                } else {
                    Err(pyrust_core::type_err!(
                        "exception causes must derive from BaseException"
                    ))
                }
            }
            ValueKind::PyClass(class) => {
                let class = Rc::clone(class);
                if is_exception_class(&class) {
                    // Use call_class_expanded so that user-defined __init__ is
                    // invoked when a class is used as a cause.
                    self.call_class_expanded(class, &[])
                } else {
                    Err(pyrust_core::type_err!(
                        "exception causes must derive from BaseException"
                    ))
                }
            }
            _ => Err(pyrust_core::type_err!(
                "exception causes must derive from BaseException"
            )),
        }
    }

    /// Build the canonical recursion-limit exception used by every execution
    /// strategy (native calls, the call trampoline, and generator driving).
    ///
    /// Keeping the Python exception-class name inside this domain prevents the
    /// VM and generic call router from depending on exception registration.
    #[inline]
    pub(super) fn recursion_limit_error(&self) -> Result<PyError> {
        self.recursion_limit_error_in("")
    }

    /// `recursion_limit_error` with CPython's `Py_EnterRecursiveCall` context
    /// suffix (e.g. `" while getting the repr of an object"`).
    pub(crate) fn recursion_limit_error_in(&self, context: &str) -> Result<PyError> {
        let message = format!("maximum recursion depth exceeded{context}");
        let exception = if let Some(class) = self.cold.exc_classes.get("RecursionError") {
            instantiate_exception(class, vec![Value::string(&message)])
        } else {
            self.instantiate_named_exception("RecursionError", message)?
        };
        Ok(PyError::raised(exception))
    }

    /// Build the canonical completion exception for an exhausted generator.
    /// Generator control flow supplies only the Python-visible arguments and
    /// remains independent of the exception registry and object layout.
    #[inline]
    pub(super) fn generator_completion_error(&self, args: Vec<Value>) -> Result<PyError> {
        if let Some(class) = self.cold.exc_classes.get("StopIteration") {
            Ok(PyError::raised(instantiate_exception(class, args)))
        } else if args.is_empty() {
            Ok(pyrust_core::py_err!("StopIteration", String::new()))
        } else {
            Ok(pyrust_core::py_err!("StopIteration", args[0].to_py_str()))
        }
    }

    pub(super) fn instantiate_named_exception(&self, name: &str, message: String) -> Result<Value> {
        let class = lookup_exc_class(name).ok_or_else(|| {
            PyError::runtime(format!("built-in exception '{}' is not defined", name))
        })?;
        Ok(if message.is_empty() {
            instantiate_exception(class, Vec::new())
        } else {
            instantiate_exception_with_arg(class, Value::string(message))
        })
    }

    /// Instantiate a `NameError` or `UnboundLocalError` with the CPython 3.12
    /// `.name` instance attribute set to the identifier that was not found.
    ///
    /// `class_name` must be `"NameError"` or `"UnboundLocalError"`.
    /// `name` is the identifier string (or `None` for `UnboundLocalError`).
    pub(super) fn instantiate_name_error_exception(
        &self,
        class_name: &str,
        message: String,
        name: Option<String>,
    ) -> Result<Value> {
        let class = lookup_exc_class(class_name).ok_or_else(|| {
            PyError::runtime(format!("built-in exception '{class_name}' is not defined"))
        })?;
        Ok(instantiate_name_error(class, message, name))
    }

    /// Instantiate an `ImportError` or `ModuleNotFoundError` with the CPython
    /// 3.12 `.name`, `.path`, and `.name_from` instance attributes set.
    ///
    /// `class_name` must be `"ImportError"` or `"ModuleNotFoundError"`.
    pub(super) fn instantiate_import_error_exception(
        &self,
        class_name: &str,
        message: String,
        module_name: Option<String>,
        path: Option<String>,
        name_from: Option<String>,
    ) -> Result<Value> {
        let class = lookup_exc_class(class_name).ok_or_else(|| {
            PyError::runtime(format!("built-in exception '{class_name}' is not defined"))
        })?;
        Ok(instantiate_import_error(
            class,
            message,
            module_name,
            path,
            name_from,
        ))
    }

    /// Instantiate an `AttributeError` with the CPython 3.12 `.name` and `.obj`
    /// instance attributes set to the missing attribute name and the receiver.
    pub(super) fn instantiate_attribute_error_exception(
        &self,
        message: String,
        name: Option<String>,
        obj: Option<Value>,
    ) -> Result<Value> {
        let class = lookup_exc_class("AttributeError").ok_or_else(|| {
            PyError::runtime("built-in exception 'AttributeError' is not defined".to_string())
        })?;
        Ok(instantiate_attribute_error(class, message, name, obj))
    }

    /// Instantiate an `OSError` (or subclass) with `errno`, `strerror`, and
    /// `filename` instance attributes set, matching CPython 3.12's behaviour
    /// when raising OS errors from real filesystem operations.
    pub(super) fn instantiate_os_error_exception(
        &self,
        class_name: &str,
        errno: i64,
        strerror: String,
        filename: Option<String>,
        filename2: Option<String>,
        winerror: Option<i64>,
    ) -> Result<Value> {
        let class = lookup_exc_class(class_name).ok_or_else(|| {
            PyError::runtime(format!("built-in exception '{class_name}' is not defined"))
        })?;
        Ok(instantiate_os_error(
            class, errno, strerror, filename, filename2, winerror,
        ))
    }

    /// Instantiate a `UnicodeDecodeError` with all five structured attributes
    /// set from a `PyError::UnicodeDecodeError` variant raised internally (e.g.
    /// from `bytes.decode()`).
    pub(super) fn instantiate_unicode_decode_error_exception(
        &self,
        encoding: String,
        object: Vec<u8>,
        start: usize,
        end: usize,
        reason: String,
    ) -> Result<Value> {
        let class = lookup_exc_class("UnicodeDecodeError").ok_or_else(|| {
            PyError::runtime("built-in exception 'UnicodeDecodeError' is not defined".to_string())
        })?;
        Ok(instantiate_unicode_decode_error(
            class, encoding, object, start, end, reason,
        ))
    }

    /// Instantiate a `UnicodeEncodeError` with all five structured attributes
    /// set from a `PyError::UnicodeEncodeError` variant raised internally (e.g.
    /// from `str.encode()`).
    pub(super) fn instantiate_unicode_encode_error_exception(
        &self,
        encoding: String,
        object: String,
        start: usize,
        end: usize,
        reason: String,
    ) -> Result<Value> {
        let class = lookup_exc_class("UnicodeEncodeError").ok_or_else(|| {
            PyError::runtime("built-in exception 'UnicodeEncodeError' is not defined".to_string())
        })?;
        Ok(instantiate_unicode_encode_error(
            class, encoding, object, start, end, reason,
        ))
    }
}
