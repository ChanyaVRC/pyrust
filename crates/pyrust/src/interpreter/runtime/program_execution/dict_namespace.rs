/// A `compile()` code object's parsed module-level program, retained so the
/// code can be rebuilt in name mode the first time it runs against a non-dict
/// `locals` mapping (issue #3897).
///
/// The register-mode `FnCode` keeps module names in fast-local registers that
/// are seeded from and flushed to a dict around the run; a general mapping
/// can neither be enumerated for seeding nor observe those deferred writes,
/// so it needs code whose every module-level name operation reaches the
/// namespace layer.
pub(crate) struct NameModeProgram {
    program: Vec<Stmt>,
    linenos: Vec<u32>,
    filename: String,
    mode: crate::interpreter::CodeMode,
    options: crate::compiler::CompileOptions,
    compiled: std::cell::OnceCell<Rc<NameModeCode>>,
}

impl NameModeProgram {
    pub(crate) fn new(
        program: Vec<Stmt>,
        linenos: Vec<u32>,
        filename: &str,
        mode: crate::interpreter::CodeMode,
        options: crate::compiler::CompileOptions,
    ) -> Rc<Self> {
        Rc::new(Self {
            program,
            linenos,
            filename: filename.to_string(),
            mode,
            options,
            compiled: std::cell::OnceCell::new(),
        })
    }

    /// Whether the module code starts with `SETUP_ANNOTATIONS`.
    pub(crate) fn has_module_annotations(&self) -> bool {
        self.mode != crate::interpreter::CodeMode::Eval
            && stmts_have_module_annotations(&self.program)
    }

    pub(crate) fn name_mode_code(&self) -> Result<Rc<NameModeCode>> {
        if let Some(code) = self.compiled.get() {
            return Ok(Rc::clone(code));
        }
        let code = Rc::new(NameModeCode::compile(
            &self.program,
            &self.linenos,
            &self.filename,
            self.mode,
            self.options,
        )?);
        Ok(Rc::clone(self.compiled.get_or_init(|| code)))
    }
}

/// Module-level code compiled without module fast locals: every module name
/// load, store and delete is a `LoadGlobal` / `StoreGlobal` / `DeleteName`
/// that the namespace layer routes through the locals mapping (#3897).
pub(crate) struct NameModeCode {
    pub(crate) code: Rc<crate::bytecode::FnCode>,
    /// Module-level `global` declarations: those names bypass the mapping
    /// (`LOAD_GLOBAL` / `STORE_GLOBAL` / `DELETE_GLOBAL`).
    pub(crate) global_names: Rc<std::collections::HashSet<String>>,
    pub(crate) setup_annotations: bool,
}

impl NameModeCode {
    fn compile(
        program: &[Stmt],
        linenos: &[u32],
        filename: &str,
        mode: crate::interpreter::CodeMode,
        options: crate::compiler::CompileOptions,
    ) -> Result<Self> {
        use crate::interpreter::CodeMode;
        let no_fast_locals: Rc<HashMap<String, crate::bytecode::Reg>> = Rc::new(HashMap::new());
        let code = match mode {
            CodeMode::Eval => crate::compiler::compile_eval_expr_with_options(
                program,
                no_fast_locals,
                linenos,
                filename,
                options,
            )?,
            CodeMode::Exec | CodeMode::Single => crate::compiler::compile_script_with_options(
                program,
                no_fast_locals,
                mode == CodeMode::Single,
                linenos,
                filename,
                options,
            )?,
        };
        Ok(Self {
            code: Rc::new(crate::optimizer::optimize(code)),
            global_names: Rc::new(crate::interpreter::collect_global_names(program)),
            setup_annotations: mode != CodeMode::Eval && stmts_have_module_annotations(program),
        })
    }
}

impl Interpreter {
    /// Run module-level code against a non-dict `locals` mapping (#3897).
    ///
    /// The root namespace is explicit (uncached), seeded from `globals_dict`
    /// only, and records the program's module-level `global` declarations,
    /// so `LoadGlobal` / `StoreGlobal` / `DeleteName` of every other name
    /// reach `mapping_locals_for_name` and index the mapping like CPython's
    /// `LOAD_NAME` / `STORE_NAME` / `DELETE_NAME`.
    fn run_code_in_mapping_env(
        &mut self,
        code: &NameModeCode,
        globals_dict: Value,
        mapping: Value,
    ) -> Result<Value> {
        let exec_env = self.build_dict_env(globals_dict.clone(), None)?;
        exec_env.borrow_mut().global_names = Rc::clone(&code.global_names);
        self.register_explicit_global_namespace(&exec_env, globals_dict, Some(mapping.clone()));
        let previous_env = std::mem::replace(&mut self.env, exec_env);

        let no_fast_locals: Rc<HashMap<String, crate::bytecode::Reg>> = Rc::new(HashMap::new());
        let num_regs = code.code.num_regs as usize;
        let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
        let regs_len = regs.len();
        self.vm_frame_views.push(VmFrameView::script_frame(
            regs_ptr,
            regs_len,
            no_fast_locals,
            Rc::clone(&self.env),
            std::sync::Arc::clone(&code.code.filename),
        ));
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        // `SETUP_ANNOTATIONS` is the module code's first instruction.
        let vm_result = if code.setup_annotations {
            self.setup_mapping_locals_annotations(&mapping)
                .map(|()| Value::none())
        } else {
            Ok(Value::none())
        }
        .and_then(|_| {
            self.run_script_bytecode_with_hooks(&code.code, regs_slice, CellSlice::empty())
        });
        self.detach_vm_frame_view();
        record_exec_string_frame(self, &vm_result, &code.code.filename);
        drop(regs);
        self.env = previous_env;
        self.finish_pop_vm_frame_view();
        vm_result
    }

    /// `exec(code, globals, mapping)` / `eval(code, globals, mapping)` for a
    /// code object whose `locals` is not a dict (#3897).
    ///
    /// A `compile()` result is rebuilt once in name mode from its retained
    /// program. A code object without one (`func.__code__`, `code.replace()`,
    /// `marshal`) runs as compiled: names it never assigned resolve through
    /// the mapping, and its module fast locals are stored into the mapping
    /// after the run.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_code_with_mapping_locals(
        &mut self,
        code: Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        name_mode: Option<Rc<NameModeProgram>>,
        globals_dict: Value,
        mapping: Value,
        closure: Option<Vec<pyrust_core::CellSlot>>,
    ) -> Result<Value> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        if closure.is_none()
            && let Some(program) = name_mode
        {
            let code = program.name_mode_code()?;
            return self.run_code_in_mapping_env(&code, globals_dict, mapping);
        }

        let mut cells_buf = CellsBuf::with_capacity(
            code.own_cell_count as usize + closure.as_ref().map_or(0, Vec::len),
        );
        for _ in 0..code.own_cell_count {
            cells_buf.push(pyrust_core::CellSlot::new_empty());
        }
        if let Some(free_cells) = closure {
            cells_buf.extend(free_cells);
        }
        let cells_slice = CellSlice::from_slice(&cells_buf);
        let exec_env = self.build_dict_env(globals_dict.clone(), None)?;
        self.register_explicit_global_namespace(&exec_env, globals_dict, Some(mapping.clone()));
        let previous_env = std::mem::replace(&mut self.env, exec_env);

        let num_regs = code.num_regs as usize;
        let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
        let regs_len = regs.len();
        self.vm_frame_views.push(VmFrameView::script_frame(
            regs_ptr,
            regs_len,
            Rc::clone(&local_index),
            Rc::clone(&self.env),
            std::sync::Arc::clone(&code.filename),
        ));
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        let vm_result = self.run_script_bytecode_with_hooks(&code, regs_slice, cells_slice);
        self.detach_vm_frame_view();
        record_exec_string_frame(self, &vm_result, &code.filename);
        // Commit the fast locals in binding (register) order while the frame
        // is still the active Script frame.
        let mut bound: Vec<(crate::bytecode::Reg, &String)> = local_index
            .iter()
            .filter(|&(_, &slot)| !regs[slot as usize].is_unset())
            .map(|(name, &slot)| (slot, name))
            .collect();
        bound.sort_unstable();
        let mut flushed = Ok(());
        if vm_result.is_ok() {
            for (slot, name) in bound {
                let value = regs[slot as usize].clone();
                flushed = self.store_name_to_mapping_locals(&mapping, name, value);
                if flushed.is_err() {
                    break;
                }
            }
        }
        drop(regs);
        self.env = previous_env;
        self.finish_pop_vm_frame_view();
        let value = vm_result?;
        flushed.map(|()| value)
    }

    /// `SETUP_ANNOTATIONS` for exact-dict locals: create `__annotations__`
    /// unless the mapping already binds it.
    fn setup_dict_annotations(locals: &Value) -> Result<()> {
        let present = locals
            .dict_with(|dict| dict.contains_key(&StrKey("__annotations__")))
            .unwrap_or(true);
        if !present {
            locals.dict_insert(
                PyKey::str_from("__annotations__"),
                Value::dict(PyDict::default()),
            )?;
        }
        Ok(())
    }

    /// Run `SETUP_ANNOTATIONS` for an exact-dict exec of a `compile()` code
    /// object whose module code has annotations (the register-mode code does
    /// not carry the instruction itself).
    pub(crate) fn setup_exec_code_annotations(
        &self,
        name_mode: Option<&NameModeProgram>,
        globals_dict: &Value,
        locals_dict: Option<&Value>,
    ) -> Result<()> {
        if name_mode.is_some_and(NameModeProgram::has_module_annotations) {
            Self::setup_dict_annotations(locals_dict.unwrap_or(globals_dict))?;
        }
        Ok(())
    }

    /// Run compiled statements in an explicit dict-based namespace.
    /// Used by `exec(code, globals_dict, locals_dict)`.
    fn exec_in_dict_env(
        &mut self,
        program: &[crate::ast::Stmt],
        linenos: &[u32],
        filename: &str,
        globals_dict: Value,
        locals_dict: Option<Value>,
    ) -> Result<()> {
        if let Some(mapping) = locals_dict
            .as_ref()
            .filter(|locals| locals.get_dict_rc().is_none())
        {
            let options = crate::compiler::CompileOptions {
                optimize: self.compile_optimize_level(),
                allow_top_level_await: false,
            };
            let code = NameModeCode::compile(
                program,
                linenos,
                filename,
                crate::interpreter::CodeMode::Exec,
                options,
            )?;
            return self
                .run_code_in_mapping_env(&code, globals_dict, mapping.clone())
                .map(|_| ());
        }
        if stmts_have_module_annotations(program) {
            Self::setup_dict_annotations(locals_dict.as_ref().unwrap_or(&globals_dict))?;
        }
        use std::collections::HashSet;
        let empty: HashSet<String> = HashSet::new();
        let global_names = crate::interpreter::collect_global_names(program);
        let local_names =
            crate::interpreter::collect_local_names(&[], program, &global_names, &empty);
        // Explicit exec(globals, locals) must retain the distinction between a
        // normal module-code assignment (StoreFast -> locals) and a declared
        // global assignment (StoreGlobal -> globals).  The ordinary script
        // runner may switch to all-env mode above 200 names, but doing that
        // here would collapse both writes into StoreGlobal and corrupt the
        // caller's separate namespace dictionaries.
        let local_index: Rc<HashMap<String, crate::bytecode::Reg>> = Rc::new(
            (0u32..)
                .zip(local_names.iter())
                .map(|(i, n)| (n.clone(), i))
                .collect(),
        );
        // Thread the lexer line table into the bytecode (issue #2245) so errors
        // inside the exec'd source report correct internal line numbers.
        let code = {
            let c = crate::compiler::compile_script_with_options(
                program,
                Rc::clone(&local_index),
                false,
                linenos,
                filename,
                crate::compiler::CompileOptions {
                    optimize: self.compile_optimize_level(),
                    allow_top_level_await: false,
                },
            )?;
            Rc::new(crate::optimizer::optimize(c))
        };

        // Build a fresh env pre-seeded with values from globals_dict (and
        // locals_dict if provided).  This env has no parent so `assign_name`
        // treats it as module scope.
        let exec_env = self.build_dict_env(globals_dict.clone(), locals_dict.as_ref())?;
        self.register_explicit_global_namespace(
            &exec_env,
            globals_dict.clone(),
            locals_dict.clone(),
        );
        let previous_env = std::mem::replace(&mut self.env, exec_env);

        let num_regs = code.num_regs as usize;
        let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
        Self::seed_explicit_exec_locals(
            &local_index,
            &mut regs,
            &globals_dict,
            locals_dict.as_ref(),
        );
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
        let regs_len = regs.len();
        self.vm_frame_views.push(VmFrameView::script_frame(
            regs_ptr,
            regs_len,
            Rc::clone(&local_index),
            Rc::clone(&self.env),
            std::sync::Arc::clone(&code.filename),
        ));
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        let namespace_mirror_guard =
            self.register_script_namespace_mirror(regs_ptr, regs_len, &local_index);
        let vm_result = self.run_script_bytecode_with_hooks(&code, regs_slice, CellSlice::empty());
        drop(namespace_mirror_guard);
        self.detach_vm_frame_view();
        record_exec_string_frame(self, &vm_result, &code.filename);

        self.flush_explicit_exec_locals(&local_index, &regs, &globals_dict, locals_dict.as_ref());
        drop(regs);
        self.env = previous_env;
        self.finish_pop_vm_frame_view();

        vm_result.map(|_| ())
    }

    /// Run a compiled eval-mode code object in an explicit dict-based namespace.
    fn eval_in_dict_env(
        &mut self,
        code: &Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        globals_dict: Value,
        locals_dict: Option<Value>,
    ) -> Result<Value> {
        let exec_env = self.build_dict_env(globals_dict.clone(), locals_dict.as_ref())?;
        self.register_explicit_global_namespace(
            &exec_env,
            globals_dict.clone(),
            locals_dict.clone(),
        );
        let previous_env = std::mem::replace(&mut self.env, exec_env);

        let num_regs = code.num_regs as usize;
        let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
        // Walrus targets are the eval code's only script locals: seed them
        // from, and commit them to, the locals mapping (`STORE_NAME`).
        Self::seed_explicit_exec_locals(
            &local_index,
            &mut regs,
            &globals_dict,
            locals_dict.as_ref(),
        );
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
        let regs_len = regs.len();
        self.vm_frame_views.push(VmFrameView::script_frame(
            regs_ptr,
            regs_len,
            Rc::clone(&local_index),
            Rc::clone(&self.env),
            std::sync::Arc::clone(&code.filename),
        ));
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        let namespace_mirror_guard =
            self.register_script_namespace_mirror(regs_ptr, regs_len, &local_index);
        let vm_result = self.run_script_bytecode_with_hooks(code, regs_slice, CellSlice::empty());
        drop(namespace_mirror_guard);
        self.detach_vm_frame_view();
        self.flush_explicit_exec_locals(&local_index, &regs, &globals_dict, locals_dict.as_ref());
        drop(regs);
        self.env = previous_env;
        self.finish_pop_vm_frame_view();
        record_exec_string_frame(self, &vm_result, &code.filename);

        vm_result
    }

    /// Run a pre-compiled exec-mode code object.
    /// Used by `exec(compile(...))`.
    pub(crate) fn run_exec_code(
        &mut self,
        code: Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        globals_dict: Option<Value>,
        locals_dict: Option<Value>,
    ) -> Result<()> {
        self.run_exec_code_with_closure(code, local_index, globals_dict, locals_dict, None)
    }

    /// Run a pre-compiled code object with optional Python 3.11+ `closure` cells
    /// (`exec(code, globals, locals, closure=...)`).
    pub(crate) fn run_exec_code_with_closure(
        &mut self,
        code: Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        globals_dict: Option<Value>,
        locals_dict: Option<Value>,
        closure: Option<Vec<pyrust_core::CellSlot>>,
    ) -> Result<()> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        let mut cells_buf = CellsBuf::with_capacity(
            code.own_cell_count as usize + closure.as_ref().map_or(0, Vec::len),
        );
        for _ in 0..code.own_cell_count {
            cells_buf.push(pyrust_core::CellSlot::new_empty());
        }
        if let Some(free_cells) = closure {
            cells_buf.extend(free_cells);
        }
        let cells_slice = CellSlice::from_slice(&cells_buf);
        match globals_dict {
            None => {
                // Run in current module scope.
                let num_regs = code.num_regs as usize;
                let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
                let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
                let regs_len = regs.len();
                self.vm_frame_views.push(VmFrameView::script_frame(
                    regs_ptr,
                    regs_len,
                    Rc::clone(&local_index),
                    Rc::clone(&self.env),
                    std::sync::Arc::clone(&code.filename),
                ));
                let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
                let namespace_mirror_guard =
                    self.register_script_namespace_mirror(regs_ptr, regs_len, &local_index);
                let vm_result = self.run_script_bytecode_with_hooks(&code, regs_slice, cells_slice);
                drop(namespace_mirror_guard);
                self.detach_vm_frame_view();
                record_exec_string_frame(self, &vm_result, &code.filename);
                // Write fastlocals back to module env, in binding order.
                self.write_back_script_locals(&local_index, &mut regs);
                drop(regs);
                self.finish_pop_vm_frame_view();
                vm_result.map(|_| ())
            }
            Some(gdict) => {
                // Prepare the program slice: we already have compiled code,
                // but exec_in_dict_env wants &[Stmt].  Use the lower-level
                // dict env path directly.
                let num_regs = code.num_regs as usize;
                let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
                Self::seed_explicit_exec_locals(
                    &local_index,
                    &mut regs,
                    &gdict,
                    locals_dict.as_ref(),
                );
                let exec_env = self.build_dict_env(gdict.clone(), locals_dict.as_ref())?;
                self.register_explicit_global_namespace(
                    &exec_env,
                    gdict.clone(),
                    locals_dict.clone(),
                );
                let previous_env = std::mem::replace(&mut self.env, exec_env);

                let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
                let regs_len = regs.len();
                self.vm_frame_views.push(VmFrameView::script_frame(
                    regs_ptr,
                    regs_len,
                    Rc::clone(&local_index),
                    Rc::clone(&self.env),
                    std::sync::Arc::clone(&code.filename),
                ));
                let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
                let namespace_mirror_guard =
                    self.register_script_namespace_mirror(regs_ptr, regs_len, &local_index);
                let vm_result = self.run_script_bytecode_with_hooks(&code, regs_slice, cells_slice);
                drop(namespace_mirror_guard);
                self.detach_vm_frame_view();
                record_exec_string_frame(self, &vm_result, &code.filename);

                self.flush_explicit_exec_locals(&local_index, &regs, &gdict, locals_dict.as_ref());
                drop(regs);
                self.env = previous_env;
                self.finish_pop_vm_frame_view();
                vm_result.map(|_| ())
            }
        }
    }

    /// Run a pre-compiled eval-mode code object and return its value.
    /// Used by `eval(compile(...))`.
    pub(crate) fn run_eval_code_dispatch(
        &mut self,
        code: Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        globals_dict: Option<Value>,
        locals_dict: Option<Value>,
    ) -> Result<Value> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        match globals_dict {
            None => self.run_eval_code_in_module(&code, local_index),
            Some(gdict) => self.eval_in_dict_env(&code, local_index, gdict, locals_dict),
        }
    }

    /// Build an `EnvRef` pre-seeded with key/value pairs from the given
    /// globals dict (and locals dict, if provided).  The resulting env has
    /// no parent so the compile code treats it as module scope.
    pub(super) fn build_dict_env(
        &mut self,
        globals_dict: Value,
        locals_dict: Option<&Value>,
    ) -> Result<EnvRef> {
        let exec_env = Environment::new(None);
        // Seed from globals first.
        let seeded = globals_dict.dict_with(|d| {
            for (k, v) in d {
                if let PyKey::Str(sv) = k
                    && let Some(s) = sv.as_str()
                {
                    let mut environment = exec_env.borrow_mut();
                    environment.record_namespace_env_binding(s);
                    environment.namespace_values_mut().insert(s, v.clone());
                }
            }
        });
        if seeded.is_none() {
            return Err(pyrust_core::type_err!("exec/eval globals must be a dict"));
        }
        // Then overlay locals on top (locals shadow globals).
        if let Some(ldict) = locals_dict {
            let seeded_locals = ldict.dict_with(|d| {
                for (k, v) in d {
                    if let PyKey::Str(sv) = k
                        && let Some(s) = sv.as_str()
                    {
                        let mut environment = exec_env.borrow_mut();
                        environment.record_namespace_env_binding(s);
                        environment.namespace_values_mut().insert(s, v.clone());
                    }
                }
            });
            if seeded_locals.is_none() {
                return Err(pyrust_core::type_err!("exec/eval locals must be a dict"));
            }
        }
        Ok(exec_env)
    }

    /// Commit only ordinary module-code assignments to the active locals
    /// mapping.  The register file itself is the write set: untouched names
    /// remain `unset`, so globals used only as read fallbacks are never copied
    /// into a separate locals dictionary.  Declared-global stores bypass these
    /// registers and are mirrored to `globals_dict` by `assign_name`.
    fn flush_explicit_exec_locals(
        &mut self,
        local_index: &HashMap<String, crate::bytecode::Reg>,
        regs: &[Value],
        globals_dict: &Value,
        locals_dict: Option<&Value>,
    ) {
        let write_target = locals_dict.unwrap_or(globals_dict);
        for (name, &idx) in local_index {
            let value = &regs[idx as usize];
            if value.is_unset() {
                continue;
            }
            {
                let mut environment = self.env.borrow_mut();
                environment.record_namespace_env_binding(name);
                environment
                    .namespace_values_mut()
                    .insert(name, value.clone());
            }
            let _ = write_target.dict_insert(PyKey::str_from(name), value.clone());
        }
    }

    /// Seed module-code fast locals from the actual locals provider.  This is
    /// required for operations such as `del existing_name`; a separate globals
    /// mapping is intentionally not consulted because deletion targets locals
    /// and must raise NameError when the name exists only in globals.
    fn seed_explicit_exec_locals(
        local_index: &HashMap<String, crate::bytecode::Reg>,
        regs: &mut [Value],
        globals_dict: &Value,
        locals_dict: Option<&Value>,
    ) {
        let read_source = locals_dict.unwrap_or(globals_dict);
        for (name, &idx) in local_index {
            if let Some(value) = read_source
                .dict_with(|dict| dict.get(&StrKey(name)).cloned())
                .flatten()
            {
                regs[idx as usize] = value;
            }
        }
    }
}
