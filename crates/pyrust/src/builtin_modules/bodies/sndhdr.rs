// `sndhdr` — 100% native-Rust port of CPython 3.12.3's PEP 594 legacy module
// `Lib/sndhdr.py` (issue #3997).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import and implements
// `SndHeaders`, `what`, `whathdr`, the live mutable `tests` list, all 8
// built-in sound header detectors (`test_aifc` .. `test_sndr`), byte helper
// functions (`get_long_be`, `get_long_le`, `get_short_be`, `get_short_le`),
// and the CLI helpers `test` / `testall`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::{
    call, call_kw, is_exception, method, swallow, truthy, try_except,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class};
use crate::value::{PyKey, PyModule, Value, ValueKind};

const MODULE_DOC: &str = "Routines to help recognizing sound files.\n\n\
Function whathdr() recognizes various types of sound file headers.\n\
It understands almost all headers that SOX can decode.\n\n\
The return tuple contains the following items, in this order:\n\
- file type (as SOX understands it)\n\
- sampling rate (0 if unknown or hard to decode)\n\
- number of channels (0 if unknown or hard to decode)\n\
- number of frames in the file (-1 if unknown or hard to decode)\n\
- number of bits/sample, or 'U' for U-LAW, or 'A' for A-LAW\n\n\
If the file doesn't have a recognizable type, it returns None.\n\
If the file can't be opened, OSError is raised.\n\n\
To compute the total time, divide the number of frames by the\n\
sampling rate (a frame contains a sample for each channel).\n\n\
Function what() calls whathdr().  (It used to also use some\n\
heuristics for raw data, but this doesn't work very well.)\n\n\
Finally, the function test() is a simple main program that calls\n\
what() for all files mentioned on the argument list.  For directory\n\
arguments it calls what() for all files in that directory.  Default\n\
argument is \".\" (testing all files in the current directory).  The\n\
option -r tells it to recurse down directories found inside\n\
explicitly given directories.\n";

const ALL: &[&str] = &["what", "whathdr"];

const BUILTIN_TESTS: &[&str] = &[
    "test_aifc",
    "test_au",
    "test_hcom",
    "test_voc",
    "test_wav",
    "test_8svx",
    "test_sndt",
    "test_sndr",
];

const SNDHEADERS_FIELD_DOCS: &[(&str, &str)] = &[
    (
        "filetype",
        "The value for type indicates the data type\n\
         and will be one of the strings 'aifc', 'aiff', 'au','hcom',\n\
         'sndr', 'sndt', 'voc', 'wav', '8svx', 'sb', 'ub', or 'ul'.",
    ),
    (
        "framerate",
        "The sampling_rate will be either the actual\n\
         value or 0 if unknown or difficult to decode.",
    ),
    (
        "nchannels",
        "The number of channels or 0 if it cannot be\n\
         determined or if the value is difficult to decode.",
    ),
    (
        "nframes",
        "The value for frames will be either the number\n\
         of frames or -1.",
    ),
    (
        "sampwidth",
        "Either the sample size in bits or\n\
         'A' for A-LAW or 'U' for u-LAW.",
    ),
];

const NAMESPACE_ORDER: &[&str] = &[
    "__name__",
    "__doc__",
    "warnings",
    "__all__",
    "namedtuple",
    "SndHeaders",
    "what",
    "whathdr",
    "tests",
    "test_aifc",
    "test_au",
    "test_hcom",
    "test_voc",
    "test_wav",
    "test_8svx",
    "test_sndt",
    "test_sndr",
    "get_long_be",
    "get_long_le",
    "get_short_be",
    "get_short_le",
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
    let short = registry_key.strip_prefix("sndhdr.")?;
    let doc = match short {
        "what" => Some("Guess the type of a sound file."),
        "whathdr" => Some("Recognize sound headers."),
        "test_aifc" => Some("AIFC and AIFF files"),
        "test_au" => Some("AU and SND files"),
        "test_hcom" => Some("HCOM file"),
        "test_voc" => Some("VOC file"),
        "test_wav" => Some("WAV file"),
        "test_8svx" => Some("8SVX file"),
        "test_sndt" => Some("SNDT file"),
        "test_sndr" => Some("SNDR file"),
        "get_long_be" | "get_long_le" | "get_short_be" | "get_short_le" | "test" | "testall" => {
            None
        }
        _ => return None,
    };
    Some(doc)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);

    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'sndhdr' is deprecated and slated for removal in Python 3.13"),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let collections_mod = interp.load_module("collections")?;
    let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;
    let snd_headers = call_kw(
        interp,
        namedtuple_fn.clone(),
        &[
            Value::string("SndHeaders"),
            Value::string("filetype framerate nchannels nframes sampwidth"),
        ],
        &[("module", Value::string("sndhdr"))],
    )?;
    for (field, doc) in SNDHEADERS_FIELD_DOCS {
        let descriptor = interp.get_attr(&snd_headers, field)?;
        interp.assign_attr(descriptor, "__doc__", Value::string(*doc))?;
    }

    let tests_items: Vec<Value> = {
        let m = module.borrow();
        BUILTIN_TESTS
            .iter()
            .filter_map(|name| m.get_attr_value(name))
            .collect()
    };

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr(
        "__all__".to_string(),
        Value::list(ALL.iter().map(Value::string).collect()),
    );
    m.insert_attr("namedtuple".to_string(), namedtuple_fn);
    m.insert_attr("SndHeaders".to_string(), snd_headers);
    m.insert_attr("tests".to_string(), Value::list(tests_items));
    reorder(&mut m.attrs, NAMESPACE_ORDER);
    Ok(())
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

fn index_error() -> PyError {
    PyError::named("IndexError", "index out of range")
}

fn read_byte_at(interp: &mut Interpreter, seq: &Value, idx: usize) -> Result<i64> {
    let item = method(interp, seq, "__getitem__", &[Value::int(idx as i64)])?;
    item.as_int()
        .ok_or_else(|| PyError::named("TypeError", "unsupported operand type(s) for <<"))
}

fn long_be_bytes(b: &[u8]) -> Result<u32> {
    if b.len() < 4 {
        return Err(index_error());
    }
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn long_le_bytes(b: &[u8]) -> Result<u32> {
    if b.len() < 4 {
        return Err(index_error());
    }
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn short_be_bytes(b: &[u8]) -> Result<u16> {
    if b.len() < 2 {
        return Err(index_error());
    }
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn short_le_bytes(b: &[u8]) -> Result<u16> {
    if b.len() < 2 {
        return Err(index_error());
    }
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn get_long_be_val(interp: &mut Interpreter, b: &Value) -> Result<Value> {
    if let ValueKind::Bytes(rc) = b.kind() {
        return Ok(Value::int(i64::from(long_be_bytes(rc.as_slice())?)));
    }
    if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_rc(b) {
        return Ok(Value::int(i64::from(long_be_bytes(&ba.borrow())?)));
    }
    let b0 = read_byte_at(interp, b, 0)?;
    let b1 = read_byte_at(interp, b, 1)?;
    let b2 = read_byte_at(interp, b, 2)?;
    let b3 = read_byte_at(interp, b, 3)?;
    Ok(Value::int((b0 << 24) | (b1 << 16) | (b2 << 8) | b3))
}

fn get_long_le_val(interp: &mut Interpreter, b: &Value) -> Result<Value> {
    if let ValueKind::Bytes(rc) = b.kind() {
        return Ok(Value::int(i64::from(long_le_bytes(rc.as_slice())?)));
    }
    if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_rc(b) {
        return Ok(Value::int(i64::from(long_le_bytes(&ba.borrow())?)));
    }
    let b3 = read_byte_at(interp, b, 3)?;
    let b2 = read_byte_at(interp, b, 2)?;
    let b1 = read_byte_at(interp, b, 1)?;
    let b0 = read_byte_at(interp, b, 0)?;
    Ok(Value::int((b3 << 24) | (b2 << 16) | (b1 << 8) | b0))
}

fn get_short_be_val(interp: &mut Interpreter, b: &Value) -> Result<Value> {
    if let ValueKind::Bytes(rc) = b.kind() {
        return Ok(Value::int(i64::from(short_be_bytes(rc.as_slice())?)));
    }
    if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_rc(b) {
        return Ok(Value::int(i64::from(short_be_bytes(&ba.borrow())?)));
    }
    let b0 = read_byte_at(interp, b, 0)?;
    let b1 = read_byte_at(interp, b, 1)?;
    Ok(Value::int((b0 << 8) | b1))
}

fn get_short_le_val(interp: &mut Interpreter, b: &Value) -> Result<Value> {
    if let ValueKind::Bytes(rc) = b.kind() {
        return Ok(Value::int(i64::from(short_le_bytes(rc.as_slice())?)));
    }
    if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_rc(b) {
        return Ok(Value::int(i64::from(short_le_bytes(&ba.borrow())?)));
    }
    let b1 = read_byte_at(interp, b, 1)?;
    let b0 = read_byte_at(interp, b, 0)?;
    Ok(Value::int((b1 << 8) | b0))
}

// ---------------------------------------------------------------------------
// Exception class check helper
// ---------------------------------------------------------------------------

fn is_exc_class(interp: &mut Interpreter, err: &PyError, cls_val: &Value) -> bool {
    let ValueKind::PyClass(target_cls) = cls_val.kind() else {
        return false;
    };
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_cls = Rc::clone(&instance.borrow().class);
    class_is_subclass_of(&exc_cls, target_cls)
}

// ---------------------------------------------------------------------------
// Native AIFF / AIFC header reader (exact CPython `aifc.Aifc_read` parity)
// ---------------------------------------------------------------------------

fn fp_read_bytes(interp: &mut Interpreter, f: &Value, n: usize) -> Result<Vec<u8>> {
    let val = method(interp, f, "read", &[Value::int(n as i64)])?;
    let bytes = PyBytesLike::try_from_value_with_interp(interp, &val, "read", "data")?;
    Ok(bytes.as_bytes().to_vec())
}

fn fp_read_exact(interp: &mut Interpreter, f: &Value, n: usize) -> Result<Option<Vec<u8>>> {
    let data = fp_read_bytes(interp, f, n)?;
    if data.len() < n {
        Ok(None)
    } else {
        Ok(Some(data))
    }
}

fn fp_skip_bytes(interp: &mut Interpreter, f: &Value, mut remaining: usize) -> Result<bool> {
    while remaining > 0 {
        let take = remaining.min(8192);
        let chunk = fp_read_bytes(interp, f, take)?;
        if chunk.is_empty() {
            return Ok(false);
        }
        remaining -= chunk.len();
    }
    Ok(true)
}

/// Decode a 10-byte IEEE 754 extended-precision float matching `aifc._read_float`.
fn decode_aifc_float(raw: &[u8; 10]) -> i64 {
    let mut expon = i16::from_be_bytes([raw[0], raw[1]]) as i32;
    let sign = if expon < 0 {
        expon += 0x8000;
        -1.0_f64
    } else {
        1.0_f64
    };
    let himant = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]);
    let lomant = u32::from_be_bytes([raw[6], raw[7], raw[8], raw[9]]);
    let val = if expon == 0 && himant == 0 && lomant == 0 {
        0.0
    } else if expon == 0x7FFF {
        1.797_693_134_862_31e+308
    } else {
        let exp = expon - 16383;
        ((f64::from(himant) * 4_294_967_296.0) + f64::from(lomant)) * 2.0_f64.powi(exp - 63)
    };
    (sign * val) as i64
}

/// Parse AIFF / AIFF-C headers directly from `f` (positioned at offset 0),
/// matching `aifc.open(f, 'r')` in CPython 3.12.3.
///
/// Returns `Ok(Some((framerate, nchannels, nframes, 8 * sampwidth)))` on a
/// valid AIFF/AIFC stream, or `Ok(None)` when `aifc.open` would raise
/// `EOFError` or `aifc.Error`.
fn parse_aifc_native(interp: &mut Interpreter, f: &Value) -> Result<Option<(i64, i64, i64, i64)>> {
    let Some(header) = fp_read_exact(interp, f, 12)? else {
        return Ok(None);
    };
    if &header[0..4] != b"FORM" {
        return Ok(None);
    }
    let is_aifc = match &header[8..12] {
        b"AIFF" => false,
        b"AIFC" => true,
        _ => return Ok(None),
    };

    let mut comm_read = false;
    let mut ssnd_read = false;
    let mut nchannels: i64 = 0;
    let mut nframes: i64 = 0;
    let mut sampwidth: i64 = 0;
    let mut framerate: i64 = 0;

    loop {
        let chunk_hdr = fp_read_bytes(interp, f, 8)?;
        if chunk_hdr.len() < 8 {
            break;
        }
        let chunk_name = [chunk_hdr[0], chunk_hdr[1], chunk_hdr[2], chunk_hdr[3]];
        let mut chunk_size =
            u32::from_be_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]) as usize;
        let mut consumed: usize = 0;

        match &chunk_name {
            b"COMM" => {
                if chunk_size < 18 {
                    return Ok(None);
                }
                let Some(comm_base) = fp_read_exact(interp, f, 18)? else {
                    return Ok(None);
                };
                consumed += 18;
                nchannels = i64::from(i16::from_be_bytes([comm_base[0], comm_base[1]]));
                nframes = i64::from(i32::from_be_bytes([
                    comm_base[2],
                    comm_base[3],
                    comm_base[4],
                    comm_base[5],
                ]));
                let sample_bits = i64::from(i16::from_be_bytes([comm_base[6], comm_base[7]]));
                sampwidth = (sample_bits + 7).div_euclid(8);
                let float_bytes: [u8; 10] = comm_base[8..18].try_into().expect("10 bytes");
                framerate = decode_aifc_float(&float_bytes);
                if sampwidth <= 0 || nchannels <= 0 {
                    return Ok(None);
                }
                if is_aifc {
                    let mut kludge = false;
                    if chunk_size == 18 {
                        kludge = true;
                        chunk_size = 23;
                    }
                    if chunk_size - consumed < 4 {
                        return Ok(None);
                    }
                    let Some(comptype) = fp_read_exact(interp, f, 4)? else {
                        return Ok(None);
                    };
                    consumed += 4;
                    if !kludge && chunk_size - consumed < 1 {
                        return Ok(None);
                    }
                    let Some(len_byte) = fp_read_exact(interp, f, 1)? else {
                        return Ok(None);
                    };
                    let str_len = usize::from(len_byte[0]);
                    if kludge {
                        let extra = if str_len & 1 == 0 {
                            str_len + 1
                        } else {
                            str_len
                        };
                        chunk_size += extra;
                    }
                    consumed += 1;
                    let pad = usize::from(str_len & 1 == 0);
                    if chunk_size < consumed + str_len + pad {
                        return Ok(None);
                    }
                    if str_len > 0 && fp_read_exact(interp, f, str_len)?.is_none() {
                        return Ok(None);
                    }
                    consumed += str_len;
                    if pad > 0 && fp_read_exact(interp, f, 1)?.is_none() {
                        return Ok(None);
                    }
                    consumed += pad;

                    if comptype.as_slice() != b"NONE" {
                        if matches!(
                            comptype.as_slice(),
                            b"G722" | b"ulaw" | b"ULAW" | b"alaw" | b"ALAW" | b"sowt" | b"SOWT"
                        ) {
                            sampwidth = 2;
                        } else {
                            return Ok(None);
                        }
                    }
                }
                comm_read = true;
            }
            b"SSND" => {
                let to_read = chunk_size.min(8);
                let data = fp_read_bytes(interp, f, to_read)?;
                consumed += data.len();
                ssnd_read = true;
            }
            b"FVER" => {
                if chunk_size < 4 {
                    return Ok(None);
                }
                if fp_read_exact(interp, f, 4)?.is_none() {
                    return Ok(None);
                }
                consumed += 4;
            }
            _ => {}
        }

        let skip_len = chunk_size.saturating_sub(consumed) + (chunk_size & 1);
        if skip_len > 0 && !fp_skip_bytes(interp, f, skip_len)? {
            break;
        }
    }

    if !comm_read || !ssnd_read {
        return Ok(None);
    }
    Ok(Some((framerate, nchannels, nframes, 8 * sampwidth)))
}

enum AifcModuleProbe {
    Unavailable,
    Invalid,
    Parsed(Value, Value, Value, Value),
}

fn try_aifc_module(interp: &mut Interpreter, f: &Value) -> Result<AifcModuleProbe> {
    let sys_mod = interp.load_module("sys")?;
    let sys_modules = interp.get_attr(&sys_mod, "modules")?;
    let has_loaded = match sys_modules.kind() {
        ValueKind::Dict(d) => d.get(&PyKey::Str(Value::string("aifc"))).is_some(),
        _ => false,
    };
    if !has_loaded && !crate::builtin_modules::is_builtin_module("aifc") {
        return Ok(AifcModuleProbe::Unavailable);
    }

    let warnings_mod = interp.load_module("warnings")?;
    let catch_cm = method(interp, &warnings_mod, "catch_warnings", &[])?;
    let _ = method(interp, &catch_cm, "__enter__", &[])?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    let import_res = (|| -> Result<Value> {
        let simplefilter = interp.get_attr(&warnings_mod, "simplefilter")?;
        call_kw(
            interp,
            simplefilter,
            &[Value::string("ignore")],
            &[("category", dep)],
        )?;
        interp.load_module("aifc")
    })();
    let _ = swallow(|| {
        method(
            interp,
            &catch_cm,
            "__exit__",
            &[Value::none(), Value::none(), Value::none()],
        )
    });
    let aifc_mod = import_res?;
    let aifc_err = interp.get_attr(&aifc_mod, "Error")?;

    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let open_fn = interp.get_attr(&aifc_mod, "open")?;
    let opened = match call(interp, open_fn, &[f.clone(), Value::string("r")]) {
        Ok(a) => a,
        Err(err) => {
            if is_exception(interp, &err, "EOFError") || is_exc_class(interp, &err, &aifc_err) {
                pyrust_core::reset_captured_error_frames();
                for frame in saved.into_iter().flatten().rev() {
                    pyrust_core::record_traceback_frame(frame);
                }
                return Ok(AifcModuleProbe::Invalid);
            }
            return Err(err);
        }
    };

    let framerate = method(interp, &opened, "getframerate", &[])?;
    let nchannels = method(interp, &opened, "getnchannels", &[])?;
    let nframes = method(interp, &opened, "getnframes", &[])?;
    let sampwidth = method(interp, &opened, "getsampwidth", &[])?;
    let bits = interp.eval_binary(Value::int(8), crate::ast::BinaryOp::Mul, sampwidth)?;
    Ok(AifcModuleProbe::Parsed(framerate, nchannels, nframes, bits))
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
    let sndhdr_mod = interp.load_module("sndhdr")?;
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
                let testall_fn = interp.get_attr(&sndhdr_mod, "testall")?;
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
            let what_fn = interp.get_attr(&sndhdr_mod, "what")?;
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
    fn what(filename: PyValue) -> Result<Value> {
        let self_mod = _interp.load_module("sndhdr")?;
        let whathdr_fn = _interp.get_attr(&self_mod, "whathdr")?;
        call(_interp, whathdr_fn, &[filename.0])
    }

    fn whathdr(filename: PyValue) -> Result<Value> {
        let f = call(
            _interp,
            Value::builtin_function("open"),
            &[filename.0, Value::string("rb")],
        )?;
        let result = (|| -> Result<Value> {
            let h = method(_interp, &f, "read", &[Value::int(512)])?;
            let self_mod = _interp.load_module("sndhdr")?;
            let tests_val = _interp.get_attr(&self_mod, "tests")?;
            let test_fns = _interp.collect_iterable(&tests_val)?;
            for tf in test_fns {
                let res = call(_interp, tf, &[h.clone(), f.clone()])?;
                if truthy(_interp, &res)? {
                    let fields = _interp.collect_iterable(&res)?;
                    let snd_headers_cls = _interp.get_attr(&self_mod, "SndHeaders")?;
                    return call(_interp, snd_headers_cls, &fields);
                }
            }
            Ok(Value::none())
        })();

        match result {
            Ok(val) => {
                method(_interp, &f, "close", &[])?;
                Ok(val)
            }
            Err(err) => {
                let _ = swallow(|| method(_interp, &f, "close", &[]));
                Err(err)
            }
        }
    }

    fn test_aifc(h: PyBytesLike<'_>, f: PyValue) -> Result<Value> {
        let b = h.as_bytes();
        if !b.starts_with(b"FORM") {
            return Ok(Value::none());
        }
        let fmt = match b.get(8..12) {
            Some(b"AIFC") => "aifc",
            Some(b"AIFF") => "aiff",
            _ => return Ok(Value::none()),
        };
        method(_interp, &f.0, "seek", &[Value::int(0)])?;

        match try_aifc_module(_interp, &f.0)? {
            AifcModuleProbe::Parsed(framerate, nchannels, nframes, bits) => {
                return Ok(Value::tuple(vec![
                    Value::string(fmt),
                    framerate,
                    nchannels,
                    nframes,
                    bits,
                ]));
            }
            AifcModuleProbe::Invalid => return Ok(Value::none()),
            AifcModuleProbe::Unavailable => {}
        }

        match parse_aifc_native(_interp, &f.0)? {
            Some((framerate, nchannels, nframes, bits)) => Ok(Value::tuple(vec![
                Value::string(fmt),
                Value::int(framerate),
                Value::int(nchannels),
                Value::int(nframes),
                Value::int(bits),
            ])),
            None => Ok(Value::none()),
        }
    }

    fn test_au(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        let read_u32: fn(&[u8]) -> Result<u32> = if b.starts_with(b".snd") {
            long_be_bytes
        } else if matches!(b.get(..4), Some(b"\0ds." | b"dns.")) {
            long_le_bytes
        } else {
            return Ok(Value::none());
        };

        let _hdr_size = read_u32(b.get(4..8).unwrap_or(&[]))?;
        let data_size = u64::from(read_u32(b.get(8..12).unwrap_or(&[]))?);
        let encoding = read_u32(b.get(12..16).unwrap_or(&[]))?;
        let rate = i64::from(read_u32(b.get(16..20).unwrap_or(&[]))?);
        let nchannels = u64::from(read_u32(b.get(20..24).unwrap_or(&[]))?);

        let mut sample_size: u64 = 1;
        let sample_bits = match encoding {
            1 => Value::string("U"),
            2 => Value::int(8),
            3 => {
                sample_size = 2;
                Value::int(16)
            }
            _ => Value::string("?"),
        };

        let frame_size = sample_size.saturating_mul(nchannels);
        let nframe = if frame_size != 0 {
            Value::float(data_size as f64 / frame_size as f64)
        } else {
            Value::int(-1)
        };

        Ok(Value::tuple(vec![
            Value::string("au"),
            Value::int(rate),
            Value::int(nchannels as i64),
            nframe,
            sample_bits,
        ]))
    }

    fn test_hcom(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.get(65..69) != Some(b"FSSD") || b.get(128..132) != Some(b"HCOM") {
            return Ok(Value::none());
        }
        let divisor = long_be_bytes(b.get(144..148).unwrap_or(&[]))?;
        let rate = if divisor != 0 {
            Value::float(22050.0 / f64::from(divisor))
        } else {
            Value::int(0)
        };
        Ok(Value::tuple(vec![
            Value::string("hcom"),
            rate,
            Value::int(1),
            Value::int(-1),
            Value::int(8),
        ]))
    }

    fn test_voc(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if !b.starts_with(b"Creative Voice File\x1a") {
            return Ok(Value::none());
        }
        let sbseek = usize::from(short_le_bytes(b.get(20..22).unwrap_or(&[]))?);
        let mut rate = 0i64;
        if sbseek < 500 {
            let block_type = *b.get(sbseek).ok_or_else(index_error)?;
            if block_type == 1 {
                let raw_rate = *b.get(sbseek + 4).ok_or_else(index_error)?;
                let ratecode = 256 - i64::from(raw_rate);
                if ratecode != 0 {
                    rate = (1_000_000.0 / (ratecode as f64)) as i64;
                }
            }
        }
        Ok(Value::tuple(vec![
            Value::string("voc"),
            Value::int(rate),
            Value::int(1),
            Value::int(-1),
            Value::int(8),
        ]))
    }

    fn test_wav(h: PyBytesLike<'_>, f: PyValue) -> Result<Value> {
        let b = h.as_bytes();
        if !b.starts_with(b"RIFF") || b.get(8..12) != Some(b"WAVE") || b.get(12..16) != Some(b"fmt ")
        {
            return Ok(Value::none());
        }
        method(_interp, &f.0, "seek", &[Value::int(0)])?;
        let wave_mod = _interp.load_module("wave")?;
        let wave_err = _interp.get_attr(&wave_mod, "Error")?;
        let open_fn = _interp.get_attr(&wave_mod, "open")?;

        let saved = (pyrust_core::captured_error_frames_len() > 0)
            .then(pyrust_core::clone_captured_error_frames);
        let w = match call(_interp, open_fn, &[f.0, Value::string("r")]) {
            Ok(w) => w,
            Err(err) => {
                if is_exception(_interp, &err, "EOFError") || is_exc_class(_interp, &err, &wave_err)
                {
                    pyrust_core::reset_captured_error_frames();
                    for frame in saved.into_iter().flatten().rev() {
                        pyrust_core::record_traceback_frame(frame);
                    }
                    return Ok(Value::none());
                }
                return Err(err);
            }
        };

        let framerate = method(_interp, &w, "getframerate", &[])?;
        let nchannels = method(_interp, &w, "getnchannels", &[])?;
        let nframes = method(_interp, &w, "getnframes", &[])?;
        let sampwidth = method(_interp, &w, "getsampwidth", &[])?;
        let bits = _interp.eval_binary(Value::int(8), crate::ast::BinaryOp::Mul, sampwidth)?;
        Ok(Value::tuple(vec![
            Value::string("wav"),
            framerate,
            nchannels,
            nframes,
            bits,
        ]))
    }

    fn test_8svx(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if !b.starts_with(b"FORM") || b.get(8..12) != Some(b"8SVX") {
            return Ok(Value::none());
        }
        Ok(Value::tuple(vec![
            Value::string("8svx"),
            Value::int(0),
            Value::int(1),
            Value::int(0),
            Value::int(8),
        ]))
    }

    fn test_sndt(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.starts_with(b"SOUND") {
            let nsamples = i64::from(long_le_bytes(b.get(8..12).unwrap_or(&[]))?);
            let rate = i64::from(short_le_bytes(b.get(20..22).unwrap_or(&[]))?);
            return Ok(Value::tuple(vec![
                Value::string("sndt"),
                Value::int(rate),
                Value::int(1),
                Value::int(nsamples),
                Value::int(8),
            ]));
        }
        Ok(Value::none())
    }

    fn test_sndr(h: PyBytesLike<'_>, _f: PyValueRef<'_>) -> Result<Value> {
        let b = h.as_bytes();
        if b.starts_with(b"\0\0") {
            let rate = short_le_bytes(b.get(2..4).unwrap_or(&[]))?;
            if (4000..=25000).contains(&rate) {
                return Ok(Value::tuple(vec![
                    Value::string("sndr"),
                    Value::int(i64::from(rate)),
                    Value::int(1),
                    Value::int(-1),
                    Value::int(8),
                ]));
            }
        }
        Ok(Value::none())
    }

    fn get_long_be(b: PyValue) -> Result<Value> {
        get_long_be_val(_interp, &b.0)
    }

    fn get_long_le(b: PyValue) -> Result<Value> {
        get_long_le_val(_interp, &b.0)
    }

    fn get_short_be(b: PyValue) -> Result<Value> {
        get_short_be_val(_interp, &b.0)
    }

    fn get_short_le(b: PyValue) -> Result<Value> {
        get_short_le_val(_interp, &b.0)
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
        let sndhdr_mod = _interp.load_module("sndhdr")?;
        let testall_fn = _interp.get_attr(&sndhdr_mod, "testall")?;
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
