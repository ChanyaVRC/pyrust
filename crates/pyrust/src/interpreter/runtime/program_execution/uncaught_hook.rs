// Uncaught-exception reporting through `sys.excepthook`, mirroring CPython
// 3.12's `PyErr_PrintEx` (`Python/pythonrun.c`).

impl Interpreter {
    /// Stderr text of an uncaught exception: the `__cause__` / `__context__`
    /// chain, then `frames` followed by the exception line (a PEP 654 group
    /// renders as its box-drawing tree).
    fn render_uncaught_text(
        &mut self,
        e: &PyError,
        frames: &[pyrust_core::FrameInfo],
        filename: &std::sync::Arc<str>,
        src: &str,
        bare_without_frames: bool,
    ) -> String {
        let error_line = self.format_error_line_with_suggestions(e, Some(frames));
        // PEP 3134: walk __cause__ / __context__ and prepend each
        // chained exception's line with the appropriate connecting
        // banner ("The above exception was the direct cause of..."
        // or "During handling of the above exception...").
        let chain_prefix = if let pyrust_core::PyErrorKind::Raised(exc_val) = e.kind() {
            format_exc_chain_prefix(self, exc_val, filename, src)
        } else {
            String::new()
        };
        let main_tb = if let pyrust_core::PyErrorKind::Raised(exc_val) = e.kind()
            && is_exception_group_value(exc_val)
        {
            format_exception_group_traceback(self, exc_val, Some(frames), filename, src)
        } else if bare_without_frames && frames.is_empty() {
            // CPython omits the traceback header for an exception that never
            // entered a Python frame.
            error_line
        } else {
            pyrust_core::format_traceback_with_carets(
                frames,
                &error_line,
                !self.cold.runtime_config.no_debug_ranges,
            )
        };
        format!("{chain_prefix}{main_tb}")
    }

    /// Report the uncaught exception `err` the way `PyErr_PrintEx` does.
    ///
    /// `text` is the default stderr rendering of the traceback built from
    /// `frames`.  The exception is published as `sys.last_exc` /
    /// `sys.last_type` / `sys.last_value` / `sys.last_traceback`, then
    /// `sys.excepthook` is consulted:
    ///
    /// * the unmodified `sys.__excepthook__` keeps the default rendering and
    ///   the returned `PyError::Runtime` carries `text` for the CLI to print;
    /// * a missing hook prints `sys.excepthook is missing` before `text`;
    /// * any other value is called as `hook(type, value, traceback)`.  Success
    ///   returns the already-reported marker; a failing hook (including a
    ///   non-callable one) prints `Error in sys.excepthook:`, its own
    ///   traceback, then `Original exception was:` and `text`.  A `SystemExit`
    ///   from the hook exits the process with that status.
    fn dispatch_uncaught_exception(
        &mut self,
        err: &PyError,
        mut frames: Vec<pyrust_core::FrameInfo>,
        text: String,
        filename: &std::sync::Arc<str>,
        src: &str,
    ) -> PyError {
        // CPython's `_Py_UnhandledKeyboardInterrupt`: picked up by the exit
        // path, whatever `sys.excepthook` does.
        if err.class_name_is("KeyboardInterrupt") {
            crate::UNHANDLED_KEYBOARD_INTERRUPT.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let Ok(sys) = self.load_module("sys") else {
            return PyError::runtime(text);
        };
        let Ok(exc) = self.materialize_pyerror(err.clone()) else {
            return PyError::runtime(text);
        };
        let ValueKind::PyInstance(inst) = exc.kind() else {
            return PyError::runtime(text);
        };
        let exc_type = Value::py_class(Rc::clone(&inst.borrow().class));

        // Frames reconstructed from an already-materialised traceback are
        // display-only (`globals: None`); the module's namespace is the best
        // available `f_globals` for the Python-visible traceback objects.
        let module_globals = pyrust_core::FrameGlobals::for_environment(&self.env);
        for frame in &mut frames {
            if frame.globals.is_none() {
                frame.globals = Some(module_globals.clone());
            }
        }
        let tb = if frames.is_empty() {
            Value::none()
        } else {
            self.build_traceback_nodes_from_frames(&frames, Value::none())
        };
        inst.borrow_mut()
            .attrs
            .insert_slot("__traceback__", tb.clone());

        // `_PyErr_PrintEx(set_sys_last_vars=1)`: published before the hook
        // runs, whichever hook is installed.
        for (name, value) in [
            ("last_exc", exc.clone()),
            ("last_type", exc_type.clone()),
            ("last_value", exc.clone()),
            ("last_traceback", tb.clone()),
        ] {
            let _ = self.assign_attr(sys.clone(), name, value);
        }

        let hook = match self.get_attr(&sys, "excepthook") {
            Ok(hook) => hook,
            Err(_) => return PyError::runtime(format!("sys.excepthook is missing\n{text}")),
        };
        if self.has_audit_hooks()
            && let Err(audit_err) = self.emit_audit_event_slow(
                "sys.excepthook",
                &[hook.clone(), exc_type.clone(), exc.clone(), tb.clone()],
            )
        {
            self.exit_if_system_exit(&audit_err);
            let hook_text = self.render_hook_failure_text(&audit_err, filename, src);
            return PyError::runtime(format!(
                "Error in sys.excepthook:\n{hook_text}\n\nOriginal exception was:\n{text}"
            ));
        }
        if let Ok(default_hook) = self.get_attr(&sys, "__excepthook__")
            && self
                .eval_binary(hook.clone(), crate::ast::BinaryOp::Is, default_hook)
                .is_ok_and(|same| same.as_bool())
        {
            return PyError::runtime(text);
        }

        // The hook's own failure must report its frames, not the original
        // exception's.
        pyrust_core::reset_captured_error_frames();
        let call_args = [exc_type, exc, tb].map(|value| ExpandedCallArg { name: None, value });
        match self.call_function_expanded(hook, &call_args) {
            Ok(_) => PyError::runtime(crate::error::UNCAUGHT_ALREADY_REPORTED.to_string()),
            Err(hook_err) => {
                // `handle_system_exit` also applies to an exception raised by
                // the hook: `sys.exit(N)` inside it exits with status N.
                self.exit_if_system_exit(&hook_err);
                let hook_text = self.render_hook_failure_text(&hook_err, filename, src);
                PyError::runtime(format!(
                    "Error in sys.excepthook:\n{hook_text}\n\nOriginal exception was:\n{text}"
                ))
            }
        }
    }

    /// Render the exception raised by a failing `sys.excepthook`.  Only the
    /// frames the call unwound through are shown (the hook is invoked from the
    /// runtime, so no `<module>` frame precedes them), and an exception raised
    /// without any Python frame (calling a non-callable hook) prints as a bare
    /// exception line.
    fn render_hook_failure_text(
        &mut self,
        err: &PyError,
        filename: &std::sync::Arc<str>,
        src: &str,
    ) -> String {
        let mut frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        for frame in &mut frames {
            if frame.source_line.is_none() {
                frame.source_line =
                    resolve_frame_source_line(&frame.filename, frame.lineno, filename, src);
            }
        }
        self.render_uncaught_text(err, &frames, filename, src, true)
    }

    /// Render `exc` as `PyErr_Display` does for `sys.__excepthook__`: the
    /// chain, then the traceback stored on the exception (or `tb` when the
    /// exception has none), then the exception line.  An exception without a
    /// traceback prints as just the exception line.
    pub(crate) fn render_exception_for_display(&mut self, exc: &Value, tb: &Value) -> String {
        if let ValueKind::PyInstance(inst) = exc.kind()
            && pyrust_builtins::traceback::is_traceback(tb)
        {
            let has_tb = inst
                .borrow()
                .attrs
                .get_cloned_or_slot("__traceback__")
                .is_some_and(|stored| !stored.is_none());
            if !has_tb {
                inst.borrow_mut()
                    .attrs
                    .insert_slot("__traceback__", tb.clone());
            }
        }
        let filename: std::sync::Arc<str> = std::sync::Arc::from("<unknown>");
        let frames = chained_exc_frames(self, exc, &filename, "").unwrap_or_default();
        let err = PyError::raised(exc.clone());
        self.render_uncaught_text(&err, &frames, &filename, "", true)
    }

    /// Compute `"Did you mean: '...'?"` for an uncaught `AttributeError`
    /// (`Python/suggestions.c`).
    #[cold]
    pub(crate) fn attribute_suggestion_suffix(
        &mut self,
        wrong_name: &str,
        obj: &Value,
    ) -> Option<String> {
        let names = self.collect_dir_names_safe(obj)?;
        let suggestion = pyrust_core::compute_best_suggestion(wrong_name, &names)?;
        Some(format!(". Did you mean: '{suggestion}'?"))
    }

    /// Compute `"Did you mean: '...'?"` for an uncaught `ImportError`
    /// (`Python/suggestions.c`), consulting only already-loaded `sys.modules`.
    #[cold]
    pub(crate) fn import_suggestion_suffix(
        &mut self,
        module_name: &str,
        wrong_name: &str,
    ) -> Option<String> {
        let module = self
            .lookup_internal_import_registry(module_name)
            .or_else(|| self.lookup_sys_modules(module_name).ok().flatten())
            .filter(|v| !v.is_none())?;
        let names = self.collect_dir_names_safe(&module)?;
        let suggestion = pyrust_core::compute_best_suggestion(wrong_name, &names)?;
        Some(format!(". Did you mean: '{suggestion}'?"))
    }

    /// Compute `"Did you mean: '...'?"` and/or `"Did you forget to import '...'?"`
    /// for an uncaught `NameError` (`Python/suggestions.c` + `Python/traceback.c`).
    #[cold]
    pub(crate) fn name_suggestion_suffix(
        &mut self,
        wrong_name: &str,
        frames: Option<&[pyrust_core::FrameInfo]>,
        tb: Option<&Value>,
    ) -> Option<String> {
        let suggestion = self.compute_name_error_suggestion(wrong_name, frames, tb);
        let is_stdlib = self.is_stdlib_module_name(wrong_name);
        match (suggestion, is_stdlib) {
            (Some(s), true) => Some(format!(
                ". Did you mean: '{s}'? Or did you forget to import '{wrong_name}'?"
            )),
            (Some(s), false) => Some(format!(". Did you mean: '{s}'?")),
            (None, true) => Some(format!(". Did you forget to import '{wrong_name}'?")),
            (None, false) => None,
        }
    }

    /// Compute the CPython 3.12 `PyErr_Display` suggestion suffix for an
    /// already-materialized exception instance (exact `AttributeError`,
    /// `ImportError`, or `NameError` only — matching CPython's `Py_IS_TYPE`).
    #[cold]
    pub(crate) fn suggestion_suffix_for_exc_value(
        &mut self,
        value: &Value,
        frames: Option<&[pyrust_core::FrameInfo]>,
    ) -> Option<String> {
        let ValueKind::PyInstance(inst) = value.kind() else {
            return None;
        };
        let cls = Rc::clone(&inst.borrow().class);
        if crate::interpreter::lookup_exc_class("AttributeError")
            .is_some_and(|c| Rc::ptr_eq(&c, &cls))
        {
            let (name_val, obj_val) = {
                let borrow = inst.borrow();
                let name_val = borrow.attrs.get_cloned_or_slot("name");
                let obj_val = borrow
                    .attrs
                    .get_cloned_or_slot("obj")
                    .unwrap_or_else(Value::none);
                (name_val, obj_val)
            };
            let wrong_name = name_val.as_ref().and_then(Value::as_str)?;
            return self.attribute_suggestion_suffix(wrong_name, &obj_val);
        }
        if crate::interpreter::lookup_exc_class("ImportError").is_some_and(|c| Rc::ptr_eq(&c, &cls))
        {
            let (mod_val, name_from_val) = {
                let borrow = inst.borrow();
                (
                    borrow.attrs.get_cloned_or_slot("name"),
                    borrow.attrs.get_cloned_or_slot("name_from"),
                )
            };
            let mod_name = mod_val.as_ref().and_then(Value::as_str)?;
            let wrong_name = name_from_val.as_ref().and_then(Value::as_str)?;
            return self.import_suggestion_suffix(mod_name, wrong_name);
        }
        if crate::interpreter::lookup_exc_class("NameError").is_some_and(|c| Rc::ptr_eq(&c, &cls)) {
            let (name_val, tb_val) = {
                let borrow = inst.borrow();
                (
                    borrow.attrs.get_cloned_or_slot("name"),
                    borrow
                        .attrs
                        .get_cloned_or_slot("__traceback__")
                        .filter(|v| !v.is_none()),
                )
            };
            let wrong_name = name_val.as_ref().and_then(Value::as_str)?;
            return self.name_suggestion_suffix(wrong_name, frames, tb_val.as_ref());
        }
        None
    }

    #[cold]
    fn collect_dir_names_safe(&mut self, obj: &Value) -> Option<Vec<String>> {
        let dir_fn = crate::builtin_registry::lookup("dir")?;
        let saved_frames = pyrust_core::take_captured_error_frames();
        let res = dir_fn(
            self,
            &[ExpandedCallArg {
                name: None,
                value: obj.clone(),
            }],
        );
        pyrust_core::restore_captured_error_frames(saved_frames);
        let dir_list = res.ok()?;
        let items = dir_list.as_list()?;
        let mut names = Vec::with_capacity(items.len());
        for item in items.iter() {
            if let Some(s) = item.as_str() {
                names.push(s.to_string());
            }
        }
        Some(names)
    }

    #[cold]
    fn is_stdlib_module_name(&mut self, name: &str) -> bool {
        let saved_frames = pyrust_core::take_captured_error_frames();
        let found = self
            .load_module("sys")
            .and_then(|sys| self.get_attr(&sys, "stdlib_module_names"))
            .and_then(|stdlib| {
                self.eval_binary(Value::string(name), crate::ast::BinaryOp::In, stdlib)
            })
            .is_ok_and(|v| v.as_bool());
        pyrust_core::restore_captured_error_frames(saved_frames);
        found
    }

    #[cold]
    fn compute_name_error_suggestion(
        &mut self,
        wrong_name: &str,
        frames: Option<&[pyrust_core::FrameInfo]>,
        tb: Option<&Value>,
    ) -> Option<String> {
        let saved_frames = pyrust_core::take_captured_error_frames();
        let scopes = self.resolve_innermost_name_scopes(frames, tb);
        let result = scopes.and_then(|(f_locals, f_globals, f_builtins)| {
            // Check `self.<wrong_name>` first when inside a method.
            if let Some(ref locals) = f_locals
                && let Some(self_obj) = self.mapping_get_str(locals, "self")
                && self.get_attr(&self_obj, wrong_name).is_ok()
            {
                return Some(format!("self.{wrong_name}"));
            }
            let mut candidates: Vec<String> = Vec::new();
            for scope in [f_locals, f_globals, f_builtins].into_iter().flatten() {
                self.collect_mapping_str_keys(&scope, &mut candidates);
            }
            pyrust_core::compute_best_suggestion(wrong_name, &candidates)
        });
        pyrust_core::restore_captured_error_frames(saved_frames);
        result
    }

    #[cold]
    fn resolve_innermost_name_scopes(
        &mut self,
        frames: Option<&[pyrust_core::FrameInfo]>,
        tb: Option<&Value>,
    ) -> Option<(Option<Value>, Option<Value>, Option<Value>)> {
        if let Some(last) = frames.and_then(|fs| fs.last()) {
            if let Some(ref frame_obj) = last.frame {
                let f_locals = self.get_attr(frame_obj, "f_locals").ok();
                let f_globals = self.get_attr(frame_obj, "f_globals").ok();
                let f_builtins = self.get_attr(frame_obj, "f_builtins").ok();
                return Some((f_locals, f_globals, f_builtins));
            }
            // Display-only frames reconstructed by `chained_exc_frames` (e.g.
            // `sys.__excepthook__`) leave `frame`, `locals`, and `globals` as
            // `None`; fall through to `tb` below when one is available so we
            // still inspect the live `tb_frame.f_locals` / `f_globals`.
            if last.locals.is_some() || last.globals.is_some() || tb.is_none() {
                let f_globals = last
                    .globals
                    .as_ref()
                    .map(|g| self.globals_for_environment(g.environment()))
                    .unwrap_or_else(|| self.globals_for_environment(&self.env));
                let f_locals = if let Some(ref loc) = last.locals {
                    Some(crate::interpreter::resolve_unwound_frame_locals(loc))
                } else if last.funcname.as_ref() == "<module>" {
                    Some(f_globals.clone())
                } else {
                    None
                };
                let f_builtins = self
                    .mapping_get_str(&f_globals, "__builtins__")
                    .or_else(|| self.load_module("builtins").ok());
                return Some((f_locals, Some(f_globals), f_builtins));
            }
        }
        let tb_val = tb?;
        let mut cur = self
            .materialize_deferred_traceback(tb_val)
            .unwrap_or_else(|| tb_val.clone());
        loop {
            match self.get_attr(&cur, "tb_next") {
                Ok(next) if !next.is_none() => cur = next,
                _ => break,
            }
        }
        let frame_obj = self.get_attr(&cur, "tb_frame").ok()?;
        let f_locals = self.get_attr(&frame_obj, "f_locals").ok();
        let f_globals = self.get_attr(&frame_obj, "f_globals").ok();
        let f_builtins = self.get_attr(&frame_obj, "f_builtins").ok();
        Some((f_locals, f_globals, f_builtins))
    }

    #[cold]
    fn mapping_get_str(&mut self, mapping: &Value, key: &str) -> Option<Value> {
        if let Some(val) = mapping.dict_with(|d| d.get(&PyKey::str_from(key)).cloned()) {
            return val;
        }
        let getitem = self.get_attr(mapping, "__getitem__").ok()?;
        self.call_function_expanded(
            getitem,
            &[ExpandedCallArg {
                name: None,
                value: Value::string(key),
            }],
        )
        .ok()
    }

    #[cold]
    fn collect_mapping_str_keys(&mut self, scope: &Value, out: &mut Vec<String>) {
        // `f_builtins` may be the `builtins` module rather than its `__dict__`.
        let dict_val = if matches!(scope.kind(), ValueKind::PyModule(_)) {
            match self.get_attr(scope, "__dict__") {
                Ok(d) => d,
                Err(_) => return,
            }
        } else {
            scope.clone()
        };
        if let Some(keys) = dict_val.dict_with(|d| {
            d.keys()
                .filter_map(|k| match k {
                    PyKey::Str(s) => s.as_str().map(str::to_string),
                    _ => None,
                })
                .collect::<Vec<_>>()
        }) {
            out.extend(keys);
            return;
        }
        if let Ok(items) = self.collect_iterable(&dict_val) {
            for item in items {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                }
            }
        }
    }
}
