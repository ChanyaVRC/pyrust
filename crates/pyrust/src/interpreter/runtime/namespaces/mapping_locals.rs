// Non-dict `locals` mappings of explicit exec/eval frames (issue #3897).
//
// CPython's `LOAD_NAME` / `STORE_NAME` / `DELETE_NAME` index a frame's locals
// with `PyDict_*` only when it is an exact dict; any other mapping (a dict
// subclass, `UserDict`, `ChainMap`, `MappingProxyType`, a class that merely
// defines `__getitem__`) goes through `PyObject_GetItem` / `SetItem` /
// `DelItem`. An exec/eval that receives such a mapping runs name-mode code
// (no module fast locals, see `run_code_in_mapping_env`), so every
// module-level name operation reaches the cold namespace paths below. Exact
// dict locals never get here: their roots answer `None` from
// `mapping_locals_for_name` before any of this runs.
impl Interpreter {
    /// The non-dict locals mapping that a module-level name operation of the
    /// active frame must go through, if any.
    ///
    /// Only the explicit exec/eval Script frame itself (including PEP 709
    /// comprehensions inlined into it) indexes its locals mapping; functions,
    /// class bodies, generator expressions and PEP 695 scopes created inside
    /// it resolve against globals and builtins, and a `global` declaration
    /// makes the module code itself skip the mapping (`LOAD_GLOBAL`).
    #[cold]
    #[inline(never)]
    pub(crate) fn mapping_locals_for_name(&self, name: &str) -> Option<Value> {
        let mapping = {
            let env = self.env.borrow();
            if env.parent.is_some() || !env.namespace_cache_disabled() {
                return None;
            }
            env.namespace_explicit_locals()?
        };
        if mapping.get_dict_rc().is_some()
            || self.innermost_visible_frame_kind() != Some(FrameKind::Script)
            || self.active_frame_declares_global(name)
        {
            return None;
        }
        Some(mapping)
    }

    /// The non-dict locals mapping of the active explicit exec/eval Script
    /// frame, regardless of any name: the mapping a nested argument-less
    /// `exec()` / `eval()` inherits (`PyEval_GetLocals()`).
    pub(crate) fn active_script_mapping_locals(&self) -> Option<Value> {
        if self.vm_frame_views.last().map(|view| view.kind()) != Some(FrameKind::Script) {
            return None;
        }
        let root = module_env(&self.env);
        let root = root.borrow();
        if !root.namespace_cache_disabled() {
            return None;
        }
        root.namespace_explicit_locals()
            .filter(|locals| locals.get_dict_rc().is_none())
    }

    /// `LOAD_NAME` against a non-dict locals mapping: `mapping[name]`, where
    /// only a `KeyError` (or subclass) falls through to globals and builtins.
    /// Every other exception propagates unchanged.
    #[cold]
    #[inline(never)]
    pub(crate) fn load_name_from_mapping_locals(
        &mut self,
        mapping: &Value,
        name: &str,
    ) -> Result<Option<Value>> {
        swallow_key_error(|| self.mapping_locals_get_item(mapping, name))
    }

    /// `STORE_NAME` against a non-dict locals mapping: `mapping[name] = value`.
    #[cold]
    #[inline(never)]
    pub(crate) fn store_name_to_mapping_locals(
        &mut self,
        mapping: &Value,
        name: &str,
        value: Value,
    ) -> Result<()> {
        let mut scratch = [mapping.clone(), Value::string(name), value];
        // SAFETY: `scratch` outlives the call and nothing else aliases it;
        // `exec_set_item` only reads registers 0 (object), 1 (key), 2 (value).
        let mut regs = unsafe { RegSlice::from_raw(scratch.as_mut_ptr(), scratch.len()) };
        self.exec_set_item(&mut regs, 0, 0, 1, 2)
    }

    /// `DELETE_NAME` against a non-dict locals mapping: `del mapping[name]`.
    ///
    /// CPython replaces *any* deletion failure with `NameError` and, because
    /// `_PyErr_Format` clears the pending error first, the original failure
    /// is not even its `__context__`.
    #[cold]
    #[inline(never)]
    pub(crate) fn delete_name_from_mapping_locals(
        &mut self,
        mapping: &Value,
        name: &str,
    ) -> Result<()> {
        let mut scratch = [mapping.clone(), Value::string(name)];
        let deleted = swallow_any_error(|| {
            // SAFETY: `scratch` outlives the call and nothing else aliases it;
            // `exec_delete_item` only reads registers 0 (object) and 1 (key).
            let mut regs = unsafe { RegSlice::from_raw(scratch.as_mut_ptr(), scratch.len()) };
            self.exec_delete_item(&mut regs, 0, 0, 1)
        });
        if deleted.is_some() {
            return Ok(());
        }
        Err(PyError::name_error(
            "NameError",
            format!("name '{name}' is not defined"),
            Some(name.to_string()),
        ))
    }

    /// `SETUP_ANNOTATIONS` for module code whose locals is a non-dict mapping:
    /// read `__annotations__` through the mapping and, only on `KeyError`,
    /// store a fresh dict through it.
    pub(crate) fn setup_mapping_locals_annotations(&mut self, mapping: &Value) -> Result<()> {
        if self
            .load_name_from_mapping_locals(mapping, "__annotations__")?
            .is_none()
        {
            self.store_name_to_mapping_locals(
                mapping,
                "__annotations__",
                Value::dict(PyDict::default()),
            )?;
        }
        Ok(())
    }

    /// `mapping[name]` through the full subscript protocol.
    fn mapping_locals_get_item(&mut self, mapping: &Value, name: &str) -> Result<Value> {
        let mut scratch = [mapping.clone(), Value::string(name)];
        // SAFETY: `scratch` outlives the call and nothing else aliases it;
        // `exec_get_item` only reads registers 0 (object) and 1 (key).
        let regs = unsafe { RegSlice::from_raw(scratch.as_mut_ptr(), scratch.len()) };
        self.exec_get_item(&regs, 0, 0, 1)
    }
}

/// Run `f`, turning a `KeyError` (or subclass) into `Ok(None)`.
///
/// A handled error that unwound through Python frames (a user
/// `__getitem__`) left its traceback frames in the thread-local capture;
/// restore the snapshot taken before the call so they do not leak into the
/// next, unrelated exception.
fn swallow_key_error(f: impl FnOnce() -> Result<Value>) -> Result<Option<Value>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f() {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.class_name_is("KeyError") => {
            restore_captured_error_frames(saved);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Run `f`, discarding any error it raises (`None`) after restoring the
/// captured traceback frames, as in [`swallow_key_error`].
fn swallow_any_error(f: impl FnOnce() -> Result<()>) -> Option<()> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f() {
        Ok(()) => Some(()),
        Err(_) => {
            restore_captured_error_frames(saved);
            None
        }
    }
}

fn restore_captured_error_frames(saved: Option<Vec<pyrust_core::FrameInfo>>) {
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
}
