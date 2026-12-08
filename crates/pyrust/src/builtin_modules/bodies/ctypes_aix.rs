// `ctypes._aix` — 100% native-Rust port of CPython 3.12.3's
// `Lib/ctypes/_aix.py` (issue #3983).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "\nLib/ctypes.util.find_library() support for AIX\nSimilar approach as done for Darwin support by using separate files\nbut unlike Darwin - no extension such as ctypes.macholib.*\n";

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg)
}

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
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let m = interp.get_attr(obj, method)?;
    call_pos(interp, m, args)
}

fn get_self_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("ctypes._aix")
}

fn get_re_mod(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "re")
}

fn get_aix_abi(interp: &mut Interpreter) -> Result<i64> {
    let self_mod = get_self_mod(interp)?;
    let val = interp.get_attr(&self_mod, "AIX_ABI")?;
    val.as_int()
        .ok_or_else(|| type_error("AIX_ABI must be int"))
}

fn num_version_key(libname: &str, sep: &str, maxsize: i64) -> Vec<i64> {
    let mut parts: Vec<&str> = libname.split(sep).collect();
    let mut nums: Vec<i64> = Vec::new();
    while let Some(part) = parts.pop() {
        match part.trim().parse::<i64>() {
            Ok(n) => nums.insert(0, n),
            Err(_) => break,
        }
    }
    if nums.is_empty() { vec![maxsize] } else { nums }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let os_mod = interp.load_module("os")?;
    let environ = interp.get_attr(&os_mod, "environ")?;
    let path_mod = interp.get_attr(&os_mod, "path")?;
    let sys_mod = interp.load_module("sys")?;
    let executable = interp.get_attr(&sys_mod, "executable")?;
    let maxsize = interp.get_attr(&sys_mod, "maxsize")?;
    let ctypes_mod = interp.load_module("ctypes")?;
    let c_void_p = interp.get_attr(&ctypes_mod, "c_void_p")?;
    let sizeof_fn = interp.get_attr(&ctypes_mod, "sizeof")?;
    let subprocess_mod = interp.load_module("subprocess")?;
    let popen = interp.get_attr(&subprocess_mod, "Popen")?;
    let pipe = interp.get_attr(&subprocess_mod, "PIPE")?;
    let devnull = interp.get_attr(&subprocess_mod, "DEVNULL")?;

    let ptr_bytes = call_pos(interp, sizeof_fn.clone(), std::slice::from_ref(&c_void_p))?
        .as_int()
        .unwrap_or(std::mem::size_of::<usize>() as i64);
    let aix_abi = Value::int(ptr_bytes * 8);

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr(
        "__author__".to_string(),
        Value::string("Michael Felt <aixtools@felt.demon.nl>"),
    );
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("environ".to_string(), environ);
    m.insert_attr("path".to_string(), path_mod);
    m.insert_attr("executable".to_string(), executable);
    m.insert_attr("c_void_p".to_string(), c_void_p);
    m.insert_attr("sizeof".to_string(), sizeof_fn);
    m.insert_attr("Popen".to_string(), popen);
    m.insert_attr("PIPE".to_string(), pipe);
    m.insert_attr("DEVNULL".to_string(), devnull);
    m.insert_attr("AIX_ABI".to_string(), aix_abi);
    m.insert_attr("maxsize".to_string(), maxsize);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("ctypes"),
    }

    fn _last_version(libnames: PyValueRef<'_>, sep: PyStr<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let maxsize = _interp
            .get_attr(&self_mod, "maxsize")?
            .as_int()
            .unwrap_or(i64::MAX);
        let items = _interp.collect_iterable(libnames.0)?;
        if items.is_empty() {
            return Err(PyError::named(
                "ValueError",
                "max() iterable argument is empty",
            ));
        }
        let mut best_val: Option<Value> = None;
        let mut best_key: Vec<i64> = Vec::new();
        for item in items.into_iter().rev() {
            let s = item
                .as_str()
                .ok_or_else(|| type_error("libnames elements must be str"))?;
            let key = num_version_key(s, &sep.0, maxsize);
            if best_val.is_none() || key > best_key {
                best_key = key;
                best_val = Some(item);
            }
        }
        Ok(best_val.unwrap_or_else(Value::none))
    }

    fn get_ld_header(p: PyValueRef<'_>) -> Result<Value> {
        let stdout = _interp.get_attr(p.0, "stdout")?;
        let iter_obj = call_pos(_interp, Value::builtin_function("iter"), &[stdout])?;
        let next_fn = Value::builtin_function("next");
        let mut ld_header: Option<Value> = None;

        loop {
            let line = match call_pos(_interp, next_fn.clone(), std::slice::from_ref(&iter_obj)) {
                Ok(v) => v,
                Err(e) if e.class_name_is("StopIteration") => break,
                Err(e) => return Err(e),
            };
            let s = line
                .as_str()
                .ok_or_else(|| type_error("expected str line from p.stdout"))?;
            if s.starts_with('/') || s.starts_with("./") || s.starts_with("../") {
                ld_header = Some(line);
            } else if s.contains("INDEX") {
                let hdr = ld_header.unwrap_or_else(Value::none);
                return call_method(_interp, &hdr, "rstrip", &[Value::string("\n")]);
            }
        }
        Ok(Value::none())
    }

    fn get_ld_header_info(p: PyValueRef<'_>) -> Result<Value> {
        let re_mod = get_re_mod(_interp)?;
        let match_fn = _interp.get_attr(&re_mod, "match")?;
        let stdout = _interp.get_attr(p.0, "stdout")?;
        let iter_obj = call_pos(_interp, Value::builtin_function("iter"), &[stdout])?;
        let next_fn = Value::builtin_function("next");
        let mut info = Vec::new();

        loop {
            let line = match call_pos(_interp, next_fn.clone(), std::slice::from_ref(&iter_obj)) {
                Ok(v) => v,
                Err(e) if e.class_name_is("StopIteration") => break,
                Err(e) => return Err(e),
            };
            let matched = call_pos(
                _interp,
                match_fn.clone(),
                &[Value::string("[0-9]"), line.clone()],
            )?;
            if _interp.truthy_value(&matched)? {
                info.push(line);
            } else {
                break;
            }
        }
        Ok(Value::list(info))
    }

    /// Parse the header of the loader section of executable and archives
    /// This function calls /usr/bin/dump -H as a subprocess
    /// and returns a list of (ld_header, ld_header_info) tuples.
    fn get_ld_headers(file: PyValue) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let abi = get_aix_abi(_interp)?;
        let popen_fn = _interp.get_attr(&self_mod, "Popen")?;
        let pipe = _interp.get_attr(&self_mod, "PIPE")?;
        let devnull = _interp.get_attr(&self_mod, "DEVNULL")?;
        let get_hdr_fn = _interp.get_attr(&self_mod, "get_ld_header")?;
        let get_info_fn = _interp.get_attr(&self_mod, "get_ld_header_info")?;

        let cmd = Value::list(vec![
            Value::string("/usr/bin/dump"),
            Value::string(format!("-X{abi}")),
            Value::string("-H"),
            file.0,
        ]);
        let p = call_kw(
            _interp,
            popen_fn,
            &[cmd],
            &[
                ("universal_newlines", Value::bool_(true)),
                ("stdout", pipe),
                ("stderr", devnull),
            ],
        )?;

        let mut ldr_headers = Vec::new();
        loop {
            let hdr = call_pos(_interp, get_hdr_fn.clone(), std::slice::from_ref(&p))?;
            if !_interp.truthy_value(&hdr)? {
                break;
            }
            let info = call_pos(_interp, get_info_fn.clone(), std::slice::from_ref(&p))?;
            ldr_headers.push(Value::tuple(vec![hdr, info]));
        }
        let stdout = _interp.get_attr(&p, "stdout")?;
        call_method(_interp, &stdout, "close", &[])?;
        call_method(_interp, &p, "wait", &[])?;
        Ok(Value::list(ldr_headers))
    }

    /// extract the shareable objects from ld_headers
    /// character "[" is used to strip off the path information.
    /// Note: the "[" and "]" characters that are part of dump -H output
    /// are not removed here.
    fn get_shared(ld_headers: PyValueRef<'_>) -> Result<Value> {
        let entries = _interp.collect_iterable(ld_headers.0)?;
        let mut shared = Vec::new();
        for entry in entries {
            let pair = _interp.collect_iterable(&entry)?;
            if pair.len() != 2 {
                return Err(PyError::named(
                    "ValueError",
                    format!("expected 2 values to unpack, got {}", pair.len()),
                ));
            }
            let line = pair[0]
                .as_str()
                .ok_or_else(|| type_error("expected str line in ld_headers"))?;
            if let Some(idx) = line.find('[') {
                // Python `line[line.index("["):-1]` strips the trailing character (usually ':').
                let slice = &line[idx..];
                let mut chars = slice.chars();
                chars.next_back();
                shared.push(Value::string(chars.as_str()));
            }
        }
        Ok(Value::list(shared))
    }

    /// Must be only one match, otherwise result is None.
    /// When there is a match, strip leading "[" and trailing "]"
    fn get_one_match(expr: PyStr<'_>, lines: PyValueRef<'_>) -> Result<Value> {
        let re_mod = get_re_mod(_interp)?;
        let search_fn = _interp.get_attr(&re_mod, "search")?;
        let pattern = Value::string(format!(r"\[({})\]", expr.0));
        let items = _interp.collect_iterable(lines.0)?;
        let mut matches = Vec::new();
        for line in items {
            let m = call_pos(_interp, search_fn.clone(), &[pattern.clone(), line])?;
            if _interp.truthy_value(&m)? {
                matches.push(m);
            }
        }
        if matches.len() == 1 {
            call_method(_interp, &matches[0], "group", &[Value::int(1)])
        } else {
            Ok(Value::none())
        }
    }

    /// This routine provides historical aka legacy naming schemes started
    /// in AIX4 shared library support for library members names.
    fn get_legacy(members: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let abi = get_aix_abi(_interp)?;
        let one_match = _interp.get_attr(&self_mod, "get_one_match")?;

        if abi == 64 {
            let member = call_pos(
                _interp,
                one_match,
                &[Value::string(r"shr4?_?64\.o"), members.0.clone()],
            )?;
            if _interp.truthy_value(&member)? {
                return Ok(member);
            }
        } else {
            let re_mod = get_re_mod(_interp)?;
            let escape_fn = _interp.get_attr(&re_mod, "escape")?;
            for name in ["shr.o", "shr4.o"] {
                let esc = call_pos(_interp, escape_fn.clone(), &[Value::string(name)])?;
                let member = call_pos(_interp, one_match.clone(), &[esc, members.0.clone()])?;
                if _interp.truthy_value(&member)? {
                    return Ok(member);
                }
            }
        }
        Ok(Value::none())
    }

    /// Sort list of members and return highest numbered version - if it exists.
    fn get_version(name: PyStr<'_>, members: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let re_mod = get_re_mod(_interp)?;
        let search_fn = _interp.get_attr(&re_mod, "search")?;
        let last_ver_fn = _interp.get_attr(&self_mod, "_last_version")?;
        let member_items = _interp.collect_iterable(members.0)?;

        let exprs = [
            format!(r"lib{}\.so\.[0-9]+[0-9.]*", name.0),
            format!(r"lib{}_?64\.so\.[0-9]+[0-9.]*", name.0),
        ];

        for expr in exprs {
            let mut versions = Vec::new();
            for line in &member_items {
                let m = call_pos(
                    _interp,
                    search_fn.clone(),
                    &[Value::string(&expr), line.clone()],
                )?;
                if _interp.truthy_value(&m)? {
                    let g0 = call_method(_interp, &m, "group", &[Value::int(0)])?;
                    versions.push(g0);
                }
            }
            if !versions.is_empty() {
                return call_pos(
                    _interp,
                    last_ver_fn,
                    &[Value::list(versions), Value::string(".")],
                );
            }
        }
        Ok(Value::none())
    }

    /// Return an archive member matching the request in name.
    fn get_member(name: PyStr<'_>, members: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let one_match = _interp.get_attr(&self_mod, "get_one_match")?;

        let expr = format!(r"lib{}\.so", name.0);
        let mut member = call_pos(
            _interp,
            one_match.clone(),
            &[Value::string(expr), members.0.clone()],
        )?;
        if _interp.truthy_value(&member)? {
            return Ok(member);
        }
        if get_aix_abi(_interp)? == 64 {
            let expr64 = format!(r"lib{}64\.so", name.0);
            member = call_pos(_interp, one_match, &[Value::string(expr64), members.0.clone()])?;
        }
        if _interp.truthy_value(&member)? {
            return Ok(member);
        }

        let get_ver_fn = _interp.get_attr(&self_mod, "get_version")?;
        let ver_member = call_pos(
            _interp,
            get_ver_fn,
            &[Value::string(name.0.as_ref()), members.0.clone()],
        )?;
        if _interp.truthy_value(&ver_member)? {
            return Ok(ver_member);
        }

        let get_legacy_fn = _interp.get_attr(&self_mod, "get_legacy")?;
        call_pos(_interp, get_legacy_fn, std::slice::from_ref(members.0))
    }

    /// Extract library search paths from environment and executable loader headers.
    fn get_libpaths() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let environ = _interp.get_attr(&self_mod, "environ")?;
        let executable = _interp.get_attr(&self_mod, "executable")?;
        let get_hdrs_fn = _interp.get_attr(&self_mod, "get_ld_headers")?;

        let mut lp = call_method(_interp, &environ, "get", &[Value::string("LD_LIBRARY_PATH")])?;
        if lp.is_none() {
            lp = call_method(_interp, &environ, "get", &[Value::string("LIBPATH")])?;
        }
        let mut libpaths: Vec<Value> = if lp.is_none() {
            Vec::new()
        } else {
            let split = call_method(_interp, &lp, "split", &[Value::string(":")])?;
            _interp.collect_iterable(&split)?
        };

        let objects = call_pos(_interp, get_hdrs_fn, &[executable])?;
        for obj in _interp.collect_iterable(&objects)? {
            let pair = _interp.collect_iterable(&obj)?;
            if pair.len() != 2 {
                return Err(PyError::named(
                    "ValueError",
                    format!("expected 2 values to unpack, got {}", pair.len()),
                ));
            }
            for line_val in _interp.collect_iterable(&pair[1])? {
                let line = line_val
                    .as_str()
                    .ok_or_else(|| type_error("expected str line"))?;
                let second = line
                    .split_whitespace()
                    .nth(1)
                    .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?;
                if second.contains('/') {
                    for part in second.split(':') {
                        libpaths.push(Value::string(part));
                    }
                }
            }
        }
        Ok(Value::list(libpaths))
    }

    /// Search paths for an archive and return (base, member) or (None, None).
    fn find_shared(paths: PyValueRef<'_>, name: PyStr<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let path_mod = _interp.get_attr(&self_mod, "path")?;
        let join_fn = _interp.get_attr(&path_mod, "join")?;
        let exists_fn = _interp.get_attr(&path_mod, "exists")?;
        let get_hdrs_fn = _interp.get_attr(&self_mod, "get_ld_headers")?;
        let get_shared_fn = _interp.get_attr(&self_mod, "get_shared")?;
        let get_member_fn = _interp.get_attr(&self_mod, "get_member")?;
        let re_mod = get_re_mod(_interp)?;
        let escape_fn = _interp.get_attr(&re_mod, "escape")?;

        for dir in _interp.collect_iterable(paths.0)? {
            if dir.as_str() == Some("/lib") {
                continue;
            }
            let base = format!("lib{}.a", name.0);
            let archive = call_pos(_interp, join_fn.clone(), &[dir, Value::string(&base)])?;
            let exists = call_pos(_interp, exists_fn.clone(), std::slice::from_ref(&archive))?;
            if _interp.truthy_value(&exists)? {
                let hdrs = call_pos(_interp, get_hdrs_fn.clone(), &[archive])?;
                let members = call_pos(_interp, get_shared_fn.clone(), &[hdrs])?;
                let escaped = call_pos(_interp, escape_fn.clone(), &[Value::string(name.0.as_ref())])?;
                let member = call_pos(_interp, get_member_fn.clone(), &[escaped, members])?;
                if !member.is_none() {
                    return Ok(Value::tuple(vec![Value::string(base), member]));
                }
                return Ok(Value::tuple(vec![Value::none(), Value::none()]));
            }
        }
        Ok(Value::tuple(vec![Value::none(), Value::none()]))
    }

    /// AIX implementation of ctypes.util.find_library()
    fn find_library(name: PyStr<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let get_lp_fn = _interp.get_attr(&self_mod, "get_libpaths")?;
        let find_shared_fn = _interp.get_attr(&self_mod, "find_shared")?;
        let path_mod = _interp.get_attr(&self_mod, "path")?;
        let join_fn = _interp.get_attr(&path_mod, "join")?;
        let exists_fn = _interp.get_attr(&path_mod, "exists")?;

        let libpaths = call_pos(_interp, get_lp_fn, &[])?;
        let res = call_pos(
            _interp,
            find_shared_fn,
            &[libpaths.clone(), Value::string(name.0.as_ref())],
        )?;
        let pair = _interp.collect_iterable(&res)?;
        if pair.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 2 values to unpack, got {}", pair.len()),
            ));
        }
        if !pair[0].is_none() {
            let base_s = _interp.render_value_as_str(&pair[0])?;
            let mem_s = _interp.render_value_as_str(&pair[1])?;
            return Ok(Value::string(format!("{base_s}({mem_s})")));
        }

        let soname = format!("lib{}.so", name.0);
        for dir in _interp.collect_iterable(&libpaths)? {
            if dir.as_str() == Some("/lib") {
                continue;
            }
            let shlib = call_pos(_interp, join_fn.clone(), &[dir, Value::string(&soname)])?;
            let exists = call_pos(_interp, exists_fn.clone(), &[shlib])?;
            if _interp.truthy_value(&exists)? {
                return Ok(Value::string(soname));
            }
        }
        Ok(Value::none())
    }
}
