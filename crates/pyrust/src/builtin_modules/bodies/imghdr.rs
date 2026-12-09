// `imghdr` — 100% native-Rust port of CPython 3.12.3's PEP 594 legacy module
// `Lib/imghdr.py` (issue #3997).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import and implements `what`,
// the live mutable `tests` list, all 13 built-in image header detectors
// (`test_jpeg` .. `test_exr`), and the CLI helpers `test` / `testall`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::{call, call_kw, method, swallow, truthy, try_except};
use crate::error::Result;
use crate::interpreter::builtin_args::{PyBytesLike, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, builtin_data_backing, lookup_exc_class};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "Recognize image file formats based on their first few bytes.";

const ALL: &[&str] = &["what"];

const BUILTIN_TESTS: &[&str] = &[
    "test_jpeg",
    "test_png",
    "test_gif",
    "test_tiff",
    "test_rgb",
    "test_pbm",
    "test_pgm",
    "test_ppm",
    "test_rast",
    "test_xbm",
    "test_bmp",
    "test_webp",
    "test_exr",
];

const NAMESPACE_ORDER: &[&str] = &[
    "__name__",
    "__doc__",
    "PathLike",
    "warnings",
    "__all__",
    "what",
    "tests",
    "test_jpeg",
    "test_png",
    "test_gif",
    "test_tiff",
    "test_rgb",
    "test_pbm",
    "test_pgm",
    "test_ppm",
    "test_rast",
    "test_xbm",
    "test_bmp",
    "test_webp",
    "test_exr",
    "test",
    "testall",
];

fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.insert((*name).to_string(), value);
        }
    }
}

pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let short = registry_key.strip_prefix("imghdr.")?;
    let doc = match short {
        "what" => Some("Return the type of image contained in a file or byte stream."),
        "test_jpeg" => Some("Test for JPEG data with JFIF or Exif markers; and raw JPEG."),
        "test_png" => Some("Verify if the image is a PNG."),
        "test_gif" => Some("Verify if the image is a GIF ('87 or '89 variants)."),
        "test_tiff" => {
            Some("Verify if the image is a TIFF (can be in Motorola or Intel byte order).")
        }
        "test_rgb" => Some("test for the SGI image library."),
        "test_pbm" => Some("Verify if the image is a PBM (portable bitmap)."),
        "test_pgm" => Some("Verify if the image is a PGM (portable graymap)."),
        "test_ppm" => Some("Verify if the image is a PPM (portable pixmap)."),
        "test_rast" => Some("test for the Sun raster file."),
        "test_xbm" => Some("Verify if the image is a X bitmap (X10 or X11)."),
        "test_bmp" => Some("Verify if the image is a BMP file."),
        "test_webp" => Some("Verify if the image is a WebP."),
        "test_exr" => Some("verify is the image ia a OpenEXR fileOpenEXR."),
        "test" | "testall" => None,
        _ => return None,
    };
    Some(doc)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let pathlike = interp.get_attr(&os_mod, "PathLike")?;
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);

    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'imghdr' is deprecated and slated for removal in Python 3.13"),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let tests_items: Vec<Value> = {
        let m = module.borrow();
        BUILTIN_TESTS
            .iter()
            .filter_map(|name| m.get_attr_value(name))
            .collect()
    };

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("PathLike".to_string(), pathlike);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr(
        "__all__".to_string(),
        Value::list(ALL.iter().map(Value::string).collect()),
    );
    m.insert_attr("tests".to_string(), Value::list(tests_items));
    reorder(&mut m.attrs, NAMESPACE_ORDER);
    Ok(())
}

fn is_str_or_pathlike(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if value.as_str().is_some()
        || builtin_data_backing(value).is_some_and(|backing| backing.as_str().is_some())
    {
        return Ok(true);
    }
    let self_mod = interp.load_module("imghdr")?;
    let pathlike = interp.get_attr(&self_mod, "PathLike")?;
    let res = call(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), pathlike],
    )?;
    truthy(interp, &res)
}

fn close_if_truthy(interp: &mut Interpreter, opened: &Option<Value>) -> Result<()> {
    if let Some(f) = opened
        && truthy(interp, f)?
    {
        method(interp, f, "close", &[])?;
    }
    Ok(())
}

fn testall_impl(
    interp: &mut Interpreter,
    list: Value,
    recursive: Value,
    toplevel: Value,
) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let imghdr_mod = interp.load_module("imghdr")?;
    let print_fn = Value::builtin_function("print");

    let items = interp.collect_iterable(&list)?;
    for filename in items {
        let isdir = method(interp, &os_path, "isdir", std::slice::from_ref(&filename))?;
        let fname_str = interp.render_value_as_str(&filename)?;
        if truthy(interp, &isdir)? {
            call_kw(
                interp,
                print_fn.clone(),
                &[Value::string(format!("{fname_str}/:"))],
                &[("end", Value::string(" "))],
            )?;
            if truthy(interp, &recursive)? || truthy(interp, &toplevel)? {
                call(
                    interp,
                    print_fn.clone(),
                    &[Value::string("recursing down:")],
                )?;
                let glob_mod = interp.load_module("glob")?;
                let escaped = method(interp, &glob_mod, "escape", std::slice::from_ref(&filename))?;
                let pattern = method(interp, &os_path, "join", &[escaped, Value::string("*")])?;
                let names = method(interp, &glob_mod, "glob", &[pattern])?;
                let testall_fn = interp.get_attr(&imghdr_mod, "testall")?;
                call(
                    interp,
                    testall_fn,
                    &[names, recursive.clone(), Value::int(0)],
                )?;
            } else {
                call(
                    interp,
                    print_fn.clone(),
                    &[Value::string("*** directory (use -r) ***")],
                )?;
            }
        } else {
            call_kw(
                interp,
                print_fn.clone(),
                &[Value::string(format!("{fname_str}:"))],
                &[("end", Value::string(" "))],
            )?;
            let stdout = interp.get_attr(&sys_mod, "stdout")?;
            method(interp, &stdout, "flush", &[])?;
            let what_fn = interp.get_attr(&imghdr_mod, "what")?;
            match try_except(interp, "OSError", |interp| {
                call(interp, what_fn, std::slice::from_ref(&filename))
            })? {
                Ok(res) => {
                    call(interp, print_fn.clone(), &[res])?;
                }
                Err(_) => {
                    call(
                        interp,
                        print_fn.clone(),
                        &[Value::string("*** not found ***")],
                    )?;
                }
            }
        }
    }
    Ok(Value::none())
}

pyrust_module! {
    fn what(
        file: PyValue,
        #[default(PyValue(Value::none()))] h: PyValue,
    ) -> Result<Value> {
        let mut opened: Option<Value> = None;
        let result = (|| -> Result<Value> {
            let header = if h.0.is_none() {
                if is_str_or_pathlike(_interp, &file.0)? {
                    let f = call(
                        _interp,
                        Value::builtin_function("open"),
                        &[file.0.clone(), Value::string("rb")],
                    )?;
                    opened = Some(f.clone());
                    method(_interp, &f, "read", &[Value::int(32)])?
                } else {
                    let location = method(_interp, &file.0, "tell", &[])?;
                    let read_h = method(_interp, &file.0, "read", &[Value::int(32)])?;
                    method(_interp, &file.0, "seek", &[location])?;
                    read_h
                }
            } else {
                h.0
            };

            let f_arg = opened.clone().unwrap_or_else(Value::none);
            let self_mod = _interp.load_module("imghdr")?;
            let tests_val = _interp.get_attr(&self_mod, "tests")?;
            let test_fns = _interp.collect_iterable(&tests_val)?;
            for tf in test_fns {
                let res = call(_interp, tf, &[header.clone(), f_arg.clone()])?;
                if truthy(_interp, &res)? {
                    return Ok(res);
                }
            }
            Ok(Value::none())
        })();

        match result {
            Ok(val) => {
                close_if_truthy(_interp, &opened)?;
                Ok(val)
            }
            Err(err) => {
                let _ = swallow(|| close_if_truthy(_interp, &opened));
                Err(err)
            }
        }
    }

    fn test_jpeg(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if matches!(b.get(6..10), Some(b"JFIF" | b"Exif")) || b.starts_with(b"\xff\xd8\xff\xdb") {
            return Ok(Value::string("jpeg"));
        }
        Ok(Value::none())
    }

    fn test_png(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"\x89PNG\r\n\x1a\n") {
            return Ok(Value::string("png"));
        }
        Ok(Value::none())
    }

    fn test_gif(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if matches!(h.as_bytes().get(..6), Some(b"GIF87a" | b"GIF89a")) {
            return Ok(Value::string("gif"));
        }
        Ok(Value::none())
    }

    fn test_tiff(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if matches!(h.as_bytes().get(..2), Some(b"MM" | b"II")) {
            return Ok(Value::string("tiff"));
        }
        Ok(Value::none())
    }

    fn test_rgb(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"\x01\xda") {
            return Ok(Value::string("rgb"));
        }
        Ok(Value::none())
    }

    fn test_pbm(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.len() >= 3 && b[0] == b'P' && matches!(b[1], b'1' | b'4') && matches!(b[2], b' ' | b'\t' | b'\n' | b'\r') {
            return Ok(Value::string("pbm"));
        }
        Ok(Value::none())
    }

    fn test_pgm(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.len() >= 3 && b[0] == b'P' && matches!(b[1], b'2' | b'5') && matches!(b[2], b' ' | b'\t' | b'\n' | b'\r') {
            return Ok(Value::string("pgm"));
        }
        Ok(Value::none())
    }

    fn test_ppm(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.len() >= 3 && b[0] == b'P' && matches!(b[1], b'3' | b'6') && matches!(b[2], b' ' | b'\t' | b'\n' | b'\r') {
            return Ok(Value::string("ppm"));
        }
        Ok(Value::none())
    }

    fn test_rast(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"\x59\xa6\x6a\x95") {
            return Ok(Value::string("rast"));
        }
        Ok(Value::none())
    }

    fn test_xbm(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"#define ") {
            return Ok(Value::string("xbm"));
        }
        Ok(Value::none())
    }

    fn test_bmp(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"BM") {
            return Ok(Value::string("bmp"));
        }
        Ok(Value::none())
    }

    fn test_webp(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
            return Ok(Value::string("webp"));
        }
        Ok(Value::none())
    }

    fn test_exr(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        if h.as_bytes().starts_with(b"\x76\x2f\x31\x01") {
            return Ok(Value::string("exr"));
        }
        Ok(Value::none())
    }

    fn test() -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let argv = _interp.get_attr(&sys_mod, "argv")?;
        let mut recursive = 0i64;
        let argv_items = _interp.collect_iterable(&argv)?;
        if argv_items.len() > 1 && argv_items[1].as_str() == Some("-r") {
            let _ = method(_interp, &argv, "pop", &[Value::int(1)])?;
            recursive = 1;
        }
        let rest: Vec<Value> = _interp.collect_iterable(&argv)?.into_iter().skip(1).collect();
        let targets = if rest.is_empty() {
            Value::list(vec![Value::string(".")])
        } else {
            Value::list(rest)
        };
        let imghdr_mod = _interp.load_module("imghdr")?;
        let testall_fn = _interp.get_attr(&imghdr_mod, "testall")?;
        match try_except(_interp, "KeyboardInterrupt", |interp| {
            call(
                interp,
                testall_fn,
                &[targets, Value::int(recursive), Value::int(1)],
            )
        })? {
            Ok(_) => Ok(Value::none()),
            Err(_) => {
                let stderr = _interp.get_attr(&sys_mod, "stderr")?;
                method(_interp, &stderr, "write", &[Value::string("\n[Interrupted]\n")])?;
                method(_interp, &sys_mod, "exit", &[Value::int(1)])
            }
        }
    }

    fn testall(list: PyValue, recursive: PyValue, toplevel: PyValue) -> Result<Value> {
        testall_impl(_interp, list.0, recursive.0, toplevel.0)
    }
}
