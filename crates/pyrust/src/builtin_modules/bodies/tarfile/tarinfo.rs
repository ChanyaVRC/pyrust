//! `TarInfo` class implementation matching CPython 3.12.3 `Lib/tarfile.py`.

use num_bigint::BigInt;
use num_traits::Signed;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value};

use super::header::{
    block_round_up, calc_chksums_pair, itn_bytes, nti_val, nts_str, pad_to_blocksize, stn_bytes,
    value_to_bigint,
};
use super::support::{
    AREGTYPE, BLKTYPE, BLOCKSIZE, CHRTYPE, DEFAULT_FORMAT, DIRTYPE, FIFOTYPE, GNU_FORMAT,
    GNU_MAGIC, GNU_TYPES, GNUTYPE_LONGLINK, GNUTYPE_LONGNAME, GNUTYPE_SPARSE, LENGTH_LINK,
    LENGTH_NAME, LENGTH_PREFIX, LNKTYPE, PAX_FIELDS, PAX_FORMAT, PAX_NAME_FIELDS, POSIX_MAGIC,
    REGTYPE, REGULAR_TYPES, SOLARIS_XHDTYPE, SUPPORTED_TYPES, SYMTYPE, USTAR_FORMAT, XGLTYPE,
    XHDTYPE, builtin_exc_class, bytes_vec, call, decode_bytes, encode_str, err_str, float_val,
    global, global_class, int_i64, is_float, is_same, keep_sentinel, method, method_truthy, py_id,
    raise_mod_exc_msg, repr_of, str_text, truthy, try_except_classes, type_error, value_error,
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

const SIG_INIT: Sig = sig("TarInfo.__init__", &["self", "name"], 1);
const SIG_NOARG: Sig = sig("TarInfo.method", &["self"], 0);
const SIG_REPLACE: Sig = Sig {
    qualname: "TarInfo.replace",
    params: &["self"],
    defaults: 0,
    kwonly: &[
        "name", "mtime", "mode", "linkname", "uid", "gid", "uname", "gname", "deep", "_KEEP",
    ],
    var_kw: false,
};
const SIG_TOBUF: Sig = sig(
    "TarInfo.tobuf",
    &["self", "format", "encoding", "errors"],
    3,
);
const SIG_CREATE_USTAR: Sig = sig(
    "TarInfo.create_ustar_header",
    &["self", "info", "encoding", "errors"],
    0,
);
const SIG_CREATE_GNU: Sig = sig(
    "TarInfo.create_gnu_header",
    &["self", "info", "encoding", "errors"],
    0,
);
const SIG_CREATE_PAX: Sig = sig(
    "TarInfo.create_pax_header",
    &["self", "info", "encoding"],
    0,
);
const SIG_CREATE_PAX_GLOBAL: Sig = sig(
    "TarInfo.create_pax_global_header",
    &["cls", "pax_headers"],
    0,
);
const SIG_POSIX_SPLIT: Sig = sig(
    "TarInfo._posix_split_name",
    &["self", "name", "encoding", "errors"],
    0,
);
const SIG_CREATE_HEADER: Sig = sig(
    "TarInfo._create_header",
    &["info", "format", "encoding", "errors"],
    0,
);
const SIG_CREATE_PAYLOAD: Sig = sig("TarInfo._create_payload", &["payload"], 0);
const SIG_CREATE_GNU_LONG: Sig = sig(
    "TarInfo._create_gnu_long_header",
    &["cls", "name", "type", "encoding", "errors"],
    0,
);
const SIG_CREATE_PAX_GENERIC: Sig = sig(
    "TarInfo._create_pax_generic_header",
    &["cls", "pax_headers", "type", "encoding"],
    0,
);
const SIG_FROMBUF: Sig = sig("TarInfo.frombuf", &["cls", "buf", "encoding", "errors"], 0);
const SIG_FROMTARFILE: Sig = sig("TarInfo.fromtarfile", &["cls", "tarfile"], 0);
const SIG_PROC_MEMBER: Sig = sig("TarInfo._proc_member", &["self", "tarfile"], 0);
const SIG_APPLY_PAX: Sig = sig(
    "TarInfo._apply_pax_info",
    &["self", "pax_headers", "encoding", "errors"],
    0,
);
const SIG_DECODE_PAX: Sig = sig(
    "TarInfo._decode_pax_field",
    &[
        "self",
        "value",
        "encoding",
        "fallback_encoding",
        "fallback_errors",
    ],
    0,
);
const SIG_BLOCK: Sig = sig("TarInfo._block", &["self", "count"], 0);

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dict_get_str(dict: &Value, key: &str) -> Option<Value> {
    dict.as_dict()
        .and_then(|d| d.get(&PyKey::str_from(key)).cloned())
}

fn dict_set_str(dict: &Value, key: &str, val: Value) -> Result<()> {
    dict.dict_insert(PyKey::str_from(key), val)?;
    Ok(())
}

fn type_bytes(interp: &mut Interpreter, this: &Value) -> Result<Vec<u8>> {
    let t = interp.get_attr(this, "type")?;
    if t.is_none() {
        return Ok(Vec::new());
    }
    bytes_vec(interp, &t)
}

fn default_encoding() -> Result<String> {
    let enc = global("ENCODING")?;
    Ok(str_text(&enc).unwrap_or_else(|| "utf-8".to_string()))
}

// ---------------------------------------------------------------------------
// Core TarInfo methods
// ---------------------------------------------------------------------------

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or(1, || Value::string(""));

    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this.clone(), "mode", Value::int(0o644))?;
    interp.assign_attr(this.clone(), "uid", Value::int(0))?;
    interp.assign_attr(this.clone(), "gid", Value::int(0))?;
    interp.assign_attr(this.clone(), "size", Value::int(0))?;
    interp.assign_attr(this.clone(), "mtime", Value::int(0))?;
    interp.assign_attr(this.clone(), "chksum", Value::int(0))?;
    interp.assign_attr(this.clone(), "type", Value::bytes(REGTYPE.to_vec()))?;
    interp.assign_attr(this.clone(), "linkname", Value::string(""))?;
    interp.assign_attr(this.clone(), "uname", Value::string(""))?;
    interp.assign_attr(this.clone(), "gname", Value::string(""))?;
    interp.assign_attr(this.clone(), "devmajor", Value::int(0))?;
    interp.assign_attr(this.clone(), "devminor", Value::int(0))?;
    interp.assign_attr(this.clone(), "offset", Value::int(0))?;
    interp.assign_attr(this.clone(), "offset_data", Value::int(0))?;
    interp.assign_attr(this.clone(), "sparse", Value::none())?;
    interp.assign_attr(this, "pax_headers", Value::dict(PyDict::default()))?;
    Ok(Value::none())
}

pub(super) fn get_path(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "name")
}

pub(super) fn set_path(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<Value> {
    interp.assign_attr(this.clone(), "name", value.clone())?;
    Ok(Value::none())
}

pub(super) fn get_linkpath(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "linkname")
}

pub(super) fn set_linkpath(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<Value> {
    interp.assign_attr(this.clone(), "linkname", value.clone())?;
    Ok(Value::none())
}

pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let cls = interp.get_attr(&this, "__class__")?;
    let cls_name =
        str_text(&interp.get_attr(&cls, "__name__")?).unwrap_or_else(|| "TarInfo".into());
    let name = interp.get_attr(&this, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let id = py_id(interp, &this)?;
    Ok(Value::string(format!(
        "<{cls_name} {name_repr} at {id:#x}>"
    )))
}

pub(super) fn replace(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_REPLACE, args)?;
    let this = b.take_or_none(0);
    let default_keep = keep_sentinel()?;
    let keep = b.take_or(10, || default_keep.clone());
    let name = b.take_or(1, || keep.clone());
    let mtime = b.take_or(2, || keep.clone());
    let mode = b.take_or(3, || keep.clone());
    let linkname = b.take_or(4, || keep.clone());
    let uid = b.take_or(5, || keep.clone());
    let gid = b.take_or(6, || keep.clone());
    let uname = b.take_or(7, || keep.clone());
    let gname = b.take_or(8, || keep.clone());
    let deep = truthy(interp, &b.take_or(9, || Value::bool_(true)))?;

    let copy_mod = interp.load_module("copy")?;
    let result = if deep {
        method(interp, &copy_mod, "deepcopy", std::slice::from_ref(&this))?
    } else {
        method(interp, &copy_mod, "copy", std::slice::from_ref(&this))?
    };

    for (attr, val) in [
        ("name", name),
        ("mtime", mtime),
        ("mode", mode),
        ("linkname", linkname),
        ("uid", uid),
        ("gid", gid),
        ("uname", uname),
        ("gname", gname),
    ] {
        if !is_same(interp, &val, &keep)? {
            interp.assign_attr(result.clone(), attr, val)?;
        }
    }
    Ok(result)
}

pub(super) fn get_info(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);

    let mode_raw = interp.get_attr(&this, "mode")?;
    let mode_val = if mode_raw.is_none() {
        Value::none()
    } else {
        let m = int_i64(&mode_raw).unwrap_or(0);
        Value::int(m & 0o7777)
    };

    let mut name_val = interp.get_attr(&this, "name")?;
    let type_val = interp.get_attr(&this, "type")?;
    if !type_val.is_none()
        && bytes_vec(interp, &type_val).ok().as_deref() == Some(DIRTYPE)
        && let Some(s) = str_text(&name_val)
        && !s.ends_with('/')
    {
        name_val = Value::string(format!("{s}/"));
    }

    let info = Value::dict(PyDict::default());
    dict_set_str(&info, "name", name_val)?;
    dict_set_str(&info, "mode", mode_val)?;
    dict_set_str(&info, "uid", interp.get_attr(&this, "uid")?)?;
    dict_set_str(&info, "gid", interp.get_attr(&this, "gid")?)?;
    dict_set_str(&info, "size", interp.get_attr(&this, "size")?)?;
    dict_set_str(&info, "mtime", interp.get_attr(&this, "mtime")?)?;
    dict_set_str(&info, "chksum", interp.get_attr(&this, "chksum")?)?;
    dict_set_str(&info, "type", type_val)?;
    dict_set_str(&info, "linkname", interp.get_attr(&this, "linkname")?)?;
    dict_set_str(&info, "uname", interp.get_attr(&this, "uname")?)?;
    dict_set_str(&info, "gname", interp.get_attr(&this, "gname")?)?;
    dict_set_str(&info, "devmajor", interp.get_attr(&this, "devmajor")?)?;
    dict_set_str(&info, "devminor", interp.get_attr(&this, "devminor")?)?;
    Ok(info)
}

pub(super) fn tobuf(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TOBUF, args)?;
    let this = b.take_or_none(0);
    let format_val = b.take_or(1, || Value::int(DEFAULT_FORMAT));
    let encoding_val = b.take_or(2, || {
        Value::string(default_encoding().unwrap_or_else(|_| "utf-8".to_string()))
    });
    let errors_val = b.take_or(3, || Value::string("surrogateescape"));

    let info = method(interp, &this, "get_info", &[])?;
    if let Some(d) = info.as_dict() {
        for (k, v) in d.iter() {
            if v.is_none() {
                let k_str = match k {
                    PyKey::Str(s) => s.as_str().unwrap_or("field"),
                    _ => "field",
                };
                return Err(value_error(format!("{k_str} may not be None")));
            }
        }
    }

    let format = int_i64(&format_val).unwrap_or(-1);
    if format == USTAR_FORMAT {
        method(
            interp,
            &this,
            "create_ustar_header",
            &[info, encoding_val, errors_val],
        )
    } else if format == GNU_FORMAT {
        method(
            interp,
            &this,
            "create_gnu_header",
            &[info, encoding_val, errors_val],
        )
    } else if format == PAX_FORMAT {
        method(interp, &this, "create_pax_header", &[info, encoding_val])
    } else {
        Err(value_error("invalid format"))
    }
}

pub(super) fn create_ustar_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_USTAR, args)?;
    let this = b.take_or_none(0);
    let info = b.take_or_none(1);
    let encoding_val = b.take_or_none(2);
    let errors_val = b.take_or_none(3);

    let encoding = str_text(&encoding_val).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| type_error("errors must be str"))?;

    dict_set_str(&info, "magic", Value::bytes(POSIX_MAGIC.to_vec()))?;

    let linkname = dict_get_str(&info, "linkname").unwrap_or_else(|| Value::string(""));
    if encode_str(interp, &linkname, &encoding, &errors)?.len() > LENGTH_LINK {
        return Err(value_error("linkname is too long"));
    }

    let name = dict_get_str(&info, "name").unwrap_or_else(|| Value::string(""));
    if encode_str(interp, &name, &encoding, &errors)?.len() > LENGTH_NAME {
        let pair = method(
            interp,
            &this,
            "_posix_split_name",
            &[name, encoding_val.clone(), errors_val.clone()],
        )?;
        let mut iter = crate::interpreter::ConsumerIterator::new(interp, &pair)?;
        let prefix = iter.next(interp)?.unwrap_or_else(|| Value::string(""));
        let short_name = iter.next(interp)?.unwrap_or_else(|| Value::string(""));
        dict_set_str(&info, "prefix", prefix)?;
        dict_set_str(&info, "name", short_name)?;
    }

    method(
        interp,
        &this,
        "_create_header",
        &[info, Value::int(USTAR_FORMAT), encoding_val, errors_val],
    )
}

pub(super) fn create_gnu_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_GNU, args)?;
    let this = b.take_or_none(0);
    let info = b.take_or_none(1);
    let encoding_val = b.take_or_none(2);
    let errors_val = b.take_or_none(3);

    let encoding = str_text(&encoding_val).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| type_error("errors must be str"))?;

    dict_set_str(&info, "magic", Value::bytes(GNU_MAGIC.to_vec()))?;

    let mut buf = Vec::new();
    let linkname = dict_get_str(&info, "linkname").unwrap_or_else(|| Value::string(""));
    if encode_str(interp, &linkname, &encoding, &errors)?.len() > LENGTH_LINK {
        let part = method(
            interp,
            &this,
            "_create_gnu_long_header",
            &[
                linkname,
                Value::bytes(GNUTYPE_LONGLINK.to_vec()),
                encoding_val.clone(),
                errors_val.clone(),
            ],
        )?;
        buf.extend_from_slice(&bytes_vec(interp, &part)?);
    }

    let name = dict_get_str(&info, "name").unwrap_or_else(|| Value::string(""));
    if encode_str(interp, &name, &encoding, &errors)?.len() > LENGTH_NAME {
        let part = method(
            interp,
            &this,
            "_create_gnu_long_header",
            &[
                name,
                Value::bytes(GNUTYPE_LONGNAME.to_vec()),
                encoding_val.clone(),
                errors_val.clone(),
            ],
        )?;
        buf.extend_from_slice(&bytes_vec(interp, &part)?);
    }

    let hdr = method(
        interp,
        &this,
        "_create_header",
        &[info, Value::int(GNU_FORMAT), encoding_val, errors_val],
    )?;
    buf.extend_from_slice(&bytes_vec(interp, &hdr)?);
    Ok(Value::bytes(buf))
}

pub(super) fn create_pax_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_PAX, args)?;
    let this = b.take_or_none(0);
    let info = b.take_or_none(1);
    let encoding_val = b.take_or_none(2);

    dict_set_str(&info, "magic", Value::bytes(POSIX_MAGIC.to_vec()))?;

    let self_pax = interp.get_attr(&this, "pax_headers")?;
    let pax_headers = method(interp, &self_pax, "copy", &[])?;

    for (field, hname, max_len) in [
        ("name", "path", LENGTH_NAME),
        ("linkname", "linkpath", LENGTH_LINK),
        ("uname", "uname", 32usize),
        ("gname", "gname", 32usize),
    ] {
        if dict_get_str(&pax_headers, hname).is_some() {
            continue;
        }
        let val = dict_get_str(&info, field).unwrap_or_else(|| Value::string(""));
        let s = str_text(&val).unwrap_or_default();
        if !s.is_ascii() || s.len() > max_len {
            dict_set_str(&pax_headers, hname, val)?;
        }
    }

    for (field, digits) in [("uid", 8usize), ("gid", 8), ("size", 12), ("mtime", 12)] {
        let mut needs_pax = false;
        let val = dict_get_str(&info, field).unwrap_or_else(|| Value::int(0));
        let val_is_float = is_float(&val);
        let val_int_big = if val_is_float {
            let rounded = call(
                interp,
                Value::builtin_function("round"),
                std::slice::from_ref(&val),
            )?;
            value_to_bigint(interp, &rounded)?
        } else {
            value_to_bigint(interp, &val)?
        };
        let max_oct = BigInt::from(1u8) << (3 * (digits - 1));
        if val_int_big.is_negative() || val_int_big >= max_oct {
            dict_set_str(&info, field, Value::int(0))?;
            needs_pax = true;
        } else if val_is_float {
            let rounded = call(
                interp,
                Value::builtin_function("round"),
                std::slice::from_ref(&val),
            )?;
            dict_set_str(&info, field, rounded)?;
            needs_pax = true;
        }
        if needs_pax && dict_get_str(&pax_headers, field).is_none() {
            let s = call(
                interp,
                Value::builtin_function("str"),
                std::slice::from_ref(&val),
            )?;
            dict_set_str(&pax_headers, field, s)?;
        }
    }

    let mut out = Vec::new();
    let has_pax = truthy(interp, &pax_headers)?;
    if has_pax {
        let pax_buf = method(
            interp,
            &this,
            "_create_pax_generic_header",
            &[pax_headers, Value::bytes(XHDTYPE.to_vec()), encoding_val],
        )?;
        out.extend_from_slice(&bytes_vec(interp, &pax_buf)?);
    }

    let hdr = method(
        interp,
        &this,
        "_create_header",
        &[
            info,
            Value::int(USTAR_FORMAT),
            Value::string("ascii"),
            Value::string("replace"),
        ],
    )?;
    out.extend_from_slice(&bytes_vec(interp, &hdr)?);
    Ok(Value::bytes(out))
}

pub(super) fn create_pax_global_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_PAX_GLOBAL, args)?;
    let cls = b.take_or_none(0);
    let pax_headers = b.take_or_none(1);
    method(
        interp,
        &cls,
        "_create_pax_generic_header",
        &[
            pax_headers,
            Value::bytes(XGLTYPE.to_vec()),
            Value::string("utf-8"),
        ],
    )
}

pub(super) fn posix_split_name(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_POSIX_SPLIT, args)?;
    let _this = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let encoding_val = b.take_or_none(2);
    let errors_val = b.take_or_none(3);

    let name = str_text(&name_val).ok_or_else(|| type_error("name must be str"))?;
    let encoding = str_text(&encoding_val).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| type_error("errors must be str"))?;

    let components: Vec<&str> = name.split('/').collect();
    for i in 1..components.len() {
        let prefix = components[..i].join("/");
        let rest = components[i..].join("/");
        let p_len = encode_str(interp, &Value::string(&prefix), &encoding, &errors)?.len();
        let n_len = encode_str(interp, &Value::string(&rest), &encoding, &errors)?.len();
        if p_len <= LENGTH_PREFIX && n_len <= LENGTH_NAME {
            return Ok(Value::tuple(vec![
                Value::string(prefix),
                Value::string(rest),
            ]));
        }
    }
    Err(value_error("name is too long"))
}

pub(super) fn create_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_HEADER, args)?;
    let info = b.take_or_none(0);
    let format = int_i64(&b.take_or_none(1)).unwrap_or(DEFAULT_FORMAT);
    let encoding =
        str_text(&b.take_or_none(2)).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&b.take_or_none(3)).ok_or_else(|| type_error("errors must be str"))?;

    let filetype_val =
        dict_get_str(&info, "type").unwrap_or_else(|| Value::bytes(REGTYPE.to_vec()));
    if filetype_val.is_none() {
        return Err(value_error("TarInfo.type must not be None"));
    }
    let filetype = bytes_vec(interp, &filetype_val)?;

    let has_device_fields = filetype.as_slice() == CHRTYPE || filetype.as_slice() == BLKTYPE;
    let (devmajor, devminor) = if has_device_fields {
        let maj = dict_get_str(&info, "devmajor").unwrap_or_else(|| Value::int(0));
        let min = dict_get_str(&info, "devminor").unwrap_or_else(|| Value::int(0));
        (
            itn_bytes(interp, &maj, 8, format)?,
            itn_bytes(interp, &min, 8, format)?,
        )
    } else {
        (
            stn_bytes(interp, &Value::string(""), 8, &encoding, &errors)?,
            stn_bytes(interp, &Value::string(""), 8, &encoding, &errors)?,
        )
    };

    let mode_val = dict_get_str(&info, "mode").unwrap_or_else(|| Value::int(0));
    let mode_masked = if mode_val.is_none() {
        return Err(value_error("metadata cannot contain None"));
    } else {
        Value::int(int_i64(&mode_val).unwrap_or(0) & 0o7777)
    };

    let name_val = dict_get_str(&info, "name").unwrap_or_else(|| Value::string(""));
    let uid_val = dict_get_str(&info, "uid").unwrap_or_else(|| Value::int(0));
    let gid_val = dict_get_str(&info, "gid").unwrap_or_else(|| Value::int(0));
    let size_val = dict_get_str(&info, "size").unwrap_or_else(|| Value::int(0));
    let mtime_val = dict_get_str(&info, "mtime").unwrap_or_else(|| Value::int(0));
    let linkname_val = dict_get_str(&info, "linkname").unwrap_or_else(|| Value::string(""));
    let magic_val =
        dict_get_str(&info, "magic").unwrap_or_else(|| Value::bytes(POSIX_MAGIC.to_vec()));
    let uname_val = dict_get_str(&info, "uname").unwrap_or_else(|| Value::string(""));
    let gname_val = dict_get_str(&info, "gname").unwrap_or_else(|| Value::string(""));
    let prefix_val = dict_get_str(&info, "prefix").unwrap_or_else(|| Value::string(""));

    let mut raw = Vec::with_capacity(BLOCKSIZE);
    raw.extend_from_slice(&stn_bytes(interp, &name_val, 100, &encoding, &errors)?);
    raw.extend_from_slice(&itn_bytes(interp, &mode_masked, 8, format)?);
    raw.extend_from_slice(&itn_bytes(interp, &uid_val, 8, format)?);
    raw.extend_from_slice(&itn_bytes(interp, &gid_val, 8, format)?);
    raw.extend_from_slice(&itn_bytes(interp, &size_val, 12, format)?);
    raw.extend_from_slice(&itn_bytes(interp, &mtime_val, 12, format)?);
    raw.extend_from_slice(b"        "); // 8-byte checksum placeholder
    raw.extend_from_slice(&filetype);
    raw.extend_from_slice(&stn_bytes(interp, &linkname_val, 100, &encoding, &errors)?);
    raw.extend_from_slice(&bytes_vec(interp, &magic_val)?);
    raw.extend_from_slice(&stn_bytes(interp, &uname_val, 32, &encoding, &errors)?);
    raw.extend_from_slice(&stn_bytes(interp, &gname_val, 32, &encoding, &errors)?);
    raw.extend_from_slice(&devmajor);
    raw.extend_from_slice(&devminor);
    raw.extend_from_slice(&stn_bytes(interp, &prefix_val, 155, &encoding, &errors)?);

    // Pack to exact BLOCKSIZE (512 bytes), zero-padding the trailing 12 bytes.
    raw.resize(BLOCKSIZE, 0);

    let (chksum, _) = calc_chksums_pair(&raw)?;
    let chksum_str = format!("{chksum:06o}\0");
    let chksum_bytes = chksum_str.as_bytes();
    raw[148..148 + chksum_bytes.len().min(8)]
        .copy_from_slice(&chksum_bytes[..chksum_bytes.len().min(8)]);
    Ok(Value::bytes(raw))
}

pub(super) fn create_payload(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_PAYLOAD, args)?;
    let payload = bytes_vec(interp, &b.take_or_none(0))?;
    Ok(Value::bytes(pad_to_blocksize(payload)))
}

pub(super) fn create_gnu_long_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_GNU_LONG, args)?;
    let cls = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let type_val = b.take_or_none(2);
    let encoding_val = b.take_or_none(3);
    let errors_val = b.take_or_none(4);

    let encoding = str_text(&encoding_val).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| type_error("errors must be str"))?;

    let mut name_bytes = encode_str(interp, &name_val, &encoding, &errors)?;
    name_bytes.push(0);

    let info = Value::dict(PyDict::default());
    dict_set_str(&info, "name", Value::string("././@LongLink"))?;
    dict_set_str(&info, "type", type_val)?;
    dict_set_str(&info, "size", Value::int(name_bytes.len() as i64))?;
    dict_set_str(&info, "magic", Value::bytes(GNU_MAGIC.to_vec()))?;

    let hdr = method(
        interp,
        &cls,
        "_create_header",
        &[info, Value::int(USTAR_FORMAT), encoding_val, errors_val],
    )?;
    let payload = method(interp, &cls, "_create_payload", &[Value::bytes(name_bytes)])?;
    let mut out = bytes_vec(interp, &hdr)?;
    out.extend_from_slice(&bytes_vec(interp, &payload)?);
    Ok(Value::bytes(out))
}

pub(super) fn create_pax_generic_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CREATE_PAX_GENERIC, args)?;
    let cls = b.take_or_none(0);
    let pax_headers = b.take_or_none(1);
    let type_val = b.take_or_none(2);
    let encoding =
        str_text(&b.take_or_none(3)).ok_or_else(|| type_error("encoding must be str"))?;

    let items = method(interp, &pax_headers, "items", &[])?;
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &items)?;
    while let Some(pair) = iter.next(interp)? {
        let mut p_iter = crate::interpreter::ConsumerIterator::new(interp, &pair)?;
        let k = p_iter.next(interp)?.unwrap_or_else(Value::none);
        let v = p_iter.next(interp)?.unwrap_or_else(Value::none);
        pairs.push((k, v));
    }

    let unicode_err = builtin_exc_class("UnicodeEncodeError")?;
    let mut binary = false;
    for (_, v) in &pairs {
        let res = try_except_classes(interp, std::slice::from_ref(&unicode_err), |interp| {
            encode_str(interp, v, "utf-8", "strict")
        })?;
        if res.is_err() {
            binary = true;
            break;
        }
    }

    let mut records: Vec<u8> = Vec::new();
    if binary {
        records.extend_from_slice(b"21 hdrcharset=BINARY\n");
    }

    for (k, v) in &pairs {
        let kw_b = encode_str(interp, k, "utf-8", "strict")?;
        let val_b = if binary {
            encode_str(interp, v, &encoding, "surrogateescape")?
        } else {
            encode_str(interp, v, "utf-8", "strict")?
        };
        let base_len = kw_b.len() + val_b.len() + 3; // ' ' + '=' + '\n'
        let mut p: usize = 0;
        loop {
            let n = base_len + p.to_string().len();
            if n == p {
                break;
            }
            p = n;
        }
        records.extend_from_slice(p.to_string().as_bytes());
        records.push(b' ');
        records.extend_from_slice(&kw_b);
        records.push(b'=');
        records.extend_from_slice(&val_b);
        records.push(b'\n');
    }

    let info = Value::dict(PyDict::default());
    dict_set_str(&info, "name", Value::string("././@PaxHeader"))?;
    dict_set_str(&info, "type", type_val)?;
    dict_set_str(&info, "size", Value::int(records.len() as i64))?;
    dict_set_str(&info, "magic", Value::bytes(POSIX_MAGIC.to_vec()))?;

    let hdr = method(
        interp,
        &cls,
        "_create_header",
        &[
            info,
            Value::int(USTAR_FORMAT),
            Value::string("ascii"),
            Value::string("replace"),
        ],
    )?;
    let payload = method(interp, &cls, "_create_payload", &[Value::bytes(records)])?;
    let mut out = bytes_vec(interp, &hdr)?;
    out.extend_from_slice(&bytes_vec(interp, &payload)?);
    Ok(Value::bytes(out))
}

// ---------------------------------------------------------------------------
// Parsing: frombuf / fromtarfile / _proc_*
// ---------------------------------------------------------------------------

pub(super) fn frombuf(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FROMBUF, args)?;
    let cls = b.take_or_none(0);
    let buf_val = b.take_or_none(1);
    let encoding =
        str_text(&b.take_or_none(2)).ok_or_else(|| type_error("encoding must be str"))?;
    let errors = str_text(&b.take_or_none(3)).ok_or_else(|| type_error("errors must be str"))?;

    let buf = bytes_vec(interp, &buf_val)?;
    if buf.is_empty() {
        return Err(raise_mod_exc_msg(
            interp,
            "EmptyHeaderError",
            "empty header",
        ));
    }
    if buf.len() != BLOCKSIZE {
        return Err(raise_mod_exc_msg(
            interp,
            "TruncatedHeaderError",
            "truncated header",
        ));
    }
    if buf.iter().all(|&byte| byte == 0) {
        return Err(raise_mod_exc_msg(
            interp,
            "EOFHeaderError",
            "end of file header",
        ));
    }

    let chksum_val = nti_val(interp, &buf[148..156])?;
    let chksum = int_i64(&chksum_val).unwrap_or(-1);
    let (unsigned_sum, signed_sum) = calc_chksums_pair(&buf)?;
    if chksum != unsigned_sum && chksum != signed_sum {
        return Err(raise_mod_exc_msg(
            interp,
            "InvalidHeaderError",
            "bad checksum",
        ));
    }

    let obj = call(interp, cls, &[])?;
    let mut name = nts_str(interp, &buf[0..100], &encoding, &errors)?;
    let mode = nti_val(interp, &buf[100..108])?;
    let uid = nti_val(interp, &buf[108..116])?;
    let gid = nti_val(interp, &buf[116..124])?;
    let size = nti_val(interp, &buf[124..136])?;
    let mtime = nti_val(interp, &buf[136..148])?;
    let mut ftype: Vec<u8> = buf[156..157].to_vec();
    let linkname = nts_str(interp, &buf[157..257], &encoding, &errors)?;
    let uname = nts_str(interp, &buf[265..297], &encoding, &errors)?;
    let gname = nts_str(interp, &buf[297..329], &encoding, &errors)?;
    let devmajor = nti_val(interp, &buf[329..337])?;
    let devminor = nti_val(interp, &buf[337..345])?;
    let prefix = nts_str(interp, &buf[345..500], &encoding, &errors)?;

    if ftype.as_slice() == AREGTYPE && name.ends_with('/') {
        ftype = DIRTYPE.to_vec();
    }

    if ftype.as_slice() == GNUTYPE_SPARSE {
        let mut pos = 386usize;
        let mut structs = Vec::new();
        for _ in 0..4 {
            let Ok(off) = nti_val(interp, &buf[pos..pos + 12]) else {
                break;
            };
            let Ok(num) = nti_val(interp, &buf[pos + 12..pos + 24]) else {
                break;
            };
            structs.push(Value::tuple(vec![off, num]));
            pos += 24;
        }
        let isextended = buf[482] != 0;
        let origsize = nti_val(interp, &buf[483..495])?;
        interp.assign_attr(
            obj.clone(),
            "_sparse_structs",
            Value::tuple(vec![
                Value::list(structs),
                Value::bool_(isextended),
                origsize,
            ]),
        )?;
    }

    if ftype.as_slice() == DIRTYPE {
        name = name.trim_end_matches('/').to_string();
    }

    if !prefix.is_empty() && !GNU_TYPES.contains(&ftype.as_slice()) {
        name = format!("{prefix}/{name}");
    }

    interp.assign_attr(obj.clone(), "name", Value::string(name))?;
    interp.assign_attr(obj.clone(), "mode", mode)?;
    interp.assign_attr(obj.clone(), "uid", uid)?;
    interp.assign_attr(obj.clone(), "gid", gid)?;
    interp.assign_attr(obj.clone(), "size", size)?;
    interp.assign_attr(obj.clone(), "mtime", mtime)?;
    interp.assign_attr(obj.clone(), "chksum", chksum_val)?;
    interp.assign_attr(obj.clone(), "type", Value::bytes(ftype))?;
    interp.assign_attr(obj.clone(), "linkname", Value::string(linkname))?;
    interp.assign_attr(obj.clone(), "uname", Value::string(uname))?;
    interp.assign_attr(obj.clone(), "gname", Value::string(gname))?;
    interp.assign_attr(obj.clone(), "devmajor", devmajor)?;
    interp.assign_attr(obj.clone(), "devminor", devminor)?;

    Ok(obj)
}

pub(super) fn fromtarfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FROMTARFILE, args)?;
    let cls = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    let buf = method(interp, &fileobj, "read", &[Value::int(BLOCKSIZE as i64)])?;
    let encoding = interp.get_attr(&tarfile, "encoding")?;
    let errors = interp.get_attr(&tarfile, "errors")?;

    let obj = method(interp, &cls, "frombuf", &[buf, encoding, errors])?;
    let tell = int_i64(&method(interp, &fileobj, "tell", &[])?).unwrap_or(0);
    interp.assign_attr(obj.clone(), "offset", Value::int(tell - BLOCKSIZE as i64))?;
    method(interp, &obj, "_proc_member", &[tarfile])
}

pub(super) fn proc_member(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PROC_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let t = type_bytes(interp, &this)?;
    match t.as_slice() {
        GNUTYPE_LONGNAME | GNUTYPE_LONGLINK => method(interp, &this, "_proc_gnulong", &[tarfile]),
        GNUTYPE_SPARSE => method(interp, &this, "_proc_sparse", &[tarfile]),
        XHDTYPE | XGLTYPE | SOLARIS_XHDTYPE => method(interp, &this, "_proc_pax", &[tarfile]),
        _ => method(interp, &this, "_proc_builtin", &[tarfile]),
    }
}

pub(super) fn proc_builtin(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PROC_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    let offset_data = int_i64(&method(interp, &fileobj, "tell", &[])?).unwrap_or(0);
    interp.assign_attr(this.clone(), "offset_data", Value::int(offset_data))?;

    let mut offset = offset_data;
    let is_reg = method_truthy(interp, &this, "isreg", &[])?;
    let t = type_bytes(interp, &this)?;
    if is_reg || !SUPPORTED_TYPES.contains(&t.as_slice()) {
        let sz = int_i64(&interp.get_attr(&this, "size")?).unwrap_or(0);
        offset += block_round_up(sz);
    }
    interp.assign_attr(tarfile.clone(), "offset", Value::int(offset))?;

    let tf_pax = interp.get_attr(&tarfile, "pax_headers")?;
    let tf_enc = interp.get_attr(&tarfile, "encoding")?;
    let tf_err = interp.get_attr(&tarfile, "errors")?;
    method(interp, &this, "_apply_pax_info", &[tf_pax, tf_enc, tf_err])?;

    if method_truthy(interp, &this, "isdir", &[])? {
        let name = str_text(&interp.get_attr(&this, "name")?).unwrap_or_default();
        interp.assign_attr(
            this.clone(),
            "name",
            Value::string(name.trim_end_matches('/')),
        )?;
    }
    Ok(this)
}

pub(super) fn proc_gnulong(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PROC_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    let sz = int_i64(&interp.get_attr(&this, "size")?).unwrap_or(0);
    let buf_val = method(interp, &fileobj, "read", &[Value::int(block_round_up(sz))])?;
    let buf = bytes_vec(interp, &buf_val)?;

    let header_err_cls = global_class("HeaderError")?;
    let next_res = try_except_classes(interp, &[header_err_cls], |interp| {
        method(interp, &this, "fromtarfile", std::slice::from_ref(&tarfile))
    })?;
    let next = match next_res {
        Ok(v) => v,
        Err(e) => {
            let msg = err_str(interp, &e);
            return Err(raise_mod_exc_msg(interp, "SubsequentHeaderError", msg));
        }
    };

    let self_offset = interp.get_attr(&this, "offset")?;
    interp.assign_attr(next.clone(), "offset", self_offset)?;

    let encoding =
        str_text(&interp.get_attr(&tarfile, "encoding")?).unwrap_or_else(|| "utf-8".to_string());
    let errors = str_text(&interp.get_attr(&tarfile, "errors")?)
        .unwrap_or_else(|| "surrogateescape".to_string());

    let t = type_bytes(interp, &this)?;
    if t.as_slice() == GNUTYPE_LONGNAME {
        let s = nts_str(interp, &buf, &encoding, &errors)?;
        interp.assign_attr(next.clone(), "name", Value::string(s))?;
    } else if t.as_slice() == GNUTYPE_LONGLINK {
        let s = nts_str(interp, &buf, &encoding, &errors)?;
        interp.assign_attr(next.clone(), "linkname", Value::string(s))?;
    }

    if method_truthy(interp, &next, "isdir", &[])? {
        let name = str_text(&interp.get_attr(&next, "name")?).unwrap_or_default();
        let trimmed = name.strip_suffix('/').unwrap_or(&name);
        interp.assign_attr(next.clone(), "name", Value::string(trimmed))?;
    }
    Ok(next)
}

pub(super) fn proc_sparse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PROC_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let sparse_structs = interp.get_attr(&this, "_sparse_structs")?;
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &sparse_structs)?;
    let structs_list = iter
        .next(interp)?
        .unwrap_or_else(|| Value::list(Vec::new()));
    let isext_val = iter.next(interp)?.unwrap_or_else(|| Value::bool_(false));
    let mut isextended = truthy(interp, &isext_val)?;
    let origsize = iter.next(interp)?.unwrap_or_else(|| Value::int(0));
    let _ = interp.delete_attr(this.clone(), "_sparse_structs");

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    while isextended {
        let buf_val = method(interp, &fileobj, "read", &[Value::int(BLOCKSIZE as i64)])?;
        let buf = bytes_vec(interp, &buf_val)?;
        if buf.len() < BLOCKSIZE {
            break;
        }
        let mut pos = 0usize;
        for _ in 0..21 {
            let Ok(off) = nti_val(interp, &buf[pos..pos + 12]) else {
                break;
            };
            let Ok(num) = nti_val(interp, &buf[pos + 12..pos + 24]) else {
                break;
            };
            if truthy(interp, &off)? && truthy(interp, &num)? {
                structs_list.list_push(Value::tuple(vec![off, num]))?;
            }
            pos += 24;
        }
        isextended = buf[504] != 0;
    }

    interp.assign_attr(this.clone(), "sparse", structs_list)?;
    let offset_data = int_i64(&method(interp, &fileobj, "tell", &[])?).unwrap_or(0);
    interp.assign_attr(this.clone(), "offset_data", Value::int(offset_data))?;
    let sz = int_i64(&interp.get_attr(&this, "size")?).unwrap_or(0);
    interp.assign_attr(
        tarfile,
        "offset",
        Value::int(offset_data + block_round_up(sz)),
    )?;
    interp.assign_attr(this.clone(), "size", origsize)?;
    Ok(this)
}

fn find_hdrcharset(buf: &[u8]) -> Option<String> {
    let needle = b" hdrcharset=";
    let mut i = 0;
    while i < buf.len() {
        if let Some(rel) = buf[i..].windows(needle.len()).position(|w| w == needle) {
            let start = i + rel;
            // Verify digits precede the space
            let mut d = start;
            while d > 0 && buf[d - 1].is_ascii_digit() {
                d -= 1;
            }
            if d < start {
                let val_start = start + needle.len();
                if let Some(nl_rel) = buf[val_start..].iter().position(|&b| b == b'\n') {
                    let val_bytes = &buf[val_start..val_start + nl_rel];
                    if let Ok(s) = std::str::from_utf8(val_bytes) {
                        return Some(s.to_string());
                    }
                }
            }
            i = start + needle.len();
        } else {
            break;
        }
    }
    None
}

fn decode_pax_field_impl(
    interp: &mut Interpreter,
    raw: &[u8],
    encoding: &str,
    fallback_encoding: &str,
    fallback_errors: &str,
) -> Result<String> {
    let dec_err = builtin_exc_class("UnicodeDecodeError")?;
    let first = try_except_classes(interp, &[dec_err], |interp| {
        decode_bytes(interp, raw, encoding, "strict")
    })?;
    match first {
        Ok(s) => Ok(s),
        Err(_) => decode_bytes(interp, raw, fallback_encoding, fallback_errors),
    }
}

pub(super) fn proc_pax(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PROC_MEMBER, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    let sz = int_i64(&interp.get_attr(&this, "size")?).unwrap_or(0);
    let buf_val = method(interp, &fileobj, "read", &[Value::int(block_round_up(sz))])?;
    let buf = bytes_vec(interp, &buf_val)?;

    let t = type_bytes(interp, &this)?;
    let tf_pax = interp.get_attr(&tarfile, "pax_headers")?;
    let pax_headers = if t.as_slice() == XGLTYPE {
        tf_pax
    } else {
        method(interp, &tf_pax, "copy", &[])?
    };

    if let Some(charset) = find_hdrcharset(&buf) {
        dict_set_str(&pax_headers, "hdrcharset", Value::string(charset))?;
    }

    let tf_enc =
        str_text(&interp.get_attr(&tarfile, "encoding")?).unwrap_or_else(|| "utf-8".to_string());
    let tf_err = str_text(&interp.get_attr(&tarfile, "errors")?)
        .unwrap_or_else(|| "surrogateescape".to_string());

    let hdrcharset = dict_get_str(&pax_headers, "hdrcharset").and_then(|v| str_text(&v));
    let encoding = if hdrcharset.as_deref() == Some("BINARY") {
        tf_enc.as_str()
    } else {
        "utf-8"
    };

    // Parse `%d %s=%s\n` records sequentially from `buf`.
    let mut pos = 0usize;
    while pos < buf.len() {
        let digits_start = pos;
        while pos < buf.len() && buf[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == digits_start || pos >= buf.len() || buf[pos] != b' ' {
            break;
        }
        let len_str = std::str::from_utf8(&buf[digits_start..pos]).unwrap_or("0");
        let length: usize = len_str.parse().unwrap_or(0);
        if length == 0 {
            return Err(raise_mod_exc_msg(
                interp,
                "InvalidHeaderError",
                "invalid header",
            ));
        }
        let kw_start = pos + 1;
        let rec_end = (digits_start + length).min(buf.len());
        let Some(eq_rel) = buf[kw_start..rec_end].iter().position(|&c| c == b'=') else {
            break;
        };
        let kw_bytes = &buf[kw_start..kw_start + eq_rel];
        let val_start = kw_start + eq_rel + 1;
        let val_end = if digits_start + length > 0 && digits_start + length - 1 <= buf.len() {
            (digits_start + length - 1).max(val_start)
        } else {
            rec_end
        };
        let val_bytes = &buf[val_start..val_end];

        let keyword = decode_pax_field_impl(interp, kw_bytes, "utf-8", "utf-8", &tf_err)?;
        let value = if PAX_NAME_FIELDS.contains(&keyword.as_str()) {
            decode_pax_field_impl(interp, val_bytes, encoding, &tf_enc, &tf_err)?
        } else {
            decode_pax_field_impl(interp, val_bytes, "utf-8", "utf-8", &tf_err)?
        };
        dict_set_str(&pax_headers, &keyword, Value::string(value))?;
        pos = digits_start + length;
    }

    let header_err_cls = global_class("HeaderError")?;
    let next_res = try_except_classes(interp, &[header_err_cls], |interp| {
        method(interp, &this, "fromtarfile", std::slice::from_ref(&tarfile))
    })?;
    let next = match next_res {
        Ok(v) => v,
        Err(e) => {
            let msg = err_str(interp, &e);
            return Err(raise_mod_exc_msg(interp, "SubsequentHeaderError", msg));
        }
    };

    // Process GNU sparse PAX extensions (0.1, 0.0, 1.0)
    if let Some(map_val) = dict_get_str(&pax_headers, "GNU.sparse.map") {
        let map_s = str_text(&map_val).unwrap_or_default();
        let nums: Vec<i64> = map_s
            .split(',')
            .filter_map(|part| part.trim().parse::<i64>().ok())
            .collect();
        let pairs: Vec<Value> = nums
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| Value::tuple(vec![Value::int(c[0]), Value::int(c[1])]))
            .collect();
        interp.assign_attr(next.clone(), "sparse", Value::list(pairs))?;
    } else if dict_get_str(&pax_headers, "GNU.sparse.size").is_some() {
        let mut offsets = Vec::new();
        let mut numbytes = Vec::new();
        for line in buf.split(|&c| c == b'\n') {
            if let Some(sp) = line.iter().position(|&c| c == b' ') {
                let rest = &line[sp + 1..];
                if let Some(v) = rest.strip_prefix(b"GNU.sparse.offset=")
                    && let Ok(s) = std::str::from_utf8(v)
                    && let Ok(n) = s.parse::<i64>()
                {
                    offsets.push(n);
                } else if let Some(v) = rest.strip_prefix(b"GNU.sparse.numbytes=")
                    && let Ok(s) = std::str::from_utf8(v)
                    && let Ok(n) = s.parse::<i64>()
                {
                    numbytes.push(n);
                }
            }
        }
        let pairs: Vec<Value> = offsets
            .into_iter()
            .zip(numbytes)
            .map(|(o, n)| Value::tuple(vec![Value::int(o), Value::int(n)]))
            .collect();
        interp.assign_attr(next.clone(), "sparse", Value::list(pairs))?;
    } else if dict_get_str(&pax_headers, "GNU.sparse.major")
        .and_then(|v| str_text(&v))
        .as_deref()
        == Some("1")
        && dict_get_str(&pax_headers, "GNU.sparse.minor")
            .and_then(|v| str_text(&v))
            .as_deref()
            == Some("0")
    {
        let sbuf_val = method(interp, &fileobj, "read", &[Value::int(BLOCKSIZE as i64)])?;
        let mut sbuf = bytes_vec(interp, &sbuf_val)?;
        let nl = sbuf.iter().position(|&c| c == b'\n').unwrap_or(sbuf.len());
        let fields_count: usize = std::str::from_utf8(&sbuf[..nl])
            .unwrap_or("0")
            .trim()
            .parse()
            .unwrap_or(0);
        sbuf = if nl < sbuf.len() {
            sbuf[nl + 1..].to_vec()
        } else {
            Vec::new()
        };
        let mut sparse_nums = Vec::with_capacity(fields_count * 2);
        while sparse_nums.len() < fields_count * 2 {
            if !sbuf.contains(&b'\n') {
                let more_val = method(interp, &fileobj, "read", &[Value::int(BLOCKSIZE as i64)])?;
                let more = bytes_vec(interp, &more_val)?;
                if more.is_empty() {
                    break;
                }
                sbuf.extend_from_slice(&more);
            }
            let p = sbuf.iter().position(|&c| c == b'\n').unwrap_or(sbuf.len());
            let num: i64 = std::str::from_utf8(&sbuf[..p])
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap_or(0);
            sparse_nums.push(num);
            sbuf = if p < sbuf.len() {
                sbuf[p + 1..].to_vec()
            } else {
                Vec::new()
            };
        }
        let tell = int_i64(&method(interp, &fileobj, "tell", &[])?).unwrap_or(0);
        interp.assign_attr(next.clone(), "offset_data", Value::int(tell))?;
        let pairs: Vec<Value> = sparse_nums
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| Value::tuple(vec![Value::int(c[0]), Value::int(c[1])]))
            .collect();
        interp.assign_attr(next.clone(), "sparse", Value::list(pairs))?;
    }

    if t.as_slice() == XHDTYPE || t.as_slice() == SOLARIS_XHDTYPE {
        let enc_v = interp.get_attr(&tarfile, "encoding")?;
        let err_v = interp.get_attr(&tarfile, "errors")?;
        method(
            interp,
            &next,
            "_apply_pax_info",
            &[pax_headers.clone(), enc_v, err_v],
        )?;
        let self_offset = interp.get_attr(&this, "offset")?;
        interp.assign_attr(next.clone(), "offset", self_offset)?;

        if dict_get_str(&pax_headers, "size").is_some() {
            let mut offset = int_i64(&interp.get_attr(&next, "offset_data")?).unwrap_or(0);
            let is_reg = method_truthy(interp, &next, "isreg", &[])?;
            let nt = type_bytes(interp, &next)?;
            if is_reg || !SUPPORTED_TYPES.contains(&nt.as_slice()) {
                let nsz = int_i64(&interp.get_attr(&next, "size")?).unwrap_or(0);
                offset += block_round_up(nsz);
            }
            interp.assign_attr(tarfile, "offset", Value::int(offset))?;
        }
    }

    Ok(next)
}

pub(super) fn apply_pax_info(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_APPLY_PAX, args)?;
    let this = b.take_or_none(0);
    let pax_headers = b.take_or_none(1);
    let _encoding = b.take_or_none(2);
    let _errors = b.take_or_none(3);

    let items = method(interp, &pax_headers, "items", &[])?;
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, &items)?;
    let val_err = builtin_exc_class("ValueError")?;
    while let Some(pair) = iter.next(interp)? {
        let mut p_iter = crate::interpreter::ConsumerIterator::new(interp, &pair)?;
        let kw_v = p_iter.next(interp)?.unwrap_or_else(Value::none);
        let val_v = p_iter.next(interp)?.unwrap_or_else(Value::none);
        let Some(kw) = str_text(&kw_v) else {
            continue;
        };
        if kw == "GNU.sparse.name" {
            interp.assign_attr(this.clone(), "path", val_v)?;
        } else if kw == "GNU.sparse.size" || kw == "GNU.sparse.realsize" {
            let iv = call(interp, Value::builtin_function("int"), &[val_v])?;
            interp.assign_attr(this.clone(), "size", iv)?;
        } else if PAX_FIELDS.contains(&kw.as_str()) {
            let mut parsed = val_v;
            match kw.as_str() {
                "atime" | "ctime" | "mtime" => {
                    let res =
                        try_except_classes(interp, std::slice::from_ref(&val_err), |interp| {
                            call(
                                interp,
                                Value::builtin_function("float"),
                                std::slice::from_ref(&parsed),
                            )
                        })?;
                    parsed = res.unwrap_or_else(|_| Value::int(0));
                }
                "uid" | "gid" | "size" => {
                    let res =
                        try_except_classes(interp, std::slice::from_ref(&val_err), |interp| {
                            call(
                                interp,
                                Value::builtin_function("int"),
                                std::slice::from_ref(&parsed),
                            )
                        })?;
                    parsed = res.unwrap_or_else(|_| Value::int(0));
                }
                _ => {}
            }
            if kw == "path"
                && let Some(s) = str_text(&parsed)
            {
                parsed = Value::string(s.trim_end_matches('/'));
            }
            interp.assign_attr(this.clone(), &kw, parsed)?;
        }
    }

    let copied = method(interp, &pax_headers, "copy", &[])?;
    interp.assign_attr(this, "pax_headers", copied)?;
    Ok(Value::none())
}

pub(super) fn decode_pax_field(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_DECODE_PAX, args)?;
    let _this = b.take_or_none(0);
    let raw = bytes_vec(interp, &b.take_or_none(1))?;
    let encoding = str_text(&b.take_or_none(2)).unwrap_or_else(|| "utf-8".into());
    let fb_enc = str_text(&b.take_or_none(3)).unwrap_or_else(|| "utf-8".into());
    let fb_err = str_text(&b.take_or_none(4)).unwrap_or_else(|| "surrogateescape".into());
    Ok(Value::string(decode_pax_field_impl(
        interp, &raw, &encoding, &fb_enc, &fb_err,
    )?))
}

pub(super) fn block_method(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_BLOCK, args)?;
    let _this = b.take_or_none(0);
    let count = int_i64(&b.take_or_none(1)).unwrap_or(0);
    Ok(Value::int(block_round_up(count)))
}

// ---------------------------------------------------------------------------
// Type predicates
// ---------------------------------------------------------------------------

pub(super) fn isreg(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(REGULAR_TYPES.contains(&t.as_slice())))
}

pub(super) fn isfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "isreg", &[])
}

pub(super) fn isdir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == DIRTYPE))
}

pub(super) fn issym(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == SYMTYPE))
}

pub(super) fn islnk(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == LNKTYPE))
}

pub(super) fn ischr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == CHRTYPE))
}

pub(super) fn isblk(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == BLKTYPE))
}

pub(super) fn isfifo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(t.as_slice() == FIFOTYPE))
}

pub(super) fn issparse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let sp = interp.get_attr(&this, "sparse")?;
    Ok(Value::bool_(!sp.is_none()))
}

pub(super) fn isdev(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NOARG, args)?;
    let this = b.take_or_none(0);
    let t = type_bytes(interp, &this)?;
    Ok(Value::bool_(matches!(
        t.as_slice(),
        CHRTYPE | BLKTYPE | FIFOTYPE
    )))
}

#[allow(dead_code)]
fn _keep_float_import() {
    let _ = float_val;
}
