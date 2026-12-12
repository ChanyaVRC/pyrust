/// CPython 3.12 `types.ModuleType.__doc__` string; also the fallback returned
/// when reading `mod.__doc__` after `del mod.__doc__` (issue #2971).
const MODULE_TYPE_DOC: &str = "Create a module object.\n\nThe name must be a string; the optional doc argument can have any type.";

// Module attribute semantics.
impl Interpreter {
    /// Flush live script fastlocals into the shared globals dictionary before
    /// reading/mutating a lazily-attached `__main__` module (#2957).
    ///
    /// Imported filesystem modules already mirror eagerly
    /// (`namespace_globals_require_mirroring() == true`), so this is a cheap
    /// single-flag check for them and leaves their `LoadGlobal` caches intact.
    pub(crate) fn ensure_module_namespace_synced(&self, module: &Rc<RefCell<PyModule>>) {
        let Some(namespace) = module.borrow().filesystem_namespace() else {
            return;
        };
        if let Some(environment) = namespace.environment()
            && !environment.borrow().namespace_globals_require_mirroring()
        {
            let _ = self.globals_for_environment(&environment);
        }
    }

    /// Expose the one live dictionary owned by a filesystem-backed module.
    ///
    /// While the loader's child environment is alive, route through the root
    /// exposure helper so the dictionary is registered for alias-mutation
    /// invalidation of the `LoadGlobal` caches and the module mutation token
    /// is saturated before arbitrary dict aliases can mutate it. A
    /// data-only module may outlive that environment; its strongly-owned
    /// dictionary remains the complete namespace in that case.
    pub(crate) fn filesystem_module_globals(
        &self,
        module: &Rc<RefCell<PyModule>>,
    ) -> Option<Value> {
        let namespace = module.borrow().filesystem_namespace()?;
        Some(match namespace.environment() {
            Some(environment) => self.globals_for_environment(&environment),
            None => {
                // Loader environment is gone (data-only module), so arbitrary
                // mutations through the returned `__dict__` alias cannot
                // invalidate via `expose_namespace_globals`. Saturate the
                // module mutation token before handing the dictionary out (#4119).
                module.borrow().disable_attr_cache();
                namespace.globals()
            }
        })
    }

    /// Whether `module.__spec__._initializing` is truthy (CPython 3.12
    /// `_PyModuleSpec_IsInitializing`).
    pub(crate) fn is_module_initializing(&mut self, module: &Value) -> bool {
        let spec = if let ValueKind::PyModule(m) = module.kind() {
            if m.borrow().has_pending_spec() {
                return false;
            }
            match m.borrow().get_attr_value("__spec__") {
                Some(v) if !v.is_unset() && !v.is_none() => v,
                _ => return false,
            }
        } else {
            match self.get_attr(module, "__spec__") {
                Ok(v) if !v.is_none() => v,
                _ => return false,
            }
        };
        let Ok(init) = self.get_attr(&spec, "_initializing") else {
            return false;
        };
        self.truthy_value(&init).unwrap_or(false)
    }

    /// Build the CPython 3.12 `AttributeError` for a missing attribute on a
    /// module object, including the partially-initialized circular-import hint
    /// when `module.__spec__._initializing` is truthy.
    #[cold]
    fn module_missing_attr_error(
        &mut self,
        target: &Value,
        module: &Rc<RefCell<PyModule>>,
        name: &str,
        name_tombstoned: bool,
    ) -> PyError {
        let msg = if name_tombstoned {
            format!("module has no attribute '{name}'")
        } else {
            let mod_name = module.borrow().name.clone();
            if self.is_module_initializing(target) {
                format!(
                    "partially initialized module '{mod_name}' has no attribute '{name}' (most likely due to a circular import)"
                )
            } else {
                format!("module '{mod_name}' has no attribute '{name}'")
            }
        };
        PyError::attribute_error(msg, Some(name.to_string()), Some(target.clone()))
    }

    /// Resolve one name for `from module import name`, loading submodules on
    /// packages when the attribute is not yet bound and translating a missing
    /// name to `ImportError` at the namespace boundary.
    pub(crate) fn import_from_attribute(&mut self, module: &Value, name: &str) -> Result<Value> {
        match self.get_attr(module, name) {
            Ok(value) => Ok(value),
            Err(error) if error.class_name_is("AttributeError") => {
                let module_name = match self.get_attr(module, "__name__") {
                    Ok(val) if val.as_str().is_some() => val.as_str().unwrap().to_string(),
                    _ => match module.kind() {
                        ValueKind::PyModule(module) => module.borrow().name.clone(),
                        _ => "<unknown>".to_string(),
                    },
                };
                if self.module_has_package_path(module)? {
                    let sub_name = format!("{module_name}.{name}");
                    match self.load_module(&sub_name) {
                        Ok(sub_module) => return Ok(sub_module),
                        Err(load_err) if self.is_missing_module_error(&load_err, &sub_name) => {}
                        Err(load_err) => return Err(load_err),
                    }
                }
                let pkgpath = match self.get_attr(module, "__file__") {
                    Ok(val) => val.as_str().map(str::to_string),
                    Err(_) => None,
                };
                let message = match &pkgpath {
                    Some(path) => {
                        if self.is_module_initializing(module) {
                            format!(
                                "cannot import name '{name}' from partially initialized module '{module_name}' (most likely due to a circular import) ({path})"
                            )
                        } else {
                            format!("cannot import name '{name}' from '{module_name}' ({path})")
                        }
                    }
                    None => {
                        format!(
                            "cannot import name '{name}' from '{module_name}' (unknown location)"
                        )
                    }
                };
                Err(PyError::import_from_error(
                    message,
                    Some(module_name),
                    pkgpath,
                    Some(name.to_string()),
                ))
            }
            Err(error) => Err(error),
        }
    }

    /// `module.name` with PEP 562 support: when the lookup fails with an
    /// `AttributeError` and the module's namespace holds a module-level
    /// `__getattr__`, that hook is called with the attribute name.
    pub(super) fn get_module_attribute(
        &mut self,
        target: &Value,
        module: &Rc<RefCell<PyModule>>,
        name: &str,
    ) -> Result<Value> {
        match self.get_module_attribute_raw(target, module, name) {
            Err(error) if name != "__getattr__" && error.class_name_is("AttributeError") => {
                let hook = module
                    .borrow()
                    .get_attr_value("__getattr__")
                    .filter(|hook| !hook.is_unset());
                match hook {
                    Some(hook) => self.call_function_expanded(
                        hook,
                        &[crate::interpreter::ExpandedCallArg {
                            name: None,
                            value: Value::string(name),
                        }],
                    ),
                    None => Err(error),
                }
            }
            result => result,
        }
    }

    pub(super) fn get_module_attribute_raw(
        &mut self,
        target: &Value,
        module: &Rc<RefCell<PyModule>>,
        name: &str,
    ) -> Result<Value> {
        let module = Rc::clone(module);
        let (deferred_init, spec_pending) = {
            let module = module.borrow();
            (module.has_deferred_init(), module.has_pending_spec())
        };
        if deferred_init {
            self.observe_deferred_module_init(&module, name)?;
        }
        // A native module's `ModuleSpec` is built the first time Python code
        // can see it: through the slots themselves or the namespace dict.
        if spec_pending && is_import_metadata_observer(name) {
            self.materialize_native_module_spec(&module);
        }
        let filesystem_namespace = module.borrow().filesystem_namespace();
        let live_namespace = module.borrow().live_namespace();
        let has_explicit_namespace = filesystem_namespace.is_some() || live_namespace.is_some();

        // Native modules that already hold a live namespace (`sys`,
        // `types.ModuleType` instances, or built-in modules upgraded on first
        // `__dict__` read) return their exact backing dict.  The exposed dict
        // is registered for storage-boundary tracking, so every direct dict
        // mutation advances the module's mutation token and caches never
        // observe stale values (#2970), while a read-only alias leaves them
        // enabled (#3593).  Handing the dict out also materializes any
        // still-deferred attribute into it first.
        if name == "__dict__"
            && let Some(namespace) = live_namespace
        {
            if module.borrow().has_pending_lazy_attrs() {
                return Ok(module.borrow_mut().attach_live_namespace_with_dunders());
            }
            module.borrow().track_live_namespace_alias();
            return Ok(namespace);
        }

        // A source-backed module owns the exact root globals dict used by its
        // functions. Expose that same object, never a harvested snapshot.
        if name == "__dict__"
            && let Some(globals) = self.filesystem_module_globals(&module)
        {
            return Ok(globals);
        }

        if filesystem_namespace.is_some() {
            self.ensure_module_namespace_synced(&module);
        }

        // CPython 3.12 module_getattro builds the error message by
        // looking up __name__ in the module's __dict__.  If __name__
        // is absent (e.g. it was deleted), the error omits the module
        // name: "module has no attribute 'X'" rather than
        // "module 'foo' has no attribute 'X'".
        // Precompute this once for both error sites below.
        let stored_name = module.borrow().get_attr_value("__name__");
        let name_tombstoned = if has_explicit_namespace {
            stored_name.as_ref().is_none_or(Value::is_unset)
        } else {
            stored_name.as_ref().is_some_and(Value::is_unset)
        };
        if let Some(value) = module.borrow().get_attr_value(name) {
            // A stored Value::unset() is a deletion tombstone written by
            // delete_attr for synthetic dunders.  Treat it as absent — except
            // for `__doc__`, which falls back to `type(module).__doc__` in
            // CPython 3.12 (issue #2971).
            if value.is_unset() {
                if name == "__doc__" {
                    return Ok(Value::string(MODULE_TYPE_DOC));
                }
                return Err(self.module_missing_attr_error(target, &module, name, name_tombstoned));
            }
            return Ok(value);
        }
        // CPython 3.12 (`types.ModuleType.__annotations__` getset descriptor):
        // reading `__annotations__` on a module whose `__dict__` does not yet
        // contain it lazily creates `{}` and appends `'__annotations__'` to
        // `module.__dict__` (issues #2919, #2971).
        if name == "__annotations__" {
            let empty = Value::dict(PyDict::default());
            module
                .borrow_mut()
                .insert_attr("__annotations__".to_string(), empty.clone());
            return Ok(empty);
        }
        // Filesystem modules and live-namespace modules seed their real dunders
        // directly into the shared dictionary. Missing entries stay missing
        // after deletion — except `__doc__`, which falls back to
        // `type(module).__doc__` (issue #2971).
        if has_explicit_namespace {
            if name == "__doc__" {
                return Ok(Value::string(MODULE_TYPE_DOC));
            }
            if let Some(bound) = bind_module_class_attr(target, name) {
                return Ok(bound);
            }
            return Err(self.module_missing_attr_error(target, &module, name, name_tombstoned));
        }

        // Synthetic dunder attributes for built-in modules.  These are
        // not stored in the attrs map (to avoid polluting vars(m)) but
        // are synthesised here, mirroring CPython 3.12 module object
        // slot behaviour:
        //   __name__    — the module's dotted name string.
        //   __package__ — `spec.parent`: `''` for a top-level module, the
        //                 package for a submodule, its own name for a
        //                 package (CPython 3.12: `sys.__package__ == ''`).
        //   __loader__  — `BuiltinImporter`, and
        //   __spec__    — its `ModuleSpec`; both are stored by
        //                 `materialize_native_module_spec` above, so these
        //                 `None`s only answer for a module that never had
        //                 one (a failed build or a plain `PyModule`).
        //   __doc__     — None fallback when the module did not set `__doc__`
        //                 in its attrs map.
        // Note: __file__ is intentionally absent.  CPython 3.12 raises
        // AttributeError for `sys.__file__`; builtin modules have no
        // file path to report.
        let mod_name = module.borrow().name.clone();
        match name {
            "__name__" => return Ok(Value::string(mod_name)),
            "__package__" => return Ok(Value::string(Self::native_module_package(&mod_name))),
            "__loader__" | "__spec__" => return Ok(Value::none()),
            "__doc__" => {
                return Ok(crate::stdlib_doc::module_doc(&mod_name)
                    .map_or_else(Value::none, Value::string));
            }
            "__dict__" => {
                // Lazily upgrade this built-in module into one live Python
                // dictionary (issue #2970), preserving PR #2969's five-slot
                // CPython head and declaration-ordered body so `m.__dict__ is
                // vars(m)` and mutations through `__dict__` are immediately
                // visible through attribute access.
                let default_doc = crate::stdlib_doc::module_doc(&mod_name)
                    .map_or_else(Value::none, Value::string);
                return Ok(module
                    .borrow_mut()
                    .attach_live_namespace_with_dunders_doc(default_doc));
            }
            _ => {}
        }
        if let Some(bound) = bind_module_class_attr(target, name) {
            return Ok(bound);
        }
        Err(self.module_missing_attr_error(target, &module, name, name_tombstoned))
    }
}

/// Whether reading, writing or deleting `name` lets Python code observe a
/// native module's import metadata (issue #3851): the `__spec__` /
/// `__loader__` slots themselves, or the namespace dict that holds them.
#[inline]
fn is_import_metadata_observer(name: &str) -> bool {
    matches!(name, "__spec__" | "__loader__" | "__dict__")
}

/// Resolve an inherited attribute from `types.ModuleType` (or `object`) on a
/// `PyModule` receiver, binding method descriptors to `target` (#2970).
fn bind_module_class_attr(target: &Value, name: &str) -> Option<Value> {
    let attr = lookup_class_attr(&module_type_singleton(), name)?;
    if name == "__new__" {
        return Some(attr);
    }
    if let Some(wrapped) = pyrust_builtins::classmethod::as_class_method_any(&attr) {
        return pyrust_builtins::classmethod::bind_wrapped_class_method(
            wrapped,
            module_type_singleton(),
        )
        .ok();
    }
    if let ValueKind::BuiltinFunction(fn_name) = attr.kind() {
        return Some(pyrust_builtins::super_bound_builtin::super_bound_builtin(
            fn_name.to_string(),
            target.clone(),
        ));
    }
    Some(attr)
}
