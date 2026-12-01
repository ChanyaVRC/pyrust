//! `CompleteDirs`, `FastLookup`, and `Path` matching CPython 3.12.3
//! `Lib/zipfile/_path/__init__.py` and `Lib/zipfile/_path/glob.py`.

use std::collections::HashSet;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value, ValueKind};

use super::support::{
    builtin_exc_class, call, call_kw, compare, file_not_found_error, get_attr_str, global,
    global_class, is_a_directory_error, is_instance_of, method, method_truthy, repr_of, set_attr,
    str_text, text_wrapper_class, try_except_classes, type_error, value_error,
};

// ===========================================================================
// Implied directory helpers
// ===========================================================================

fn posix_parents(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = path.trim_end_matches('/');
    let mut first = true;
    while !cur.is_empty() && cur != "/" {
        if !first {
            out.push(cur.to_string());
        }
        first = false;
        match cur.rfind('/') {
            Some(0) => cur = "/",
            Some(idx) => cur = &cur[..idx],
            None => cur = "",
        }
    }
    out
}

fn implied_dirs_vec(names: &[String]) -> Vec<String> {
    let existing: HashSet<&str> = names.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for name in names {
        for p in posix_parents(name) {
            let dir = format!("{p}/");
            if !existing.contains(dir.as_str()) && seen.insert(dir.clone()) {
                out.push(dir);
            }
        }
    }
    out
}

// ===========================================================================
// CompleteDirs(ZipFile) & FastLookup(CompleteDirs)
// ===========================================================================

const SIG_CD_IMPLIED: Sig = Sig {
    qualname: "CompleteDirs._implied_dirs",
    params: &["names"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_CD_NOARG: Sig = Sig {
    qualname: "CompleteDirs",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_CD_ONEARG: Sig = Sig {
    qualname: "CompleteDirs",
    params: &["self", "name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_CD_MAKE: Sig = Sig {
    qualname: "CompleteDirs.make",
    params: &["cls", "source"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn cd_implied_dirs(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_IMPLIED, args)?;
    let names_val = b.take_or_none(0);
    let names: Vec<String> = interp
        .collect_iterable(&names_val)?
        .into_iter()
        .filter_map(|v| str_text(&v))
        .collect();
    let implied = implied_dirs_vec(&names);
    Ok(Value::list(
        implied.into_iter().map(Value::string).collect(),
    ))
}

pub(super) fn cd_namelist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let filelist = interp.get_attr(&self_val, "filelist")?;
    let mut names: Vec<String> = interp
        .collect_iterable(&filelist)?
        .into_iter()
        .filter_map(|z| {
            interp
                .get_attr(&z, "filename")
                .ok()
                .and_then(|v| str_text(&v))
        })
        .collect();
    let extra = implied_dirs_vec(&names);
    names.extend(extra);
    Ok(Value::list(names.into_iter().map(Value::string).collect()))
}

pub(super) fn cd_name_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let nl = method(interp, &self_val, "namelist", &[])?;
    let items = interp.collect_iterable(&nl)?;
    let mut set = PySet::default();
    for item in items {
        if let Some(s) = str_text(&item) {
            set.insert(PyKey::str_from(s));
        }
    }
    Ok(Value::set(set))
}

pub(super) fn cd_resolve_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let name = str_text(&name_val).ok_or_else(|| type_error("name must be str"))?;
    let names_set = method(interp, &self_val, "_name_set", &[])?;
    let dirname = format!("{name}/");
    let has_name = method_truthy(interp, &names_set, "__contains__", &[Value::string(&name)])?;
    let has_dir = method_truthy(
        interp,
        &names_set,
        "__contains__",
        &[Value::string(&dirname)],
    )?;
    if !has_name && has_dir {
        Ok(Value::string(dirname))
    } else {
        Ok(Value::string(name))
    }
}

pub(super) fn cd_getinfo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let key_err = builtin_exc_class("KeyError")?;
    let zf_cls = global("ZipFile")?;
    let attempt = try_except_classes(interp, &[key_err], |interp| {
        method(
            interp,
            &zf_cls,
            "getinfo",
            &[self_val.clone(), name_val.clone()],
        )
    })?;
    match attempt {
        Ok(info) => Ok(info),
        Err(err) => {
            let name = str_text(&name_val).unwrap_or_default();
            if !name.ends_with('/') {
                return Err(err);
            }
            let names_set = method(interp, &self_val, "_name_set", &[])?;
            if !method_truthy(
                interp,
                &names_set,
                "__contains__",
                std::slice::from_ref(&name_val),
            )? {
                return Err(err);
            }
            let zipinfo_cls = global("ZipInfo")?;
            call_kw(interp, zipinfo_cls, &[], &[("filename", name_val)])
        }
    }
}

pub(super) fn cd_make(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_MAKE, args)?;
    let cls_val = b.take_or_none(0);
    let source = b.take_or_none(1);

    let cd_cls = global_class("CompleteDirs")?;
    if is_instance_of(&source, &cd_cls) {
        return Ok(source);
    }
    let zf_cls = global_class("ZipFile")?;
    if !is_instance_of(&source, &zf_cls) {
        return call(interp, cls_val, &[source]);
    }

    let mode = get_attr_str(interp, &source, "mode").unwrap_or_default();
    let target_cls = if !mode.contains('r') {
        cd_cls
    } else if let ValueKind::PyClass(c) = cls_val.kind() {
        Rc::clone(c)
    } else {
        cd_cls
    };

    if let ValueKind::PyInstance(inst) = source.kind() {
        inst.borrow_mut().class = target_cls;
    }
    Ok(source)
}

pub(super) fn fl_namelist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_NOARG, args)?;
    let self_val = b.take_or_none(0);
    if let Ok(cached) = interp.get_attr(&self_val, "_FastLookup__names") {
        return Ok(cached);
    }
    let names = cd_namelist(interp, args)?;
    set_attr(interp, &self_val, "_FastLookup__names", names.clone())?;
    Ok(names)
}

pub(super) fn fl_name_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CD_NOARG, args)?;
    let self_val = b.take_or_none(0);
    if let Ok(cached) = interp.get_attr(&self_val, "_FastLookup__lookup") {
        return Ok(cached);
    }
    let set = cd_name_set(interp, args)?;
    set_attr(interp, &self_val, "_FastLookup__lookup", set.clone())?;
    Ok(set)
}

// ===========================================================================
// Path
// ===========================================================================

const SIG_PATH_INIT: Sig = Sig {
    qualname: "Path.__init__",
    params: &["self", "root", "at"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_PATH_NOARG: Sig = Sig {
    qualname: "Path",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_PATH_ONEARG: Sig = Sig {
    qualname: "Path",
    params: &["self", "other"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn path_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_INIT, args)?;
    let self_val = b.take_or_none(0);
    let root_arg = b.take_or_none(1);
    let at_arg = b.take_or(2, || Value::string(""));

    let fl_cls = global("FastLookup")?;
    let root = method(interp, &fl_cls, "make", &[root_arg])?;
    set_attr(interp, &self_val, "root", root)?;
    set_attr(interp, &self_val, "at", at_arg)?;
    Ok(Value::none())
}

pub(super) fn path_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let other = b.take_or_none(1);

    let self_cls = interp.get_attr(&self_val, "__class__")?;
    let other_cls = interp.get_attr(&other, "__class__")?;
    if !compare(interp, &self_cls, BinaryOp::Is, &other_cls)? {
        return Ok(Value::not_implemented());
    }
    let lhs = Value::tuple(vec![
        interp.get_attr(&self_val, "root")?,
        interp.get_attr(&self_val, "at")?,
    ]);
    let rhs = Value::tuple(vec![
        interp.get_attr(&other, "root")?,
        interp.get_attr(&other, "at")?,
    ]);
    Ok(Value::bool_(compare(interp, &lhs, BinaryOp::Eq, &rhs)?))
}

pub(super) fn path_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let tup = Value::tuple(vec![
        interp.get_attr(&self_val, "root")?,
        interp.get_attr(&self_val, "at")?,
    ]);
    call(interp, Value::builtin_function("hash"), &[tup])
}

fn path_base(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let at = get_attr_str(interp, self_val, "at")?;
    let target = if !at.is_empty() {
        Value::string(at)
    } else {
        let root = interp.get_attr(self_val, "root")?;
        interp.get_attr(&root, "filename")?
    };
    let pathlib = interp.load_module("pathlib")?;
    let pure_posix = interp.get_attr(&pathlib, "PurePosixPath")?;
    call(interp, pure_posix, &[target])
}

pub(super) fn path_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let base = path_base(interp, self_val)?;
    interp.get_attr(&base, "name")
}

pub(super) fn path_suffix(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let base = path_base(interp, self_val)?;
    interp.get_attr(&base, "suffix")
}

pub(super) fn path_suffixes(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let base = path_base(interp, self_val)?;
    interp.get_attr(&base, "suffixes")
}

pub(super) fn path_stem(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let base = path_base(interp, self_val)?;
    interp.get_attr(&base, "stem")
}

pub(super) fn path_filename(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let root = interp.get_attr(self_val, "root")?;
    let fname = interp.get_attr(&root, "filename")?;
    let at = interp.get_attr(self_val, "at")?;
    let pathlib = interp.load_module("pathlib")?;
    let path_cls = interp.get_attr(&pathlib, "Path")?;
    let p = call(interp, path_cls, &[fname])?;
    method(interp, &p, "joinpath", &[at])
}

pub(super) fn path_parent(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let at = get_attr_str(interp, self_val, "at")?;
    if at.is_empty() {
        let f = path_filename(interp, self_val)?;
        return interp.get_attr(&f, "parent");
    }
    let trimmed = at.trim_end_matches('/');
    let mut parent_at = match trimmed.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => trimmed[..idx].to_string(),
        None => String::new(),
    };
    if !parent_at.is_empty() && !parent_at.ends_with('/') {
        parent_at.push('/');
    }
    path_next_inst(interp, self_val, &parent_at)
}

fn path_next_inst(interp: &mut Interpreter, self_val: &Value, at: &str) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let root = interp.get_attr(self_val, "root")?;
    call(interp, cls, &[root, Value::string(at)])
}

fn path_is_dir_bool(interp: &mut Interpreter, self_val: &Value) -> Result<bool> {
    let at = get_attr_str(interp, self_val, "at")?;
    Ok(at.is_empty() || at.ends_with('/'))
}

fn path_exists_bool(interp: &mut Interpreter, self_val: &Value) -> Result<bool> {
    let at = interp.get_attr(self_val, "at")?;
    let root = interp.get_attr(self_val, "root")?;
    let names_set = method(interp, &root, "_name_set", &[])?;
    let res = method(interp, &names_set, "__contains__", &[at])?;
    super::support::truthy(interp, &res)
}

pub(super) fn path_is_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    Ok(Value::bool_(path_is_dir_bool(interp, &self_val)?))
}

pub(super) fn path_is_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    Ok(Value::bool_(
        path_exists_bool(interp, &self_val)? && !path_is_dir_bool(interp, &self_val)?,
    ))
}

pub(super) fn path_exists(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    Ok(Value::bool_(path_exists_bool(interp, &self_val)?))
}

pub(super) fn path_is_symlink(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&SIG_PATH_NOARG, args)?;
    Ok(Value::bool_(false))
}

pub(super) fn path_iterdir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    if !path_is_dir_bool(interp, &self_val)? {
        return Err(value_error("Can't listdir a file"));
    }
    let self_trimmed = get_attr_str(interp, &self_val, "at")?
        .trim_end_matches('/')
        .to_string();
    let root = interp.get_attr(&self_val, "root")?;
    let nl = method(interp, &root, "namelist", &[])?;
    let names = interp.collect_iterable(&nl)?;

    let mut children = Vec::new();
    for name_val in names {
        let Some(name) = str_text(&name_val) else {
            continue;
        };
        let trimmed = name.trim_end_matches('/');
        let dirname = match trimmed.rfind('/') {
            Some(0) => "/",
            Some(idx) => &trimmed[..idx],
            None => "",
        };
        if dirname == self_trimmed {
            children.push(path_next_inst(interp, &self_val, &name)?);
        }
    }
    call(
        interp,
        Value::builtin_function("iter"),
        &[Value::list(children)],
    )
}

pub(super) fn path_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // Signature: open(self, mode='r', *args, pwd=None, **kwargs)
    let mut pos: Vec<Value> = Vec::new();
    let mut kw: Vec<(String, Value)> = Vec::new();
    let mut pwd_val = Value::none();
    let mut mode_kw: Option<Value> = None;

    for arg in args {
        match &arg.name {
            None => pos.push(arg.value.clone()),
            Some(k) if k == "pwd" => pwd_val = arg.value.clone(),
            Some(k) if k == "mode" => mode_kw = Some(arg.value.clone()),
            Some(k) => kw.push((k.clone(), arg.value.clone())),
        }
    }
    if pos.is_empty() {
        return Err(type_error("Path.open() missing required argument 'self'"));
    }
    let self_val = pos.remove(0);
    let mode_val = if let Some(m) = mode_kw {
        m
    } else if !pos.is_empty() {
        pos.remove(0)
    } else {
        Value::string("r")
    };
    let mode = str_text(&mode_val).ok_or_else(|| type_error("mode must be str"))?;
    if mode.is_empty() {
        return Err(value_error("invalid mode"));
    }

    if path_is_dir_bool(interp, &self_val)? {
        let s = path_str_string(interp, &self_val).unwrap_or_default();
        return Err(is_a_directory_error(s));
    }
    let zip_mode = &mode[..1];
    if !path_exists_bool(interp, &self_val)? && zip_mode == "r" {
        let s = path_str_string(interp, &self_val).unwrap_or_default();
        return Err(file_not_found_error(s));
    }

    let root = interp.get_attr(&self_val, "root")?;
    let at = interp.get_attr(&self_val, "at")?;
    let stream = super::support::method_kw(
        interp,
        &root,
        "open",
        &[at, Value::string(zip_mode)],
        &[("pwd", pwd_val)],
    )?;

    if mode.contains('b') {
        if !pos.is_empty() || !kw.is_empty() {
            return Err(value_error("encoding args invalid for binary operation"));
        }
        return Ok(stream);
    }

    // Text mode: wrap stream in TextIOWrapper(stream, *pos, **kw).
    let wrapper_cls = text_wrapper_class(interp)?;
    let mut expanded: Vec<ExpandedCallArg> = Vec::with_capacity(1 + pos.len() + kw.len());
    expanded.push(ExpandedCallArg {
        name: None,
        value: stream,
    });
    for v in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: v,
        });
    }
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k),
            value: v,
        });
    }
    interp.call_function_expanded(Value::py_class(wrapper_cls), &expanded)
}

pub(super) fn path_read_bytes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let strm = method(interp, &self_val, "open", &[Value::string("rb")])?;
    let data = method(interp, &strm, "read", &[]);
    let close_r = method(interp, &strm, "close", &[]);
    let out = data?;
    close_r?;
    Ok(out)
}

pub(super) fn path_read_text(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.is_empty() {
        return Err(type_error(
            "Path.read_text() missing required argument 'self'",
        ));
    }
    let self_val = args[0].value.clone();
    let mut open_args: Vec<ExpandedCallArg> = Vec::with_capacity(args.len() + 1);
    open_args.push(ExpandedCallArg {
        name: None,
        value: Value::string("r"),
    });
    open_args.extend_from_slice(&args[1..]);
    let open_fn = interp.get_attr(&self_val, "open")?;
    let strm = interp.call_function_expanded(open_fn, &open_args)?;
    let data = method(interp, &strm, "read", &[]);
    let close_r = method(interp, &strm, "close", &[]);
    let out = data?;
    close_r?;
    Ok(out)
}

fn path_str_string(interp: &mut Interpreter, self_val: &Value) -> Result<String> {
    let root = interp.get_attr(self_val, "root")?;
    let fname = interp.get_attr(&root, "filename")?;
    let at = interp.get_attr(self_val, "at")?;
    let posixpath = interp.load_module("posixpath")?;
    let res = method(interp, &posixpath, "join", &[fname, at])?;
    str_text(&res).ok_or_else(|| type_error("path filename must be str"))
}

pub(super) fn path_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    Ok(Value::string(path_str_string(interp, &self_val)?))
}

pub(super) fn path_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let cls = interp.get_attr(&self_val, "__class__")?;
    let cls_name = get_attr_str(interp, &cls, "__name__")?;
    let root = interp.get_attr(&self_val, "root")?;
    let fname = interp.get_attr(&root, "filename")?;
    let at = interp.get_attr(&self_val, "at")?;
    let fn_r = repr_of(interp, &fname)?;
    let at_r = repr_of(interp, &at)?;
    Ok(Value::string(format!("{cls_name}({fn_r}, {at_r})")))
}

pub(super) fn path_joinpath(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.is_empty() {
        return Err(type_error(
            "Path.joinpath() missing required argument 'self'",
        ));
    }
    let self_val = args[0].value.clone();
    let at = interp.get_attr(&self_val, "at")?;
    let posixpath = interp.load_module("posixpath")?;
    let mut join_args = vec![at];
    for a in &args[1..] {
        if a.name.is_some() {
            return Err(type_error("Path.joinpath() takes no keyword arguments"));
        }
        join_args.push(a.value.clone());
    }
    let next = method(interp, &posixpath, "join", &join_args)?;
    let root = interp.get_attr(&self_val, "root")?;
    let resolved = method(interp, &root, "resolve_dir", &[next])?;
    let resolved_s = str_text(&resolved).unwrap_or_default();
    path_next_inst(interp, &self_val, &resolved_s)
}

pub(super) fn path_match(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let pattern = b.take_or_none(1);
    let at = interp.get_attr(&self_val, "at")?;
    let pathlib = interp.load_module("pathlib")?;
    let pure_posix = interp.get_attr(&pathlib, "PurePosixPath")?;
    let p = call(interp, pure_posix, &[at])?;
    method(interp, &p, "match", &[pattern])
}

/// Translate a zipfile.Path glob pattern into a regex (matching `Lib/zipfile/_path/glob.py`).
fn translate_glob_pattern(pattern: &str) -> String {
    let bytes = pattern.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            // Look for closing ']'
            if let Some(rel) = pattern[i + 1..].find(']') {
                let end = i + 1 + rel + 1;
                out.push_str(&pattern[i..end]);
                i = end;
                continue;
            }
        }
        if pattern[i..].starts_with("**") {
            out.push_str(".*");
            i += 2;
        } else if bytes[i] == b'*' {
            out.push_str("[^/]*");
            i += 1;
        } else if bytes[i] == b'?' {
            out.push('.');
            i += 1;
        } else {
            let ch = pattern[i..].chars().next().unwrap();
            if "\\.^$+{}()|[]".contains(ch) {
                out.push('\\');
            }
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(super) fn path_glob(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let pat_val = b.take_or_none(1);
    let pat = str_text(&pat_val).ok_or_else(|| type_error("pattern must be str"))?;
    if pat.is_empty() {
        let pr = repr_of(interp, &pat_val)?;
        return Err(value_error(format!("Unacceptable pattern: {pr}")));
    }

    let at = get_attr_str(interp, &self_val, "at")?;
    let re_mod = interp.load_module("re")?;
    let esc_at =
        str_text(&method(interp, &re_mod, "escape", &[Value::string(at)])?).unwrap_or_default();
    let full_pat = format!("{esc_at}{}", translate_glob_pattern(&pat));
    let compiled = method(interp, &re_mod, "compile", &[Value::string(full_pat)])?;

    let root = interp.get_attr(&self_val, "root")?;
    let nl = method(interp, &root, "namelist", &[])?;
    let names = interp.collect_iterable(&nl)?;

    let mut matched = Vec::new();
    for name_val in names {
        let m = method(
            interp,
            &compiled,
            "fullmatch",
            std::slice::from_ref(&name_val),
        )?;
        if !m.is_none()
            && let Some(s) = str_text(&name_val)
        {
            matched.push(path_next_inst(interp, &self_val, &s)?);
        }
    }
    call(
        interp,
        Value::builtin_function("iter"),
        &[Value::list(matched)],
    )
}

pub(super) fn path_rglob(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PATH_ONEARG, args)?;
    let self_val = b.take_or_none(0);
    let pat_val = b.take_or_none(1);
    let pat = str_text(&pat_val).ok_or_else(|| type_error("pattern must be str"))?;
    method(
        interp,
        &self_val,
        "glob",
        &[Value::string(format!("**/{pat}"))],
    )
}

pub(super) fn path_relative_to(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    if args.len() < 2 {
        return Err(type_error(
            "Path.relative_to() missing required argument 'other'",
        ));
    }
    let self_val = args[0].value.clone();
    let other = args[1].value.clone();
    let extra: Vec<Value> = args[2..].iter().map(|a| a.value.clone()).collect();
    let other_joined = method(interp, &other, "joinpath", &extra)?;
    let self_s = call(interp, Value::builtin_function("str"), &[self_val])?;
    let other_s = call(interp, Value::builtin_function("str"), &[other_joined])?;
    let posixpath = interp.load_module("posixpath")?;
    method(interp, &posixpath, "relpath", &[self_s, other_s])
}
