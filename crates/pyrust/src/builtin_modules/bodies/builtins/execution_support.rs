/// CPython injects `__builtins__` into a caller-supplied globals dict the first
/// time `eval()` or `exec()` is called with it (see `PyEval_EvalCode`).  If the
/// dict does not already contain `"__builtins__"`, insert the builtins module.
///
/// Existing values (including `{}` as a deliberate override) are left alone.
fn inject_builtins_into_globals(globals: &Value) {
    use crate::value::StrKey;
    let already_present = globals
        .dict_with(|d| d.contains_key(&StrKey("__builtins__")))
        .unwrap_or(true); // not a dict — leave it alone
    if !already_present {
        let builtins = crate::interpreter::cached_builtins_module();
        let _ = globals.dict_insert(PyKey::str_from("__builtins__"), builtins);
    }
}

/// `PyDict_Check`: an exact dict or an instance of a dict subclass.
fn is_dict_or_subclass(value: &Value) -> bool {
    value.get_dict_rc().is_some()
        || crate::interpreter::builtin_data_backing(value)
            .is_some_and(|backing| backing.get_dict_rc().is_some())
}

/// CPython 3.12 `builtin_eval_impl` namespace validation: `locals` is checked
/// before `globals`, and a mapping passed as `globals` gets a hint (#3897).
fn check_eval_namespaces(globals: Option<&Value>, locals: Option<&Value>) -> Result<()> {
    if let Some(locals) = locals
        && !crate::interpreter::py_mapping_check(locals)
    {
        return Err(PyError::named("TypeError", "locals must be a mapping"));
    }
    if let Some(globals) = globals
        && !is_dict_or_subclass(globals)
    {
        let message = if crate::interpreter::py_mapping_check(globals) {
            "globals must be a real dict; try eval(expr, {}, mapping)"
        } else {
            "globals must be a dict"
        };
        return Err(PyError::named("TypeError", message));
    }
    Ok(())
}

/// CPython 3.12 `builtin_exec_impl` namespace validation (#3897).
fn check_exec_namespaces(globals: Option<&Value>, locals: Option<&Value>) -> Result<()> {
    if let Some(globals) = globals
        && !is_dict_or_subclass(globals)
    {
        return Err(PyError::named(
            "TypeError",
            format!(
                "exec() globals must be a dict, not {}",
                value_type_name_str(globals)
            ),
        ));
    }
    if let Some(locals) = locals
        && !crate::interpreter::py_mapping_check(locals)
    {
        return Err(PyError::named(
            "TypeError",
            format!(
                "locals must be a mapping or None, not {}",
                value_type_name_str(locals)
            ),
        ));
    }
    Ok(())
}

/// Bind a dict-subclass `globals` the way CPython's name opcodes see it:
/// `LOAD_NAME`'s globals fallback reads the dict storage directly
/// (`PyDict_GetItem`), while `locals`, when omitted, is the instance itself,
/// so module-level names go through its `__getitem__` / `__missing__` /
/// `__setitem__` / `__delitem__` overrides (#3897).
fn bind_dict_subclass_globals(globals: &mut Option<Value>, locals: &mut Option<Value>) {
    let Some(instance) = globals.as_ref().filter(|g| g.get_dict_rc().is_none()) else {
        return;
    };
    let Some(storage) = crate::interpreter::builtin_data_backing(instance)
        .filter(|backing| backing.get_dict_rc().is_some())
    else {
        return;
    };
    if locals.is_none() {
        *locals = Some(instance.clone());
    }
    *globals = Some(storage);
}

/// Resolve the namespaces an `eval()` / `exec()` call uses when `globals` is
/// omitted or `None` (CPython 3.12 `builtin_eval_impl` / `builtin_exec_impl`):
///
/// - `globals=None` takes the calling frame's globals.
/// - `globals=None, locals=None` additionally takes the calling frame's locals
///   mapping: the live class namespace in a class body, or the function's
///   `f_locals` (fast locals plus cell / free variables, issue #3317) — merged
///   with PEP 709 inlined-comprehension variables when called from inside a
///   list / set / dict comprehension.
/// - An explicit `globals` with `locals=None` is left alone; the dict-namespace
///   runners already use `globals` as both mappings.
///
/// At module scope with both omitted the result stays `(None, None)` so the
/// direct module-namespace runner keeps its existing fast path.
fn resolve_default_exec_namespaces(
    interp: &mut Interpreter,
    globals: &mut Option<Value>,
    locals: &mut Option<Value>,
) {
    use crate::interpreter::FrameKind;
    if globals.is_some() {
        return;
    }
    let at_module_scope = interp
        .vm_frame_views
        .last()
        .is_none_or(|view| view.kind() == FrameKind::Script);
    if at_module_scope {
        // Module code of an exec/eval whose locals is a non-dict mapping:
        // an argument-less nested exec/eval runs against that frame's
        // globals and the same mapping (`PyEval_GetLocals()`, #3897).
        if locals.is_none()
            && let Some(mapping) = interp.active_script_mapping_locals()
        {
            *globals = interp.explicit_globals_for_environment(&interp.env);
            *locals = Some(mapping);
            return;
        }
        if locals.is_some() {
            // `exec(src, None, mapping)` at module scope: the caller's module
            // globals plus the explicit locals (same dict `globals()` returns).
            sync_module_env_to_globals_dict(interp);
            *globals = Some(interp.active_globals_dict());
        }
        return;
    }
    let active_env = Rc::clone(&interp.env);
    *globals = Some(interp.globals_for_environment(&active_env));
    if locals.is_none() {
        *locals = Some(current_locals_value(interp));
    }
}

/// Scan the first two lines of `bytes` for a PEP 263 coding declaration:
/// `^[ \t\f]*#.*?coding[:=][ \t]*([-\w.]+)`
fn detect_pep263_encoding(bytes: &[u8]) -> Option<String> {
    for line in bytes.split(|&b| b == b'\n').take(2) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let trimmed = line
            .iter()
            .position(|&b| !matches!(b, b' ' | b'\t' | 0x0c))
            .map(|i| &line[i..])
            .unwrap_or(&[]);
        if !trimmed.starts_with(b"#") {
            continue;
        }
        let comment = &trimmed[1..];
        for i in 0..comment.len() {
            if comment[i..].starts_with(b"coding:") || comment[i..].starts_with(b"coding=") {
                let mut rest = &comment[i + 7..];
                while let Some((&b, tail)) = rest.split_first() {
                    if b == b' ' || b == b'\t' {
                        rest = tail;
                    } else {
                        break;
                    }
                }
                let end = rest
                    .iter()
                    .position(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
                    .unwrap_or(rest.len());
                if end > 0 {
                    return Some(String::from_utf8_lossy(&rest[..end]).into_owned());
                }
            }
        }
    }
    None
}

fn normalize_encoding_name(enc: &str) -> String {
    enc.trim().to_ascii_lowercase().replace('_', "-")
}

/// Decode raw Python source `bytes` / `bytearray` honoring UTF-8 BOM and PEP 263
/// `# coding:` declarations.  `filename` names the file for the tokenizer-style
/// "Non-UTF-8 code" error that script / stdin / import loading reports.
pub(crate) fn decode_source_bytes(
    interp: &mut Interpreter,
    raw: &[u8],
    filename: Option<&str>,
) -> Result<String> {
    let (has_bom, body) = if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (true, rest)
    } else {
        (false, raw)
    };
    let declared = detect_pep263_encoding(body);
    if has_bom
        && let Some(ref enc) = declared
        && !matches!(
            normalize_encoding_name(enc).as_str(),
            "utf-8" | "utf8" | "utf-8-sig"
        )
    {
        return Err(PyError::named(
            "SyntaxError",
            "encoding problem: utf-8".to_string(),
        ));
    }
    let encoding = declared.unwrap_or_else(|| "utf-8".to_string());
    let norm = normalize_encoding_name(&encoding);
    let decoded = match norm.as_str() {
        "utf-8" | "utf8" | "utf-8-sig" => std::str::from_utf8(body)
            .map(str::to_owned)
            .map_err(|e| {
                let at = e.valid_up_to();
                let bad = body.get(at).copied().unwrap_or(0);
                let line = body[..at].iter().filter(|&&b| b == b'\n').count() + 1;
                let file = filename.map(|f| format!(" in file {f}")).unwrap_or_default();
                PyError::named(
                    "SyntaxError",
                    format!(
                        "Non-UTF-8 code starting with '\\x{bad:02x}'{file} on line {line}, \
                         but no encoding declared; see https://peps.python.org/pep-0263/ for details"
                    ),
                )
            })?,
        "latin-1" | "latin1" | "iso-8859-1" | "iso8859-1" => {
            body.iter().map(|&b| b as char).collect()
        }
        "ascii" | "us-ascii" => {
            if let Some(&bad) = body.iter().find(|&&b| b >= 0x80) {
                return Err(PyError::named(
                    "SyntaxError",
                    format!("encoding problem: ascii (byte 0x{bad:02x})"),
                ));
            }
            std::str::from_utf8(body).unwrap_or("").to_owned()
        }
        _ => {
            let bytes_val = Value::bytes(body.to_vec());
            let decode_fn = interp.get_attr(&bytes_val, "decode")?;
            let decoded_val = interp
                .call_function_expanded(
                    decode_fn,
                    &[ExpandedCallArg {
                        name: None,
                        value: Value::string(encoding.clone()),
                    }],
                )
                .map_err(|e| {
                    if e.class_name_is("LookupError") {
                        PyError::named("SyntaxError", format!("unknown encoding: {encoding}"))
                    } else if e.class_name_is("UnicodeDecodeError") {
                        PyError::named("SyntaxError", format!("encoding problem: {encoding}"))
                    } else {
                        e
                    }
                })?;
            decoded_val
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| PyError::named("SyntaxError", "encoding did not return str"))?
        }
    };
    if decoded.contains('\0') {
        return Err(PyError::named(
            "SyntaxError",
            "source code string cannot contain null bytes".to_string(),
        ));
    }
    Ok(decoded)
}

/// Extract source text from `str`, `bytes`, or `bytearray` (with PEP 263
/// decoding for bytes-like inputs).
fn extract_source_text(
    interp: &mut Interpreter,
    val: &Value,
    fn_name: &str,
    expected_desc: &str,
) -> Result<String> {
    if let Some(s) = val.as_str() {
        if s.contains('\0') {
            return Err(PyError::named(
                "SyntaxError",
                "source code string cannot contain null bytes".to_string(),
            ));
        }
        return Ok(s.to_owned());
    }
    if let ValueKind::Bytes(b) = val.kind() {
        return decode_source_bytes(interp, b, None);
    }
    if let Some(bytes) = crate::interpreter::try_extract_buffer_bytes(interp, val)? {
        return decode_source_bytes(interp, &bytes, None);
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "{fn_name}() arg 1 must be a {expected_desc}, not '{}'",
            value_type_name_str(val),
        ),
    ))
}

/// Build the `bytes` payload passed as arg 1 to PEP 578's `"compile"` audit
/// event (`PySys_Audit("compile", "OO", source_bytes, filename)`).
fn audit_source_bytes(source_val: &Value, source_text: &str) -> Value {
    match source_val.kind() {
        ValueKind::Bytes(_) => source_val.clone(),
        ValueKind::Str(s) => Value::bytes(s.as_bytes().to_vec()),
        _ => Value::bytes(source_text.as_bytes().to_vec()),
    }
}

/// Cold path for `exec(str_or_bytes, ...)` when PEP 578 audit hooks are active:
/// emits `("compile", (source_bytes, "<string>"))`, compiles to a real
/// `CodeType`, emits `("exec", (code_obj,))`, and executes it.
#[cold]
#[inline(never)]
fn exec_source_audited(
    interp: &mut Interpreter,
    source_val: &Value,
    source: &str,
    globals_opt: Option<Value>,
    locals_opt: Option<Value>,
    mapping_locals: Option<(Value, Value)>,
) -> Result<()> {
    interp.emit_audit_event_slow(
        "compile",
        &[
            audit_source_bytes(source_val, source),
            Value::string("<string>"),
        ],
    )?;
    let compile_opts = crate::compiler::CompileOptions {
        optimize: interp.compile_optimize_level(),
        allow_top_level_await: false,
    };
    let (program, linenos) = interp.parse_source_to_stmts_with_warnings(source, "<string>")?;
    let extra_co_flags = source_future_flags(&program);
    let empty: std::collections::HashSet<String> = std::collections::HashSet::new();
    let global_names = crate::interpreter::collect_global_names(&program);
    let local_names = crate::interpreter::collect_local_names(&[], &program, &global_names, &empty);
    let local_index: Rc<std::collections::HashMap<String, crate::bytecode::Reg>> = Rc::new(
        (0u32..)
            .zip(local_names.iter())
            .map(|(i, n)| (n.clone(), i))
            .collect(),
    );
    let fn_code = crate::compiler::compile_script_with_options(
        &program,
        Rc::clone(&local_index),
        false,
        &linenos,
        "<string>",
        compile_opts,
    )
    .map_err(|e| crate::interpreter::resolve_compile_error(e, source))
    .map(|c| Rc::new(crate::optimizer::optimize(c)))?;
    let name_mode = crate::interpreter::NameModeProgram::new(
        program,
        linenos,
        "<string>",
        crate::interpreter::CodeMode::Exec,
        compile_opts,
    );
    let code_obj = crate::interpreter::value_code_object_with_flags(
        Rc::clone(&fn_code),
        crate::interpreter::CodeMode::Exec,
        Rc::clone(&local_index),
        extra_co_flags,
        Some(name_mode.clone()),
        None,
    );
    interp.emit_audit_event_slow("exec", std::slice::from_ref(&code_obj))?;
    if let Some((mapping, globals)) = mapping_locals {
        interp.run_code_with_mapping_locals(
            fn_code,
            local_index,
            Some(name_mode),
            globals,
            mapping,
            None,
        )?;
        return Ok(());
    }
    if let Some(globals) = &globals_opt {
        interp.setup_exec_code_annotations(Some(&name_mode), globals, locals_opt.as_ref())?;
    }
    interp.run_exec_code_with_closure(fn_code, local_index, globals_opt, locals_opt, None)?;
    Ok(())
}

/// Cold path for `eval(str_or_bytes, ...)` when PEP 578 audit hooks are active:
/// trims leading spaces/tabs (matching CPython's `builtin_eval_impl`), emits
/// `("compile", (source_bytes, "<string>"))`, compiles to a real `CodeType`,
/// emits `("exec", (code_obj,))`, and evaluates it.
#[cold]
#[inline(never)]
fn eval_source_audited(
    interp: &mut Interpreter,
    source: &str,
    globals_opt: Option<Value>,
    locals_opt: Option<Value>,
) -> Result<Value> {
    let trimmed = source.trim_start_matches([' ', '\t']);
    interp.emit_audit_event_slow(
        "compile",
        &[
            Value::bytes(trimmed.as_bytes().to_vec()),
            Value::string("<string>"),
        ],
    )?;
    let compile_opts = crate::compiler::CompileOptions {
        optimize: interp.compile_optimize_level(),
        allow_top_level_await: false,
    };
    let (program, linenos) =
        interp.parse_eval_source_to_stmts_with_warnings(trimmed, "<string>")?;
    let local_index = crate::interpreter::Interpreter::eval_expression_local_index(&program);
    let fn_code = crate::compiler::compile_eval_expr_with_options(
        &program,
        Rc::clone(&local_index),
        &linenos,
        "<string>",
        compile_opts,
    )
    .map_err(|e| crate::interpreter::resolve_compile_error(e, trimmed))
    .map(|c| Rc::new(crate::optimizer::optimize(c)))?;
    let name_mode = crate::interpreter::NameModeProgram::new(
        program,
        linenos,
        "<string>",
        crate::interpreter::CodeMode::Eval,
        compile_opts,
    );
    let code_obj = crate::interpreter::value_code_object_with_flags(
        Rc::clone(&fn_code),
        crate::interpreter::CodeMode::Eval,
        Rc::clone(&local_index),
        0,
        Some(name_mode.clone()),
        None,
    );
    interp.emit_audit_event_slow("exec", std::slice::from_ref(&code_obj))?;
    if let Some(mapping) = locals_opt
        .as_ref()
        .filter(|locals| locals.get_dict_rc().is_none())
        && let Some(globals) = &globals_opt
    {
        return interp.run_code_with_mapping_locals(
            fn_code,
            local_index,
            Some(name_mode),
            globals.clone(),
            mapping.clone(),
            None,
        );
    }
    interp.run_eval_code_dispatch(fn_code, local_index, globals_opt, locals_opt)
}

/// Extract `filename` for `compile()` from `str`, `bytes`, `bytearray`, or
/// `os.PathLike` (`__fspath__`).
fn extract_compile_filename(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_owned());
    }
    if let ValueKind::Bytes(b) = val.kind() {
        return Ok(String::from_utf8_lossy(b).into_owned());
    }
    if let Some(bytes) = crate::interpreter::try_extract_buffer_bytes(interp, val)? {
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    if let Ok(method) = interp.get_attr(val, "__fspath__") {
        let result = interp.call_function_expanded(method, &[])?;
        if let Some(s) = result.as_str() {
            return Ok(s.to_owned());
        }
        if let ValueKind::Bytes(b) = result.kind() {
            return Ok(String::from_utf8_lossy(b).into_owned());
        }
        return Err(PyError::named(
            "TypeError",
            format!(
                "expected {}.__fspath__() to return str or bytes, not {}",
                value_type_name_str(val),
                value_type_name_str(&result),
            ),
        ));
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "compile() arg 2 must be a string, bytes or os.PathLike object, not {}",
            value_type_name_str(val),
        ),
    ))
}

/// Return `true` if `val` is an `ast.AST` instance (walking MRO without
/// eagerly importing `ast` for non-instance values).
fn is_ast_node(val: &Value) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    let class = Rc::clone(&inst.borrow().class);
    let mut stack = vec![class];
    while let Some(cls) = stack.pop() {
        let b = cls.borrow();
        if b.name == "AST"
            && b.attrs
                .get("__module__")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m == "ast")
        {
            return true;
        }
        if let Some(ref base) = b.base {
            stack.push(Rc::clone(base));
        }
        for eb in &b.extra_bases {
            stack.push(Rc::clone(eb));
        }
    }
    false
}

/// Return `true` if `cls` inherits from a class named `target_name` in module `ast`.
fn instance_is_ast_subclass(val: &Value, target_name: &str) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    let class = Rc::clone(&inst.borrow().class);
    let mut stack = vec![class];
    while let Some(cls) = stack.pop() {
        let b = cls.borrow();
        if b.name == target_name
            && b.attrs
                .get("__module__")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m == "ast")
        {
            return true;
        }
        if let Some(ref base) = b.base {
            stack.push(Rc::clone(base));
        }
        for eb in &b.extra_bases {
            stack.push(Rc::clone(eb));
        }
    }
    false
}

/// Extract optional top-level statement line numbers from an `ast.Module` /
/// `ast.Interactive` / `ast.Expression` node so `compile(ast_node, ...)` keeps
/// user-assigned / `ast.increment_lineno()` line numbers.
fn extract_ast_linenos(interp: &mut Interpreter, node: &Value, mode: &str) -> Vec<u32> {
    let Ok(body) = interp.get_attr(node, "body") else {
        return Vec::new();
    };
    if mode == "eval" {
        if let Ok(ln_val) = interp.get_attr(&body, "lineno")
            && let Some(n) = ln_val.as_int()
            && n > 0
        {
            return vec![n as u32];
        }
        return Vec::new();
    }
    let items: Vec<Value> = match body.kind() {
        ValueKind::List(l) => l.iter().cloned().collect(),
        ValueKind::Tuple(t) => t.to_vec(),
        _ => return Vec::new(),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let ln = interp
            .get_attr(&item, "lineno")
            .ok()
            .and_then(|v| v.as_int())
            .filter(|&n| n > 0)
            .unwrap_or(0) as u32;
        out.push(ln);
    }
    out
}

/// The `CO_FUTURE_*` bits that the `from __future__ import ...` statements
/// opening `program` (after an optional docstring) switch on, as CPython's
/// `_PyFuture_FromAST` collects them into the code object's `co_flags`.
fn source_future_flags(program: &[crate::ast::Stmt]) -> i64 {
    // Every other feature is already in force (`future_check_features` skips
    // them), so only these two leave a trace in `co_flags`.
    const FEATURES: &[(&str, i64)] = &[("barry_as_FLUFL", 0x40_0000), ("annotations", 0x100_0000)];
    let future = pyrust_core::Symbol::intern("__future__");
    let mut flags = 0;
    let mut rest = program;
    if let [crate::ast::Stmt::Expr(crate::ast::Expr::Str(_)), tail @ ..] = rest {
        rest = tail;
    }
    for stmt in rest {
        let crate::ast::Stmt::ImportFrom { module, names, .. } = stmt else {
            break;
        };
        if *module != future {
            break;
        }
        for (name, _) in names {
            let name = name.as_str();
            if let Some((_, flag)) = FEATURES.iter().find(|(feature, _)| *feature == name) {
                flags |= flag;
            }
        }
    }
    flags
}

/// `__future__` feature bits (`CO_FUTURE_*`) a code object carries in `co_flags`.
const FUTURE_FLAGS_MASK: i64 = 0x2_0000 // CO_FUTURE_DIVISION
    | 0x4_0000 // CO_FUTURE_ABSOLUTE_IMPORT
    | 0x8_0000 // CO_FUTURE_WITH_STATEMENT
    | 0x10_0000 // CO_FUTURE_PRINT_FUNCTION
    | 0x20_0000 // CO_FUTURE_UNICODE_LITERALS
    | 0x40_0000 // CO_FUTURE_BARRY_AS_BDFL
    | 0x80_0000 // CO_FUTURE_GENERATOR_STOP
    | 0x100_0000; // CO_FUTURE_ANNOTATIONS

/// Compile `origin` into a `code` object: the tail of `compile()`, also run by
/// `marshal.loads` to rebuild a code object another process wrote (#4345).
pub(crate) fn compile_from_origin(
    interp: &mut Interpreter,
    origin: &Rc<crate::interpreter::compile_origin::CompileOrigin>,
) -> Result<Value> {
    const PYCF_ALLOW_TOP_LEVEL_AWAIT: i64 = 0x2000;
    const CO_FUTURE_ANNOTATIONS: i64 = 0x100_0000;
    let flags_int = origin.flags;
    let allow_top_level_await = (flags_int & PYCF_ALLOW_TOP_LEVEL_AWAIT) != 0;
    let future_annotations = (flags_int & CO_FUTURE_ANNOTATIONS) != 0;
    let source_text = &origin.source;
    let compile_filename = &origin.filename;
    let ast_linenos = &origin.ast_linenos;

    let inject_future_annotations = |program: &mut Vec<crate::ast::Stmt>,
                                     linenos: &mut Vec<u32>| {
        if !future_annotations {
            return;
        }
        let future_sym = pyrust_core::Symbol::intern("__future__");
        let annotations_sym = pyrust_core::Symbol::intern("annotations");
        let mut future_end = 0usize;
        while let Some(crate::ast::Stmt::ImportFrom { module, names, .. }) = program.get(future_end)
        {
            if *module != future_sym {
                break;
            }
            if names.iter().any(|(name, _)| *name == annotations_sym) {
                return;
            }
            future_end += 1;
        }
        let alias = pyrust_core::Symbol::intern("__pyrust_future_annotations__");
        let first_line = linenos.first().copied().unwrap_or(1);
        program.insert(
            0,
            crate::ast::Stmt::ImportFrom {
                module: future_sym,
                names: vec![(annotations_sym, Some(alias))],
                span: crate::ast::SrcSpan::UNKNOWN,
            },
        );
        linenos.insert(0, first_line);
        let del_pos = future_end + 1;
        program.insert(
            del_pos,
            crate::ast::Stmt::Delete(vec![crate::ast::Expr::Var(alias, None)]),
        );
        linenos.insert(del_pos, first_line);
    };

    let compile_opts = crate::compiler::CompileOptions {
        optimize: origin.optimize,
        allow_top_level_await,
    };
    // `__future__` feature bits already in force (flags passed in, or inherited
    // from the calling frame) end up in `co_flags`; statements in the source
    // add theirs below.
    let base_co_flags = flags_int & FUTURE_FLAGS_MASK;

    // The unparsed tree spells non-identifier names (`@py_builtins`); the
    // parse below restores them.
    crate::lexer::arm_synthetic_names(origin.synthetic_names);
    crate::lexer::arm_line_remap(origin.line_remap.clone());
    match origin.mode {
        crate::interpreter::CodeMode::Exec => {
            let (mut program, mut linenos) =
                interp.parse_source_to_stmts_with_warnings(source_text, compile_filename)?;
            if ast_linenos.len() == linenos.len() {
                for (dst, &src_ln) in linenos.iter_mut().zip(ast_linenos.iter()) {
                    if src_ln != 0 {
                        *dst = src_ln;
                    }
                }
            }
            let extra_co_flags = base_co_flags | source_future_flags(&program);
            inject_future_annotations(&mut program, &mut linenos);
            let empty: std::collections::HashSet<String> = std::collections::HashSet::new();
            let global_names = crate::interpreter::collect_global_names(&program);
            let local_names =
                crate::interpreter::collect_local_names(&[], &program, &global_names, &empty);
            let local_index: Rc<std::collections::HashMap<String, crate::bytecode::Reg>> = Rc::new(
                (0u32..)
                    .zip(local_names.iter())
                    .map(|(i, n)| (n.clone(), i))
                    .collect(),
            );
            let code = crate::compiler::compile_script_with_options(
                &program,
                Rc::clone(&local_index),
                false,
                &linenos,
                compile_filename,
                compile_opts,
            )
            .map_err(|e| crate::interpreter::resolve_compile_error(e, source_text))
            .map(|c| Rc::new(crate::optimizer::optimize(c)))?;
            let name_mode = crate::interpreter::NameModeProgram::new(
                program,
                linenos,
                compile_filename,
                crate::interpreter::CodeMode::Exec,
                compile_opts,
            );
            Ok(crate::interpreter::value_code_object_with_flags(
                code,
                crate::interpreter::CodeMode::Exec,
                local_index,
                extra_co_flags,
                Some(name_mode),
                Some(Rc::clone(origin)),
            ))
        }
        crate::interpreter::CodeMode::Eval => {
            let (program, mut linenos) =
                interp.parse_eval_source_to_stmts_with_warnings(source_text, compile_filename)?;
            if ast_linenos.len() == linenos.len() {
                for (dst, &src_ln) in linenos.iter_mut().zip(ast_linenos.iter()) {
                    if src_ln != 0 {
                        *dst = src_ln;
                    }
                }
            }
            let local_index =
                crate::interpreter::Interpreter::eval_expression_local_index(&program);
            let code = crate::compiler::compile_eval_expr_with_options(
                &program,
                Rc::clone(&local_index),
                &linenos,
                compile_filename,
                compile_opts,
            )
            .map_err(|e| crate::interpreter::resolve_compile_error(e, source_text))
            .map(|c| Rc::new(crate::optimizer::optimize(c)))?;
            let name_mode = crate::interpreter::NameModeProgram::new(
                program,
                linenos,
                compile_filename,
                crate::interpreter::CodeMode::Eval,
                compile_opts,
            );
            Ok(crate::interpreter::value_code_object_with_flags(
                code,
                crate::interpreter::CodeMode::Eval,
                local_index,
                base_co_flags,
                Some(name_mode),
                Some(Rc::clone(origin)),
            ))
        }
        crate::interpreter::CodeMode::Single => {
            let (mut program, mut linenos) =
                interp.parse_single_source_to_stmts_with_warnings(source_text, compile_filename)?;
            if ast_linenos.len() == linenos.len() {
                for (dst, &src_ln) in linenos.iter_mut().zip(ast_linenos.iter()) {
                    if src_ln != 0 {
                        *dst = src_ln;
                    }
                }
            }
            let extra_co_flags = base_co_flags | source_future_flags(&program);
            inject_future_annotations(&mut program, &mut linenos);
            let empty: std::collections::HashSet<String> = std::collections::HashSet::new();
            let global_names = crate::interpreter::collect_global_names(&program);
            let local_names =
                crate::interpreter::collect_local_names(&[], &program, &global_names, &empty);
            let local_index: Rc<std::collections::HashMap<String, crate::bytecode::Reg>> = Rc::new(
                (0u32..)
                    .zip(local_names.iter())
                    .map(|(i, n)| (n.clone(), i))
                    .collect(),
            );
            let code = crate::compiler::compile_script_with_options(
                &program,
                Rc::clone(&local_index),
                true,
                &linenos,
                compile_filename,
                compile_opts,
            )
            .map_err(|e| crate::interpreter::resolve_compile_error(e, source_text))
            .map(|c| Rc::new(crate::optimizer::optimize(c)))?;
            let name_mode = crate::interpreter::NameModeProgram::new(
                program,
                linenos,
                compile_filename,
                crate::interpreter::CodeMode::Single,
                compile_opts,
            );
            Ok(crate::interpreter::value_code_object_with_flags(
                code,
                crate::interpreter::CodeMode::Single,
                local_index,
                extra_co_flags,
                Some(name_mode),
                Some(Rc::clone(origin)),
            ))
        }
    }
}

/// Detect whether the active caller scope has `from __future__ import annotations`
/// active (for `compile(..., dont_inherit=False)`).
fn calling_frame_has_future_annotations(interp: &mut Interpreter) -> bool {
    let globals = interp.active_globals_dict();
    let Some(ann) = globals
        .as_dict()
        .and_then(|d| d.get(&PyKey::str_from("annotations")).cloned())
    else {
        return false;
    };
    if let ValueKind::PyInstance(inst) = ann.kind() {
        let b = inst.borrow();
        if b.class.borrow().name == "_Feature"
            && b.attrs
                .get("compiler_flag")
                .and_then(|v| v.as_int())
                .is_some_and(|f| (f & 0x100_0000) != 0)
        {
            return true;
        }
    }
    false
}
