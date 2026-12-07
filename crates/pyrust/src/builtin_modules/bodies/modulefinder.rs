// `modulefinder` module — 100% native Rust implementation of Python 3.12.3's
// `Lib/modulefinder.py` (issues #3249, #3947).
//
// Exposes the full CPython 3.12.3 surface (`Module`, `ModuleFinder` with all
// internal/overrideable methods, `_find_module`, `AddPackagePath`,
// `ReplacePackage`, `packagePathMap`, `replacePackageMap`, imp kind constants,
// `test`), routing internal calls through Python method dispatch on `self` so
// subclasses overriding any hook behave identically to CPython.
//
// Reference: <https://docs.python.org/3.12/library/modulefinder.html>

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use pyrust_builtins::code as code_obj;
use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::threading::support::try_catch;
use crate::bytecode::{FnCode, FnProto, Insn};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyIndex, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator, render_value_repr};
use crate::value::{PyDict, PyKey, Value, ValueKind};

const KIND_SEARCH_ERROR: i64 = 0;
const KIND_SOURCE: i64 = 1;
const KIND_COMPILED: i64 = 2;
const KIND_C_EXTENSION: i64 = 3;
const KIND_PKG_DIRECTORY: i64 = 5;
const KIND_C_BUILTIN: i64 = 6;
const KIND_FROZEN: i64 = 7;

// ---------------------------------------------------------------------------
// Interpreter helpers
// ---------------------------------------------------------------------------

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, args)
}

fn call_method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

fn py_print(interp: &mut Interpreter, args: &[Value], end: Option<&str>) -> Result<()> {
    let mut expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    if let Some(e) = end {
        expanded.push(ExpandedCallArg {
            name: Some("end".to_string()),
            value: Value::string(e),
        });
    }
    interp.call_function_expanded(Value::builtin_function("print"), &expanded)?;
    Ok(())
}

fn py_contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let res = interp.eval_binary(item.clone(), BinaryOp::In, container.clone())?;
    interp.truthy_value(&res)
}

fn py_getitem(interp: &mut Interpreter, container: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, container.clone(), key)
}

fn py_setitem(interp: &mut Interpreter, container: &Value, key: Value, value: Value) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, container.clone(), key, value)
}

fn py_isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    interp.truthy_value(&res)
}

fn py_hasattr(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("hasattr"),
        &[obj.clone(), name.clone()],
    )?;
    interp.truthy_value(&res)
}

fn py_type(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call_pos(
        interp,
        Value::builtin_function("type"),
        std::slice::from_ref(obj),
    )
}

fn py_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_string());
    }
    interp.render_value_as_str(val)
}

fn py_attr_str(interp: &mut Interpreter, obj: &Value, attr: &str) -> Result<String> {
    let val = interp.get_attr(obj, attr)?;
    py_str(interp, &val)
}

fn py_is_same(a: &Value, b: &Value) -> bool {
    a.object_id().as_int() == b.object_id().as_int()
}

fn import_error_with_name(interp: &mut Interpreter, msg: String, name: &str) -> PyError {
    if let Ok(builtins) = interp.load_module("builtins")
        && let Ok(ie_cls) = interp.get_attr(&builtins, "ImportError")
        && let Ok(inst) = call_kw(
            interp,
            ie_cls,
            &[Value::string(msg.as_str())],
            &[("name", Value::string(name))],
        )
    {
        return PyError::raised(inst);
    }
    PyError::named("ImportError", msg)
}

fn close_fp_best_effort(interp: &mut Interpreter, fp: &Value) {
    if !fp.is_none()
        && let Ok(truthy) = interp.truthy_value(fp)
        && truthy
    {
        let _ = call_method(interp, fp, "close", &[]);
    }
}

// ---------------------------------------------------------------------------
// `_find_module(name, path=None)` — CPython 3.12.3 Lib/modulefinder.py:45-88
// ---------------------------------------------------------------------------

fn find_module_helper(interp: &mut Interpreter, name: &str, path: &Value) -> Result<Value> {
    let mach = interp.load_module("importlib.machinery")?;
    let path_finder = interp.get_attr(&mach, "PathFinder")?;
    call_method(interp, &path_finder, "invalidate_caches", &[])?;

    let spec = call_method(
        interp,
        &path_finder,
        "find_spec",
        &[Value::string(name), path.clone()],
    )?;
    if spec.is_none() {
        return Err(import_error_with_name(
            interp,
            format!("No module named {name:?}"),
            name,
        ));
    }

    let loader = interp.get_attr(&spec, "loader")?;
    let builtin_importer = interp.get_attr(&mach, "BuiltinImporter")?;
    if py_is_same(&loader, &builtin_importer) {
        return Ok(Value::tuple(vec![
            Value::none(),
            Value::none(),
            Value::tuple(vec![
                Value::string(""),
                Value::string(""),
                Value::int(KIND_C_BUILTIN),
            ]),
        ]));
    }
    let frozen_importer = interp.get_attr(&mach, "FrozenImporter")?;
    if py_is_same(&loader, &frozen_importer) {
        return Ok(Value::tuple(vec![
            Value::none(),
            Value::none(),
            Value::tuple(vec![
                Value::string(""),
                Value::string(""),
                Value::int(KIND_FROZEN),
            ]),
        ]));
    }

    let file_path = interp.get_attr(&spec, "origin")?;
    let is_pkg = call_method(interp, &loader, "is_package", &[Value::string(name)])?;
    if interp.truthy_value(&is_pkg)? {
        let os_path = interp.load_module("os.path")?;
        let dirname = call_method(
            interp,
            &os_path,
            "dirname",
            std::slice::from_ref(&file_path),
        )?;
        return Ok(Value::tuple(vec![
            Value::none(),
            dirname,
            Value::tuple(vec![
                Value::string(""),
                Value::string(""),
                Value::int(KIND_PKG_DIRECTORY),
            ]),
        ]));
    }

    let source_loader = interp.get_attr(&mach, "SourceFileLoader")?;
    let ext_loader = interp.get_attr(&mach, "ExtensionFileLoader")?;
    let sourceless_loader = interp.get_attr(&mach, "SourcelessFileLoader")?;

    let kind = if py_isinstance(interp, &loader, &source_loader)? {
        KIND_SOURCE
    } else if py_isinstance(interp, &loader, &ext_loader)? {
        KIND_C_EXTENSION
    } else if py_isinstance(interp, &loader, &sourceless_loader)? {
        KIND_COMPILED
    } else {
        return Ok(Value::tuple(vec![
            Value::none(),
            Value::none(),
            Value::tuple(vec![
                Value::string(""),
                Value::string(""),
                Value::int(KIND_SEARCH_ERROR),
            ]),
        ]));
    };

    let io_mod = interp.load_module("io")?;
    let open_code = interp.get_attr(&io_mod, "open_code")?;
    let file = call_pos(interp, open_code, std::slice::from_ref(&file_path))?;
    let os_path = interp.load_module("os.path")?;
    let splitext = call_method(
        interp,
        &os_path,
        "splitext",
        std::slice::from_ref(&file_path),
    )?;
    let suffix = py_getitem(interp, &splitext, Value::int(-1))?;
    Ok(Value::tuple(vec![
        file,
        file_path,
        Value::tuple(vec![suffix, Value::string("rb"), Value::int(kind)]),
    ]))
}

// ---------------------------------------------------------------------------
// `scan_opcodes(co)` & nested `FnCode` inspection
// ---------------------------------------------------------------------------

fn build_code_from_proto(proto: &FnProto) -> Value {
    let fncode = &proto.code;
    let spec = &proto.param_spec;
    let mut argcount = 0i64;
    let mut posonlyargcount = 0i64;
    let mut kwonlyargcount = 0i64;
    let mut flags = code_obj::CO_OPTIMIZED | code_obj::CO_NEWLOCALS;
    let mut varnames: Vec<Value> = Vec::new();
    let mut param_set: HashSet<&str> = HashSet::new();

    for i in 0..spec.names.len() {
        let is_args = spec.is_args.get(i).copied().unwrap_or(false);
        let is_kwargs = spec.is_kwargs.get(i).copied().unwrap_or(false);
        let is_kwonly = spec.is_keyword_only.get(i).copied().unwrap_or(false);
        let is_posonly = spec.is_positional_only.get(i).copied().unwrap_or(false);
        if is_args {
            flags |= code_obj::CO_VARARGS;
        }
        if is_kwargs {
            flags |= code_obj::CO_VARKEYWORDS;
        }
        if is_kwonly {
            kwonlyargcount += 1;
        } else if !is_args && !is_kwargs {
            argcount += 1;
            if is_posonly {
                posonlyargcount += 1;
            }
        }
    }
    for i in 0..spec.names.len() {
        let is_args = spec.is_args.get(i).copied().unwrap_or(false);
        let is_kwargs = spec.is_kwargs.get(i).copied().unwrap_or(false);
        let is_kwonly = spec.is_keyword_only.get(i).copied().unwrap_or(false);
        if !is_args && !is_kwargs && !is_kwonly {
            param_set.insert(spec.names[i].as_str());
            varnames.push(Value::string(spec.names[i].as_str()));
        }
    }
    for i in 0..spec.names.len() {
        if spec.is_keyword_only.get(i).copied().unwrap_or(false) {
            param_set.insert(spec.names[i].as_str());
            varnames.push(Value::string(spec.names[i].as_str()));
        }
    }
    for i in 0..spec.names.len() {
        if spec.is_args.get(i).copied().unwrap_or(false) {
            param_set.insert(spec.names[i].as_str());
            varnames.push(Value::string(spec.names[i].as_str()));
        }
    }
    for i in 0..spec.names.len() {
        if spec.is_kwargs.get(i).copied().unwrap_or(false) {
            param_set.insert(spec.names[i].as_str());
            varnames.push(Value::string(spec.names[i].as_str()));
        }
    }

    let cellvar_set: HashSet<&str> = fncode
        .own_cell_slots()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    let mut body_locals: Vec<(u32, &str)> = proto
        .local_index
        .iter()
        .filter(|(n, _)| !param_set.contains(n.as_str()) && !cellvar_set.contains(n.as_str()))
        .map(|(n, &slot)| (slot, n.as_str()))
        .collect();
    body_locals.sort_by_key(|(slot, _)| *slot);
    for (_, name) in body_locals {
        varnames.push(Value::string(name));
    }

    match (fncode.is_coroutine, fncode.is_generator) {
        (true, true) => flags |= code_obj::CO_ASYNC_GENERATOR,
        (true, false) => flags |= code_obj::CO_COROUTINE,
        (false, true) => flags |= code_obj::CO_GENERATOR,
        (false, false) => {}
    }

    let mut consts = vec![Value::none()];
    consts.extend(
        crate::bytecode::python_visible_consts(&fncode.consts)
            .filter(|c| !c.is_none())
            .cloned(),
    );
    let names = fncode
        .names
        .iter()
        .map(|s| Value::string(s.as_str()))
        .collect();
    let cellvars = fncode
        .own_cell_slots()
        .iter()
        .map(|s| Value::string(s.name.as_str()))
        .collect();
    let freevars = fncode
        .free_var_slots()
        .iter()
        .map(|s| Value::string(s.name.as_str()))
        .collect();

    let firstlineno = fncode.first_lineno as i64;
    let (lines, positions) =
        crate::interpreter::build_code_lines_and_positions(fncode, firstlineno);
    let linetable = code_obj::encode_linetable(&lines, firstlineno);
    code_obj::CodeBuild {
        name: proto.name.to_string(),
        qualname: proto.qualname.to_string(),
        argcount,
        posonlyargcount,
        kwonlyargcount,
        nlocals: varnames.len() as i64,
        stacksize: fncode.num_regs as i64,
        varnames,
        flags,
        filename: fncode.filename.to_string(),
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
        raw_code: Some(Rc::clone(fncode) as Rc<dyn Any>),
        exec_meta: None,
    }
    .build()
}

fn nested_fncode_objects(co: &Value) -> Vec<Value> {
    if !code_obj::is_code(co) {
        return Vec::new();
    }
    code_obj::with_code_state_ref(co, |cs| {
        cs.raw_code
            .as_ref()
            .and_then(|rc| rc.downcast_ref::<FnCode>())
            .map(|fc| fc.fn_protos.iter().map(build_code_from_proto).collect())
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

fn scan_fncode_events(fncode: &FnCode, varnames: &[String]) -> Vec<Value> {
    let mut stores: Vec<Value> = Vec::new();
    let mut imports: Vec<Value> = Vec::new();

    for insn in &fncode.insns {
        match *insn {
            Insn::SyncModuleGlobal(_, name_idx) | Insn::StoreGlobal(name_idx, _) => {
                if let Some(name) = fncode.names.get(name_idx as usize) {
                    stores.push(Value::tuple(vec![
                        Value::string("store"),
                        Value::tuple(vec![Value::string(name.as_str())]),
                    ]));
                }
            }
            Insn::RecordClassStore(reg) => {
                if let Some(name) = varnames.get(reg as usize) {
                    stores.push(Value::tuple(vec![
                        Value::string("store"),
                        Value::tuple(vec![Value::string(name.as_str())]),
                    ]));
                }
            }
            _ => {}
        }
    }

    let insns = &fncode.insns;
    let mut pc = 0usize;
    while pc < insns.len() {
        let Insn::ImportModule(mod_reg, mod_idx) = insns[pc] else {
            pc += 1;
            continue;
        };
        let Some(raw_mod) = fncode.names.get(mod_idx as usize) else {
            pc += 1;
            continue;
        };
        let raw_mod_str = raw_mod.as_str();

        // Collect any `from ... import ...` attributes or `*` bound from `mod_reg`.
        let mut from_items: Vec<Value> = Vec::new();
        let mut j = pc + 1;
        while j < insns.len() {
            match insns[j] {
                Insn::ImportFromAttr(dst, r, attr_idx) if r == mod_reg => {
                    if let Some(attr) = fncode.names.get(attr_idx as usize) {
                        from_items.push(Value::string(attr.as_str()));
                    }
                    if dst == mod_reg {
                        break;
                    }
                    j += 1;
                }
                Insn::ImportStar(r) if r == mod_reg => {
                    from_items.push(Value::string("*"));
                    break;
                }
                Insn::SyncModuleGlobal(r, _)
                | Insn::StoreGlobal(_, r)
                | Insn::StoreCell(_, r)
                | Insn::RecordClassStore(r)
                    if r != mod_reg =>
                {
                    j += 1;
                }
                Insn::Move(dst, _) if dst != mod_reg => {
                    j += 1;
                }
                _ => break,
            }
        }

        // For `import a.b.c`, PyRust emits `ImportModule(full, "a.b.c")` followed
        // directly by `ImportModule(top, "a")` to bind `a`. Skip the redundant
        // second `ImportModule` so we match CPython's single `IMPORT_NAME`.
        if from_items.is_empty()
            && raw_mod_str.contains('.')
            && let Some(Insn::ImportModule(_, next_idx)) = insns.get(pc + 1)
            && let Some(next_mod) = fncode.names.get(*next_idx as usize)
            && raw_mod_str.split('.').next() == Some(next_mod.as_str())
        {
            pc += 1;
        }

        let level = raw_mod_str.bytes().take_while(|&b| b == b'.').count() as i64;
        let mod_name = &raw_mod_str[level as usize..];
        let fromlist_val = if from_items.is_empty() {
            Value::none()
        } else {
            Value::tuple(from_items)
        };

        if level == 0 {
            imports.push(Value::tuple(vec![
                Value::string("absolute_import"),
                Value::tuple(vec![fromlist_val, Value::string(mod_name)]),
            ]));
        } else {
            imports.push(Value::tuple(vec![
                Value::string("relative_import"),
                Value::tuple(vec![
                    Value::int(level),
                    fromlist_val,
                    Value::string(mod_name),
                ]),
            ]));
        }
        pc += 1;
    }

    stores.extend(imports);
    stores
}

struct ScanOpcodesGen {
    co: Option<Value>,
    pending: VecDeque<Value>,
}

fn scan_opcodes_advance(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut borrowed = state_rc.borrow_mut();
    let Some(st) = borrowed.downcast_mut::<ScanOpcodesGen>() else {
        return Err(PyError::runtime(
            "internal: scan_opcodes state corrupted".to_string(),
        ));
    };
    if let Some(co) = st.co.take() {
        let fncode_events = if code_obj::is_code(&co) {
            code_obj::with_code_state_ref(&co, |cs| {
                if cs.code_bytes.is_empty() || code_obj::is_pyrust_co_code_token(&cs.code_bytes) {
                    let varnames: Vec<String> = match cs.varnames.kind() {
                        ValueKind::Tuple(t) => t
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect(),
                        _ => Vec::new(),
                    };
                    cs.raw_code
                        .as_ref()
                        .and_then(|rc| rc.downcast_ref::<FnCode>())
                        .map(|fc| scan_fncode_events(fc, &varnames))
                } else {
                    None
                }
            })
            .flatten()
        } else {
            None
        };

        if let Some(events) = fncode_events {
            st.pending.extend(events);
        } else {
            // Fall back to `dis._find_store_names` and `dis._find_imports` for
            // CPython bytecode code objects (matches Lib/modulefinder.py:389-395).
            let dis_mod = interp.load_module("dis")?;
            let find_stores = interp.get_attr(&dis_mod, "_find_store_names")?;
            let store_iter = call_pos(interp, find_stores, std::slice::from_ref(&co))?;
            for name in interp.collect_iterable(&store_iter)? {
                st.pending.push_back(Value::tuple(vec![
                    Value::string("store"),
                    Value::tuple(vec![name]),
                ]));
            }
            let find_imports = interp.get_attr(&dis_mod, "_find_imports")?;
            let imp_iter = call_pos(interp, find_imports, std::slice::from_ref(&co))?;
            for triple in interp.collect_iterable(&imp_iter)? {
                let items = interp.unpack_exact_values(&triple, 3)?;
                let name = items[0].clone();
                let level = items[1].clone();
                let fromlist = items[2].clone();
                let is_zero = match level.as_int() {
                    Some(n) => n == 0,
                    None => {
                        let eq = interp.eval_binary(level.clone(), BinaryOp::Eq, Value::int(0))?;
                        interp.truthy_value(&eq)?
                    }
                };
                if is_zero {
                    st.pending.push_back(Value::tuple(vec![
                        Value::string("absolute_import"),
                        Value::tuple(vec![fromlist, name]),
                    ]));
                } else {
                    st.pending.push_back(Value::tuple(vec![
                        Value::string("relative_import"),
                        Value::tuple(vec![level, fromlist, name]),
                    ]));
                }
            }
        }
    }
    Ok(st.pending.pop_front())
}

fn make_scan_opcodes_gen(co: Value) -> Value {
    let state = ScanOpcodesGen {
        co: Some(co),
        pending: VecDeque::new(),
    };
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(state),
        scan_opcodes_advance,
        "generator",
        "generator",
        None,
    )))
}

// ---------------------------------------------------------------------------
// CLI `test()` / `python -m modulefinder`
// ---------------------------------------------------------------------------

fn modulefinder_test(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::bz2::support::{call, method};
    use crate::builtin_modules::cli_support::{is_instance, print, str_of, sys_attr, text};

    let getopt_mod = interp.load_module("getopt")?;
    let getopt_fn = interp.get_attr(&getopt_mod, "getopt")?;
    let getopt_err = interp.get_attr(&getopt_mod, "error")?;

    let argv_val = sys_attr(interp, "argv")?;
    let argv = interp.collect_iterable(&argv_val)?;
    let cli_args = Value::list(argv.into_iter().skip(1).collect());

    let (opts, args) = match try_catch(interp, |interp| {
        call(interp, getopt_fn, &[cli_args, text("dmp:qx:")])
    })? {
        Ok(pair) => {
            let items = interp.collect_iterable(&pair)?;
            let opts = items
                .first()
                .map(|v| interp.collect_iterable(v))
                .transpose()?
                .unwrap_or_default();
            let rest = items
                .get(1)
                .map(|v| interp.collect_iterable(v))
                .transpose()?
                .unwrap_or_default();
            (opts, rest)
        }
        Err(caught) => {
            if is_instance(interp, &caught.exc, &getopt_err)? {
                return caught.handle(interp, |interp, exc| {
                    print(interp, std::slice::from_ref(exc))?;
                    Ok(Value::none())
                });
            }
            return Err(caught.reraise());
        }
    };

    let os_mod = interp.load_module("os")?;
    let pathsep_val = interp.get_attr(&os_mod, "pathsep")?;
    let pathsep = str_of(interp, &pathsep_val)?;

    let mut debug: i64 = 1;
    let mut domods = false;
    let mut addpath: Vec<Value> = Vec::new();
    let mut exclude: Vec<Value> = Vec::new();

    for pair in opts {
        let kv = interp.collect_iterable(&pair)?;
        let opt = kv.first().and_then(Value::as_str).unwrap_or("");
        let arg = kv.get(1).cloned().unwrap_or_else(|| text(""));
        match opt {
            "-d" => debug += 1,
            "-m" => domods = true,
            "-p" => {
                let a_str = str_of(interp, &arg)?;
                for part in a_str.split(&pathsep) {
                    addpath.push(Value::string(part));
                }
            }
            "-q" => debug = 0,
            "-x" => exclude.push(arg),
            _ => {}
        }
    }

    let script = args.first().cloned().unwrap_or_else(|| text("hello.py"));

    let sys_path_val = sys_attr(interp, "path")?;
    let mut path = interp.collect_iterable(&sys_path_val)?;
    let os_path = interp.load_module("os.path")?;
    let script_dir = method(interp, &os_path, "dirname", std::slice::from_ref(&script))?;
    if path.is_empty() {
        path.push(script_dir);
    } else {
        path[0] = script_dir;
    }
    let mut full_path = addpath;
    full_path.extend(path);

    if debug > 1 {
        print(interp, &[text("path:")])?;
        for item in &full_path {
            let r = render_value_repr(interp, item)?;
            print(interp, &[text("   "), Value::string(r)])?;
        }
    }

    let mf_mod = interp.load_module("modulefinder")?;
    let mf_cls = interp.get_attr(&mf_mod, "ModuleFinder")?;
    let mf = call(
        interp,
        mf_cls,
        &[
            Value::list(full_path),
            Value::int(debug),
            Value::list(exclude),
        ],
    )?;

    for arg in args.into_iter().skip(1) {
        let arg_s = str_of(interp, &arg)?;
        if arg_s == "-m" {
            domods = true;
            continue;
        }
        if domods {
            if let Some(stripped) = arg_s.strip_suffix(".*") {
                method(
                    interp,
                    &mf,
                    "import_hook",
                    &[
                        Value::string(stripped),
                        Value::none(),
                        Value::list(vec![text("*")]),
                    ],
                )?;
            } else {
                method(interp, &mf, "import_hook", &[arg])?;
            }
        } else {
            method(interp, &mf, "load_file", &[arg])?;
        }
    }
    method(interp, &mf, "run_script", &[script])?;
    method(interp, &mf, "report", &[])?;
    Ok(mf)
}

/// `python -m modulefinder [options] script`, run by the private `_pyrust_cli`
/// module.
pub(crate) fn run_main(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::bz2::support::call;
    use crate::builtin_modules::cli_support::{print, text};

    let mf_mod = interp.load_module("modulefinder")?;
    let test_fn = interp.get_attr(&mf_mod, "test")?;
    match try_catch(interp, |interp| call(interp, test_fn, &[]))? {
        Ok(_) => Ok(Value::none()),
        Err(caught) => {
            if caught.is("KeyboardInterrupt") {
                return caught.handle(interp, |interp, _| {
                    print(interp, &[text("\n[interrupted]")])?;
                    Ok(Value::none())
                });
            }
            Err(caught.reraise())
        }
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("Find modules used by a script, using introspection."),
        "_SEARCH_ERROR" => Value::int(KIND_SEARCH_ERROR),
        "_PY\x5fSOURCE" => Value::int(KIND_SOURCE),
        "_PY_COMPILED" => Value::int(KIND_COMPILED),
        "_C_EXTENSION" => Value::int(KIND_C_EXTENSION),
        "_PKG_DIRECTORY" => Value::int(KIND_PKG_DIRECTORY),
        "_C_BUILTIN" => Value::int(KIND_C_BUILTIN),
        "_PY_FROZEN" => Value::int(KIND_FROZEN),
        "packagePathMap" => Value::dict(PyDict::default()),
        "replacePackageMap" => Value::dict(PyDict::default()),
    }

    fn AddPackagePath(packagename: PyStr<'_>, path: PyStr<'_>) -> Result<Value> {
        let m = _interp.load_module("modulefinder")?;
        let map = _interp.get_attr(&m, "packagePathMap")?;
        let key = PyKey::str_from(&packagename.0);
        let existing = map.dict_with(|d| d.get(&key).cloned()).flatten();
        match existing {
            Some(list) => {
                list.list_push(Value::string(&path.0))?;
            }
            None => {
                map.dict_insert(key, Value::list(vec![Value::string(&path.0)]))?;
            }
        }
        Ok(Value::none())
    }

    fn ReplacePackage(oldname: PyStr<'_>, newname: PyStr<'_>) -> Result<Value> {
        let m = _interp.load_module("modulefinder")?;
        let map = _interp.get_attr(&m, "replacePackageMap")?;
        map.dict_insert(PyKey::str_from(&oldname.0), Value::string(&newname.0))?;
        Ok(Value::none())
    }

    fn _find_module(
        name: PyStr<'_>,
        #[default(None)] path: Option<PyValue>,
    ) -> Result<Value> {
        let path_val = path.map(|v| v.0).unwrap_or_else(Value::none);
        find_module_helper(_interp, &name.0, &path_val)
    }

    fn test() -> Result<Value> {
        modulefinder_test(_interp)
    }

    class Module {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
            #[default(None)] file: Option<PyValue>,
            #[default(None)] path: Option<PyValue>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "__name__", Value::string(name.0))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "__file__",
                file.map(|v| v.0).unwrap_or_else(Value::none),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "__path__",
                path.map(|v| v.0).unwrap_or_else(Value::none),
            )?;
            _interp.assign_attr(self_val.0.clone(), "__code__", Value::none())?;
            _interp.assign_attr(
                self_val.0.clone(),
                "globalnames",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "starimports",
                Value::dict(PyDict::default()),
            )?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let name = _interp
                .get_attr(self_val.0, "__name__")
                .unwrap_or_else(|_| Value::none());
            let file = _interp
                .get_attr(self_val.0, "__file__")
                .unwrap_or_else(|_| Value::none());
            let path = _interp
                .get_attr(self_val.0, "__path__")
                .unwrap_or_else(|_| Value::none());
            let mut s = format!("Module({}", render_value_repr(_interp, &name)?);
            if !file.is_none() {
                s.push_str(", ");
                s.push_str(&render_value_repr(_interp, &file)?);
            }
            if !path.is_none() {
                s.push_str(", ");
                s.push_str(&render_value_repr(_interp, &path)?);
            }
            s.push(')');
            Ok(Value::string(s))
        }
    }

    class ModuleFinder {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(None)] path: Option<PyValue>,
            #[default(PyIndex::from(0i64))] debug: PyIndex,
            #[default(None)] excludes: Option<PyValue>,
            #[default(None)] replace_paths: Option<PyValue>,
        ) -> Result<Value> {
            let path_val = match path {
                Some(p) if !p.0.is_none() => p.0,
                _ => {
                    let sys_mod = _interp.load_module("sys")?;
                    _interp.get_attr(&sys_mod, "path")?
                }
            };
            let exc_val = match excludes {
                Some(e) if !e.0.is_none() => e.0,
                _ => Value::list(Vec::new()),
            };
            let rep_val = match replace_paths {
                Some(r) if !r.0.is_none() => r.0,
                _ => Value::list(Vec::new()),
            };
            let dbg = debug.expect_i64("ModuleFinder", "debug")?;

            _interp.assign_attr(self_val.0.clone(), "path", path_val)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "modules",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "badmodules",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(self_val.0.clone(), "debug", Value::int(dbg))?;
            _interp.assign_attr(self_val.0.clone(), "indent", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "excludes", exc_val)?;
            _interp.assign_attr(self_val.0.clone(), "replace_paths", rep_val)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "processed_paths",
                Value::list(Vec::new()),
            )?;
            Ok(Value::none())
        }

        fn msg(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
            str: PyValue,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let dbg = _interp.get_attr(self_val.0, "debug")?;
            let show = _interp.eval_binary(level.0, BinaryOp::Le, dbg)?;
            if _interp.truthy_value(&show)? {
                let indent = _interp
                    .get_attr(self_val.0, "indent")?
                    .as_int()
                    .unwrap_or(0)
                    .max(0) as usize;
                for _ in 0..indent {
                    py_print(_interp, &[Value::string("   ")], Some(" "))?;
                }
                py_print(_interp, &[str.0], Some(" "))?;
                for arg in args {
                    let r = render_value_repr(_interp, arg)?;
                    py_print(_interp, &[Value::string(r)], Some(" "))?;
                }
                py_print(_interp, &[], None)?;
            }
            Ok(Value::none())
        }

        fn msgin(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let Some(level) = args.first() else {
                return Err(PyError::named("IndexError", "tuple index out of range"));
            };
            let dbg = _interp.get_attr(self_val.0, "debug")?;
            let show = _interp.eval_binary(level.clone(), BinaryOp::Le, dbg)?;
            if _interp.truthy_value(&show)? {
                let indent = _interp.get_attr(self_val.0, "indent")?;
                let next_indent = _interp.eval_binary(indent, BinaryOp::Add, Value::int(1))?;
                _interp.assign_attr(self_val.0.clone(), "indent", next_indent)?;
                call_method(_interp, self_val.0, "msg", args)?;
            }
            Ok(Value::none())
        }

        fn msgout(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let Some(level) = args.first() else {
                return Err(PyError::named("IndexError", "tuple index out of range"));
            };
            let dbg = _interp.get_attr(self_val.0, "debug")?;
            let show = _interp.eval_binary(level.clone(), BinaryOp::Le, dbg)?;
            if _interp.truthy_value(&show)? {
                let indent = _interp.get_attr(self_val.0, "indent")?;
                let next_indent = _interp.eval_binary(indent, BinaryOp::Sub, Value::int(1))?;
                _interp.assign_attr(self_val.0.clone(), "indent", next_indent)?;
                call_method(_interp, self_val.0, "msg", args)?;
            }
            Ok(Value::none())
        }

        fn run_script(
            #[positional_only] self_val: PyValueRef<'_>,
            pathname: PyValue,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "msg",
                &[Value::int(2), Value::string("run_script"), pathname.0.clone()],
            )?;
            let io_mod = _interp.load_module("io")?;
            let open_code = _interp.get_attr(&io_mod, "open_code")?;
            let fp = call_pos(_interp, open_code, std::slice::from_ref(&pathname.0))?;
            let stuff = Value::tuple(vec![
                Value::string(""),
                Value::string("rb"),
                Value::int(KIND_SOURCE),
            ]);
            let res = call_method(
                _interp,
                self_val.0,
                "load_module",
                &[Value::string("__main__"), fp.clone(), pathname.0, stuff],
            );
            close_fp_best_effort(_interp, &fp);
            res?;
            Ok(Value::none())
        }

        fn load_file(
            #[positional_only] self_val: PyValueRef<'_>,
            pathname: PyValue,
        ) -> Result<Value> {
            let os_path = _interp.load_module("os.path")?;
            let split = call_method(
                _interp,
                &os_path,
                "split",
                std::slice::from_ref(&pathname.0),
            )?;
            let pair = _interp.unpack_exact_values(&split, 2)?;
            let splitext = call_method(
                _interp,
                &os_path,
                "splitext",
                std::slice::from_ref(&pair[1]),
            )?;
            let name_ext = _interp.unpack_exact_values(&splitext, 2)?;
            let io_mod = _interp.load_module("io")?;
            let open_code = _interp.get_attr(&io_mod, "open_code")?;
            let fp = call_pos(_interp, open_code, std::slice::from_ref(&pathname.0))?;
            let stuff = Value::tuple(vec![
                name_ext[1].clone(),
                Value::string("rb"),
                Value::int(KIND_SOURCE),
            ]);
            let res = call_method(
                _interp,
                self_val.0,
                "load_module",
                &[name_ext[0].clone(), fp.clone(), pathname.0, stuff],
            );
            close_fp_best_effort(_interp, &fp);
            res?;
            Ok(Value::none())
        }

        fn import_hook(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(None)] caller: Option<PyValue>,
            #[default(None)] fromlist: Option<PyValue>,
            #[default(PyIndex::from(i64::from(-1)))] level: PyIndex,
        ) -> Result<Value> {
            let lv = level.expect_i64("import_hook", "level")?;
            let caller_val = caller.map(|v| v.0).unwrap_or_else(Value::none);
            let fromlist_val = fromlist.map(|v| v.0).unwrap_or_else(Value::none);
            call_method(
                _interp,
                self_val.0,
                "msg",
                &[
                    Value::int(3),
                    Value::string("import_hook"),
                    name.0.clone(),
                    caller_val.clone(),
                    fromlist_val.clone(),
                    Value::int(lv),
                ],
            )?;
            let parent = call_method_kw(
                _interp,
                self_val.0,
                "determine_parent",
                &[caller_val],
                &[("level", Value::int(lv))],
            )?;
            let qt = call_method(
                _interp,
                self_val.0,
                "find_head_package",
                &[parent, name.0],
            )?;
            let qt_items = _interp.unpack_exact_values(&qt, 2)?;
            let q = qt_items[0].clone();
            let tail = qt_items[1].clone();
            let m = call_method(_interp, self_val.0, "load_tail", &[q.clone(), tail])?;
            if !_interp.truthy_value(&fromlist_val)? {
                return Ok(q);
            }
            let m_path = _interp.get_attr(&m, "__path__")?;
            if _interp.truthy_value(&m_path)? {
                call_method(_interp, self_val.0, "ensure_fromlist", &[m, fromlist_val])?;
            }
            Ok(Value::none())
        }

        fn determine_parent(
            #[positional_only] self_val: PyValueRef<'_>,
            caller: PyValue,
            #[default(PyIndex::from(i64::from(-1)))] level: PyIndex,
        ) -> Result<Value> {
            let mut lv = level.expect_i64("determine_parent", "level")?;
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(4),
                    Value::string("determine_parent"),
                    caller.0.clone(),
                    Value::int(lv),
                ],
            )?;
            if !_interp.truthy_value(&caller.0)? || lv == 0 {
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[Value::int(4), Value::string("determine_parent -> None")],
                )?;
                return Ok(Value::none());
            }
            let pname_val = _interp.get_attr(&caller.0, "__name__")?;
            let pname = py_str(_interp, &pname_val)?;
            let caller_path = _interp.get_attr(&caller.0, "__path__")?;
            let caller_has_path = _interp.truthy_value(&caller_path)?;
            let modules = _interp.get_attr(self_val.0, "modules")?;

            if lv >= 1 {
                if caller_has_path {
                    lv -= 1;
                }
                if lv == 0 {
                    let parent = py_getitem(_interp, &modules, Value::string(pname.as_str()))?;
                    if !py_is_same(&parent, &caller.0) {
                        return Err(PyError::named("AssertionError", ""));
                    }
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[
                            Value::int(4),
                            Value::string("determine_parent ->"),
                            parent.clone(),
                        ],
                    )?;
                    return Ok(parent);
                }
                let dot_count = pname.matches('.').count() as i64;
                if dot_count < lv {
                    return Err(PyError::named("ImportError", "relative importpath too deep"));
                }
                let parts: Vec<&str> = pname.split('.').collect();
                let new_pname = parts[..parts.len() - lv as usize].join(".");
                let parent = py_getitem(_interp, &modules, Value::string(new_pname.as_str()))?;
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[
                        Value::int(4),
                        Value::string("determine_parent ->"),
                        parent.clone(),
                    ],
                )?;
                return Ok(parent);
            }
            if caller_has_path {
                let parent = py_getitem(_interp, &modules, Value::string(pname.as_str()))?;
                if !py_is_same(&caller.0, &parent) {
                    return Err(PyError::named("AssertionError", ""));
                }
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[
                        Value::int(4),
                        Value::string("determine_parent ->"),
                        parent.clone(),
                    ],
                )?;
                return Ok(parent);
            }
            if let Some(dot_idx) = pname.rfind('.') {
                let parent_name = &pname[..dot_idx];
                let parent = py_getitem(_interp, &modules, Value::string(parent_name))?;
                let actual_name = py_attr_str(_interp, &parent, "__name__")?;
                if actual_name != parent_name {
                    return Err(PyError::named("AssertionError", ""));
                }
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[
                        Value::int(4),
                        Value::string("determine_parent ->"),
                        parent.clone(),
                    ],
                )?;
                return Ok(parent);
            }
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[Value::int(4), Value::string("determine_parent -> None")],
            )?;
            Ok(Value::none())
        }

        fn find_head_package(
            #[positional_only] self_val: PyValueRef<'_>,
            parent: PyValue,
            name: PyStr<'_>,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(4),
                    Value::string("find_head_package"),
                    parent.0.clone(),
                    Value::string(&*name.0),
                ],
            )?;
            let (head, tail) = match name.0.find('.') {
                Some(i) => (&name.0[..i], &name.0[i + 1..]),
                None => (&*name.0, ""),
            };
            let parent_truthy = _interp.truthy_value(&parent.0)?;
            let mut qname = if parent_truthy {
                let pname = py_attr_str(_interp, &parent.0, "__name__")?;
                format!("{pname}.{head}")
            } else {
                head.to_string()
            };
            let q = call_method(
                _interp,
                self_val.0,
                "import_module",
                &[
                    Value::string(head),
                    Value::string(qname.as_str()),
                    parent.0.clone(),
                ],
            )?;
            if _interp.truthy_value(&q)? {
                let ret = Value::tuple(vec![q, Value::string(tail)]);
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[
                        Value::int(4),
                        Value::string("find_head_package ->"),
                        ret.clone(),
                    ],
                )?;
                return Ok(ret);
            }
            if parent_truthy {
                qname = head.to_string();
                let q = call_method(
                    _interp,
                    self_val.0,
                    "import_module",
                    &[
                        Value::string(head),
                        Value::string(qname.as_str()),
                        Value::none(),
                    ],
                )?;
                if _interp.truthy_value(&q)? {
                    let ret = Value::tuple(vec![q, Value::string(tail)]);
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[
                            Value::int(4),
                            Value::string("find_head_package ->"),
                            ret.clone(),
                        ],
                    )?;
                    return Ok(ret);
                }
            }
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[
                    Value::int(4),
                    Value::string("raise ImportError: No module named"),
                    Value::string(qname.as_str()),
                ],
            )?;
            Err(PyError::named("ImportError", format!("No module named {qname}")))
        }

        fn load_tail(
            #[positional_only] self_val: PyValueRef<'_>,
            q: PyValue,
            tail: PyStr<'_>,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(4),
                    Value::string("load_tail"),
                    q.0.clone(),
                    Value::string(&*tail.0),
                ],
            )?;
            let mut m = q.0;
            let mut rem: &str = &tail.0;
            while !rem.is_empty() {
                let (head, next_rem) = match rem.find('.') {
                    Some(i) => (&rem[..i], &rem[i + 1..]),
                    None => (rem, ""),
                };
                rem = next_rem;
                let cur_name = py_attr_str(_interp, &m, "__name__")?;
                let mname = format!("{cur_name}.{head}");
                m = call_method(
                    _interp,
                    self_val.0,
                    "import_module",
                    &[Value::string(head), Value::string(mname.as_str()), m],
                )?;
                if !_interp.truthy_value(&m)? {
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[
                            Value::int(4),
                            Value::string("raise ImportError: No module named"),
                            Value::string(mname.as_str()),
                        ],
                    )?;
                    return Err(PyError::named(
                        "ImportError",
                        format!("No module named {mname}"),
                    ));
                }
            }
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[Value::int(4), Value::string("load_tail ->"), m.clone()],
            )?;
            Ok(m)
        }

        fn ensure_fromlist(
            #[positional_only] self_val: PyValueRef<'_>,
            m: PyValue,
            fromlist: PyValue,
            #[default(PyIndex::from(0i64))] recursive: PyIndex,
        ) -> Result<Value> {
            let rec = recursive.expect_i64("ensure_fromlist", "recursive")?;
            call_method(
                _interp,
                self_val.0,
                "msg",
                &[
                    Value::int(4),
                    Value::string("ensure_fromlist"),
                    m.0.clone(),
                    fromlist.0.clone(),
                    Value::int(rec),
                ],
            )?;
            let items = _interp.collect_iterable(&fromlist.0)?;
            for sub in items {
                let sub_str = py_str(_interp, &sub)?;
                if sub_str == "*" {
                    if rec == 0 {
                        let all = call_method(
                            _interp,
                            self_val.0,
                            "find_all_submodules",
                            std::slice::from_ref(&m.0),
                        )?;
                        if _interp.truthy_value(&all)? {
                            call_method(
                                _interp,
                                self_val.0,
                                "ensure_fromlist",
                                &[m.0.clone(), all, Value::int(1)],
                            )?;
                        }
                    }
                } else if !py_hasattr(_interp, &m.0, &sub)? {
                    let m_name = py_attr_str(_interp, &m.0, "__name__")?;
                    let subname = format!("{m_name}.{sub_str}");
                    let submod = call_method(
                        _interp,
                        self_val.0,
                        "import_module",
                        &[sub, Value::string(subname.as_str()), m.0.clone()],
                    )?;
                    if !_interp.truthy_value(&submod)? {
                        return Err(PyError::named(
                            "ImportError",
                            format!("No module named {subname}"),
                        ));
                    }
                }
            }
            Ok(Value::none())
        }

        fn find_all_submodules(
            #[positional_only] self_val: PyValueRef<'_>,
            m: PyValue,
        ) -> Result<Value> {
            let m_path = _interp.get_attr(&m.0, "__path__")?;
            if !_interp.truthy_value(&m_path)? {
                return Ok(Value::none());
            }
            let mach = _interp.load_module("importlib.machinery")?;
            let mut suffixes: Vec<String> = Vec::new();
            for attr in ["EXTENSION_SUFFIXES", "SOURCE_SUFFIXES", "BYTECODE_SUFFIXES"] {
                let val = _interp.get_attr(&mach, attr)?;
                for s in _interp.collect_iterable(&val)? {
                    if let Some(st) = s.as_str() {
                        suffixes.push(st.to_string());
                    }
                }
            }
            let os_mod = _interp.load_module("os")?;
            let listdir = _interp.get_attr(&os_mod, "listdir")?;
            let modules_dict = Value::dict(PyDict::default());
            for dir in _interp.collect_iterable(&m_path)? {
                let names_res = try_catch(_interp, |interp| {
                    call_pos(interp, listdir.clone(), std::slice::from_ref(&dir))
                })?;
                let names = match names_res {
                    Ok(v) => _interp.collect_iterable(&v)?,
                    Err(caught) => {
                        if caught.is("OSError") {
                            caught.handle(_interp, |interp, _| {
                                call_method(
                                    interp,
                                    self_val.0,
                                    "msg",
                                    &[
                                        Value::int(2),
                                        Value::string("can't list directory"),
                                        dir.clone(),
                                    ],
                                )
                            })?;
                            continue;
                        }
                        return Err(caught.reraise());
                    }
                };
                for name_val in names {
                    let name = py_str(_interp, &name_val)?;
                    let mut found_mod: Option<&str> = None;
                    for suff in &suffixes {
                        if let Some(stem) = name.strip_suffix(suff.as_str()) {
                            found_mod = Some(stem);
                            break;
                        }
                    }
                    if let Some(mod_name) = found_mod
                        && !mod_name.is_empty()
                        && mod_name != "__init__"
                    {
                        modules_dict.dict_insert(
                            PyKey::str_from(mod_name),
                            Value::string(mod_name),
                        )?;
                    }
                }
            }
            call_method(_interp, &modules_dict, "keys", &[])
        }

        fn import_module(
            #[positional_only] self_val: PyValueRef<'_>,
            partname: PyValue,
            fqname: PyValue,
            parent: PyValue,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(3),
                    Value::string("import_module"),
                    partname.0.clone(),
                    fqname.0.clone(),
                    parent.0.clone(),
                ],
            )?;
            let modules = _interp.get_attr(self_val.0, "modules")?;
            let existing = try_catch(_interp, |interp| {
                py_getitem(interp, &modules, fqname.0.clone())
            })?;
            match existing {
                Ok(m) => {
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[Value::int(3), Value::string("import_module ->"), m.clone()],
                    )?;
                    return Ok(m);
                }
                Err(caught) => {
                    if caught.is("KeyError") {
                        caught.handle(_interp, |_, _| Ok(Value::none()))?;
                    } else {
                        return Err(caught.reraise());
                    }
                }
            }
            let badmodules = _interp.get_attr(self_val.0, "badmodules")?;
            if py_contains(_interp, &badmodules, &fqname.0)? {
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[Value::int(3), Value::string("import_module -> None")],
                )?;
                return Ok(Value::none());
            }
            let parent_truthy = _interp.truthy_value(&parent.0)?;
            let search_path = if parent_truthy {
                let pp = _interp.get_attr(&parent.0, "__path__")?;
                if pp.is_none() {
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[Value::int(3), Value::string("import_module -> None")],
                    )?;
                    return Ok(Value::none());
                }
                pp
            } else {
                parent.0.clone()
            };

            let found = try_catch(_interp, |interp| {
                call_method(
                    interp,
                    self_val.0,
                    "find_module",
                    &[partname.0.clone(), search_path, parent.0.clone()],
                )
            })?;
            let (fp, pathname, stuff) = match found {
                Ok(triple) => {
                    let items = _interp.unpack_exact_values(&triple, 3)?;
                    (items[0].clone(), items[1].clone(), items[2].clone())
                }
                Err(caught) => {
                    if caught.is("ImportError") {
                        caught.handle(_interp, |interp, _| {
                            call_method(
                                interp,
                                self_val.0,
                                "msgout",
                                &[
                                    Value::int(3),
                                    Value::string("import_module ->"),
                                    Value::none(),
                                ],
                            )
                        })?;
                        return Ok(Value::none());
                    }
                    return Err(caught.reraise());
                }
            };

            let load_res = call_method(
                _interp,
                self_val.0,
                "load_module",
                &[fqname.0, fp.clone(), pathname, stuff],
            );
            close_fp_best_effort(_interp, &fp);
            let m = load_res?;

            if parent_truthy {
                let part_str = py_str(_interp, &partname.0)?;
                _interp.assign_attr(parent.0, &part_str, m.clone())?;
            }
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[Value::int(3), Value::string("import_module ->"), m.clone()],
            )?;
            Ok(m)
        }

        fn load_module(
            #[positional_only] self_val: PyValueRef<'_>,
            fqname: PyValue,
            fp: PyValue,
            pathname: PyValue,
            file_info: PyValue,
        ) -> Result<Value> {
            let info_items = _interp.unpack_exact_values(&file_info.0, 3)?;
            let mod_type = info_items[2].clone();
            let fp_label = if _interp.truthy_value(&fp.0)? {
                Value::string("fp")
            } else {
                fp.0.clone()
            };
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(2),
                    Value::string("load_module"),
                    fqname.0.clone(),
                    fp_label,
                    pathname.0.clone(),
                ],
            )?;

            let kind = mod_type.as_int().unwrap_or(KIND_SEARCH_ERROR);
            if kind == KIND_PKG_DIRECTORY {
                let m = call_method(
                    _interp,
                    self_val.0,
                    "load_package",
                    &[fqname.0, pathname.0],
                )?;
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[Value::int(2), Value::string("load_module ->"), m.clone()],
                )?;
                return Ok(m);
            }

            let co = if kind == KIND_SOURCE {
                let src = call_method(_interp, &fp.0, "read", &[])?;
                call_pos(
                    _interp,
                    Value::builtin_function("compile"),
                    &[src, pathname.0.clone(), Value::string("exec")],
                )?
            } else if kind == KIND_COMPILED {
                let data = call_method(_interp, &fp.0, "read", &[])?;
                if let Ok(be) = _interp.load_module("importlib._bootstrap_external")
                    && let Ok(classify) = _interp.get_attr(&be, "_classify_pyc")
                {
                    let res = try_catch(_interp, |interp| {
                        call_pos(
                            interp,
                            classify,
                            &[
                                data.clone(),
                                fqname.0.clone(),
                                Value::dict(PyDict::default()),
                            ],
                        )
                    })?;
                    if let Err(caught) = res {
                        if caught.is("ImportError") {
                            return Err(caught.handle_then_reraise(_interp, |interp, exc| {
                                let s = py_str(interp, exc)?;
                                call_method(
                                    interp,
                                    self_val.0,
                                    "msgout",
                                    &[
                                        Value::int(2),
                                        Value::string(format!("raise ImportError: {s}")),
                                        pathname.0.clone(),
                                    ],
                                )?;
                                Ok(())
                            }));
                        }
                        return Err(caught.reraise());
                    }
                }
                let mv = call_pos(_interp, Value::builtin_function("memoryview"), &[data])?;
                let slice = crate::interpreter::make_slice_value(Some(Value::int(16)), None, None);
                let payload = py_getitem(_interp, &mv, slice)?;
                let marshal_mod = _interp.load_module("marshal")?;
                call_method(_interp, &marshal_mod, "loads", &[payload])?
            } else {
                Value::none()
            };

            let m = call_method(_interp, self_val.0, "add_module", &[fqname.0])?;
            _interp.assign_attr(m.clone(), "__file__", pathname.0)?;
            if _interp.truthy_value(&co)? {
                let replace_paths = _interp.get_attr(self_val.0, "replace_paths")?;
                let co = if _interp.truthy_value(&replace_paths)? {
                    call_method(_interp, self_val.0, "replace_paths_in_code", &[co])?
                } else {
                    co
                };
                _interp.assign_attr(m.clone(), "__code__", co.clone())?;
                call_method(_interp, self_val.0, "scan_code", &[co, m.clone()])?;
            }
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[Value::int(2), Value::string("load_module ->"), m.clone()],
            )?;
            Ok(m)
        }

        fn _add_badmodule(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            caller: PyValue,
        ) -> Result<Value> {
            let bad = _interp.get_attr(self_val.0, "badmodules")?;
            if !py_contains(_interp, &bad, &name.0)? {
                py_setitem(_interp, &bad, name.0.clone(), Value::dict(PyDict::default()))?;
            }
            let entry = py_getitem(_interp, &bad, name.0)?;
            let caller_key = if _interp.truthy_value(&caller.0)? {
                _interp.get_attr(&caller.0, "__name__")?
            } else {
                Value::string("-")
            };
            py_setitem(_interp, &entry, caller_key, Value::int(1))?;
            Ok(Value::none())
        }

        fn _safe_import_hook(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            caller: PyValue,
            fromlist: PyValue,
            #[default(PyIndex::from(i64::from(-1)))] level: PyIndex,
        ) -> Result<Value> {
            let lv = level.expect_i64("_safe_import_hook", "level")?;
            let bad = _interp.get_attr(self_val.0, "badmodules")?;
            if py_contains(_interp, &bad, &name.0)? {
                call_method(
                    _interp,
                    self_val.0,
                    "_add_badmodule",
                    &[name.0, caller.0],
                )?;
                return Ok(Value::none());
            }
            let first_res = try_catch(_interp, |interp| {
                call_method_kw(
                    interp,
                    self_val.0,
                    "import_hook",
                    &[name.0.clone(), caller.0.clone()],
                    &[("level", Value::int(lv))],
                )
            })?;
            match first_res {
                Err(caught) => {
                    if caught.is("ImportError") {
                        caught.handle(_interp, |interp, exc| {
                            let s = py_str(interp, exc)?;
                            call_method(
                                interp,
                                self_val.0,
                                "msg",
                                &[Value::int(2), Value::string("ImportError:"), Value::string(s)],
                            )?;
                            call_method(
                                interp,
                                self_val.0,
                                "_add_badmodule",
                                &[name.0.clone(), caller.0.clone()],
                            )
                        })?;
                        return Ok(Value::none());
                    }
                    if caught.is("SyntaxError") {
                        caught.handle(_interp, |interp, exc| {
                            let s = py_str(interp, exc)?;
                            call_method(
                                interp,
                                self_val.0,
                                "msg",
                                &[Value::int(2), Value::string("SyntaxError:"), Value::string(s)],
                            )?;
                            call_method(
                                interp,
                                self_val.0,
                                "_add_badmodule",
                                &[name.0.clone(), caller.0.clone()],
                            )
                        })?;
                        return Ok(Value::none());
                    }
                    return Err(caught.reraise());
                }
                Ok(_) => {
                    if _interp.truthy_value(&fromlist.0)? {
                        let base_name = py_str(_interp, &name.0)?;
                        for sub in _interp.collect_iterable(&fromlist.0)? {
                            let sub_str = py_str(_interp, &sub)?;
                            let fullname = Value::string(format!("{base_name}.{sub_str}"));
                            let bad = _interp.get_attr(self_val.0, "badmodules")?;
                            if py_contains(_interp, &bad, &fullname)? {
                                call_method(
                                    _interp,
                                    self_val.0,
                                    "_add_badmodule",
                                    &[fullname, caller.0.clone()],
                                )?;
                                continue;
                            }
                            let sub_res = try_catch(_interp, |interp| {
                                call_method_kw(
                                    interp,
                                    self_val.0,
                                    "import_hook",
                                    &[
                                        name.0.clone(),
                                        caller.0.clone(),
                                        Value::list(vec![sub.clone()]),
                                    ],
                                    &[("level", Value::int(lv))],
                                )
                            })?;
                            if let Err(caught) = sub_res {
                                if caught.is("ImportError") {
                                    caught.handle(_interp, |interp, exc| {
                                        let s = py_str(interp, exc)?;
                                        call_method(
                                            interp,
                                            self_val.0,
                                            "msg",
                                            &[
                                                Value::int(2),
                                                Value::string("ImportError:"),
                                                Value::string(s),
                                            ],
                                        )?;
                                        call_method(
                                            interp,
                                            self_val.0,
                                            "_add_badmodule",
                                            &[fullname.clone(), caller.0.clone()],
                                        )
                                    })?;
                                } else {
                                    return Err(caught.reraise());
                                }
                            }
                        }
                    }
                }
            }
            Ok(Value::none())
        }

        fn scan_opcodes(
            #[positional_only] _self_val: PyValueRef<'_>,
            co: PyValue,
        ) -> Result<Value> {
            Ok(make_scan_opcodes_gen(co.0))
        }

        fn scan_code(
            #[positional_only] self_val: PyValueRef<'_>,
            co: PyValue,
            m: PyValue,
        ) -> Result<Value> {
            let _code = _interp.get_attr(&co.0, "co_code")?;
            let scanner = _interp.get_attr(self_val.0, "scan_opcodes")?;
            let events_iter = call_pos(_interp, scanner, std::slice::from_ref(&co.0))?;
            let events = _interp.collect_iterable(&events_iter)?;

            for item in events {
                let pair = _interp.unpack_exact_values(&item, 2)?;
                let what = py_str(_interp, &pair[0])?;
                let args = &pair[1];
                match what.as_str() {
                    "store" => {
                        let unpacked = _interp.unpack_exact_values(args, 1)?;
                        let gdict = _interp.get_attr(&m.0, "globalnames")?;
                        py_setitem(_interp, &gdict, unpacked[0].clone(), Value::int(1))?;
                    }
                    "absolute_import" => {
                        let unpacked = _interp.unpack_exact_values(args, 2)?;
                        let fromlist_orig = unpacked[0].clone();
                        let name_val = unpacked[1].clone();
                        let mut have_star = false;
                        let filtered_fromlist = if !fromlist_orig.is_none() {
                            let mut kept = Vec::new();
                            for f in _interp.collect_iterable(&fromlist_orig)? {
                                if f.as_str() == Some("*") {
                                    have_star = true;
                                } else {
                                    kept.push(f);
                                }
                            }
                            Value::list(kept)
                        } else {
                            Value::none()
                        };
                        call_method_kw(
                            _interp,
                            self_val.0,
                            "_safe_import_hook",
                            &[name_val.clone(), m.0.clone(), filtered_fromlist],
                            &[("level", Value::int(0))],
                        )?;
                        if have_star {
                            let modules = _interp.get_attr(self_val.0, "modules")?;
                            let name_str = py_str(_interp, &name_val)?;
                            let mut mm = Value::none();
                            let m_path = _interp.get_attr(&m.0, "__path__")?;
                            if _interp.truthy_value(&m_path)? {
                                let m_name = py_attr_str(_interp, &m.0, "__name__")?;
                                let full = Value::string(format!("{m_name}.{name_str}"));
                                mm = call_method(_interp, &modules, "get", &[full])?;
                            }
                            if mm.is_none() {
                                mm = call_method(
                                    _interp,
                                    &modules,
                                    "get",
                                    std::slice::from_ref(&name_val),
                                )?;
                            }
                            let starimports = _interp.get_attr(&m.0, "starimports")?;
                            if !mm.is_none() {
                                let m_globals = _interp.get_attr(&m.0, "globalnames")?;
                                let mm_globals = _interp.get_attr(&mm, "globalnames")?;
                                call_method(_interp, &m_globals, "update", &[mm_globals])?;
                                let mm_stars = _interp.get_attr(&mm, "starimports")?;
                                call_method(_interp, &starimports, "update", &[mm_stars])?;
                                let mm_code = _interp.get_attr(&mm, "__code__")?;
                                if mm_code.is_none() {
                                    py_setitem(_interp, &starimports, name_val, Value::int(1))?;
                                }
                            } else {
                                py_setitem(_interp, &starimports, name_val, Value::int(1))?;
                            }
                        }
                    }
                    "relative_import" => {
                        let unpacked = _interp.unpack_exact_values(args, 3)?;
                        let level_val = unpacked[0].clone();
                        let fromlist_val = unpacked[1].clone();
                        let name_val = unpacked[2].clone();
                        if _interp.truthy_value(&name_val)? {
                            call_method_kw(
                                _interp,
                                self_val.0,
                                "_safe_import_hook",
                                &[name_val, m.0.clone(), fromlist_val],
                                &[("level", level_val)],
                            )?;
                        } else {
                            let parent = call_method_kw(
                                _interp,
                                self_val.0,
                                "determine_parent",
                                std::slice::from_ref(&m.0),
                                &[("level", level_val)],
                            )?;
                            let parent_name = _interp.get_attr(&parent, "__name__")?;
                            call_method_kw(
                                _interp,
                                self_val.0,
                                "_safe_import_hook",
                                &[parent_name, Value::none(), fromlist_val],
                                &[("level", Value::int(0))],
                            )?;
                        }
                    }
                    _ => {
                        return Err(PyError::named("RuntimeError", what));
                    }
                }
            }

            let co_type = py_type(_interp, &co.0)?;
            let co_consts = _interp.get_attr(&co.0, "co_consts")?;
            for c in _interp.collect_iterable(&co_consts)? {
                if py_isinstance(_interp, &c, &co_type)? {
                    call_method(_interp, self_val.0, "scan_code", &[c, m.0.clone()])?;
                }
            }
            for nested in nested_fncode_objects(&co.0) {
                call_method(_interp, self_val.0, "scan_code", &[nested, m.0.clone()])?;
            }
            Ok(Value::none())
        }

        fn load_package(
            #[positional_only] self_val: PyValueRef<'_>,
            fqname: PyValue,
            pathname: PyValue,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "msgin",
                &[
                    Value::int(2),
                    Value::string("load_package"),
                    fqname.0.clone(),
                    pathname.0.clone(),
                ],
            )?;
            let mf_mod = _interp.load_module("modulefinder")?;
            let rep_map = _interp.get_attr(&mf_mod, "replacePackageMap")?;
            let newname = call_method(_interp, &rep_map, "get", std::slice::from_ref(&fqname.0))?;
            let eff_fqname = if _interp.truthy_value(&newname)? {
                newname
            } else {
                fqname.0
            };
            let m = call_method(
                _interp,
                self_val.0,
                "add_module",
                std::slice::from_ref(&eff_fqname),
            )?;
            _interp.assign_attr(m.clone(), "__file__", pathname.0.clone())?;
            let pkg_map = _interp.get_attr(&mf_mod, "packagePathMap")?;
            let extra_paths = call_method(
                _interp,
                &pkg_map,
                "get",
                &[eff_fqname.clone(), Value::list(Vec::new())],
            )?;
            let mut m_path_items = vec![pathname.0];
            m_path_items.extend(_interp.collect_iterable(&extra_paths)?);
            let m_path = Value::list(m_path_items);
            _interp.assign_attr(m.clone(), "__path__", m_path.clone())?;

            let found = call_method(
                _interp,
                self_val.0,
                "find_module",
                &[Value::string("__init__"), m_path],
            )?;
            let items = _interp.unpack_exact_values(&found, 3)?;
            let fp = items[0].clone();
            let buf = items[1].clone();
            let stuff = items[2].clone();
            let res = call_method(
                _interp,
                self_val.0,
                "load_module",
                &[eff_fqname, fp.clone(), buf, stuff],
            );
            close_fp_best_effort(_interp, &fp);
            res?;
            call_method(
                _interp,
                self_val.0,
                "msgout",
                &[Value::int(2), Value::string("load_package ->"), m.clone()],
            )?;
            Ok(m)
        }

        fn add_module(
            #[positional_only] self_val: PyValueRef<'_>,
            fqname: PyValue,
        ) -> Result<Value> {
            let modules = _interp.get_attr(self_val.0, "modules")?;
            if py_contains(_interp, &modules, &fqname.0)? {
                return py_getitem(_interp, &modules, fqname.0);
            }
            let mf_mod = _interp.load_module("modulefinder")?;
            let mod_cls = _interp.get_attr(&mf_mod, "Module")?;
            let m = call_pos(_interp, mod_cls, std::slice::from_ref(&fqname.0))?;
            py_setitem(_interp, &modules, fqname.0, m.clone())?;
            Ok(m)
        }

        fn find_module(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
            path: PyValue,
            #[default(None)] parent: Option<PyValue>,
        ) -> Result<Value> {
            let parent_val = parent.map(|v| v.0).unwrap_or_else(Value::none);
            let fullname = if !parent_val.is_none() {
                let pname = py_attr_str(_interp, &parent_val, "__name__")?;
                format!("{pname}.{}", &*name.0)
            } else {
                name.0.to_string()
            };
            let excludes = _interp.get_attr(self_val.0, "excludes")?;
            if py_contains(_interp, &excludes, &Value::string(fullname.as_str()))? {
                call_method(
                    _interp,
                    self_val.0,
                    "msgout",
                    &[
                        Value::int(3),
                        Value::string("find_module -> Excluded"),
                        Value::string(fullname.as_str()),
                    ],
                )?;
                return Err(PyError::named("ImportError", name.0.to_string()));
            }
            let search_path = if path.0.is_none() {
                let sys_mod = _interp.load_module("sys")?;
                let builtin_names = _interp.get_attr(&sys_mod, "builtin_module_names")?;
                if py_contains(_interp, &builtin_names, &Value::string(&*name.0))? {
                    return Ok(Value::tuple(vec![
                        Value::none(),
                        Value::none(),
                        Value::tuple(vec![
                            Value::string(""),
                            Value::string(""),
                            Value::int(KIND_C_BUILTIN),
                        ]),
                    ]));
                }
                _interp.get_attr(self_val.0, "path")?
            } else {
                path.0
            };
            let mf_mod = _interp.load_module("modulefinder")?;
            let find_fn = _interp.get_attr(&mf_mod, "_find_module")?;
            call_pos(_interp, find_fn, &[Value::string(&*name.0), search_path])
        }

        fn report(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            py_print(_interp, &[], None)?;
            py_print(
                _interp,
                &[Value::string(format!("  {:<25} {}", "Name", "File"))],
                None,
            )?;
            py_print(
                _interp,
                &[Value::string(format!("  {:<25} {}", "----", "----"))],
                None,
            )?;
            let modules = _interp.get_attr(self_val.0, "modules")?;
            let keys_view = call_method(_interp, &modules, "keys", &[])?;
            let sorted_keys = call_pos(
                _interp,
                Value::builtin_function("sorted"),
                &[keys_view],
            )?;
            for key in _interp.collect_iterable(&sorted_keys)? {
                let m = py_getitem(_interp, &modules, key.clone())?;
                let m_path = _interp.get_attr(&m, "__path__")?;
                let kind = if _interp.truthy_value(&m_path)? {
                    "P"
                } else {
                    "m"
                };
                let key_str = py_str(_interp, &key)?;
                let m_file = _interp.get_attr(&m, "__file__")?;
                let file_str = if _interp.truthy_value(&m_file)? {
                    py_str(_interp, &m_file)?
                } else {
                    String::new()
                };
                py_print(_interp, &[Value::string(kind)], Some(" "))?;
                py_print(
                    _interp,
                    &[Value::string(format!("{key_str:<25}")), Value::string(file_str)],
                    None,
                )?;
            }

            let pair = call_method(_interp, self_val.0, "any_missing_maybe", &[])?;
            let unpacked = _interp.unpack_exact_values(&pair, 2)?;
            let missing = _interp.collect_iterable(&unpacked[0])?;
            let maybe = _interp.collect_iterable(&unpacked[1])?;
            let bad = _interp.get_attr(self_val.0, "badmodules")?;

            if !missing.is_empty() {
                py_print(_interp, &[], None)?;
                py_print(_interp, &[Value::string("Missing modules:")], None)?;
                for name in missing {
                    let callers_dict = py_getitem(_interp, &bad, name.clone())?;
                    let callers_keys = call_method(_interp, &callers_dict, "keys", &[])?;
                    let sorted = call_pos(
                        _interp,
                        Value::builtin_function("sorted"),
                        &[callers_keys],
                    )?;
                    let mods: Vec<String> = _interp
                        .collect_iterable(&sorted)?
                        .into_iter()
                        .map(|v| py_str(_interp, &v))
                        .collect::<Result<Vec<_>>>()?;
                    py_print(
                        _interp,
                        &[
                            Value::string("?"),
                            name,
                            Value::string("imported from"),
                            Value::string(mods.join(", ")),
                        ],
                        None,
                    )?;
                }
            }
            if !maybe.is_empty() {
                py_print(_interp, &[], None)?;
                py_print(
                    _interp,
                    &[Value::string(
                        "Submodules that appear to be missing, but could also be",
                    )],
                    Some(" "),
                )?;
                py_print(
                    _interp,
                    &[Value::string("global names in the parent package:")],
                    None,
                )?;
                for name in maybe {
                    let callers_dict = py_getitem(_interp, &bad, name.clone())?;
                    let callers_keys = call_method(_interp, &callers_dict, "keys", &[])?;
                    let sorted = call_pos(
                        _interp,
                        Value::builtin_function("sorted"),
                        &[callers_keys],
                    )?;
                    let mods: Vec<String> = _interp
                        .collect_iterable(&sorted)?
                        .into_iter()
                        .map(|v| py_str(_interp, &v))
                        .collect::<Result<Vec<_>>>()?;
                    py_print(
                        _interp,
                        &[
                            Value::string("?"),
                            name,
                            Value::string("imported from"),
                            Value::string(mods.join(", ")),
                        ],
                        None,
                    )?;
                }
            }
            Ok(Value::none())
        }

        fn any_missing(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let pair = call_method(_interp, self_val.0, "any_missing_maybe", &[])?;
            let unpacked = _interp.unpack_exact_values(&pair, 2)?;
            _interp.eval_binary(unpacked[0].clone(), BinaryOp::Add, unpacked[1].clone())
        }

        fn any_missing_maybe(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let bad = _interp.get_attr(self_val.0, "badmodules")?;
            let excludes = _interp.get_attr(self_val.0, "excludes")?;
            let modules = _interp.get_attr(self_val.0, "modules")?;

            let mut missing: Vec<String> = Vec::new();
            let mut maybe: Vec<String> = Vec::new();

            for name_val in _interp.collect_iterable(&bad)? {
                if py_contains(_interp, &excludes, &name_val)? {
                    continue;
                }
                let name = py_str(_interp, &name_val)?;
                let Some((pkgname, subname)) = name.rsplit_once('.') else {
                    missing.push(name);
                    continue;
                };
                let pkg = call_method(_interp, &modules, "get", &[Value::string(pkgname)])?;
                if !pkg.is_none() {
                    let bad_callers = py_getitem(_interp, &bad, name_val.clone())?;
                    let pkg_in_bad = py_contains(_interp, &bad_callers, &Value::string(pkgname))?;
                    if pkg_in_bad {
                        missing.push(name);
                    } else {
                        let globals = _interp.get_attr(&pkg, "globalnames")?;
                        if py_contains(_interp, &globals, &Value::string(subname))? {
                            // Definitely a global in the package.
                        } else {
                            let stars = _interp.get_attr(&pkg, "starimports")?;
                            if _interp.truthy_value(&stars)? {
                                maybe.push(name);
                            } else {
                                missing.push(name);
                            }
                        }
                    }
                } else {
                    missing.push(name);
                }
            }

            missing.sort();
            maybe.sort();
            Ok(Value::tuple(vec![
                Value::list(missing.into_iter().map(Value::string).collect()),
                Value::list(maybe.into_iter().map(Value::string).collect()),
            ]))
        }

        fn replace_paths_in_code(
            #[positional_only] self_val: PyValueRef<'_>,
            co: PyValue,
        ) -> Result<Value> {
            let os_path = _interp.load_module("os.path")?;
            let co_filename = _interp.get_attr(&co.0, "co_filename")?;
            let orig_val = call_method(_interp, &os_path, "normpath", &[co_filename])?;
            let original_filename = py_str(_interp, &orig_val)?;
            let mut new_filename = original_filename.clone();

            let replace_paths = _interp.get_attr(self_val.0, "replace_paths")?;
            for entry in _interp.collect_iterable(&replace_paths)? {
                let pair = _interp.unpack_exact_values(&entry, 2)?;
                let f = py_str(_interp, &pair[0])?;
                let r = py_str(_interp, &pair[1])?;
                if let Some(rest) = original_filename.strip_prefix(&f) {
                    new_filename = format!("{r}{rest}");
                    break;
                }
            }

            let dbg = _interp.get_attr(self_val.0, "debug")?;
            let processed = _interp.get_attr(self_val.0, "processed_paths")?;
            if _interp.truthy_value(&dbg)?
                && !py_contains(_interp, &processed, &Value::string(original_filename.as_str()))?
            {
                let orig_repr =
                    render_value_repr(_interp, &Value::string(original_filename.as_str()))?;
                if new_filename != original_filename {
                    let new_repr =
                        render_value_repr(_interp, &Value::string(new_filename.as_str()))?;
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[
                            Value::int(2),
                            Value::string(format!(
                                "co_filename {orig_repr} changed to {new_repr}"
                            )),
                        ],
                    )?;
                } else {
                    call_method(
                        _interp,
                        self_val.0,
                        "msgout",
                        &[
                            Value::int(2),
                            Value::string(format!(
                                "co_filename {orig_repr} remains unchanged"
                            )),
                        ],
                    )?;
                }
                call_method(
                    _interp,
                    &processed,
                    "append",
                    &[Value::string(original_filename.as_str())],
                )?;
            }

            let co_type = py_type(_interp, &co.0)?;
            let co_consts = _interp.get_attr(&co.0, "co_consts")?;
            let mut consts = _interp.collect_iterable(&co_consts)?;
            for item in &mut consts {
                if py_isinstance(_interp, item, &co_type)? {
                    *item = call_method(
                        _interp,
                        self_val.0,
                        "replace_paths_in_code",
                        std::slice::from_ref(item),
                    )?;
                }
            }

            call_method_kw(
                _interp,
                &co.0,
                "replace",
                &[],
                &[
                    ("co_consts", Value::tuple(consts)),
                    ("co_filename", Value::string(new_filename)),
                ],
            )
        }
    }
}
