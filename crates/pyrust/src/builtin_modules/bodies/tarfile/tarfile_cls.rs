//! `TarFile` class and `_TarFileIter` iterator matching CPython 3.12.3
//! `Lib/tarfile.py`.

use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value, ValueKind};

use super::header::{copyfileobj_impl, safe_print_str};
use super::support::{
    BLKTYPE, BLOCKSIZE, CHRTYPE, DIRTYPE, FIFOTYPE, LNKTYPE, PAX_FORMAT, RECORDSIZE, REGTYPE,
    SUPPORTED_TYPES, SYMTYPE, attr_truthy, builtin_exc_class, bytes_vec, call, call_expanded,
    call_kw, compare, err_matches_classes, err_repr, err_str, fspath_to_str, fspath_val,
    getattr_opt, global, global_class, hasattr, int_i64, is_bytes, is_callable, is_instance_of,
    is_str, key_error, method, method_kw, method_truthy, os_error, os_path_call, os_sep,
    raise_mod_exc_msg, repr_of, str_text, swallow, tarfile_iter_class, truthy, try_except_classes,
    type_error, value_error,
};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_INIT: Sig = sig(
    "TarFile.__init__",
    &[
        "self",
        "name",
        "mode",
        "fileobj",
        "format",
        "tarinfo",
        "dereference",
        "ignore_zeros",
        "encoding",
        "errors",
        "pax_headers",
        "debug",
        "errorlevel",
        "copybufsize",
    ],
    13,
);
const SIG_OPEN: Sig = Sig {
    qualname: "TarFile.open",
    params: &["cls", "name", "mode", "fileobj", "bufsize"],
    defaults: 4,
    kwonly: &[],
    var_kw: true,
};
const SIG_TAROPEN: Sig = Sig {
    qualname: "TarFile.taropen",
    params: &["cls", "name", "mode", "fileobj"],
    defaults: 2,
    kwonly: &[],
    var_kw: true,
};
const SIG_GZOPEN: Sig = Sig {
    qualname: "TarFile.gzopen",
    params: &["cls", "name", "mode", "fileobj", "compresslevel"],
    defaults: 3,
    kwonly: &[],
    var_kw: true,
};
const SIG_BZ2OPEN: Sig = Sig {
    qualname: "TarFile.bz2open",
    params: &["cls", "name", "mode", "fileobj", "compresslevel"],
    defaults: 3,
    kwonly: &[],
    var_kw: true,
};
const SIG_XZOPEN: Sig = Sig {
    qualname: "TarFile.xzopen",
    params: &["cls", "name", "mode", "fileobj", "preset"],
    defaults: 3,
    kwonly: &[],
    var_kw: true,
};
const SIG_NOARG: Sig = sig("TarFile.method", &["self"], 0);
const SIG_GETMEMBER: Sig = sig("TarFile.getmember", &["self", "name"], 0);
const SIG_GETTARINFO: Sig = sig(
    "TarFile.gettarinfo",
    &["self", "name", "arcname", "fileobj"],
    3,
);
const SIG_LIST: Sig = Sig {
    qualname: "TarFile.list",
    params: &["self", "verbose"],
    defaults: 1,
    kwonly: &["members"],
    var_kw: false,
};
const SIG_ADD: Sig = Sig {
    qualname: "TarFile.add",
    params: &["self", "name", "arcname", "recursive"],
    defaults: 2,
    kwonly: &["filter"],
    var_kw: false,
};
const SIG_ADDFILE: Sig = sig("TarFile.addfile", &["self", "tarinfo", "fileobj"], 1);
const SIG_GET_FILTER_FN: Sig = sig("TarFile._get_filter_function", &["self", "filter"], 0);
const SIG_EXTRACTALL: Sig = Sig {
    qualname: "TarFile.extractall",
    params: &["self", "path", "members"],
    defaults: 2,
    kwonly: &["numeric_owner", "filter"],
    var_kw: false,
};
const SIG_EXTRACT: Sig = Sig {
    qualname: "TarFile.extract",
    params: &["self", "member", "path", "set_attrs"],
    defaults: 2,
    kwonly: &["numeric_owner", "filter"],
    var_kw: false,
};
const SIG_EXTRACTFILE: Sig = sig("TarFile.extractfile", &["self", "member"], 0);
const SIG_EXTRACT_MEMBER: Sig = sig(
    "TarFile._extract_member",
    &[
        "self",
        "tarinfo",
        "targetpath",
        "set_attrs",
        "numeric_owner",
    ],
    2,
);
const SIG_MAKE_TWO: Sig = sig("TarFile.make", &["self", "tarinfo", "targetpath"], 0);
const SIG_CHOWN: Sig = sig(
    "TarFile.chown",
    &["self", "tarinfo", "targetpath", "numeric_owner"],
    0,
);
const SIG_CHECK: Sig = sig("TarFile._check", &["self", "mode"], 1);
const SIG_GETMEMBER_INT: Sig = sig(
    "TarFile._getmember",
    &["self", "name", "tarinfo", "normalize"],
    2,
);
const SIG_FIND_LINK: Sig = sig("TarFile._find_link_target", &["self", "tarinfo"], 0);
const SIG_DBG: Sig = sig("TarFile._dbg", &["self", "level", "msg"], 0);
const SIG_EXIT: Sig = sig(
    "TarFile.__exit__",
    &["self", "type", "value", "traceback"],
    0,
);

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn check_mode(interp: &mut Interpreter, this: &Value, allowed: Option<&str>) -> Result<()> {
    let closed = attr_truthy(interp, this, "closed")?;
    if closed {
        let cls = interp.get_attr(this, "__class__")?;
        let cls_name =
            str_text(&interp.get_attr(&cls, "__name__")?).unwrap_or_else(|| "TarFile".into());
        return Err(os_error(format!("{cls_name} is closed")));
    }
    if let Some(modes) = allowed {
        let mode = str_text(&interp.get_attr(this, "mode")?).unwrap_or_default();
        if mode.is_empty() || !modes.contains(&mode) {
            return Err(os_error(format!("bad operation for mode '{mode}'")));
        }
    }
    Ok(())
}

fn dbg_log(interp: &mut Interpreter, this: &Value, level: i64, msg: &str) -> Result<()> {
    let debug = int_i64(&interp.get_attr(this, "debug")?).unwrap_or(0);
    if level <= debug {
        let sys = interp.load_module("sys")?;
        let stderr = interp.get_attr(&sys, "stderr")?;
        call_kw(
            interp,
            Value::builtin_function("print"),
            &[Value::string(msg)],
            &[("file", stderr)],
        )?;
    }
    Ok(())
}

fn handle_fatal_error(interp: &mut Interpreter, this: &Value, err: PyError) -> Result<()> {
    let errorlevel = int_i64(&interp.get_attr(this, "errorlevel")?).unwrap_or(1);
    if errorlevel > 0 {
        return Err(err);
    }
    let os_err = builtin_exc_class("OSError")?;
    if err_matches_classes(interp, &err, &[os_err])
        && let Ok(exc) = interp.materialize_pyerror(err.clone())
    {
        let filename = getattr_opt(interp, &exc, "filename")?.unwrap_or_else(Value::none);
        let strerror = getattr_opt(interp, &exc, "strerror")?
            .and_then(|v| str_text(&v))
            .unwrap_or_default();
        if filename.is_none() {
            dbg_log(interp, this, 1, &format!("tarfile: {strerror}"))?;
        } else {
            let fn_repr = repr_of(interp, &filename)?;
            dbg_log(interp, this, 1, &format!("tarfile: {strerror} {fn_repr}"))?;
        }
        return Ok(());
    }
    let msg = err_str(interp, &err);
    let ty_name = interp
        .materialize_pyerror(err)
        .ok()
        .and_then(|e| interp.get_attr(&e, "__class__").ok())
        .and_then(|c| interp.get_attr(&c, "__name__").ok())
        .and_then(|n| str_text(&n))
        .unwrap_or_else(|| "Exception".to_string());
    dbg_log(interp, this, 1, &format!("tarfile: {ty_name} {msg}"))?;
    Ok(())
}

fn handle_nonfatal_error(interp: &mut Interpreter, this: &Value, err: PyError) -> Result<()> {
    let errorlevel = int_i64(&interp.get_attr(this, "errorlevel")?).unwrap_or(1);
    if errorlevel > 1 {
        return Err(err);
    }
    let msg = err_str(interp, &err);
    dbg_log(interp, this, 1, &format!("tarfile: {msg}"))?;
    Ok(())
}

fn is_symlink_error(interp: &mut Interpreter, err: &PyError) -> bool {
    let mut classes = Vec::new();
    for name in ["AttributeError", "NotImplementedError", "OSError"] {
        if let Ok(c) = builtin_exc_class(name) {
            classes.push(c);
        }
    }
    err_matches_classes(interp, err, &classes)
}

fn get_extract_tarinfo(
    interp: &mut Interpreter,
    this: &Value,
    member: Value,
    filter_fn: &Value,
    path: &Value,
) -> Result<Option<Value>> {
    let tarinfo = if is_str(&member) {
        method(interp, this, "getmember", &[member])?
    } else {
        member
    };

    let unfiltered = tarinfo.clone();
    let os_err = builtin_exc_class("OSError")?;
    let filter_err = global_class("FilterError")?;
    let extract_err = global_class("ExtractError")?;

    let filtered = match try_except_classes(
        interp,
        &[os_err, filter_err, extract_err.clone()],
        |interp| call(interp, filter_fn.clone(), &[tarinfo, path.clone()]),
    )? {
        Ok(v) => v,
        Err(e) => {
            if err_matches_classes(interp, &e, &[extract_err]) {
                handle_nonfatal_error(interp, this, e)?;
            } else {
                handle_fatal_error(interp, this, e)?;
            }
            return Ok(None);
        }
    };

    if filtered.is_none() {
        let name = interp.get_attr(&unfiltered, "name")?;
        let name_repr = repr_of(interp, &name)?;
        dbg_log(interp, this, 2, &format!("tarfile: Excluded {name_repr}"))?;
        return Ok(None);
    }

    if method_truthy(interp, &filtered, "islnk", &[])? {
        let copy_mod = interp.load_module("copy")?;
        let copied = method(interp, &copy_mod, "copy", &[filtered])?;
        let linkname = interp.get_attr(&copied, "linkname")?;
        let link_target = os_path_call(interp, "join", &[path.clone(), linkname])?;
        interp.assign_attr(copied.clone(), "_link_target", link_target)?;
        return Ok(Some(copied));
    }
    Ok(Some(filtered))
}

fn extract_one(
    interp: &mut Interpreter,
    this: &Value,
    tarinfo: Value,
    path: &Value,
    set_attrs: bool,
    numeric_owner: bool,
) -> Result<()> {
    check_mode(interp, this, Some("r"))?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let targetpath = os_path_call(interp, "join", &[path.clone(), name])?;
    let os_err = builtin_exc_class("OSError")?;
    let extract_err = global_class("ExtractError")?;

    let res = try_except_classes(interp, &[os_err, extract_err.clone()], |interp| {
        method_kw(
            interp,
            this,
            "_extract_member",
            &[tarinfo, targetpath],
            &[
                ("set_attrs", Value::bool_(set_attrs)),
                ("numeric_owner", Value::bool_(numeric_owner)),
            ],
        )
    })?;
    if let Err(e) = res {
        if err_matches_classes(interp, &e, &[extract_err]) {
            handle_nonfatal_error(interp, this, e)?;
        } else {
            handle_fatal_error(interp, this, e)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// TarFile.__init__
// ---------------------------------------------------------------------------

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let mut name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let mut fileobj = b.take_or_none(3);
    let format = b.take_or_none(4);
    let tarinfo = b.take_or_none(5);
    let dereference = b.take_or_none(6);
    let ignore_zeros = b.take_or_none(7);
    let encoding = b.take_or_none(8);
    let errors = b.take_or(9, || Value::string("surrogateescape"));
    let pax_headers = b.take_or_none(10);
    let debug = b.take_or_none(11);
    let errorlevel = b.take_or_none(12);
    let copybufsize = b.take_or_none(13);

    let mut mode = str_text(&mode_val).unwrap_or_default();
    let mut inner_mode = match mode.as_str() {
        "r" => "rb",
        "a" => "r+b",
        "w" => "wb",
        "x" => "xb",
        _ => return Err(value_error("mode must be 'r', 'a', 'w' or 'x'")),
    }
    .to_string();

    let extfileobj: bool;
    if !truthy(interp, &fileobj)? {
        if mode == "a" {
            let exists = os_path_call(interp, "exists", std::slice::from_ref(&name))?;
            if !truthy(interp, &exists)? {
                mode = "w".to_string();
                inner_mode = "wb".to_string();
            }
        }
        let builtins = interp.load_module("builtins")?;
        let bltn_open = interp.get_attr(&builtins, "open")?;
        fileobj = call(
            interp,
            bltn_open,
            &[name.clone(), Value::string(&inner_mode)],
        )?;
        extfileobj = false;
    } else {
        if name.is_none()
            && let Some(fn_attr) = getattr_opt(interp, &fileobj, "name")?
            && (is_str(&fn_attr) || is_bytes(&fn_attr))
        {
            name = fn_attr;
        }
        if let Some(m_attr) = getattr_opt(interp, &fileobj, "mode")?
            && let Some(ms) = str_text(&m_attr)
        {
            inner_mode = ms;
        }
        extfileobj = true;
    }

    let abs_name = if truthy(interp, &name)? {
        os_path_call(interp, "abspath", std::slice::from_ref(&name))?
    } else {
        Value::none()
    };

    interp.assign_attr(this.clone(), "mode", Value::string(&mode))?;
    interp.assign_attr(this.clone(), "_mode", Value::string(&inner_mode))?;
    interp.assign_attr(this.clone(), "_extfileobj", Value::bool_(extfileobj))?;
    interp.assign_attr(this.clone(), "name", abs_name)?;
    interp.assign_attr(this.clone(), "fileobj", fileobj.clone())?;

    if !format.is_none() {
        interp.assign_attr(this.clone(), "format", format)?;
    }
    if !tarinfo.is_none() {
        interp.assign_attr(this.clone(), "tarinfo", tarinfo)?;
    }
    if !dereference.is_none() {
        interp.assign_attr(this.clone(), "dereference", dereference)?;
    }
    if !ignore_zeros.is_none() {
        interp.assign_attr(this.clone(), "ignore_zeros", ignore_zeros)?;
    }
    if !encoding.is_none() {
        interp.assign_attr(this.clone(), "encoding", encoding)?;
    }
    interp.assign_attr(this.clone(), "errors", errors)?;

    let effective_format = int_i64(&interp.get_attr(&this, "format")?).unwrap_or(PAX_FORMAT);
    if !pax_headers.is_none() && effective_format == PAX_FORMAT {
        interp.assign_attr(this.clone(), "pax_headers", pax_headers)?;
    } else {
        interp.assign_attr(this.clone(), "pax_headers", Value::dict(PyDict::default()))?;
    }

    if !debug.is_none() {
        interp.assign_attr(this.clone(), "debug", debug)?;
    }
    if !errorlevel.is_none() {
        interp.assign_attr(this.clone(), "errorlevel", errorlevel)?;
    }

    interp.assign_attr(this.clone(), "copybufsize", copybufsize)?;
    interp.assign_attr(this.clone(), "closed", Value::bool_(false))?;
    interp.assign_attr(this.clone(), "members", Value::list(Vec::new()))?;
    interp.assign_attr(this.clone(), "_loaded", Value::bool_(false))?;
    let init_offset = method(interp, &fileobj, "tell", &[])?;
    interp.assign_attr(this.clone(), "offset", init_offset)?;
    interp.assign_attr(this.clone(), "inodes", Value::dict(PyDict::default()))?;

    let setup_res: Result<()> = (|| {
        if mode == "r" {
            interp.assign_attr(this.clone(), "firstmember", Value::none())?;
            let first = method(interp, &this, "next", &[])?;
            interp.assign_attr(this.clone(), "firstmember", first)?;
        }

        if mode == "a" {
            let eof_err = global_class("EOFHeaderError")?;
            let hdr_err = global_class("HeaderError")?;
            loop {
                let off = interp.get_attr(&this, "offset")?;
                method(interp, &fileobj, "seek", std::slice::from_ref(&off))?;
                let ti_cls = interp.get_attr(&this, "tarinfo")?;
                let res =
                    try_except_classes(interp, &[eof_err.clone(), hdr_err.clone()], |interp| {
                        method(interp, &ti_cls, "fromtarfile", std::slice::from_ref(&this))
                    })?;
                match res {
                    Ok(ti) => {
                        let members = interp.get_attr(&this, "members")?;
                        members.list_push(ti)?;
                    }
                    Err(e) => {
                        if err_matches_classes(interp, &e, &[eof_err]) {
                            let off = interp.get_attr(&this, "offset")?;
                            method(interp, &fileobj, "seek", &[off])?;
                            break;
                        }
                        let msg = err_str(interp, &e);
                        return Err(raise_mod_exc_msg(interp, "ReadError", msg));
                    }
                }
            }
        }

        if matches!(mode.as_str(), "a" | "w" | "x") {
            interp.assign_attr(this.clone(), "_loaded", Value::bool_(true))?;
            let pax = interp.get_attr(&this, "pax_headers")?;
            if truthy(interp, &pax)? {
                let pax_copy = method(interp, &pax, "copy", &[])?;
                let ti_cls = interp.get_attr(&this, "tarinfo")?;
                let buf = method(interp, &ti_cls, "create_pax_global_header", &[pax_copy])?;
                let buf_len = bytes_vec(interp, &buf)?.len() as i64;
                method(interp, &fileobj, "write", &[buf])?;
                let cur_off = int_i64(&interp.get_attr(&this, "offset")?).unwrap_or(0);
                interp.assign_attr(this.clone(), "offset", Value::int(cur_off + buf_len))?;
            }
        }
        Ok(())
    })();

    if let Err(err) = setup_res {
        if !extfileobj {
            swallow(|| method(interp, &fileobj, "close", &[]));
        }
        interp.assign_attr(this, "closed", Value::bool_(true))?;
        return Err(err);
    }

    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Alternate constructors: open, taropen, gzopen, bz2open, xzopen
// ---------------------------------------------------------------------------

pub(super) fn open_classmethod(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_OPEN, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let fileobj = b.take_or_none(3);
    let bufsize = b.take_or(4, || Value::int(RECORDSIZE as i64));
    let mut kwargs = b.var_kw;

    if !truthy(interp, &name)? && !truthy(interp, &fileobj)? {
        return Err(value_error("nothing to open"));
    }

    let mode = str_text(&mode_val).ok_or_else(|| value_error("undiscernible mode"))?;

    if mode == "r" || mode == "r:*" {
        let open_meth = interp.get_attr(&cls, "OPEN_METH")?;
        let mut methods: Vec<(String, String)> = Vec::new();
        if let Some(d) = open_meth.as_dict() {
            for (k, v) in d.iter() {
                if let (PyKey::Str(ks), Some(vs)) = (k, str_text(v)) {
                    methods.push((ks.to_string(), vs));
                }
            }
        }
        // Sort compressed methods first alphabetically, then taropen last.
        methods.sort_by(|a, b| {
            let a_tar = a.1 == "taropen";
            let b_tar = b.1 == "taropen";
            a_tar.cmp(&b_tar).then_with(|| a.0.cmp(&b.0))
        });

        let read_err = global_class("ReadError")?;
        let comp_err = global_class("CompressionError")?;
        let mut error_msgs: Vec<String> = Vec::new();

        for (comptype, meth_name) in methods {
            let func = interp.get_attr(&cls, &meth_name)?;
            let saved_pos = if !fileobj.is_none() {
                Some(method(interp, &fileobj, "tell", &[])?)
            } else {
                None
            };
            let attempt =
                try_except_classes(interp, &[read_err.clone(), comp_err.clone()], |interp| {
                    call_expanded(
                        interp,
                        func,
                        &[name.clone(), Value::string("r"), fileobj.clone()],
                        &kwargs,
                    )
                })?;
            match attempt {
                Ok(tf) => return Ok(tf),
                Err(e) => {
                    let er = err_repr(interp, &e);
                    error_msgs.push(format!("- method {comptype}: {er}"));
                    if let Some(pos) = saved_pos {
                        method(interp, &fileobj, "seek", &[pos])?;
                    }
                }
            }
        }
        let summary = error_msgs.join("\n");
        return Err(raise_mod_exc_msg(
            interp,
            "ReadError",
            format!("file could not be opened successfully:\n{summary}"),
        ));
    }

    if let Some((fm, ct)) = mode.split_once(':') {
        let filemode = if fm.is_empty() { "r" } else { fm };
        let comptype = if ct.is_empty() { "tar" } else { ct };
        let open_meth = interp.get_attr(&cls, "OPEN_METH")?;
        let meth_name_opt = open_meth
            .as_dict()
            .and_then(|d| d.get(&PyKey::str_from(comptype)).cloned())
            .and_then(|v| str_text(&v));
        let Some(meth_name) = meth_name_opt else {
            return Err(raise_mod_exc_msg(
                interp,
                "CompressionError",
                format!("unknown compression type {comptype:?}"),
            ));
        };
        let func = interp.get_attr(&cls, &meth_name)?;
        return call_expanded(
            interp,
            func,
            &[name, Value::string(filemode), fileobj],
            &kwargs,
        );
    }

    if let Some((fm, ct)) = mode.split_once('|') {
        let filemode = if fm.is_empty() { "r" } else { fm };
        let comptype = if ct.is_empty() { "tar" } else { ct };
        if filemode != "r" && filemode != "w" {
            return Err(value_error("mode must be 'r' or 'w'"));
        }
        let mut compresslevel = Value::int(9);
        if let Some(idx) = kwargs.iter().position(|(k, _)| k == "compresslevel") {
            compresslevel = kwargs.remove(idx).1;
        }
        let stream_cls = global("_Stream")?;
        let stream = call(
            interp,
            stream_cls,
            &[
                name.clone(),
                Value::string(filemode),
                Value::string(comptype),
                fileobj,
                bufsize,
                compresslevel,
            ],
        )?;
        let opened = call_expanded(
            interp,
            cls,
            &[name, Value::string(filemode), stream.clone()],
            &kwargs,
        );
        match opened {
            Ok(t) => {
                interp.assign_attr(t.clone(), "_extfileobj", Value::bool_(false))?;
                return Ok(t);
            }
            Err(err) => {
                swallow(|| method(interp, &stream, "close", &[]));
                return Err(err);
            }
        }
    }

    if matches!(mode.as_str(), "a" | "w" | "x") {
        let func = interp.get_attr(&cls, "taropen")?;
        return call_expanded(interp, func, &[name, Value::string(mode), fileobj], &kwargs);
    }

    Err(value_error("undiscernible mode"))
}

pub(super) fn taropen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TAROPEN, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let fileobj = b.take_or_none(3);
    let mode = str_text(&mode_val).unwrap_or_default();
    if !matches!(mode.as_str(), "r" | "a" | "w" | "x") {
        return Err(value_error("mode must be 'r', 'a', 'w' or 'x'"));
    }
    call_expanded(interp, cls, &[name, mode_val, fileobj], &b.var_kw)
}

pub(super) fn gzopen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_GZOPEN, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let fileobj = b.take_or_none(3);
    let compresslevel = b.take_or(4, || Value::int(9));

    let mode = str_text(&mode_val).unwrap_or_default();
    if !matches!(mode.as_str(), "r" | "w" | "x") {
        return Err(value_error("mode must be 'r', 'w' or 'x'"));
    }

    let gzip_mod = match interp.load_module("gzip") {
        Ok(m) => m,
        Err(_) => {
            return Err(raise_mod_exc_msg(
                interp,
                "CompressionError",
                "gzip module is not available",
            ));
        }
    };
    let gzip_cls = interp.get_attr(&gzip_mod, "GzipFile")?;
    let os_err = builtin_exc_class("OSError")?;

    let gzfile = match try_except_classes(interp, std::slice::from_ref(&os_err), |interp| {
        call(
            interp,
            gzip_cls,
            &[
                name.clone(),
                Value::string(format!("{mode}b")),
                compresslevel,
                fileobj.clone(),
            ],
        )
    })? {
        Ok(f) => f,
        Err(e) => {
            if !fileobj.is_none() && mode == "r" {
                return Err(raise_mod_exc_msg(interp, "ReadError", "not a gzip file"));
            }
            return Err(e);
        }
    };

    let taropen_fn = interp.get_attr(&cls, "taropen")?;
    let res = call_expanded(
        interp,
        taropen_fn,
        &[name, mode_val, gzfile.clone()],
        &b.var_kw,
    );
    match res {
        Ok(t) => {
            interp.assign_attr(t.clone(), "_extfileobj", Value::bool_(false))?;
            Ok(t)
        }
        Err(e) => {
            swallow(|| method(interp, &gzfile, "close", &[]));
            if mode == "r" && err_matches_classes(interp, &e, &[os_err]) {
                return Err(raise_mod_exc_msg(interp, "ReadError", "not a gzip file"));
            }
            Err(e)
        }
    }
}

pub(super) fn bz2open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_BZ2OPEN, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let fileobj = b.take_or_none(3);
    let compresslevel = b.take_or(4, || Value::int(9));

    let mode = str_text(&mode_val).unwrap_or_default();
    if !matches!(mode.as_str(), "r" | "w" | "x") {
        return Err(value_error("mode must be 'r', 'w' or 'x'"));
    }

    let bz2_mod = match interp.load_module("bz2") {
        Ok(m) => m,
        Err(_) => {
            return Err(raise_mod_exc_msg(
                interp,
                "CompressionError",
                "bz2 module is not available",
            ));
        }
    };
    let bz2_cls = interp.get_attr(&bz2_mod, "BZ2File")?;
    let target = if truthy(interp, &fileobj)? {
        fileobj
    } else {
        name.clone()
    };
    let bz2file = call_kw(
        interp,
        bz2_cls,
        &[target, mode_val.clone()],
        &[("compresslevel", compresslevel)],
    )?;

    let os_err = builtin_exc_class("OSError")?;
    let eof_err = builtin_exc_class("EOFError")?;
    let taropen_fn = interp.get_attr(&cls, "taropen")?;
    let res = call_expanded(
        interp,
        taropen_fn,
        &[name, mode_val, bz2file.clone()],
        &b.var_kw,
    );
    match res {
        Ok(t) => {
            interp.assign_attr(t.clone(), "_extfileobj", Value::bool_(false))?;
            Ok(t)
        }
        Err(e) => {
            swallow(|| method(interp, &bz2file, "close", &[]));
            if mode == "r" && err_matches_classes(interp, &e, &[os_err, eof_err]) {
                return Err(raise_mod_exc_msg(interp, "ReadError", "not a bzip2 file"));
            }
            Err(e)
        }
    }
}

pub(super) fn xzopen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_XZOPEN, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let fileobj = b.take_or_none(3);
    let preset = b.take_or_none(4);

    let mode = str_text(&mode_val).unwrap_or_default();
    if !matches!(mode.as_str(), "r" | "w" | "x") {
        return Err(value_error("mode must be 'r', 'w' or 'x'"));
    }

    let lzma_mod = match interp.load_module("lzma") {
        Ok(m) => m,
        Err(_) => {
            return Err(raise_mod_exc_msg(
                interp,
                "CompressionError",
                "lzma module is not available",
            ));
        }
    };
    let lzma_cls = interp.get_attr(&lzma_mod, "LZMAFile")?;
    let lzma_err = match interp.get_attr(&lzma_mod, "LZMAError")?.kind() {
        ValueKind::PyClass(c) => Rc::clone(c),
        _ => builtin_exc_class("Exception")?,
    };
    let eof_err = builtin_exc_class("EOFError")?;

    let target = if truthy(interp, &fileobj)? {
        fileobj
    } else {
        name.clone()
    };
    let lzmafile = call_kw(
        interp,
        lzma_cls,
        &[target, mode_val.clone()],
        &[("preset", preset)],
    )?;

    let taropen_fn = interp.get_attr(&cls, "taropen")?;
    let res = call_expanded(
        interp,
        taropen_fn,
        &[name, mode_val, lzmafile.clone()],
        &b.var_kw,
    );
    match res {
        Ok(t) => {
            interp.assign_attr(t.clone(), "_extfileobj", Value::bool_(false))?;
            Ok(t)
        }
        Err(e) => {
            swallow(|| method(interp, &lzmafile, "close", &[]));
            if mode == "r" && err_matches_classes(interp, &e, &[lzma_err, eof_err]) {
                return Err(raise_mod_exc_msg(interp, "ReadError", "not an lzma file"));
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Public methods: close, getmember, getmembers, getnames, gettarinfo, list,
// add, addfile, extractall, extract, extractfile, next, __iter__, __enter__, __exit__
// ---------------------------------------------------------------------------

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);

    if attr_truthy(interp, &this, "closed")? {
        return Ok(Value::none());
    }
    interp.assign_attr(this.clone(), "closed", Value::bool_(true))?;

    let mode = str_text(&interp.get_attr(&this, "mode")?).unwrap_or_default();
    let fileobj = interp.get_attr(&this, "fileobj")?;
    let extfileobj = attr_truthy(interp, &this, "_extfileobj")?;

    let write_res: Result<()> = (|| {
        if matches!(mode.as_str(), "a" | "w" | "x") {
            let eof_blocks = vec![0u8; BLOCKSIZE * 2];
            method(interp, &fileobj, "write", &[Value::bytes(eof_blocks)])?;
            let cur_off = int_i64(&interp.get_attr(&this, "offset")?).unwrap_or(0);
            let new_off = cur_off + (BLOCKSIZE * 2) as i64;
            interp.assign_attr(this.clone(), "offset", Value::int(new_off))?;
            let rem = (new_off as usize) % RECORDSIZE;
            if rem > 0 {
                let pad = vec![0u8; RECORDSIZE - rem];
                method(interp, &fileobj, "write", &[Value::bytes(pad)])?;
            }
        }
        Ok(())
    })();

    let close_res = if !extfileobj {
        method(interp, &fileobj, "close", &[]).map(|_| ())
    } else {
        Ok(())
    };

    write_res?;
    close_res?;
    Ok(Value::none())
}

pub(super) fn getmember(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_GETMEMBER, args)?;
    let this = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let name = str_text(&name_val).ok_or_else(|| type_error("member name must be str"))?;
    let stripped = name.trim_end_matches('/');
    let ti = method(interp, &this, "_getmember", &[Value::string(stripped)])?;
    if ti.is_none() {
        let name_repr = repr_of(interp, &name_val)?;
        return Err(key_error(format!("filename {name_repr} not found")));
    }
    Ok(ti)
}

pub(super) fn getmembers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    check_mode(interp, &this, None)?;
    if !attr_truthy(interp, &this, "_loaded")? {
        method(interp, &this, "_load", &[])?;
    }
    interp.get_attr(&this, "members")
}

pub(super) fn getnames(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let members = method(interp, &this, "getmembers", &[])?;
    let mut out = Vec::new();
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &members)?;
    while let Some(m) = iter.next(interp)? {
        out.push(interp.get_attr(&m, "name")?);
    }
    Ok(Value::list(out))
}

pub(super) fn gettarinfo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_GETTARINFO, args)?;
    let this = b.take_or_none(0);
    let mut name = b.take_or_none(1);
    let arcname_opt = b.take_or_none(2);
    let fileobj = b.take_or_none(3);

    check_mode(interp, &this, Some("awx"))?;

    if !fileobj.is_none() {
        name = interp.get_attr(&fileobj, "name")?;
    }

    let arcname_raw = if arcname_opt.is_none() {
        name.clone()
    } else {
        arcname_opt
    };
    let arcname_s = fspath_to_str(interp, &arcname_raw)?;
    let split_pair = os_path_call(interp, "splitdrive", &[Value::string(arcname_s)])?;
    let mut sp_iter = crate::interpreter::ConsumerIterator::new(interp, &split_pair)?;
    let _drv = sp_iter.next(interp)?;
    let mut arcname = sp_iter
        .next(interp)?
        .and_then(|v| str_text(&v))
        .unwrap_or_default();
    let sep = os_sep(interp)?;
    if !sep.is_empty() && sep != "/" {
        arcname = arcname.replace(&sep, "/");
    }
    arcname = arcname.trim_start_matches('/').to_string();

    let ti_cls = interp.get_attr(&this, "tarinfo")?;
    let tarinfo = call(interp, ti_cls, &[])?;
    interp.assign_attr(tarinfo.clone(), "tarfile", this.clone())?;

    let os = interp.load_module("os")?;
    let deref = attr_truthy(interp, &this, "dereference")?;
    let statres = if fileobj.is_none() {
        if !deref {
            method(interp, &os, "lstat", std::slice::from_ref(&name))?
        } else {
            method(interp, &os, "stat", std::slice::from_ref(&name))?
        }
    } else {
        let fd = method(interp, &fileobj, "fileno", &[])?;
        method(interp, &os, "fstat", &[fd])?
    };

    let stmd = int_i64(&interp.get_attr(&statres, "st_mode")?).unwrap_or(0);
    let stat_mod = interp.load_module("stat")?;
    let mut linkname = String::new();

    let is_reg = method_truthy(interp, &stat_mod, "S_ISREG", &[Value::int(stmd)])?;
    let is_dir = method_truthy(interp, &stat_mod, "S_ISDIR", &[Value::int(stmd)])?;
    let is_fifo = method_truthy(interp, &stat_mod, "S_ISFIFO", &[Value::int(stmd)])?;
    let is_lnk = method_truthy(interp, &stat_mod, "S_ISLNK", &[Value::int(stmd)])?;
    let is_chr = method_truthy(interp, &stat_mod, "S_ISCHR", &[Value::int(stmd)])?;
    let is_blk = method_truthy(interp, &stat_mod, "S_ISBLK", &[Value::int(stmd)])?;

    let ftype: &[u8] = if is_reg {
        let st_ino = int_i64(&interp.get_attr(&statres, "st_ino")?).unwrap_or(0);
        let st_dev = int_i64(&interp.get_attr(&statres, "st_dev")?).unwrap_or(0);
        let st_nlink = int_i64(&interp.get_attr(&statres, "st_nlink")?).unwrap_or(1);
        let inodes = interp.get_attr(&this, "inodes")?;
        let inode_key = Value::tuple(vec![Value::int(st_ino), Value::int(st_dev)]);
        let existing_target = if !deref && st_nlink > 1 {
            let contains = interp.eval_in(inodes.clone(), inode_key.clone())?;
            if truthy(interp, &contains)? {
                let target = method(interp, &inodes, "get", std::slice::from_ref(&inode_key))?;
                str_text(&target)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(target_name) = existing_target
            && target_name != arcname
        {
            linkname = target_name;
            LNKTYPE
        } else {
            if st_ino != 0 {
                let _ = method(
                    interp,
                    &inodes,
                    "__setitem__",
                    &[inode_key, Value::string(&arcname)],
                );
            }
            REGTYPE
        }
    } else if is_dir {
        DIRTYPE
    } else if is_fifo {
        FIFOTYPE
    } else if is_lnk {
        let target = method(interp, &os, "readlink", std::slice::from_ref(&name))?;
        linkname = fspath_to_str(interp, &target)?;
        SYMTYPE
    } else if is_chr {
        CHRTYPE
    } else if is_blk {
        BLKTYPE
    } else {
        return Ok(Value::none());
    };

    let st_uid = interp.get_attr(&statres, "st_uid")?;
    let st_gid = interp.get_attr(&statres, "st_gid")?;
    let st_size = if ftype == REGTYPE {
        interp.get_attr(&statres, "st_size")?
    } else {
        Value::int(0)
    };
    let st_mtime = interp.get_attr(&statres, "st_mtime")?;

    interp.assign_attr(tarinfo.clone(), "name", Value::string(arcname))?;
    interp.assign_attr(tarinfo.clone(), "mode", Value::int(stmd))?;
    interp.assign_attr(tarinfo.clone(), "uid", st_uid.clone())?;
    interp.assign_attr(tarinfo.clone(), "gid", st_gid.clone())?;
    interp.assign_attr(tarinfo.clone(), "size", st_size)?;
    interp.assign_attr(tarinfo.clone(), "mtime", st_mtime)?;
    interp.assign_attr(tarinfo.clone(), "type", Value::bytes(ftype.to_vec()))?;
    interp.assign_attr(tarinfo.clone(), "linkname", Value::string(linkname))?;

    if let Ok(pwd_mod) = interp.load_module("pwd")
        && let Ok(entry) = method(interp, &pwd_mod, "getpwuid", std::slice::from_ref(&st_uid))
        && let Ok(uname) = method(interp, &entry, "__getitem__", &[Value::int(0)])
    {
        interp.assign_attr(tarinfo.clone(), "uname", uname)?;
    }
    if let Ok(grp_mod) = interp.load_module("grp")
        && let Ok(entry) = method(interp, &grp_mod, "getgrgid", std::slice::from_ref(&st_gid))
        && let Ok(gname) = method(interp, &entry, "__getitem__", &[Value::int(0)])
    {
        interp.assign_attr(tarinfo.clone(), "gname", gname)?;
    }

    if (ftype == CHRTYPE || ftype == BLKTYPE)
        && hasattr(interp, &os, "major")?
        && hasattr(interp, &os, "minor")?
        && let Some(rdev) = getattr_opt(interp, &statres, "st_rdev")?
    {
        let maj = method(interp, &os, "major", std::slice::from_ref(&rdev))?;
        let min = method(interp, &os, "minor", &[rdev])?;
        interp.assign_attr(tarinfo.clone(), "devmajor", maj)?;
        interp.assign_attr(tarinfo.clone(), "devminor", min)?;
    }

    Ok(tarinfo)
}

pub(super) fn list_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LIST, args)?;
    let this = b.take_or_none(0);
    let verbose = truthy(interp, &b.take_or(1, || Value::bool_(true)))?;
    let members_arg = b.take_or_none(2);

    check_mode(interp, &this, None)?;

    let members = if members_arg.is_none() {
        this.clone()
    } else {
        members_arg
    };
    let stat_mod = interp.load_module("stat")?;
    let time_mod = interp.load_module("time")?;

    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &members)?;
    while let Some(tarinfo) = iter.next(interp)? {
        if verbose {
            let mode = interp.get_attr(&tarinfo, "mode")?;
            if mode.is_none() {
                safe_print_str(interp, "??????????")?;
            } else {
                let fm = method(interp, &stat_mod, "filemode", &[mode])?;
                safe_print_str(interp, &str_text(&fm).unwrap_or_default())?;
            }
            let uname = interp.get_attr(&tarinfo, "uname")?;
            let uid = interp.get_attr(&tarinfo, "uid")?;
            let gname = interp.get_attr(&tarinfo, "gname")?;
            let gid = interp.get_attr(&tarinfo, "gid")?;
            let u_val = if truthy(interp, &uname)? { uname } else { uid };
            let g_val = if truthy(interp, &gname)? { gname } else { gid };
            let u_str = str_text(&call(interp, Value::builtin_function("str"), &[u_val])?)
                .unwrap_or_default();
            let g_str = str_text(&call(interp, Value::builtin_function("str"), &[g_val])?)
                .unwrap_or_default();
            safe_print_str(interp, &format!("{u_str}/{g_str}"))?;

            let is_chr = method_truthy(interp, &tarinfo, "ischr", &[])?;
            let is_blk = method_truthy(interp, &tarinfo, "isblk", &[])?;
            if is_chr || is_blk {
                let maj = int_i64(&interp.get_attr(&tarinfo, "devmajor")?).unwrap_or(0);
                let min = int_i64(&interp.get_attr(&tarinfo, "devminor")?).unwrap_or(0);
                safe_print_str(interp, &format!("{:>10}", format!("{maj},{min}")))?;
            } else {
                let sz = int_i64(&interp.get_attr(&tarinfo, "size")?).unwrap_or(0);
                safe_print_str(interp, &format!("{sz:>10}"))?;
            }

            let mtime = interp.get_attr(&tarinfo, "mtime")?;
            if mtime.is_none() {
                safe_print_str(interp, "????-??-?? ??:??:??")?;
            } else {
                let lt = method(interp, &time_mod, "localtime", &[mtime])?;
                let mut parts = [0i64; 6];
                for (i, slot) in parts.iter_mut().enumerate() {
                    let v = method(interp, &lt, "__getitem__", &[Value::int(i as i64)])?;
                    *slot = int_i64(&v).unwrap_or(0);
                }
                safe_print_str(
                    interp,
                    &format!(
                        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
                        parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]
                    ),
                )?;
            }
        }

        let name = str_text(&interp.get_attr(&tarinfo, "name")?).unwrap_or_default();
        let is_dir = method_truthy(interp, &tarinfo, "isdir", &[])?;
        let display_name = if is_dir { format!("{name}/") } else { name };
        safe_print_str(interp, &display_name)?;

        if verbose {
            if method_truthy(interp, &tarinfo, "issym", &[])? {
                let ln = str_text(&interp.get_attr(&tarinfo, "linkname")?).unwrap_or_default();
                safe_print_str(interp, &format!("-> {ln}"))?;
            }
            if method_truthy(interp, &tarinfo, "islnk", &[])? {
                let ln = str_text(&interp.get_attr(&tarinfo, "linkname")?).unwrap_or_default();
                safe_print_str(interp, &format!("link to {ln}"))?;
            }
        }
        call(interp, Value::builtin_function("print"), &[])?;
    }
    Ok(Value::none())
}

pub(super) fn add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ADD, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let arcname = b.take_or(2, || name.clone());
    let recursive = truthy(interp, &b.take_or(3, || Value::bool_(true)))?;
    let filter = b.take_or_none(4);

    check_mode(interp, &this, Some("awx"))?;

    let self_name = interp.get_attr(&this, "name")?;
    if !self_name.is_none() {
        let abs_name = os_path_call(interp, "abspath", std::slice::from_ref(&name))?;
        if compare(interp, &abs_name, BinaryOp::Eq, &self_name)? {
            let nr = repr_of(interp, &name)?;
            dbg_log(interp, &this, 2, &format!("tarfile: Skipped {nr}"))?;
            return Ok(Value::none());
        }
    }

    let name_s = fspath_to_str(interp, &name)?;
    dbg_log(interp, &this, 1, &name_s)?;

    let mut tarinfo = method(
        interp,
        &this,
        "gettarinfo",
        &[name.clone(), arcname.clone()],
    )?;
    if tarinfo.is_none() {
        let nr = repr_of(interp, &name)?;
        dbg_log(interp, &this, 1, &format!("tarfile: Unsupported type {nr}"))?;
        return Ok(Value::none());
    }

    if !filter.is_none() {
        tarinfo = call(interp, filter.clone(), &[tarinfo])?;
        if tarinfo.is_none() {
            let nr = repr_of(interp, &name)?;
            dbg_log(interp, &this, 2, &format!("tarfile: Excluded {nr}"))?;
            return Ok(Value::none());
        }
    }

    if method_truthy(interp, &tarinfo, "isreg", &[])? {
        let builtins = interp.load_module("builtins")?;
        let bltn_open = interp.get_attr(&builtins, "open")?;
        let f = call(interp, bltn_open, &[name, Value::string("rb")])?;
        let add_res = method(interp, &this, "addfile", &[tarinfo, f.clone()]);
        let close_res = method(interp, &f, "close", &[]);
        add_res?;
        close_res?;
    } else if method_truthy(interp, &tarinfo, "isdir", &[])? {
        method(interp, &this, "addfile", &[tarinfo])?;
        if recursive {
            let os = interp.load_module("os")?;
            let entries = method(interp, &os, "listdir", std::slice::from_ref(&name))?;
            let sorted = call(interp, Value::builtin_function("sorted"), &[entries])?;
            let mut iter = crate::interpreter::ConsumerIterator::new(interp, &sorted)?;
            while let Some(entry) = iter.next(interp)? {
                let child_path = os_path_call(interp, "join", &[name.clone(), entry.clone()])?;
                let child_arc = os_path_call(interp, "join", &[arcname.clone(), entry])?;
                method_kw(
                    interp,
                    &this,
                    "add",
                    &[child_path, child_arc, Value::bool_(recursive)],
                    &[("filter", filter.clone())],
                )?;
            }
        }
    } else {
        method(interp, &this, "addfile", &[tarinfo])?;
    }

    Ok(Value::none())
}

pub(super) fn addfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ADDFILE, args)?;
    let this = b.take_or_none(0);
    let tarinfo_in = b.take_or_none(1);
    let fileobj = b.take_or_none(2);

    check_mode(interp, &this, Some("awx"))?;

    let copy_mod = interp.load_module("copy")?;
    let tarinfo = method(interp, &copy_mod, "copy", &[tarinfo_in])?;

    let format = interp.get_attr(&this, "format")?;
    let encoding = interp.get_attr(&this, "encoding")?;
    let errors = interp.get_attr(&this, "errors")?;
    let buf = method(interp, &tarinfo, "tobuf", &[format, encoding, errors])?;
    let buf_len = bytes_vec(interp, &buf)?.len() as i64;

    let dst = interp.get_attr(&this, "fileobj")?;
    method(interp, &dst, "write", &[buf])?;
    let mut offset = int_i64(&interp.get_attr(&this, "offset")?).unwrap_or(0);
    offset += buf_len;
    interp.assign_attr(this.clone(), "offset", Value::int(offset))?;

    let copybufsize = interp.get_attr(&this, "copybufsize")?;
    let bufsize = if copybufsize.is_none() {
        None
    } else {
        int_i64(&copybufsize)
    };

    if !fileobj.is_none() {
        let size = int_i64(&interp.get_attr(&tarinfo, "size")?).unwrap_or(0);
        let os_err = Value::py_class(builtin_exc_class("OSError")?);
        copyfileobj_impl(interp, &fileobj, &dst, Some(size), &os_err, bufsize)?;
        let bs = BLOCKSIZE as i64;
        let mut blocks = size / bs;
        let rem = size % bs;
        if rem > 0 {
            let pad = vec![0u8; (bs - rem) as usize];
            method(interp, &dst, "write", &[Value::bytes(pad)])?;
            blocks += 1;
        }
        offset += blocks * bs;
        interp.assign_attr(this.clone(), "offset", Value::int(offset))?;
    }

    let members = interp.get_attr(&this, "members")?;
    members.list_push(tarinfo)?;
    Ok(Value::none())
}

pub(super) fn get_filter_function(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GET_FILTER_FN, args)?;
    let this = b.take_or_none(0);
    let filter = b.take_or_none(1);

    if filter.is_none() {
        let ef = interp.get_attr(&this, "extraction_filter")?;
        if ef.is_none() {
            let warnings = interp.load_module("warnings")?;
            let dep_warn = Value::py_class(builtin_exc_class("DeprecationWarning")?);
            method(
                interp,
                &warnings,
                "warn_explicit",
                &[
                    Value::string(
                        "Python 3.14 will, by default, filter extracted tar \
                         archives and reject files or modify their metadata. \
                         Use the filter argument to control this behavior.",
                    ),
                    dep_warn,
                    Value::string("tarfile.py"),
                    Value::int(2221),
                    Value::string("tarfile"),
                ],
            )?;
            return global("fully_trusted_filter");
        }
        if is_str(&ef) {
            return Err(type_error(
                "String names are not supported for TarFile.extraction_filter. \
                 Use a function such as tarfile.data_filter directly.",
            ));
        }
        return Ok(ef);
    }

    if is_callable(interp, &filter)? {
        return Ok(filter);
    }

    let named = global("_NAMED_FILTERS")?;
    if let Some(d) = named.as_dict()
        && let Some(key_s) = str_text(&filter)
        && let Some(fn_val) = d.get(&PyKey::str_from(&key_s))
    {
        return Ok(fn_val.clone());
    }
    let fr = repr_of(interp, &filter)?;
    Err(value_error(format!("filter {fr} not found")))
}

pub(super) fn extractall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXTRACTALL, args)?;
    let this = b.take_or_none(0);
    let path = b.take_or(1, || Value::string("."));
    let members_arg = b.take_or_none(2);
    let numeric_owner = truthy(interp, &b.take_or(3, || Value::bool_(false)))?;
    let filter = b.take_or_none(4);

    let filter_fn = method(interp, &this, "_get_filter_function", &[filter])?;
    let members = if members_arg.is_none() {
        this.clone()
    } else {
        members_arg
    };

    let mut directories: Vec<(String, Value)> = Vec::new();
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &members)?;
    while let Some(member) = iter.next(interp)? {
        let Some(tarinfo) = get_extract_tarinfo(interp, &this, member, &filter_fn, &path)? else {
            continue;
        };
        let is_dir = method_truthy(interp, &tarinfo, "isdir", &[])?;
        if is_dir {
            let name = str_text(&interp.get_attr(&tarinfo, "name")?).unwrap_or_default();
            directories.push((name, tarinfo.clone()));
        }
        extract_one(interp, &this, tarinfo, &path, !is_dir, numeric_owner)?;
    }

    // Reverse sort directories by name so children get attrs before parents.
    directories.sort_by(|a, b| b.0.cmp(&a.0));

    let extract_err = global_class("ExtractError")?;
    for (_, tarinfo) in directories {
        let name = interp.get_attr(&tarinfo, "name")?;
        let dirpath = os_path_call(interp, "join", &[path.clone(), name])?;
        let res = try_except_classes(interp, std::slice::from_ref(&extract_err), |interp| {
            method_kw(
                interp,
                &this,
                "chown",
                &[tarinfo.clone(), dirpath.clone()],
                &[("numeric_owner", Value::bool_(numeric_owner))],
            )?;
            method(interp, &this, "utime", &[tarinfo.clone(), dirpath.clone()])?;
            method(interp, &this, "chmod", &[tarinfo, dirpath])?;
            Ok(())
        })?;
        if let Err(e) = res {
            handle_nonfatal_error(interp, &this, e)?;
        }
    }

    Ok(Value::none())
}

pub(super) fn extract(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXTRACT, args)?;
    let this = b.take_or_none(0);
    let member = b.take_or_none(1);
    let path = b.take_or(2, || Value::string(""));
    let set_attrs = truthy(interp, &b.take_or(3, || Value::bool_(true)))?;
    let numeric_owner = truthy(interp, &b.take_or(4, || Value::bool_(false)))?;
    let filter = b.take_or_none(5);

    let filter_fn = method(interp, &this, "_get_filter_function", &[filter])?;
    if let Some(tarinfo) = get_extract_tarinfo(interp, &this, member, &filter_fn, &path)? {
        extract_one(interp, &this, tarinfo, &path, set_attrs, numeric_owner)?;
    }
    Ok(Value::none())
}

pub(super) fn extractfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXTRACTFILE, args)?;
    let this = b.take_or_none(0);
    let member = b.take_or_none(1);

    check_mode(interp, &this, Some("r"))?;

    let tarinfo = if is_str(&member) {
        method(interp, &this, "getmember", &[member])?
    } else {
        member
    };

    let is_reg = method_truthy(interp, &tarinfo, "isreg", &[])?;
    let ftype_val = interp.get_attr(&tarinfo, "type")?;
    let ftype = bytes_vec(interp, &ftype_val)?;
    if is_reg || !SUPPORTED_TYPES.contains(&ftype.as_slice()) {
        let fileobject_cls = interp.get_attr(&this, "fileobject")?;
        return call(interp, fileobject_cls, &[this, tarinfo]);
    }

    let is_lnk = method_truthy(interp, &tarinfo, "islnk", &[])?;
    let is_sym = method_truthy(interp, &tarinfo, "issym", &[])?;
    if is_lnk || is_sym {
        let fileobj = interp.get_attr(&this, "fileobj")?;
        let stream_cls = global_class("_Stream")?;
        if is_instance_of(&fileobj, &stream_cls) {
            return Err(raise_mod_exc_msg(
                interp,
                "StreamError",
                "cannot extract (sym)link as file object",
            ));
        }
        let target = method(interp, &this, "_find_link_target", &[tarinfo])?;
        return method(interp, &this, "extractfile", &[target]);
    }

    Ok(Value::none())
}

pub(super) fn extract_member(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXTRACT_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath_val = b.take_or_none(2);
    let set_attrs = truthy(interp, &b.take_or(3, || Value::bool_(true)))?;
    let numeric_owner = truthy(interp, &b.take_or(4, || Value::bool_(false)))?;

    let sep = os_sep(interp)?;
    let mut targetpath_s = fspath_to_str(interp, &targetpath_val)?;
    targetpath_s = targetpath_s.trim_end_matches('/').to_string();
    if sep != "/" {
        targetpath_s = targetpath_s.replace('/', &sep);
    }
    let targetpath = Value::string(targetpath_s);

    let upperdirs = os_path_call(interp, "dirname", std::slice::from_ref(&targetpath))?;
    if truthy(interp, &upperdirs)? {
        let exists = os_path_call(interp, "exists", std::slice::from_ref(&upperdirs))?;
        if !truthy(interp, &exists)? {
            let os = interp.load_module("os")?;
            method(interp, &os, "makedirs", &[upperdirs])?;
        }
    }

    let is_lnk = method_truthy(interp, &tarinfo, "islnk", &[])?;
    let is_sym = method_truthy(interp, &tarinfo, "issym", &[])?;
    let name_s = str_text(&interp.get_attr(&tarinfo, "name")?).unwrap_or_default();
    if is_lnk || is_sym {
        let ln = str_text(&interp.get_attr(&tarinfo, "linkname")?).unwrap_or_default();
        dbg_log(interp, &this, 1, &format!("{name_s} -> {ln}"))?;
    } else {
        dbg_log(interp, &this, 1, &name_s)?;
    }

    let is_reg = method_truthy(interp, &tarinfo, "isreg", &[])?;
    let is_dir = method_truthy(interp, &tarinfo, "isdir", &[])?;
    let is_fifo = method_truthy(interp, &tarinfo, "isfifo", &[])?;
    let is_chr = method_truthy(interp, &tarinfo, "ischr", &[])?;
    let is_blk = method_truthy(interp, &tarinfo, "isblk", &[])?;
    let ftype_val = interp.get_attr(&tarinfo, "type")?;
    let ftype = bytes_vec(interp, &ftype_val)?;

    if is_reg {
        method(
            interp,
            &this,
            "makefile",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else if is_dir {
        method(
            interp,
            &this,
            "makedir",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else if is_fifo {
        method(
            interp,
            &this,
            "makefifo",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else if is_chr || is_blk {
        method(
            interp,
            &this,
            "makedev",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else if is_lnk || is_sym {
        method(
            interp,
            &this,
            "makelink",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else if !SUPPORTED_TYPES.contains(&ftype.as_slice()) {
        method(
            interp,
            &this,
            "makeunknown",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    } else {
        method(
            interp,
            &this,
            "makefile",
            &[tarinfo.clone(), targetpath.clone()],
        )?;
    }

    if set_attrs {
        method(
            interp,
            &this,
            "chown",
            &[
                tarinfo.clone(),
                targetpath.clone(),
                Value::bool_(numeric_owner),
            ],
        )?;
        if !is_sym {
            method(
                interp,
                &this,
                "chmod",
                &[tarinfo.clone(), targetpath.clone()],
            )?;
            method(interp, &this, "utime", &[tarinfo, targetpath])?;
        }
    }

    Ok(Value::none())
}

pub(super) fn makedir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let _this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let os = interp.load_module("os")?;
    let mode = interp.get_attr(&tarinfo, "mode")?;
    let file_exists_err = builtin_exc_class("FileExistsError")?;

    let res = try_except_classes(interp, &[file_exists_err], |interp| {
        if mode.is_none() {
            method(interp, &os, "mkdir", std::slice::from_ref(&targetpath))
        } else {
            method(
                interp,
                &os,
                "mkdir",
                &[targetpath.clone(), Value::int(0o700)],
            )
        }
    })?;
    if let Err(e) = res {
        let is_dir = os_path_call(interp, "isdir", &[targetpath])?;
        if !truthy(interp, &is_dir)? {
            return Err(e);
        }
    }
    Ok(Value::none())
}

pub(super) fn makefile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let source = interp.get_attr(&this, "fileobj")?;
    let offset_data = interp.get_attr(&tarinfo, "offset_data")?;
    method(interp, &source, "seek", &[offset_data])?;

    let copybufsize = interp.get_attr(&this, "copybufsize")?;
    let bufsize = if copybufsize.is_none() {
        None
    } else {
        int_i64(&copybufsize)
    };
    let read_err = global("ReadError")?;

    let builtins = interp.load_module("builtins")?;
    let bltn_open = interp.get_attr(&builtins, "open")?;
    let target = call(interp, bltn_open, &[targetpath, Value::string("wb")])?;

    let copy_res: Result<()> = (|| {
        let sparse = interp.get_attr(&tarinfo, "sparse")?;
        if !sparse.is_none() {
            let mut iter = crate::interpreter::ConsumerIterator::new(interp, &sparse)?;
            while let Some(pair) = iter.next(interp)? {
                let mut pi = crate::interpreter::ConsumerIterator::new(interp, &pair)?;
                let off = pi.next(interp)?.unwrap_or_else(|| Value::int(0));
                let sz = pi.next(interp)?.and_then(|v| int_i64(&v)).unwrap_or(0);
                method(interp, &target, "seek", &[off])?;
                copyfileobj_impl(interp, &source, &target, Some(sz), &read_err, bufsize)?;
            }
            let total_size = interp.get_attr(&tarinfo, "size")?;
            method(interp, &target, "seek", &[total_size])?;
            method(interp, &target, "truncate", &[])?;
        } else {
            let size = int_i64(&interp.get_attr(&tarinfo, "size")?).unwrap_or(0);
            copyfileobj_impl(interp, &source, &target, Some(size), &read_err, bufsize)?;
        }
        Ok(())
    })();

    let close_res = method(interp, &target, "close", &[]);
    copy_res?;
    close_res?;
    Ok(Value::none())
}

pub(super) fn makeunknown(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);
    method(interp, &this, "makefile", &[tarinfo.clone(), targetpath])?;
    let t = interp.get_attr(&tarinfo, "type")?;
    let tr = repr_of(interp, &t)?;
    dbg_log(
        interp,
        &this,
        1,
        &format!("tarfile: Unknown file type {tr}, extracted as regular file."),
    )?;
    Ok(Value::none())
}

pub(super) fn makefifo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let _this = b.take_or_none(0);
    let _tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let os = interp.load_module("os")?;
    if hasattr(interp, &os, "mkfifo")? {
        method(interp, &os, "mkfifo", &[targetpath])?;
        Ok(Value::none())
    } else {
        Err(raise_mod_exc_msg(
            interp,
            "ExtractError",
            "fifo not supported by system",
        ))
    }
}

pub(super) fn makedev(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let _this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let os = interp.load_module("os")?;
    if !hasattr(interp, &os, "mknod")? || !hasattr(interp, &os, "makedev")? {
        return Err(raise_mod_exc_msg(
            interp,
            "ExtractError",
            "special devices not supported by system",
        ));
    }

    let mode_v = interp.get_attr(&tarinfo, "mode")?;
    let mut mode = if mode_v.is_none() {
        0o600
    } else {
        int_i64(&mode_v).unwrap_or(0o600)
    };
    let stat_mod = interp.load_module("stat")?;
    if method_truthy(interp, &tarinfo, "isblk", &[])? {
        mode |= int_i64(&interp.get_attr(&stat_mod, "S_IFBLK")?).unwrap_or(0o060000);
    } else {
        mode |= int_i64(&interp.get_attr(&stat_mod, "S_IFCHR")?).unwrap_or(0o020000);
    }
    let maj = interp.get_attr(&tarinfo, "devmajor")?;
    let min = interp.get_attr(&tarinfo, "devminor")?;
    let dev = method(interp, &os, "makedev", &[maj, min])?;
    method(interp, &os, "mknod", &[targetpath, Value::int(mode), dev])?;
    Ok(Value::none())
}

pub(super) fn makelink(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let os = interp.load_module("os")?;
    let is_sym = method_truthy(interp, &tarinfo, "issym", &[])?;

    let attempt: Result<()> = (|| {
        if is_sym {
            let lexists = os_path_call(interp, "lexists", std::slice::from_ref(&targetpath))?;
            if truthy(interp, &lexists)? {
                method(interp, &os, "unlink", std::slice::from_ref(&targetpath))?;
            }
            let linkname = interp.get_attr(&tarinfo, "linkname")?;
            method(interp, &os, "symlink", &[linkname, targetpath.clone()])?;
        } else {
            let link_target = getattr_opt(interp, &tarinfo, "_link_target")?;
            let exists = if let Some(ref lt) = link_target {
                let ev = os_path_call(interp, "exists", std::slice::from_ref(lt))?;
                truthy(interp, &ev)?
            } else {
                false
            };
            if exists {
                method(
                    interp,
                    &os,
                    "link",
                    &[link_target.unwrap(), targetpath.clone()],
                )?;
            } else {
                let target_ti = method(
                    interp,
                    &this,
                    "_find_link_target",
                    std::slice::from_ref(&tarinfo),
                )?;
                method(
                    interp,
                    &this,
                    "_extract_member",
                    &[target_ti, targetpath.clone()],
                )?;
            }
        }
        Ok(())
    })();

    if let Err(e) = attempt {
        if !is_symlink_error(interp, &e) {
            return Err(e);
        }
        let key_err = builtin_exc_class("KeyError")?;
        let fallback = try_except_classes(interp, &[key_err], |interp| {
            let target_ti = method(interp, &this, "_find_link_target", &[tarinfo])?;
            method(interp, &this, "_extract_member", &[target_ti, targetpath])
        })?;
        if fallback.is_err() {
            return Err(raise_mod_exc_msg(
                interp,
                "ExtractError",
                "unable to resolve link inside archive",
            ));
        }
    }
    Ok(Value::none())
}

pub(super) fn chown(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CHOWN, args)?;
    let _this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);
    let numeric_owner = truthy(interp, &b.take_or_none(3))?;

    let os = interp.load_module("os")?;
    if !hasattr(interp, &os, "geteuid")? {
        return Ok(Value::none());
    }
    let euid = int_i64(&method(interp, &os, "geteuid", &[])?).unwrap_or(1);
    if euid != 0 {
        return Ok(Value::none());
    }

    let mut g = interp.get_attr(&tarinfo, "gid")?;
    let mut u = interp.get_attr(&tarinfo, "uid")?;
    if !numeric_owner {
        if let Ok(grp_mod) = interp.load_module("grp") {
            let gname = interp.get_attr(&tarinfo, "gname")?;
            if truthy(interp, &gname)?
                && let Ok(entry) = method(interp, &grp_mod, "getgrnam", &[gname])
                && let Ok(gid_val) = method(interp, &entry, "__getitem__", &[Value::int(2)])
            {
                g = gid_val;
            }
        }
        if let Ok(pwd_mod) = interp.load_module("pwd") {
            let uname = interp.get_attr(&tarinfo, "uname")?;
            if truthy(interp, &uname)?
                && let Ok(entry) = method(interp, &pwd_mod, "getpwnam", &[uname])
                && let Ok(uid_val) = method(interp, &entry, "__getitem__", &[Value::int(2)])
            {
                u = uid_val;
            }
        }
    }
    if g.is_none() {
        g = Value::int(-1);
    }
    if u.is_none() {
        u = Value::int(-1);
    }
    let os_err = builtin_exc_class("OSError")?;
    let is_sym = method_truthy(interp, &tarinfo, "issym", &[])?;
    let res = try_except_classes(interp, &[os_err], |interp| {
        if is_sym && hasattr(interp, &os, "lchown")? {
            method(interp, &os, "lchown", &[targetpath, u, g])
        } else {
            method(interp, &os, "chown", &[targetpath, u, g])
        }
    })?;
    if res.is_err() {
        return Err(raise_mod_exc_msg(
            interp,
            "ExtractError",
            "could not change owner",
        ));
    }
    Ok(Value::none())
}

pub(super) fn chmod(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let _this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let mode = interp.get_attr(&tarinfo, "mode")?;
    if mode.is_none() {
        return Ok(Value::none());
    }
    let os = interp.load_module("os")?;
    let os_err = builtin_exc_class("OSError")?;
    let res = try_except_classes(interp, &[os_err], |interp| {
        method(interp, &os, "chmod", &[targetpath, mode])
    })?;
    if res.is_err() {
        return Err(raise_mod_exc_msg(
            interp,
            "ExtractError",
            "could not change mode",
        ));
    }
    Ok(Value::none())
}

pub(super) fn utime(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAKE_TWO, args)?;
    let _this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let targetpath = b.take_or_none(2);

    let mtime = interp.get_attr(&tarinfo, "mtime")?;
    if mtime.is_none() {
        return Ok(Value::none());
    }
    let os = interp.load_module("os")?;
    if !hasattr(interp, &os, "utime")? {
        return Ok(Value::none());
    }
    let os_err = builtin_exc_class("OSError")?;
    let res = try_except_classes(interp, &[os_err], |interp| {
        method(
            interp,
            &os,
            "utime",
            &[targetpath, Value::tuple(vec![mtime.clone(), mtime])],
        )
    })?;
    if res.is_err() {
        return Err(raise_mod_exc_msg(
            interp,
            "ExtractError",
            "could not change modification time",
        ));
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// next, _getmember, _load, _check, _find_link_target, __iter__, _dbg, __enter__, __exit__
// ---------------------------------------------------------------------------

pub(super) fn next_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);

    check_mode(interp, &this, Some("ra"))?;
    let firstmember = getattr_opt(interp, &this, "firstmember")?.unwrap_or_else(Value::none);
    if !firstmember.is_none() {
        interp.assign_attr(this, "firstmember", Value::none())?;
        return Ok(firstmember);
    }

    let fileobj = interp.get_attr(&this, "fileobj")?;
    let offset = int_i64(&interp.get_attr(&this, "offset")?).unwrap_or(0);
    let cur_tell = int_i64(&method(interp, &fileobj, "tell", &[])?).unwrap_or(0);
    if offset != cur_tell {
        if offset == 0 {
            return Ok(Value::none());
        }
        method(interp, &fileobj, "seek", &[Value::int(offset - 1)])?;
        let probe = method(interp, &fileobj, "read", &[Value::int(1)])?;
        if !truthy(interp, &probe)? {
            return Err(raise_mod_exc_msg(
                interp,
                "ReadError",
                "unexpected end of data",
            ));
        }
    }

    let eof_err = global_class("EOFHeaderError")?;
    let inv_err = global_class("InvalidHeaderError")?;
    let emp_err = global_class("EmptyHeaderError")?;
    let tru_err = global_class("TruncatedHeaderError")?;
    let sub_err = global_class("SubsequentHeaderError")?;
    let zlib_err_opt = interp
        .load_module("zlib")
        .ok()
        .and_then(|z| interp.get_attr(&z, "error").ok())
        .and_then(|v| match v.kind() {
            ValueKind::PyClass(c) => Some(Rc::clone(c)),
            _ => None,
        });

    let mut caught_classes = vec![
        eof_err.clone(),
        inv_err.clone(),
        emp_err.clone(),
        tru_err.clone(),
        sub_err.clone(),
    ];
    if let Some(ref z) = zlib_err_opt {
        caught_classes.push(Rc::clone(z));
    }

    let mut tarinfo = Value::none();
    loop {
        let ti_cls = interp.get_attr(&this, "tarinfo")?;
        let attempt = try_except_classes(interp, &caught_classes, |interp| {
            method(interp, &ti_cls, "fromtarfile", std::slice::from_ref(&this))
        })?;
        match attempt {
            Ok(ti) => {
                tarinfo = ti;
                break;
            }
            Err(e) => {
                let ignore_zeros = attr_truthy(interp, &this, "ignore_zeros")?;
                let cur_off = int_i64(&interp.get_attr(&this, "offset")?).unwrap_or(0);
                if err_matches_classes(interp, &e, std::slice::from_ref(&eof_err)) {
                    if ignore_zeros {
                        let msg = err_str(interp, &e);
                        dbg_log(interp, &this, 2, &format!("0x{cur_off:X}: {msg}"))?;
                        interp.assign_attr(
                            this.clone(),
                            "offset",
                            Value::int(cur_off + BLOCKSIZE as i64),
                        )?;
                        continue;
                    }
                    break;
                }
                if err_matches_classes(interp, &e, std::slice::from_ref(&inv_err)) {
                    if ignore_zeros {
                        let msg = err_str(interp, &e);
                        dbg_log(interp, &this, 2, &format!("0x{cur_off:X}: {msg}"))?;
                        interp.assign_attr(
                            this.clone(),
                            "offset",
                            Value::int(cur_off + BLOCKSIZE as i64),
                        )?;
                        continue;
                    }
                    if cur_off == 0 {
                        let msg = err_str(interp, &e);
                        return Err(raise_mod_exc_msg(interp, "ReadError", msg));
                    }
                    break;
                }
                if err_matches_classes(interp, &e, std::slice::from_ref(&emp_err)) {
                    if cur_off == 0 {
                        return Err(raise_mod_exc_msg(interp, "ReadError", "empty file"));
                    }
                    break;
                }
                if err_matches_classes(interp, &e, std::slice::from_ref(&tru_err)) {
                    if cur_off == 0 {
                        let msg = err_str(interp, &e);
                        return Err(raise_mod_exc_msg(interp, "ReadError", msg));
                    }
                    break;
                }
                if err_matches_classes(interp, &e, std::slice::from_ref(&sub_err)) {
                    let msg = err_str(interp, &e);
                    return Err(raise_mod_exc_msg(interp, "ReadError", msg));
                }
                if let Some(ref z) = zlib_err_opt
                    && err_matches_classes(interp, &e, std::slice::from_ref(z))
                {
                    let msg = err_str(interp, &e);
                    return Err(raise_mod_exc_msg(
                        interp,
                        "ReadError",
                        format!("zlib error: {msg}"),
                    ));
                }
                return Err(e);
            }
        }
    }

    if !tarinfo.is_none() {
        let members = interp.get_attr(&this, "members")?;
        members.list_push(tarinfo.clone())?;
    } else {
        interp.assign_attr(this, "_loaded", Value::bool_(true))?;
    }

    Ok(tarinfo)
}

pub(super) fn getmember_internal(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GETMEMBER_INT, args)?;
    let this = b.take_or_none(0);
    let mut name = str_text(&b.take_or_none(1)).unwrap_or_default();
    let tarinfo = b.take_or_none(2);
    let normalize = truthy(interp, &b.take_or(3, || Value::bool_(false)))?;

    let members_val = method(interp, &this, "getmembers", &[])?;
    let mut members: Vec<Value> = Vec::new();
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &members_val)?;
    while let Some(m) = iter.next(interp)? {
        members.push(m);
    }

    let mut skipping = false;
    let mut ti_offset = 0i64;
    if !tarinfo.is_none() {
        let mut found_idx = None;
        for (idx, m) in members.iter().enumerate() {
            if compare(interp, m, BinaryOp::Eq, &tarinfo)? {
                found_idx = Some(idx);
                break;
            }
        }
        if let Some(idx) = found_idx {
            members.truncate(idx);
        } else {
            skipping = true;
            ti_offset = int_i64(&interp.get_attr(&tarinfo, "offset")?).unwrap_or(0);
        }
    }

    if normalize {
        let norm = os_path_call(interp, "normpath", &[Value::string(&name)])?;
        name = str_text(&norm).unwrap_or(name);
    }

    for member in members.into_iter().rev() {
        if skipping {
            let m_off = int_i64(&interp.get_attr(&member, "offset")?).unwrap_or(-1);
            if ti_offset == m_off {
                skipping = false;
            }
            continue;
        }
        let mut m_name = str_text(&interp.get_attr(&member, "name")?).unwrap_or_default();
        if normalize {
            let norm = os_path_call(interp, "normpath", &[Value::string(&m_name)])?;
            m_name = str_text(&norm).unwrap_or(m_name);
        }
        if name == m_name {
            return Ok(member);
        }
    }

    if skipping {
        let tr = repr_of(interp, &tarinfo)?;
        return Err(value_error(tr));
    }
    Ok(Value::none())
}

pub(super) fn load_all(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    while !method(interp, &this, "next", &[])?.is_none() {}
    interp.assign_attr(this, "_loaded", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn check_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CHECK, args)?;
    let this = b.take_or_none(0);
    let mode_val = b.take_or_none(1);
    let allowed = if mode_val.is_none() {
        None
    } else {
        str_text(&mode_val)
    };
    check_mode(interp, &this, allowed.as_deref())?;
    Ok(Value::none())
}

pub(super) fn find_link_target(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_FIND_LINK, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);

    let (linkname, limit) = if method_truthy(interp, &tarinfo, "issym", &[])? {
        let name = interp.get_attr(&tarinfo, "name")?;
        let dir = str_text(&os_path_call(interp, "dirname", &[name])?).unwrap_or_default();
        let ln = str_text(&interp.get_attr(&tarinfo, "linkname")?).unwrap_or_default();
        let joined = match (dir.is_empty(), ln.is_empty()) {
            (true, _) => ln,
            (_, true) => dir,
            (false, false) => format!("{dir}/{ln}"),
        };
        (joined, Value::none())
    } else {
        let ln = str_text(&interp.get_attr(&tarinfo, "linkname")?).unwrap_or_default();
        (ln, tarinfo)
    };

    let member = method_kw(
        interp,
        &this,
        "_getmember",
        &[Value::string(&linkname)],
        &[("tarinfo", limit), ("normalize", Value::bool_(true))],
    )?;
    if member.is_none() {
        let lr = repr_of(interp, &Value::string(&linkname))?;
        return Err(key_error(format!("linkname {lr} not found")));
    }
    Ok(member)
}

pub(super) fn iter_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let iter_cls = Value::py_class(tarfile_iter_class()?);
    call(interp, iter_cls, &[this])
}

pub(super) fn dbg_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DBG, args)?;
    let this = b.take_or_none(0);
    let level = int_i64(&b.take_or_none(1)).unwrap_or(0);
    let msg = str_text(&b.take_or_none(2)).unwrap_or_default();
    dbg_log(interp, &this, level, &msg)?;
    Ok(Value::none())
}

pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    check_mode(interp, &this, None)?;
    Ok(this)
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXIT, args)?;
    let this = b.take_or_none(0);
    let exc_type = b.take_or_none(1);

    if exc_type.is_none() {
        method(interp, &this, "close", &[])?;
    } else {
        let ext = attr_truthy(interp, &this, "_extfileobj")?;
        if !ext {
            let fileobj = interp.get_attr(&this, "fileobj")?;
            method(interp, &fileobj, "close", &[])?;
        }
        interp.assign_attr(this, "closed", Value::bool_(true))?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _TarFileIter (hidden iterator returned by TarFile.__iter__)
// ---------------------------------------------------------------------------

const SIG_ITER_INIT: Sig = sig("_TarFileIter.__init__", &["self", "tarfile"], 0);
const SIG_ITER_NOARG: Sig = sig("_TarFileIter.method", &["self"], 0);

pub(super) fn tf_iter_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ITER_INIT, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);
    interp.assign_attr(this.clone(), "_tarfile", tarfile)?;
    interp.assign_attr(this.clone(), "_index", Value::int(0))?;
    interp.assign_attr(this.clone(), "_started", Value::bool_(false))?;
    interp.assign_attr(this, "_done", Value::bool_(false))?;
    Ok(Value::none())
}

pub(super) fn tf_iter_self(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ITER_NOARG, args)?;
    Ok(b.take_or_none(0))
}

pub(super) fn tf_iter_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ITER_NOARG, args)?;
    let this = b.take_or_none(0);

    if attr_truthy(interp, &this, "_done")? {
        return Err(PyError::named("StopIteration", String::new()));
    }
    let tf = interp.get_attr(&this, "_tarfile")?;
    let mut index = int_i64(&interp.get_attr(&this, "_index")?).unwrap_or(0) as usize;
    let started = attr_truthy(interp, &this, "_started")?;

    if !started {
        interp.assign_attr(this.clone(), "_started", Value::bool_(true))?;
        let loaded = attr_truthy(interp, &tf, "_loaded")?;
        if !loaded {
            let first = getattr_opt(interp, &tf, "firstmember")?.unwrap_or_else(Value::none);
            if !first.is_none() {
                let ti = method(interp, &tf, "next", &[])?;
                interp.assign_attr(this, "_index", Value::int(1))?;
                return Ok(ti);
            }
        }
    }

    let members = interp.get_attr(&tf, "members")?;
    let m_len = match members.kind() {
        ValueKind::List(l) => l.len(),
        _ => 0,
    };
    if index < m_len {
        let item = method(interp, &members, "__getitem__", &[Value::int(index as i64)])?;
        index += 1;
        interp.assign_attr(this, "_index", Value::int(index as i64))?;
        return Ok(item);
    }

    let loaded = attr_truthy(interp, &tf, "_loaded")?;
    if !loaded {
        let ti = method(interp, &tf, "next", &[])?;
        if !ti.is_none() {
            index += 1;
            interp.assign_attr(this, "_index", Value::int(index as i64))?;
            return Ok(ti);
        }
        interp.assign_attr(tf, "_loaded", Value::bool_(true))?;
    }

    interp.assign_attr(this, "_done", Value::bool_(true))?;
    Err(PyError::named("StopIteration", String::new()))
}

#[allow(dead_code)]
fn _keep_unused_imports() {
    let _ = fspath_val;
}
