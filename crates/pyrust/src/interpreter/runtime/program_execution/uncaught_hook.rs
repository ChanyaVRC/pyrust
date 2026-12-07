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
        let error_line = self.format_error_line(e);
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
}
