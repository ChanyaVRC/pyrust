// Frame / traceback / code introspection objects (issues #2170, #2171).
//
// These build the Python-visible `frame`, `traceback`, and (full) `code`
// objects from the data the VM already tracks: the `vm_frame_views` stack
// (issue #389), the lazily-captured traceback `FrameInfo` chain (issue #2165),
// and each function's compiled `FnCode`.  Everything here runs off the hot
// path — only when user code explicitly reaches for `sys._getframe()`,
// `f.__code__`, `e.__traceback__`, or `sys.exc_info()`.

use pyrust_builtins::{code as code_obj, frame as frame_obj, traceback as tb_obj};

/// `code.__eq__` body comparison for two opaque `raw_code` handles: the
/// instruction streams and, recursively, every nested function body (CPython
/// compares bytecode and the nested code objects in `co_consts`).
pub(crate) fn fncode_body_eq(a: &dyn std::any::Any, b: &dyn std::any::Any) -> bool {
    fn same(a: &crate::bytecode::FnCode, b: &crate::bytecode::FnCode) -> bool {
        a.insns == b.insns
            && a.names == b.names
            && a.fn_protos.len() == b.fn_protos.len()
            && a.fn_protos.iter().zip(b.fn_protos.iter()).all(|(p, q)| {
                p.name == q.name && (Rc::ptr_eq(&p.code, &q.code) || same(&p.code, &q.code))
            })
    }
    match (
        a.downcast_ref::<crate::bytecode::FnCode>(),
        b.downcast_ref::<crate::bytecode::FnCode>(),
    ) {
        (Some(a), Some(b)) => std::ptr::eq(a, b) || same(a, b),
        _ => false,
    }
}

/// The calling layout `types.FunctionType(code, globals, ...)` rebuilds a
/// function from: parameters without defaults (CPython takes defaults only
/// from `argdefs`), local-slot tables, and the docstring.  Closure cells,
/// namespace, annotations, and every per-object override are left out, and a
/// detached root environment keeps the template from pinning the defining
/// module alive through a cached code object.
fn function_template(function: &UserFunction) -> Rc<UserFunction> {
    Rc::new(function_from_layout(
        function,
        crate::value::Environment::new(None),
        smallvec::SmallVec::new(),
        function.precompiled_code.clone(),
    ))
}

/// A fresh `Regular` function sharing `layout`'s calling convention and
/// compiled body, bound to `env` and `closure_cells`.  Defaults, annotations,
/// `__dict__`, `__module__`, and name overrides start empty.
fn function_from_layout(
    layout: &UserFunction,
    env: EnvRef,
    closure_cells: smallvec::SmallVec<[pyrust_core::CellSlot; 2]>,
    precompiled_code: Option<Rc<dyn std::any::Any>>,
) -> UserFunction {
    let function = layout;
    UserFunction {
        id: crate::value::next_fn_id(),
        kind: UserFunctionKind::Regular,
        name: Rc::clone(&function.name),
        qualname: Rc::clone(&function.qualname),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(function.doc.borrow().clone()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(Value::unset()),
        defaults_override: RefCell::new(None),
        params: function
            .params
            .iter()
            .map(|param| pyrust_core::UserFunctionParam {
                default: None,
                ..param.clone()
            })
            .collect(),
        param_binds: Rc::clone(&function.param_binds),
        memo_positional_parameter_count: function.memo_positional_parameter_count,
        trampoline_arity: function.trampoline_arity,
        self_bind: function.self_bind,
        local_names: Rc::clone(&function.local_names),
        local_index: Rc::clone(&function.local_index),
        global_names: Rc::clone(&function.global_names),
        nonlocal_names: Rc::clone(&function.nonlocal_names),
        env,
        closure_cells,
        is_memo_pure: false,
        iterable_coroutine: std::cell::Cell::new(false),
        gc: pyrust_core::GcLink::new(),
        precompiled_code,
        wrapped_func: None,
    }
}

/// Derive CPython-style `(start, end, lineno)` line-table entries and per-
/// instruction `(lineno, end_lineno, col_offset, end_col_offset)` position
/// entries from a compiled [`crate::bytecode::FnCode`].
pub(crate) fn build_code_lines_and_positions(
    fncode: &crate::bytecode::FnCode,
    firstlineno: i64,
) -> (
    Vec<code_obj::CodeLineEntry>,
    Vec<code_obj::CodePositionEntry>,
) {
    let n = fncode.insns.len();
    let mut lines = Vec::new();
    if n > 0 {
        let runs = fncode.lineno_table.runs();
        if runs.is_empty() {
            lines.push((0, (n * 2) as i64, (firstlineno > 0).then_some(firstlineno)));
        } else {
            let first_pc = (runs[0].0 as usize).min(n);
            if first_pc > 0 {
                lines.push((
                    0,
                    (first_pc * 2) as i64,
                    (firstlineno > 0).then_some(firstlineno),
                ));
            }
            for i in 0..runs.len() {
                let start_pc = (runs[i].0 as usize).min(n);
                let end_pc = runs
                    .get(i + 1)
                    .map_or(n, |&(next_pc, _)| (next_pc as usize).min(n));
                if start_pc < end_pc {
                    let ln = runs[i].1;
                    lines.push((
                        (start_pc * 2) as i64,
                        (end_pc * 2) as i64,
                        (ln > 0).then_some(ln as i64),
                    ));
                }
            }
        }
    }

    let mut positions = Vec::with_capacity(n);
    for pc in 0..n {
        let ln = fncode.line_at(pc);
        let ln_opt = if ln != 0 {
            Some(ln as i64)
        } else if firstlineno > 0 {
            Some(firstlineno)
        } else {
            None
        };
        if let Some((full_start, _, _, full_end)) = fncode.col_at(pc) {
            let col = Some(full_start as i64);
            let end_col = if full_end == crate::ast::MULTILINE_FULL_END || full_end == 0 {
                None
            } else {
                Some(full_end as i64)
            };
            positions.push((ln_opt, ln_opt, col, end_col));
        } else {
            positions.push((ln_opt, ln_opt, None, None));
        }
    }
    (lines, positions)
}

impl Interpreter {
    /// Build a full `code` object for `function`, populating the best-effort
    /// `co_*` attributes (`co_flags`, `co_filename`, `co_firstlineno`,
    /// `co_consts`, `co_names`) in addition to `co_name`/`co_argcount`/
    /// `co_varnames`.
    pub(crate) fn build_code_object(&self, function: &UserFunction) -> Value {
        // `types.FunctionType(code, ...)` keeps the exact object it was given.
        if let Some(code) = function.code_object_override() {
            return code;
        }
        let fncode = function
            .precompiled_code
            .as_ref()
            .and_then(|rc| Rc::clone(rc).downcast::<crate::bytecode::FnCode>().ok());
        // Reuse the weakly cached code object when available so `f.__code__`,
        // `g.gi_code`, and `frame.f_code` share Python identity (issue #2980).
        // Skip the cache for `types.coroutine`-wrapped functions whose
        // `CO_ITERABLE_COROUTINE` flag can diverge per function wrapper.
        let cacheable = !function.iterable_coroutine.get();
        if cacheable
            && let Some(fc) = fncode.as_ref()
            && let Some(cached) = fc
                .cached_code_object
                .borrow()
                .as_ref()
                .and_then(pyrust_core::WeakValueCache::upgrade)
        {
            return cached;
        }
        let co_name = function.name.to_string();
        // co_argcount: positional-only + positional-or-keyword params (excludes
        // *args/**kwargs and keyword-only), matching CPython.
        let argcount = function
            .params
            .iter()
            .filter(|p| !p.is_args && !p.is_kwargs && !p.is_keyword_only)
            .count() as i64;
        // co_posonlyargcount / co_kwonlyargcount (CPython 3.8+/3.0+).
        let posonlyargcount = function
            .params
            .iter()
            .filter(|p| p.is_positional_only)
            .count() as i64;
        let kwonlyargcount = function.params.iter().filter(|p| p.is_keyword_only).count() as i64;

        // co_varnames: CPython orders parameters as positional (positional-only
        // then positional-or-keyword), then keyword-only, then *args, then
        // **kwargs — followed by the function-body locals in source order.
        // Cell variables (locals captured by a nested scope) are reported in
        // co_cellvars, NOT co_varnames, so they are excluded here.
        let mut param_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut varnames: Vec<Value> = Vec::with_capacity(function.params.len());
        for p in function
            .params
            .iter()
            .filter(|p| !p.is_args && !p.is_kwargs && !p.is_keyword_only)
        {
            param_names.insert(p.name.as_str());
            varnames.push(Value::string(p.name.as_str()));
        }
        for p in function.params.iter().filter(|p| p.is_keyword_only) {
            param_names.insert(p.name.as_str());
            varnames.push(Value::string(p.name.as_str()));
        }
        for p in function.params.iter().filter(|p| p.is_args) {
            param_names.insert(p.name.as_str());
            varnames.push(Value::string(p.name.as_str()));
        }
        for p in function.params.iter().filter(|p| p.is_kwargs) {
            param_names.insert(p.name.as_str());
            varnames.push(Value::string(p.name.as_str()));
        }

        // co_qualname (CPython 3.11+): the compile-time qualified name.  Unlike
        // `__qualname__`, this is fixed at compile time and ignores any later
        // `f.__qualname__ = ...` user override (#2981).
        let qualname = fncode
            .as_ref()
            .map(|c| c.qualname.to_string())
            .filter(|q| !q.is_empty() && q != "<module>")
            .unwrap_or_else(|| function.qualname.to_string());

        // co_flags: CPython sets CO_OPTIMIZED | CO_NEWLOCALS for every normal
        // function, plus the signature and generator/coroutine flags the
        // function warrants.
        let mut flags = code_obj::CO_OPTIMIZED | code_obj::CO_NEWLOCALS;
        if function.params.iter().any(|p| p.is_args) {
            flags |= code_obj::CO_VARARGS;
        }
        if function.params.iter().any(|p| p.is_kwargs) {
            flags |= code_obj::CO_VARKEYWORDS;
        }

        // The remaining attributes come from the compiled `FnCode` when
        // available: co_firstlineno, co_consts, co_names, co_cellvars,
        // co_stacksize, the function-body locals appended to co_varnames, and
        // the generator/coroutine flags.

        // co_filename: the source path the function's code object was compiled
        // from.  Read it from the code object (#2438) so an imported module's
        // function reports its module's file, not the importing script's; fall
        // back to the running script path only when no code object is available
        // (synthetic / builtin-shaped functions).
        let filename = fncode
            .as_ref()
            .map(|c| c.filename.to_string())
            .or_else(|| self.cold.script_filename.as_ref().map(|s| s.to_string()))
            .unwrap_or_else(|| "<unknown>".to_string());

        // co_cellvars: cell variables this function defines (locals captured by
        // a nested scope), already sorted in `FnCode::own_cell_slots()`.
        let cellvar_set: std::collections::HashSet<pyrust_core::Symbol> = fncode
            .as_ref()
            .map(|c| c.own_cell_slots().iter().map(|slot| slot.name).collect())
            .unwrap_or_default();
        let cellvars: Vec<Value> = fncode
            .as_ref()
            .map(|c| {
                c.own_cell_slots()
                    .iter()
                    .map(|slot| Value::string(slot.name.as_str()))
                    .collect()
            })
            .unwrap_or_default();

        // Body locals appended to co_varnames: every name in the function's
        // `local_index` that is not a parameter and not a cell variable, in
        // register-slot order (the compiler assigns slots in source-encounter
        // order, matching CPython's co_varnames body-local ordering; #2185).
        let mut body_locals: Vec<(u32, &str)> = function
            .local_index
            .iter()
            .filter(|(name, _)| {
                !param_names.contains(name.as_str())
                    && !cellvar_set.contains(&pyrust_core::Symbol::intern(name.as_str()))
            })
            .map(|(name, &slot)| (slot, name.as_str()))
            .collect();
        body_locals.sort_by_key(|(slot, _)| *slot);
        for (_, name) in &body_locals {
            varnames.push(Value::string(name));
        }
        // co_nlocals == len(co_varnames).
        let nlocals = varnames.len() as i64;

        let mut firstlineno = 0i64;
        let mut consts: Vec<Value> = Vec::new();
        let mut names: Vec<Value> = Vec::new();
        let mut stacksize = 0i64;
        if let Some(fncode) = fncode.as_ref() {
            match (fncode.is_coroutine, fncode.is_generator) {
                (true, true) => flags |= code_obj::CO_ASYNC_GENERATOR,
                (true, false) => flags |= code_obj::CO_COROUTINE,
                (false, true) => flags |= code_obj::CO_GENERATOR,
                (false, false) => {}
            }
            // CPython 3.12 sets `CO_NESTED` on code defined inside a function
            // scope (and no longer sets `CO_NOFREE`), so a module-level
            // `lambda: 1` is 3 while the same lambda inside a def is 19.
            if fncode.is_nested {
                flags |= code_obj::CO_NESTED;
            }
            // co_firstlineno: the `def`/`lambda` line recorded by the compiler
            // (NOT the first body statement, which may be one or more lines
            // below for a multi-line signature; issue #2185).
            firstlineno = fncode.first_lineno as i64;
            // co_consts: CPython always reserves slot 0 for `None` (the implicit
            // `return None` value), followed by the body literals in order, with
            // `None` deduplicated to that single slot.  pyrust's pool holds only
            // the literals actually referenced (no implicit `None`), so prepend
            // a single `None` and drop any other `None` occurrence to match
            // (issue #2185).  (Docstring-carrying functions, where CPython uses
            // slot 0 for the docstring, are not reproduced — pyrust does not yet
            // extract docstrings into the const pool.)
            consts.push(Value::none());
            consts.extend(
                crate::bytecode::python_visible_consts(&fncode.consts)
                    .filter(|c| !c.is_none())
                    .cloned(),
            );
            names = fncode
                .names
                .iter()
                .map(|n| Value::string(n.as_str()))
                .collect();
            // co_stacksize: CPython's max operand-stack depth.  pyrust is a
            // register VM with no operand stack, so report the register count —
            // a positive int of the right type.
            stacksize = fncode.num_regs as i64;
        }
        if function.iterable_coroutine.get() {
            flags |= code_obj::CO_ITERABLE_COROUTINE;
        }

        // co_freevars: the names this function captures from an enclosing scope,
        // in CPython's sorted order (issues #2106 / #452).
        let freevars: Vec<Value> = self
            .closure_free_var_cells(function)
            .into_iter()
            .map(|(name, _)| Value::string(name))
            .collect();

        let (lines, positions) = match fncode.as_ref() {
            Some(fc) => build_code_lines_and_positions(fc, firstlineno),
            None => (Vec::new(), Vec::new()),
        };
        let linetable = code_obj::encode_linetable(&lines, firstlineno);

        let code = code_obj::CodeBuild {
            name: co_name,
            qualname,
            argcount,
            posonlyargcount,
            kwonlyargcount,
            nlocals,
            stacksize,
            varnames,
            flags,
            filename,
            firstlineno,
            consts,
            names,
            freevars,
            cellvars,
            code_bytes: Vec::new(),
            linetable,
            exceptiontable: Vec::new(),
            lines,
            positions,
            raw_code: fncode
                .as_ref()
                .map(|c| Rc::clone(c) as Rc<dyn std::any::Any>),
            exec_meta: None,
        }
        .build();
        code_obj::install_raw_code_body_eq(fncode_body_eq);
        if fncode.is_some() {
            code_obj::set_function_template(&code, function_template(function));
        }
        if cacheable && let Some(fc) = fncode.as_ref() {
            *fc.cached_code_object.borrow_mut() = pyrust_core::WeakValueCache::new(&code);
        }
        code
    }

    /// Return the function's free variables paired with their live [`CellSlot`]s
    /// in CPython's sorted `co_freevars` order (issues #2106 / #452).
    ///
    /// Enclosing-function captures come directly from `fncode.free_var_slots()`
    /// zipped with `function.closure_cells` (live, mutable, including empty
    /// cells). When the function was defined inside a non-root `Namespace`
    /// (class body for `__class__` or PEP 695 `TypeParamEnv` for type params),
    /// any non-cell free candidate resolved from that namespace is merged in.
    pub(crate) fn closure_free_var_cells(
        &self,
        function: &UserFunction,
    ) -> Vec<(String, pyrust_core::CellSlot)> {
        let Some(rc) = function.precompiled_code.as_ref() else {
            return Vec::new();
        };
        let Ok(fncode) = Rc::clone(rc).downcast::<crate::bytecode::FnCode>() else {
            return Vec::new();
        };

        let mut found: Vec<(String, pyrust_core::CellSlot)> = fncode
            .free_var_slots()
            .iter()
            .zip(function.closure_cells.iter())
            .map(|(meta, slot)| (meta.name.to_string(), slot.clone()))
            .collect();

        if function.env.borrow().parent.is_some() {
            let mut added_namespace_var = false;
            for &name in fncode.free_var_candidates() {
                let name_str = name.as_str();
                if function.global_names.contains(name_str)
                    || function.local_names.contains(name_str)
                    || found.iter().any(|(existing, _)| existing == name_str)
                {
                    continue;
                }
                if let Some(value) = lookup_enclosing_function_value(&function.env, name_str) {
                    found.push((name_str.to_owned(), pyrust_core::CellSlot::new(value)));
                    added_namespace_var = true;
                }
            }
            if added_namespace_var {
                found.sort_by(|a, b| a.0.cmp(&b.0));
            }
        }
        found
    }

    /// Build `function.__closure__`: a tuple of live `cell` objects, one per
    /// free variable (in `co_freevars` order), or `None` for a function with no
    /// free variables (issues #2106 / #452).
    pub(crate) fn build_closure(&self, function: &UserFunction) -> Value {
        if let Some(closure) = function.closure_override() {
            return closure;
        }
        let cells: Vec<Value> = self
            .closure_free_var_cells(function)
            .into_iter()
            .map(|(_, slot)| pyrust_builtins::cell::cell(slot))
            .collect();
        if cells.is_empty() {
            Value::none()
        } else {
            Value::tuple(cells)
        }
    }
}

/// Clinic-style binding of `function(code, globals, name=None, argdefs=None,
/// closure=None)` (CPython 3.12 `func_new`), with `_PyArg_UnpackKeywords`'s
/// exact error messages.
fn bind_function_new_args(args: &[ExpandedCallArg]) -> Result<[Option<Value>; 5]> {
    const KEYWORDS: [&str; 5] = ["code", "globals", "name", "argdefs", "closure"];
    const REQUIRED: usize = 2;
    let nargs = args.iter().filter(|arg| arg.name.is_none()).count();
    let mut nkwargs = args.len() - nargs;
    if args.len() > KEYWORDS.len() {
        return Err(pyrust_core::type_err!(
            "function() takes at most {} {}arguments ({} given)",
            KEYWORDS.len(),
            if nargs == 0 { "keyword " } else { "" },
            args.len()
        ));
    }
    let keyword = |name: &str| {
        args.iter()
            .find(|arg| arg.name.as_deref() == Some(name))
            .map(|arg| arg.value.clone())
    };
    let mut bound: [Option<Value>; 5] = Default::default();
    for (slot, arg) in bound
        .iter_mut()
        .zip(args.iter().filter(|arg| arg.name.is_none()))
    {
        *slot = Some(arg.value.clone());
    }
    for (index, name) in KEYWORDS.iter().enumerate().skip(nargs) {
        let current = if nkwargs > 0 { keyword(name) } else { None };
        if let Some(value) = current {
            bound[index] = Some(value);
            nkwargs -= 1;
        } else if index < REQUIRED {
            return Err(pyrust_core::type_err!(
                "function() missing required argument '{name}' (pos {})",
                index + 1
            ));
        }
    }
    if nkwargs > 0 {
        for (index, name) in KEYWORDS.iter().enumerate().take(nargs) {
            if keyword(name).is_some() {
                return Err(pyrust_core::type_err!(
                    "argument for function() given by name ('{name}') and position ({})",
                    index + 1
                ));
            }
        }
        if let Some(unexpected) = args
            .iter()
            .filter_map(|arg| arg.name.as_deref())
            .find(|name| !KEYWORDS.contains(name))
        {
            return Err(pyrust_core::type_err!(
                "'{unexpected}' is an invalid keyword argument for function()"
            ));
        }
    }
    Ok(bound)
}

/// `_PyArg_BadArgument`'s spelling of the received type: `None` for `None`,
/// otherwise the type name.
fn clinic_type_name(value: &Value) -> std::borrow::Cow<'static, str> {
    if value.is_none() {
        std::borrow::Cow::Borrowed("None")
    } else {
        value_type_name_str(value)
    }
}

/// `value` as a plain tuple's items when it is a `tuple` or a tuple-subclass
/// instance (`PyTuple_Check`).
fn tuple_check_items(value: &Value) -> Option<Vec<Value>> {
    let backing;
    let tuple = if matches!(value.kind(), ValueKind::Tuple(_)) {
        value
    } else {
        backing = builtin_data_backing(value)?;
        &backing
    };
    match tuple.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        _ => None,
    }
}

impl Interpreter {
    /// `types.FunctionType(code, globals, name=None, argdefs=None,
    /// closure=None)` — CPython 3.12 `func_new`.
    ///
    /// The new function shares the code object's compiled body and calling
    /// layout (recorded when the code object was read from a function), runs
    /// with `globals` as its explicit global namespace, takes positional
    /// defaults only from `argdefs`, and binds `closure` cells to
    /// `co_freevars`.
    pub(crate) fn construct_function_from_code(
        &mut self,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let [code, globals, name, argdefs, closure] = bind_function_new_args(args)?;
        let (Some(code), Some(globals)) = (code, globals) else {
            unreachable!("required arguments are bound");
        };
        let name = name.unwrap_or_else(Value::none);
        let argdefs = argdefs.unwrap_or_else(Value::none);
        let closure = closure.unwrap_or_else(Value::none);
        if !code_obj::is_code(&code) {
            return Err(pyrust_core::type_err!(
                "function() argument 'code' must be code, not {}",
                clinic_type_name(&code)
            ));
        }
        let globals_dict = if globals.as_dict().is_some() {
            globals.clone()
        } else {
            match builtin_data_backing(&globals) {
                Some(backing) if backing.as_dict().is_some() => backing,
                _ => {
                    return Err(pyrust_core::type_err!(
                        "function() argument 'globals' must be dict, not {}",
                        clinic_type_name(&globals)
                    ));
                }
            }
        };
        let name_override = if name.is_none() {
            None
        } else if let Some(text) = name.as_str() {
            Some(text.to_string())
        } else if let Some(text) = builtin_data_backing(&name)
            .as_ref()
            .and_then(|backing| backing.as_str().map(str::to_string))
        {
            Some(text)
        } else {
            return Err(pyrust_core::type_err!(
                "arg 3 (name) must be None or string"
            ));
        };
        let defaults = if argdefs.is_none() {
            None
        } else if let Some(items) = tuple_check_items(&argdefs) {
            Some(Value::tuple(items))
        } else {
            return Err(pyrust_core::type_err!(
                "arg 4 (defaults) must be None or tuple"
            ));
        };
        let (co_name, co_qualname, freevars) = code_obj::with_code_state_ref(&code, |state| {
            let freevars = match state.freevars.kind() {
                ValueKind::Tuple(items) => items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            (state.name.clone(), state.qualname.clone(), freevars)
        })
        .expect("checked code object");
        let closure_items = if closure.is_none() {
            if !freevars.is_empty() {
                return Err(pyrust_core::type_err!("arg 5 (closure) must be tuple"));
            }
            Vec::new()
        } else if let Some(items) = tuple_check_items(&closure) {
            items
        } else {
            return Err(pyrust_core::type_err!(
                "arg 5 (closure) must be None or tuple"
            ));
        };
        if closure_items.len() != freevars.len() {
            return Err(pyrust_core::py_err!(
                "ValueError",
                "{co_name} requires closure of length {}, not {}",
                freevars.len(),
                closure_items.len()
            ));
        }
        let mut cells = Vec::with_capacity(closure_items.len());
        for item in &closure_items {
            let Some(slot) = pyrust_builtins::cell::cell_slot(item) else {
                return Err(pyrust_core::type_err!(
                    "arg 5 (closure) expected cell, found {}",
                    value_type_name_str(item)
                ));
            };
            cells.push(slot);
        }
        let (template, precompiled_code, global_names_override) =
            if let Some(template) = code_obj::function_template(&code) {
                let precompiled = code_obj::with_raw_code(&code, Rc::clone)
                    .or_else(|| template.precompiled_code.clone());
                (Some(template), precompiled, None)
            } else if let Some((compiled_code, name_mode)) =
                crate::interpreter::with_code_state(&code, |cs| {
                    (Rc::clone(&cs.code), cs.name_mode.clone())
                })
            {
                let (fncode, gnames) = match name_mode {
                    Some(program) => {
                        let nm = program.name_mode_code()?;
                        (Rc::clone(&nm.code), Some(Rc::clone(&nm.global_names)))
                    }
                    None => (compiled_code, None),
                };
                let precompiled: Rc<dyn std::any::Any> = fncode;
                (None, Some(precompiled), gnames)
            } else {
                return Err(pyrust_core::type_err!(
                    "types.FunctionType() is not supported for code objects that \
                     were not taken from a function in pyrust"
                ));
            };
        // Closure cells follow the compiled body's free-variable slot order;
        // the caller supplied them in `co_freevars` order.
        let closure_cells: smallvec::SmallVec<[pyrust_core::CellSlot; 2]> = match precompiled_code
            .as_ref()
            .and_then(|rc| Rc::clone(rc).downcast::<crate::bytecode::FnCode>().ok())
        {
            Some(fncode) => fncode
                .free_var_slots()
                .iter()
                .enumerate()
                .map(|(index, meta)| {
                    freevars
                        .iter()
                        .position(|name| name == meta.name.as_str())
                        .or_else(|| (index < cells.len()).then_some(index))
                        .map_or_else(pyrust_core::CellSlot::new_empty, |pos| cells[pos].clone())
                })
                .collect(),
            None => cells.into_iter().collect(),
        };

        let env = self.build_dict_env(globals_dict.clone(), None)?;
        self.register_explicit_global_namespace(&env, globals_dict.clone(), None);
        let module = globals_dict
            .dict_with(|dict| dict.get(&StrKey("__name__")).cloned())
            .flatten()
            .unwrap_or_else(Value::none);

        let function = match template {
            Some(template) => function_from_layout(&template, env, closure_cells, precompiled_code),
            None => UserFunction {
                id: crate::value::next_fn_id(),
                kind: UserFunctionKind::Regular,
                name: Rc::from(co_name.as_str()),
                qualname: Rc::from(co_qualname.as_str()),
                name_overrides: RefCell::new(None),
                module: RefCell::new(Value::unset()),
                doc: RefCell::new(Value::none()),
                attrs: RefCell::new(None),
                annotations: RefCell::new(Value::unset()),
                defaults_override: RefCell::new(None),
                params: Vec::new(),
                param_binds: Rc::new(Vec::new()),
                memo_positional_parameter_count: 0,
                trampoline_arity: UserFunction::TRAMPOLINE_INELIGIBLE,
                self_bind: None,
                local_names: Rc::new(std::collections::HashSet::new()),
                local_index: Rc::new(std::collections::HashMap::new()),
                global_names: global_names_override.unwrap_or_default(),
                nonlocal_names: Rc::new(std::collections::HashSet::new()),
                env,
                closure_cells,
                is_memo_pure: false,
                iterable_coroutine: std::cell::Cell::new(false),
                gc: pyrust_core::GcLink::new(),
                precompiled_code,
                wrapped_func: None,
            },
        };
        *function.module.borrow_mut() = module;
        if co_name != *function.name {
            function.set_user_name(co_name);
        }
        if co_qualname != *function.qualname {
            function.set_user_qualname(co_qualname);
        }
        if let Some(name) = name_override {
            function.set_user_name(name);
        }
        if let Some(defaults) = defaults {
            function.set_defaults_override(defaults);
        }
        function.set_code_object_override(code);
        if !closure.is_none() {
            function.set_closure_override(closure);
        }
        if let Some(builtins_val) = globals_dict
            .as_dict()
            .and_then(|d| d.get(&StrKey("__builtins__")).cloned())
            .and_then(Self::capture_custom_builtins_val)
        {
            function.set_builtins_override(builtins_val);
        }
        Ok(Value::user_function(Rc::new(function)))
    }

    /// `types.MethodType(function, instance)` — CPython 3.12 `method_new`.
    pub(crate) fn construct_method_object(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        if args.iter().any(|arg| arg.name.is_some()) {
            return Err(pyrust_core::type_err!(
                "method() takes no keyword arguments"
            ));
        }
        let [function, instance] = args else {
            return Err(pyrust_core::type_err!(
                "method expected 2 arguments, got {}",
                args.len()
            ));
        };
        if !method_target_is_callable(&function.value) {
            return Err(pyrust_core::type_err!("first argument must be callable"));
        }
        if instance.value.is_none() {
            return Err(pyrust_core::type_err!("instance must not be None"));
        }
        Ok(bind_method_object(
            function.value.clone(),
            instance.value.clone(),
        ))
    }

    /// Call `function.__get__(instance, owner=None, /)` — CPython's
    /// `wrap_descr_get` + `func_descr_get`.
    pub(crate) fn call_function_descr_get(
        &mut self,
        function: Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if args.iter().any(|arg| arg.name.is_some()) {
            return Err(pyrust_core::type_err!(
                "wrapper __get__() takes no keyword arguments"
            ));
        }
        match args.len() {
            0 => {
                return Err(pyrust_core::type_err!(
                    " expected at least 1 argument, got 0"
                ));
            }
            1 | 2 => {}
            n => {
                return Err(pyrust_core::type_err!(
                    " expected at most 2 arguments, got {n}"
                ));
            }
        }
        let instance = &args[0].value;
        let owner_missing = args.get(1).is_none_or(|owner| owner.value.is_none());
        if instance.is_none() {
            if owner_missing {
                return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
            }
            return Ok(function);
        }
        Ok(bind_method_object(function, instance.clone()))
    }
}

/// `PyCallable_Check` for `types.MethodType`'s first argument (the same
/// inventory `callable()` consults).
fn method_target_is_callable(value: &Value) -> bool {
    match value.kind() {
        ValueKind::UserFunction(function) => function.kind != UserFunctionKind::ClassMethod,
        ValueKind::BuiltinFunction(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. }
        | ValueKind::PyClass(_) => true,
        ValueKind::BuiltinObject { .. } => is_builtin_callable_adapter(value),
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            lookup_class_attr(&class, "__call__").is_some()
        }
        _ => false,
    }
}

/// `PyMethod_New(function, instance)`: the bound `method` object, using the
/// interpreter's specialised bound-method representations where they apply.
fn bind_method_object(function: Value, instance: Value) -> Value {
    if let ValueKind::UserFunction(user) = function.kind()
        && user.kind == UserFunctionKind::Regular
    {
        match instance.kind() {
            ValueKind::PyInstance(receiver) => {
                return Value::bound_method(Rc::clone(user), Rc::clone(receiver));
            }
            ValueKind::PyClass(class) => {
                return Value::class_bound_method(Rc::clone(user), Rc::clone(class));
            }
            _ => {}
        }
    }
    pyrust_builtins::classmethod::bound_method_any(function, instance)
}
