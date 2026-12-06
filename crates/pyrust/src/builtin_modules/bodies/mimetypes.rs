// `mimetypes` module — 100% native Rust port of CPython 3.12.3's
// `Lib/mimetypes.py` (issues #3211, #3513); no Python source is injected.
//
// `Lib/mimetypes.py` is the `MimeTypes` datastore class, the module-level
// convenience functions over a lazily created default instance (`_db`), and
// the default tables built by `_default_mime_types()`.  The port mirrors it
// line by line, and keeps its late-bound structure: every step goes back
// through `self` / the module namespace — `self.suffix_map`,
// `self.types_map[strict]`, `self.add_type(...)`, the module globals
// `inited`, `_db`, `knownfiles`, `_types_map_default`, `init`, ... — so
// subclasses, monkey-patching and user-replaced tables behave as in CPython.
// The tables themselves are plain `dict` / `list` objects held on the module
// (`bodies/mimetypes/tables.rs` holds the CPython 3.12.3 defaults).
//
// Windows: `read_windows_registry` walks `HKEY_CLASSES_ROOT` through the
// native `winreg` module, which is exactly CPython's `_winreg` fallback
// (CPython's C accelerator `_winapi._mimetypes_read_windows_registry` reads
// the same keys); on other platforms `winreg` is not importable, so
// `_winreg` is `None` and the method is a no-op, as in CPython.
//
// Reference: <https://docs.python.org/3.12/library/mimetypes.html>

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, extract_str_value, is_str_or_str_subclass};
use crate::value::{PyDict, Value, ValueKind};

#[path = "mimetypes/docs.rs"]
mod docs;
#[path = "mimetypes/tables.rs"]
mod tables;

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_INIT: Sig = sig("MimeTypes.__init__", &["self", "filenames", "strict"], 2);
const SIG_ADD_TYPE: Sig = sig("MimeTypes.add_type", &["self", "type", "ext", "strict"], 1);
const SIG_GUESS_TYPE: Sig = sig("MimeTypes.guess_type", &["self", "url", "strict"], 1);
const SIG_GUESS_ALL: Sig = sig(
    "MimeTypes.guess_all_extensions",
    &["self", "type", "strict"],
    1,
);
const SIG_GUESS_EXT: Sig = sig("MimeTypes.guess_extension", &["self", "type", "strict"], 1);
const SIG_READ: Sig = sig("MimeTypes.read", &["self", "filename", "strict"], 1);
const SIG_READFP: Sig = sig("MimeTypes.readfp", &["self", "fp", "strict"], 1);
const SIG_READ_REGISTRY: Sig = sig("MimeTypes.read_windows_registry", &["self", "strict"], 1);
const SIG_READ_REGISTRY_CLS: Sig = sig("MimeTypes._read_windows_registry", &["cls", "add_type"], 0);
const SIG_GUESS_TYPE_FN: Sig = sig("guess_type", &["url", "strict"], 1);
const SIG_GUESS_ALL_FN: Sig = sig("guess_all_extensions", &["type", "strict"], 1);
const SIG_GUESS_EXT_FN: Sig = sig("guess_extension", &["type", "strict"], 1);
const SIG_ADD_TYPE_FN: Sig = sig("add_type", &["type", "ext", "strict"], 1);
const SIG_INIT_FN: Sig = sig("init", &["files"], 1);
const SIG_READ_MIME_TYPES: Sig = sig("read_mime_types", &["file"], 0);
const SIG_DEFAULT_TYPES: Sig = sig("_default_mime_types", &[], 0);
const SIG_MAIN: Sig = sig("_main", &[], 0);

/// `__all__`.
const ALL: &[&str] = &[
    "knownfiles",
    "inited",
    "MimeTypes",
    "guess_type",
    "guess_all_extensions",
    "guess_extension",
    "add_type",
    "init",
    "read_mime_types",
    "suffix_map",
    "encodings_map",
    "types_map",
    "common_types",
];

// ---------------------------------------------------------------------------
// Interpreter plumbing
// ---------------------------------------------------------------------------

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn binary(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `item in container` with the full membership protocol.
fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &found)
}

/// `container[key]`.
fn getitem(interp: &mut Interpreter, container: &Value, key: Value) -> Result<Value> {
    interp.eval_index(container, key)
}

/// `container[key] = value`.
fn setitem(interp: &mut Interpreter, container: &Value, key: Value, value: Value) -> Result<()> {
    call_method(interp, container, "__setitem__", &[key, value])?;
    Ok(())
}

/// A builtin function (`len`, `list`, `open`, ...).
fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `except OSError`: the class itself, its builtin subclasses (a `Named`
/// error carries only the subclass name), and `io.UnsupportedOperation`.
fn is_os_error(err: &PyError) -> bool {
    [
        "OSError",
        "FileNotFoundError",
        "PermissionError",
        "FileExistsError",
        "IsADirectoryError",
        "NotADirectoryError",
        "InterruptedError",
        "BlockingIOError",
        "ChildProcessError",
        "ProcessLookupError",
        "TimeoutError",
        "ConnectionError",
        "BrokenPipeError",
        "ConnectionAbortedError",
        "ConnectionRefusedError",
        "ConnectionResetError",
        "io.UnsupportedOperation",
        "UnsupportedOperation",
    ]
    .iter()
    .any(|name| err.class_name_is(name))
}

/// Run `f`.  An error accepted by `swallow` is handed back as `Ok(Err(err))`
/// after the traceback frames recorded while it unwound are dropped, so the
/// swallowed exception (CPython's `except` clause) does not leak frames into a
/// later, unrelated exception.  Any other error propagates unchanged.
fn try_swallow<T>(
    f: impl FnOnce() -> Result<T>,
    swallow: impl FnOnce(&PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(err) if swallow(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

// --- the module namespace (CPython's function globals) ----------------------

fn this_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("mimetypes")
}

/// A module global of `mimetypes`.
fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    interp.get_attr(&module, name)
}

fn set_global(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let module = this_module(interp)?;
    interp.assign_attr(module, name, value)
}

/// `import <name>` of a stdlib dependency, then `.attr` chain.
fn dep_attr(interp: &mut Interpreter, module: &str, attr: &str) -> Result<Value> {
    let module = interp.load_module(module)?;
    interp.get_attr(&module, attr)
}

// ---------------------------------------------------------------------------
// Default tables
// ---------------------------------------------------------------------------

fn table_dict(interp: &mut Interpreter, pairs: &[(&str, &str)]) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for &(key, value) in pairs {
        interp.dict_set_value(&dict, Value::string(key), Value::string(value))?;
    }
    Ok(dict)
}

/// `_default_mime_types()`: build the default tables and bind the live
/// (`suffix_map`, ...) and pristine (`_suffix_map_default`, ...) names.
fn default_mime_types(interp: &mut Interpreter, module: &Value) -> Result<()> {
    let suffix_map = table_dict(interp, tables::SUFFIX_MAP)?;
    interp.assign_attr(module.clone(), "suffix_map", suffix_map.clone())?;
    interp.assign_attr(module.clone(), "_suffix_map_default", suffix_map)?;

    let encodings_map = table_dict(interp, tables::ENCODINGS_MAP)?;
    interp.assign_attr(module.clone(), "encodings_map", encodings_map.clone())?;
    interp.assign_attr(module.clone(), "_encodings_map_default", encodings_map)?;

    let types_map = table_dict(interp, tables::TYPES_MAP)?;
    interp.assign_attr(module.clone(), "types_map", types_map.clone())?;
    interp.assign_attr(module.clone(), "_types_map_default", types_map)?;

    let common_types = table_dict(interp, tables::COMMON_TYPES)?;
    interp.assign_attr(module.clone(), "common_types", common_types.clone())?;
    interp.assign_attr(module.clone(), "_common_types_default", common_types)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// posixpath.splitext
// ---------------------------------------------------------------------------

/// `posixpath.splitext(p)` for a `str` (`/` is the only separator, `.` the
/// extension separator; leading dots of the final component are not an
/// extension).  All separators are ASCII, so byte offsets are exact.
fn posix_splitext(p: &str) -> (&str, &str) {
    let bytes = p.as_bytes();
    let sep_index = bytes.iter().rposition(|&b| b == b'/');
    let dot_index = bytes.iter().rposition(|&b| b == b'.');
    if let Some(dot) = dot_index
        && sep_index.is_none_or(|sep| dot > sep)
    {
        let start = sep_index.map_or(0, |sep| sep + 1);
        if bytes[start..dot].iter().any(|&b| b != b'.') {
            return (&p[..dot], &p[dot..]);
        }
    }
    (p, "")
}

/// `str.lower()`.
fn py_lower(interp: &mut Interpreter, text: &str) -> Result<String> {
    if text.is_ascii() {
        return Ok(text.to_ascii_lowercase());
    }
    let lowered = call_method(interp, &Value::string(text), "lower", &[])?;
    Ok(extract_str_value(&lowered))
}

fn str_of(value: &Value) -> Option<String> {
    if is_str_or_str_subclass(value) {
        Some(extract_str_value(value))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// MimeTypes
// ---------------------------------------------------------------------------

/// `MimeTypes.__init__(self, filenames=(), strict=True)`.
fn mime_types_init(
    interp: &mut Interpreter,
    this: &Value,
    filenames: Value,
    strict: Value,
) -> Result<()> {
    let inited = global(interp, "inited")?;
    if !truthy(interp, &inited)? {
        let init = global(interp, "init")?;
        call_pos(interp, init, &[])?;
    }
    let encodings = global(interp, "_encodings_map_default")?;
    let encodings = call_method(interp, &encodings, "copy", &[])?;
    interp.assign_attr(this.clone(), "encodings_map", encodings)?;
    let suffixes = global(interp, "_suffix_map_default")?;
    let suffixes = call_method(interp, &suffixes, "copy", &[])?;
    interp.assign_attr(this.clone(), "suffix_map", suffixes)?;
    let pair = || {
        Value::tuple(vec![
            Value::dict(PyDict::default()),
            Value::dict(PyDict::default()),
        ])
    };
    interp.assign_attr(this.clone(), "types_map", pair())?;
    interp.assign_attr(this.clone(), "types_map_inv", pair())?;
    for (table, is_strict) in [
        ("_types_map_default", true),
        ("_common_types_default", false),
    ] {
        let defaults = global(interp, table)?;
        let items = call_method(interp, &defaults, "items", &[])?;
        for item in interp.collect_iterable(&items)? {
            let pair = interp.collect_iterable(&item)?;
            let [ext, ctype] = <[Value; 2]>::try_from(pair)
                .map_err(|_| PyError::named("ValueError", "default table item is not a pair"))?;
            call_method(
                interp,
                this,
                "add_type",
                &[ctype, ext, Value::bool_(is_strict)],
            )?;
        }
    }
    for name in interp.collect_iterable(&filenames)? {
        call_method(interp, this, "read", &[name, strict.clone()])?;
    }
    Ok(())
}

/// `MimeTypes.add_type(self, type, ext, strict=True)`.
fn mime_types_add_type(
    interp: &mut Interpreter,
    this: &Value,
    ctype: Value,
    ext: Value,
    strict: Value,
) -> Result<()> {
    let types_map = interp.get_attr(this, "types_map")?;
    let table = getitem(interp, &types_map, strict.clone())?;
    setitem(interp, &table, ext.clone(), ctype.clone())?;
    let inverse = interp.get_attr(this, "types_map_inv")?;
    let inverse = getitem(interp, &inverse, strict)?;
    let exts = call_method(
        interp,
        &inverse,
        "setdefault",
        &[ctype, Value::list(Vec::new())],
    )?;
    if !contains(interp, &exts, &ext)? {
        call_method(interp, &exts, "append", &[ext])?;
    }
    Ok(())
}

/// `MimeTypes.guess_type(self, url, strict=True)`.
fn mime_types_guess_type(
    interp: &mut Interpreter,
    this: &Value,
    url: Value,
    strict: Value,
) -> Result<Value> {
    let fspath = dep_attr(interp, "os", "fspath")?;
    let url = call_pos(interp, fspath, &[url])?;
    let urlparse = dep_attr(interp, "urllib.parse", "urlparse")?;
    let parsed = call_pos(interp, urlparse, std::slice::from_ref(&url))?;
    let scheme = interp.get_attr(&parsed, "scheme")?;
    let scheme_len = if truthy(interp, &scheme)? {
        let len = builtin(interp, "len")?;
        match call_pos(interp, len, std::slice::from_ref(&scheme))?.kind() {
            ValueKind::Int(n) => n,
            _ => 0,
        }
    } else {
        0
    };
    let (scheme, url) = if scheme_len > 1 {
        (Some(scheme), interp.get_attr(&parsed, "path")?)
    } else {
        let os_path = dep_attr(interp, "os", "path")?;
        let splitdrive = interp.get_attr(&os_path, "splitdrive")?;
        let pair = call_pos(interp, splitdrive, &[url])?;
        (None, getitem(interp, &pair, Value::int(1))?)
    };

    // Everything below works on `str`.  A `bytes` path (`os.fspath(b"x.html")`)
    // can only hit the `str`-keyed default tables with an equal-comparing
    // key, which a `bytes` key never is: CPython reports `(None, None)`.
    let Some(url) = str_of(&url) else {
        return Ok(Value::tuple(vec![Value::none(), Value::none()]));
    };

    if scheme
        .as_ref()
        .and_then(str_of)
        .is_some_and(|scheme| scheme == "data")
    {
        // data URLs: `data:[mediatype][;base64],data`.
        let Some(comma) = url.find(',') else {
            return Ok(Value::tuple(vec![Value::none(), Value::none()]));
        };
        let ctype = match url[..comma].find(';') {
            Some(semi) => &url[..semi],
            None => &url[..comma],
        };
        let ctype = if ctype.contains('=') || !ctype.contains('/') {
            "text/plain"
        } else {
            ctype
        };
        return Ok(Value::tuple(vec![Value::string(ctype), Value::none()]));
    }

    let suffix_map = interp.get_attr(this, "suffix_map")?;
    let (mut base, mut ext) = {
        let (base, ext) = posix_splitext(&url);
        (base.to_string(), ext.to_string())
    };
    loop {
        let ext_lower = py_lower(interp, &ext)?;
        let key = Value::string(ext_lower);
        if !contains(interp, &suffix_map, &key)? {
            break;
        }
        let replacement = getitem(interp, &suffix_map, key)?;
        let joined = binary(
            interp,
            &Value::string(base.as_str()),
            BinaryOp::Add,
            &replacement,
        )?;
        let joined = str_of(&joined).unwrap_or_else(|| joined.to_py_str());
        let (next_base, next_ext) = posix_splitext(&joined);
        (base, ext) = (next_base.to_string(), next_ext.to_string());
    }

    // `encodings_map` is case sensitive.
    let encodings_map = interp.get_attr(this, "encodings_map")?;
    let ext_value = Value::string(ext.as_str());
    let encoding = if contains(interp, &encodings_map, &ext_value)? {
        let encoding = getitem(interp, &encodings_map, ext_value)?;
        let (_, next_ext) = posix_splitext(&base);
        ext = next_ext.to_string();
        encoding
    } else {
        Value::none()
    };
    let ext = Value::string(py_lower(interp, &ext)?);
    let types_maps = interp.get_attr(this, "types_map")?;
    let strict_map = getitem(interp, &types_maps, Value::bool_(true))?;
    if contains(interp, &strict_map, &ext)? {
        let ctype = getitem(interp, &strict_map, ext)?;
        return Ok(Value::tuple(vec![ctype, encoding]));
    }
    if truthy(interp, &strict)? {
        return Ok(Value::tuple(vec![Value::none(), encoding]));
    }
    let loose_map = getitem(interp, &types_maps, Value::bool_(false))?;
    if contains(interp, &loose_map, &ext)? {
        let ctype = getitem(interp, &loose_map, ext)?;
        return Ok(Value::tuple(vec![ctype, encoding]));
    }
    Ok(Value::tuple(vec![Value::none(), encoding]))
}

/// `MimeTypes.guess_all_extensions(self, type, strict=True)`.
fn mime_types_guess_all(
    interp: &mut Interpreter,
    this: &Value,
    ctype: Value,
    strict: Value,
) -> Result<Value> {
    let ctype = call_method(interp, &ctype, "lower", &[])?;
    let inverse = interp.get_attr(this, "types_map_inv")?;
    let strict_inv = getitem(interp, &inverse, Value::bool_(true))?;
    let found = call_method(
        interp,
        &strict_inv,
        "get",
        &[ctype.clone(), Value::list(Vec::new())],
    )?;
    let list = builtin(interp, "list")?;
    let extensions = call_pos(interp, list, &[found])?;
    if !truthy(interp, &strict)? {
        let loose_inv = getitem(interp, &inverse, Value::bool_(false))?;
        let found = call_method(interp, &loose_inv, "get", &[ctype, Value::list(Vec::new())])?;
        for ext in interp.collect_iterable(&found)? {
            if !contains(interp, &extensions, &ext)? {
                call_method(interp, &extensions, "append", &[ext])?;
            }
        }
    }
    Ok(extensions)
}

/// `MimeTypes.guess_extension(self, type, strict=True)`.
fn mime_types_guess_extension(
    interp: &mut Interpreter,
    this: &Value,
    ctype: Value,
    strict: Value,
) -> Result<Value> {
    let extensions = call_method(interp, this, "guess_all_extensions", &[ctype, strict])?;
    if !truthy(interp, &extensions)? {
        return Ok(Value::none());
    }
    getitem(interp, &extensions, Value::int(0))
}

/// `open(file, encoding='utf-8')`.
fn open_utf8(interp: &mut Interpreter, file: Value) -> Result<Value> {
    let open = builtin(interp, "open")?;
    let args = [
        ExpandedCallArg {
            name: None,
            value: file,
        },
        ExpandedCallArg {
            name: Some("encoding".to_string()),
            value: Value::string("utf-8"),
        },
    ];
    interp.call_function_expanded(open, &args)
}

/// `with <opened file> as fp: body(fp)`.
fn with_file<T>(
    interp: &mut Interpreter,
    opened: Value,
    body: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
) -> Result<T> {
    let fp = call_method(interp, &opened, "__enter__", &[])?;
    let outcome = body(interp, &fp);
    let none = Value::none();
    let exit = call_method(
        interp,
        &opened,
        "__exit__",
        &[none.clone(), none.clone(), none],
    );
    match outcome {
        Ok(value) => exit.map(|_| value),
        Err(err) => Err(err),
    }
}

/// `MimeTypes.read(self, filename, strict=True)`.
fn mime_types_read(
    interp: &mut Interpreter,
    this: &Value,
    filename: Value,
    strict: Value,
) -> Result<()> {
    let opened = open_utf8(interp, filename)?;
    with_file(interp, opened, |interp, fp| {
        call_method(interp, this, "readfp", &[fp.clone(), strict])?;
        Ok(())
    })
}

/// `MimeTypes.readfp(self, fp, strict=True)`.
fn mime_types_readfp(
    interp: &mut Interpreter,
    this: &Value,
    fp: &Value,
    strict: &Value,
) -> Result<()> {
    loop {
        let line = call_method(interp, fp, "readline", &[])?;
        if !truthy(interp, &line)? {
            break;
        }
        let words = call_method(interp, &line, "split", &[])?;
        let mut words = interp.collect_iterable(&words)?;
        // `for i in range(len(words)): if words[i][0] == '#': del words[i:]`.
        for i in 0..words.len() {
            let first = match str_of(&words[i]) {
                Some(text) => text.starts_with('#'),
                None => {
                    let head = getitem(interp, &words[i], Value::int(0))?;
                    let hash = Value::string("#");
                    let same = binary(interp, &head, BinaryOp::Eq, &hash)?;
                    truthy(interp, &same)?
                }
            };
            if first {
                words.truncate(i);
                break;
            }
        }
        let mut words = words.into_iter();
        let Some(ctype) = words.next() else {
            continue;
        };
        for suff in words {
            let ext = binary(interp, &Value::string("."), BinaryOp::Add, &suff)?;
            call_method(
                interp,
                this,
                "add_type",
                &[ctype.clone(), ext, strict.clone()],
            )?;
        }
    }
    Ok(())
}

/// `winreg` content-type walk of `MimeTypes._read_windows_registry`.
fn walk_windows_registry(
    interp: &mut Interpreter,
    winreg: &Value,
    add_type: &mut dyn FnMut(&mut Interpreter, Value, Value) -> Result<()>,
) -> Result<()> {
    let open_key = interp.get_attr(winreg, "OpenKey")?;
    let enum_key = interp.get_attr(winreg, "EnumKey")?;
    let query_value = interp.get_attr(winreg, "QueryValueEx")?;
    let reg_sz = interp.get_attr(winreg, "REG_SZ")?;
    let hkcr_const = interp.get_attr(winreg, "HKEY_CLASSES_ROOT")?;
    let hkcr = call_pos(interp, open_key.clone(), &[hkcr_const, Value::string("")])?;
    let walked = (|| -> Result<()> {
        let mut index: i64 = 0;
        loop {
            // `enum_types`: stop at the first `OSError`; skip names with NUL.
            let name = match try_swallow(
                || call_pos(interp, enum_key.clone(), &[hkcr.clone(), Value::int(index)]),
                is_os_error,
            )? {
                Ok(name) => name,
                Err(_) => break,
            };
            index += 1;
            let Some(subkeyname) = str_of(&name) else {
                continue;
            };
            if subkeyname.contains('\0') {
                continue;
            }
            // "Only check file extensions": opening a non-extension key can
            // only be followed by `continue` (or an `OSError` that continues),
            // so skip the open for those.
            if !subkeyname.starts_with('.') {
                continue;
            }
            let one = try_swallow(
                || -> Result<()> {
                    let subkey = call_pos(
                        interp,
                        open_key.clone(),
                        &[hkcr.clone(), Value::string(subkeyname.as_str())],
                    )?;
                    let inner = (|| -> Result<()> {
                        // raises OSError if no 'Content Type' value
                        let value = call_pos(
                            interp,
                            query_value.clone(),
                            &[subkey.clone(), Value::string("Content Type")],
                        )?;
                        let pair = interp.collect_iterable(&value)?;
                        let [mimetype, datatype] = <[Value; 2]>::try_from(pair).map_err(|_| {
                            PyError::named("ValueError", "QueryValueEx result is not a pair")
                        })?;
                        let same = binary(interp, &datatype, BinaryOp::Eq, &reg_sz)?;
                        if !truthy(interp, &same)? {
                            return Ok(());
                        }
                        add_type(interp, mimetype, Value::string(subkeyname.as_str()))
                    })();
                    let closed = call_method(interp, &subkey, "Close", &[]);
                    inner.and_then(|()| closed.map(|_| ()))
                },
                is_os_error,
            )?;
            drop(one);
        }
        Ok(())
    })();
    let closed = call_method(interp, &hkcr, "Close", &[]);
    walked.and_then(|()| closed.map(|_| ()))
}

/// `MimeTypes.read_windows_registry(self, strict=True)`.
fn mime_types_read_windows_registry(
    interp: &mut Interpreter,
    this: &Value,
    strict: &Value,
) -> Result<()> {
    let accelerated = global(interp, "_mimetypes_read_windows_registry")?;
    let winreg = global(interp, "_winreg")?;
    let accelerated_set = truthy(interp, &accelerated)?;
    let winreg_set = truthy(interp, &winreg)?;
    if !accelerated_set && !winreg_set {
        return Ok(());
    }
    let _ = strict;
    // The registry loaders always add to the *strict* table: with `strict`
    // true CPython wraps `self.add_type` in a lambda passing `True`, and
    // otherwise passes `self.add_type(type, ext)` whose own default is `True`.
    let add_type = interp.get_attr(this, "add_type")?;
    if accelerated_set {
        call_pos(interp, accelerated, &[add_type])?;
    } else {
        let this = this.clone();
        walk_windows_registry(interp, &winreg, &mut |interp, mimetype, ext| {
            call_method(
                interp,
                &this,
                "add_type",
                &[mimetype, ext, Value::bool_(true)],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Module level
// ---------------------------------------------------------------------------

/// The module-level `_db`, creating it through `init()` when still `None`.
fn default_db(interp: &mut Interpreter) -> Result<Value> {
    let db = global(interp, "_db")?;
    if !db.is_none() {
        return Ok(db);
    }
    let init = global(interp, "init")?;
    call_pos(interp, init, &[])?;
    global(interp, "_db")
}

/// `init(files=None)`.
fn init_impl(interp: &mut Interpreter, files: Value) -> Result<()> {
    // so that MimeTypes.__init__() doesn't call us again
    set_global(interp, "inited", Value::bool_(true))?;

    let current = global(interp, "_db")?;
    let (db, files) = if files.is_none() || current.is_none() {
        let class = global(interp, "MimeTypes")?;
        let db = call_pos(interp, class, &[])?;
        // Quick return if not supported
        call_method(interp, &db, "read_windows_registry", &[])?;
        let known = global(interp, "knownfiles")?;
        let files = if files.is_none() {
            known
        } else {
            let list = builtin(interp, "list")?;
            let extra = call_pos(interp, list, &[files])?;
            binary(interp, &known, BinaryOp::Add, &extra)?
        };
        (db, files)
    } else {
        (current, files)
    };

    let isfile = {
        let os_path = dep_attr(interp, "os", "path")?;
        interp.get_attr(&os_path, "isfile")?
    };
    for file in interp.collect_iterable(&files)? {
        let is_file = call_pos(interp, isfile.clone(), std::slice::from_ref(&file))?;
        if truthy(interp, &is_file)? {
            call_method(interp, &db, "read", &[file])?;
        }
    }
    let encodings_map = interp.get_attr(&db, "encodings_map")?;
    set_global(interp, "encodings_map", encodings_map)?;
    let suffix_map = interp.get_attr(&db, "suffix_map")?;
    set_global(interp, "suffix_map", suffix_map)?;
    let types_maps = interp.get_attr(&db, "types_map")?;
    let types_map = getitem(interp, &types_maps, Value::bool_(true))?;
    set_global(interp, "types_map", types_map)?;
    let common_types = getitem(interp, &types_maps, Value::bool_(false))?;
    set_global(interp, "common_types", common_types)?;
    // Make the DB a global variable now that it is fully initialized
    set_global(interp, "_db", db)
}

/// `read_mime_types(file)`.
fn read_mime_types_impl(interp: &mut Interpreter, file: Value) -> Result<Value> {
    let opened = match try_swallow(|| open_utf8(interp, file), is_os_error)? {
        Ok(opened) => opened,
        Err(_) => return Ok(Value::none()),
    };
    with_file(interp, opened, |interp, fp| {
        let class = global(interp, "MimeTypes")?;
        let db = call_pos(interp, class, &[])?;
        call_method(interp, &db, "readfp", &[fp.clone(), Value::bool_(true)])?;
        let types_maps = interp.get_attr(&db, "types_map")?;
        getitem(interp, &types_maps, Value::bool_(true))
    })
}

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

/// The docstring of a native `mimetypes` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind the names `Lib/mimetypes.py` creates at import time that are not
/// callables: the `import`ed modules, `knownfiles`, `inited`, `_db`, the
/// optional Windows registry helpers, and the default tables.
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    // `import os, sys, posixpath, urllib.parse`
    for (name, binding) in [
        ("os", "os"),
        ("sys", "sys"),
        ("posixpath", "posixpath"),
        ("urllib.parse", "urllib"),
    ] {
        if let Ok(dep) = interp.load_module(name) {
            let dep = if binding == name {
                dep
            } else {
                interp.load_module(binding).unwrap_or(dep)
            };
            let _ = interp.assign_attr(module.clone(), binding, dep);
        }
    }
    // `try: from _winapi import _mimetypes_read_windows_registry
    //  except ImportError: = None`: there is no `_winapi` accelerator here.
    let _ = interp.assign_attr(
        module.clone(),
        "_mimetypes_read_windows_registry",
        Value::none(),
    );
    // `try: import winreg as _winreg / except ImportError: _winreg = None`.
    let winreg = interp
        .load_module("winreg")
        .unwrap_or_else(|_| Value::none());
    let _ = interp.assign_attr(module.clone(), "_winreg", winreg);
    let known = Value::list(
        tables::KNOWNFILES
            .iter()
            .map(|path| Value::string(*path))
            .collect(),
    );
    let _ = interp.assign_attr(module.clone(), "knownfiles", known);
    let _ = interp.assign_attr(module.clone(), "inited", Value::bool_(false));
    let _ = interp.assign_attr(module.clone(), "_db", Value::none());
    let _ = default_mime_types(interp, module);
}

fn main_impl(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::cli_support::{is_instance, print, sys_attr, sys_exit, text};
    use crate::builtin_modules::threading::support::try_catch;

    const USAGE: &str = "\
Usage: mimetypes.py [options] type

Options:
    --help / -h       -- print this message and exit
    --lenient / -l    -- additionally search of some common, but non-standard
                         types.
    --extension / -e  -- guess extension instead of type

More than one type argument may be given.
";

    let usage = |interp: &mut Interpreter, code: i64, msg: Option<Value>| -> Result<Value> {
        print(interp, &[text(USAGE)])?;
        if let Some(m) = msg
            && truthy(interp, &m)?
        {
            print(interp, &[m])?;
        }
        sys_exit(interp, Value::int(code))
    };

    let getopt_mod = interp.load_module("getopt")?;
    let getopt_fn = interp.get_attr(&getopt_mod, "getopt")?;
    let getopt_err = interp.get_attr(&getopt_mod, "error")?;

    let argv_val = sys_attr(interp, "argv")?;
    let argv = interp.collect_iterable(&argv_val)?;
    let cli_args = Value::list(argv.into_iter().skip(1).collect());
    let longopts = Value::list(vec![text("help"), text("lenient"), text("extension")]);

    let (opts, args) = match try_catch(interp, |interp| {
        call_pos(interp, getopt_fn, &[cli_args, text("hle"), longopts])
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
                return caught.handle(interp, |interp, exc| usage(interp, 1, Some(exc.clone())));
            }
            return Err(caught.reraise());
        }
    };

    let mut strict = 1i64;
    let mut extension = false;
    for pair in opts {
        let kv = interp.collect_iterable(&pair)?;
        let opt = kv.first().and_then(Value::as_str).unwrap_or("");
        match opt {
            "-h" | "--help" => return usage(interp, 0, None),
            "-l" | "--lenient" => strict = 0,
            "-e" | "--extension" => extension = true,
            _ => {}
        }
    }

    for gtype in args {
        if extension {
            let guess_ext_fn = global(interp, "guess_extension")?;
            let guess = call_pos(interp, guess_ext_fn, &[gtype.clone(), Value::int(strict)])?;
            if !truthy(interp, &guess)? {
                print(
                    interp,
                    &[text("I don't know anything about type"), gtype],
                )?;
            } else {
                print(interp, &[guess])?;
            }
        } else {
            let guess_type_fn = global(interp, "guess_type")?;
            let pair = call_pos(interp, guess_type_fn, &[gtype.clone(), Value::int(strict)])?;
            let items = interp.collect_iterable(&pair)?;
            let guess = items.first().cloned().unwrap_or_else(Value::none);
            let encoding = items.get(1).cloned().unwrap_or_else(Value::none);
            if !truthy(interp, &guess)? {
                print(
                    interp,
                    &[text("I don't know anything about type"), gtype],
                )?;
            } else {
                print(
                    interp,
                    &[text("type:"), guess, text("encoding:"), encoding],
                )?;
            }
        }
    }
    Ok(Value::none())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
    }

    class MimeTypes {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_INIT, args)?;
            let this = b.take_or_none(0);
            let filenames = b.take_or(1, || Value::tuple(Vec::new()));
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_init(_interp, &this, filenames, strict)?;
            Ok(Value::none())
        }

        fn add_type(args) -> Result<Value> {
            let mut b = bind(&SIG_ADD_TYPE, args)?;
            let this = b.take_or_none(0);
            let ctype = b.take_or_none(1);
            let ext = b.take_or_none(2);
            let strict = b.take_or(3, || Value::bool_(true));
            mime_types_add_type(_interp, &this, ctype, ext, strict)?;
            Ok(Value::none())
        }

        fn guess_type(args) -> Result<Value> {
            let mut b = bind(&SIG_GUESS_TYPE, args)?;
            let this = b.take_or_none(0);
            let url = b.take_or_none(1);
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_guess_type(_interp, &this, url, strict)
        }

        fn guess_all_extensions(args) -> Result<Value> {
            let mut b = bind(&SIG_GUESS_ALL, args)?;
            let this = b.take_or_none(0);
            let ctype = b.take_or_none(1);
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_guess_all(_interp, &this, ctype, strict)
        }

        fn guess_extension(args) -> Result<Value> {
            let mut b = bind(&SIG_GUESS_EXT, args)?;
            let this = b.take_or_none(0);
            let ctype = b.take_or_none(1);
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_guess_extension(_interp, &this, ctype, strict)
        }

        fn read(args) -> Result<Value> {
            let mut b = bind(&SIG_READ, args)?;
            let this = b.take_or_none(0);
            let filename = b.take_or_none(1);
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_read(_interp, &this, filename, strict)?;
            Ok(Value::none())
        }

        fn readfp(args) -> Result<Value> {
            let mut b = bind(&SIG_READFP, args)?;
            let this = b.take_or_none(0);
            let fp = b.take_or_none(1);
            let strict = b.take_or(2, || Value::bool_(true));
            mime_types_readfp(_interp, &this, &fp, &strict)?;
            Ok(Value::none())
        }

        fn read_windows_registry(args) -> Result<Value> {
            let mut b = bind(&SIG_READ_REGISTRY, args)?;
            let this = b.take_or_none(0);
            let strict = b.take_or(1, || Value::bool_(true));
            mime_types_read_windows_registry(_interp, &this, &strict)?;
            Ok(Value::none())
        }

        #[classmethod]
        fn _read_windows_registry(args) -> Result<Value> {
            let mut b = bind(&SIG_READ_REGISTRY_CLS, args)?;
            let _cls = b.take_or_none(0);
            let add_type = b.take_or_none(1);
            let winreg = global(_interp, "_winreg")?;
            walk_windows_registry(_interp, &winreg, &mut |interp, mimetype, ext| {
                call_pos(interp, add_type.clone(), &[mimetype, ext])?;
                Ok(())
            })?;
            Ok(Value::none())
        }
    }

    fn guess_type(args) -> Result<Value> {
        let mut b = bind(&SIG_GUESS_TYPE_FN, args)?;
        let url = b.take_or_none(0);
        let strict = b.take_or(1, || Value::bool_(true));
        let db = default_db(_interp)?;
        call_method(_interp, &db, "guess_type", &[url, strict])
    }

    fn guess_all_extensions(args) -> Result<Value> {
        let mut b = bind(&SIG_GUESS_ALL_FN, args)?;
        let ctype = b.take_or_none(0);
        let strict = b.take_or(1, || Value::bool_(true));
        let db = default_db(_interp)?;
        call_method(_interp, &db, "guess_all_extensions", &[ctype, strict])
    }

    fn guess_extension(args) -> Result<Value> {
        let mut b = bind(&SIG_GUESS_EXT_FN, args)?;
        let ctype = b.take_or_none(0);
        let strict = b.take_or(1, || Value::bool_(true));
        let db = default_db(_interp)?;
        call_method(_interp, &db, "guess_extension", &[ctype, strict])
    }

    fn add_type(args) -> Result<Value> {
        let mut b = bind(&SIG_ADD_TYPE_FN, args)?;
        let ctype = b.take_or_none(0);
        let ext = b.take_or_none(1);
        let strict = b.take_or(2, || Value::bool_(true));
        let db = default_db(_interp)?;
        call_method(_interp, &db, "add_type", &[ctype, ext, strict])
    }

    fn init(args) -> Result<Value> {
        let mut b = bind(&SIG_INIT_FN, args)?;
        let files = b.take_or_none(0);
        init_impl(_interp, files)?;
        Ok(Value::none())
    }

    fn read_mime_types(args) -> Result<Value> {
        let mut b = bind(&SIG_READ_MIME_TYPES, args)?;
        let file = b.take_or_none(0);
        read_mime_types_impl(_interp, file)
    }

    fn _default_mime_types(args) -> Result<Value> {
        let _ = bind(&SIG_DEFAULT_TYPES, args)?;
        let module = this_module(_interp)?;
        default_mime_types(_interp, &module)?;
        Ok(Value::none())
    }

    fn _main(args) -> Result<Value> {
        let _ = bind(&SIG_MAIN, args)?;
        main_impl(_interp)
    }
}
