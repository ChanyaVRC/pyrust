//! `NullTranslations` and `GNUTranslations`.
//!
//! Every piece of state is an instance attribute read and written where the
//! source does (`self._catalog`, `self.plural`, `self._fallback`, ...), and
//! every `self.<name>` / `self._fallback.<method>` goes back through the
//! object, so subclasses, replaced catalogs and plural functions, and copies
//! (`translation()` hands out `copy.copy`s) behave as in CPython.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::Sig;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::plural::{germanic, make_function};
use super::support::{
    attr, bind_args, call_builtin, call_global, contains, equal, frame, getattr_opt, getitem,
    index_error, len_of, method, os_error, pos, py_strip, set_attr, setitem, sig, str_of, str_text,
    struct_unpack_error, truthy, try_except, unpack2, value_error,
};

const INIT: Sig = sig("NullTranslations.__init__", &["self", "fp"], 1);
const NULL_PARSE: Sig = sig("NullTranslations._parse", &["self", "fp"], 0);
const ADD_FALLBACK: Sig = sig("NullTranslations.add_fallback", &["self", "fallback"], 0);
const NULL_GETTEXT: Sig = sig("NullTranslations.gettext", &["self", "message"], 0);
const NULL_NGETTEXT: Sig = sig(
    "NullTranslations.ngettext",
    &["self", "msgid1", "msgid2", "n"],
    0,
);
const NULL_PGETTEXT: Sig = sig(
    "NullTranslations.pgettext",
    &["self", "context", "message"],
    0,
);
const NULL_NPGETTEXT: Sig = sig(
    "NullTranslations.npgettext",
    &["self", "context", "msgid1", "msgid2", "n"],
    0,
);
const INFO: Sig = sig("NullTranslations.info", &["self"], 0);
const CHARSET: Sig = sig("NullTranslations.charset", &["self"], 0);
const INSTALL: Sig = sig("NullTranslations.install", &["self", "names"], 1);
const GET_VERSIONS: Sig = sig("GNUTranslations._get_versions", &["self", "version"], 0);
const GNU_PARSE: Sig = sig("GNUTranslations._parse", &["self", "fp"], 0);
const GNU_GETTEXT: Sig = sig("GNUTranslations.gettext", &["self", "message"], 0);
const GNU_NGETTEXT: Sig = sig(
    "GNUTranslations.ngettext",
    &["self", "msgid1", "msgid2", "n"],
    0,
);
const GNU_PGETTEXT: Sig = sig(
    "GNUTranslations.pgettext",
    &["self", "context", "message"],
    0,
);
const GNU_NPGETTEXT: Sig = sig(
    "GNUTranslations.npgettext",
    &["self", "context", "msgid1", "msgid2", "n"],
    0,
);

/// Bind `args` and return the positional values (defaults as `None`).
fn bound<const N: usize>(sig: &Sig, args: &[ExpandedCallArg]) -> Result<[Value; N]> {
    let mut b = bind_args(sig, args)?;
    Ok(std::array::from_fn(|i| b.take_or_none(i)))
}

/// `msgid1 if n == 1 else msgid2`.
fn pick(interp: &mut Interpreter, msgid1: Value, msgid2: Value, n: &Value) -> Result<Value> {
    let one = match n.kind() {
        ValueKind::Int(v) => v == 1,
        _ => equal(interp, n, &Value::int(1))?,
    };
    Ok(if one { msgid1 } else { msgid2 })
}

/// `self._fallback` when it is truthy.
fn fallback(interp: &mut Interpreter, this: &Value) -> Result<Option<Value>> {
    let fallback = attr(interp, this, "_fallback")?;
    Ok(truthy(interp, &fallback)?.then_some(fallback))
}

// ---------------------------------------------------------------------------
// NullTranslations
// ---------------------------------------------------------------------------

/// `NullTranslations.__init__(self, fp=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, fp] = bound(&INIT, args)?;
    let _frame = frame(interp)?;
    set_attr(interp, &this, "_info", Value::dict(PyDict::default()))?;
    set_attr(interp, &this, "_charset", Value::none())?;
    set_attr(interp, &this, "_fallback", Value::none())?;
    if !fp.is_none() {
        method(interp, &this, "_parse", &[fp])?;
    }
    Ok(Value::none())
}

/// `NullTranslations._parse(self, fp)`.
pub(super) fn null_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bound::<2>(&NULL_PARSE, args)?;
    let _frame = frame(interp)?;
    Ok(Value::none())
}

/// `NullTranslations.add_fallback(self, fallback)`.
pub(super) fn add_fallback(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, new] = bound(&ADD_FALLBACK, args)?;
    let _frame = frame(interp)?;
    match fallback(interp, &this)? {
        Some(current) => {
            method(interp, &current, "add_fallback", &[new])?;
        }
        None => set_attr(interp, &this, "_fallback", new)?,
    }
    Ok(Value::none())
}

/// `NullTranslations.gettext(self, message)`.
pub(super) fn null_gettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, message] = bound(&NULL_GETTEXT, args)?;
    let _frame = frame(interp)?;
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "gettext", &[message]),
        None => Ok(message),
    }
}

/// `NullTranslations.ngettext(self, msgid1, msgid2, n)`.
pub(super) fn null_ngettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, msgid1, msgid2, n] = bound(&NULL_NGETTEXT, args)?;
    let _frame = frame(interp)?;
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "ngettext", &[msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}

/// `NullTranslations.pgettext(self, context, message)`.
pub(super) fn null_pgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, context, message] = bound(&NULL_PGETTEXT, args)?;
    let _frame = frame(interp)?;
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "pgettext", &[context, message]),
        None => Ok(message),
    }
}

/// `NullTranslations.npgettext(self, context, msgid1, msgid2, n)`.
pub(super) fn null_npgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, context, msgid1, msgid2, n] = bound(&NULL_NPGETTEXT, args)?;
    let _frame = frame(interp)?;
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "npgettext", &[context, msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}

/// `NullTranslations.info(self)`.
pub(super) fn info(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bound(&INFO, args)?;
    let _frame = frame(interp)?;
    attr(interp, &this, "_info")
}

/// `NullTranslations.charset(self)`.
pub(super) fn charset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bound(&CHARSET, args)?;
    let _frame = frame(interp)?;
    attr(interp, &this, "_charset")
}

/// `NullTranslations.install(self, names=None)`.
pub(super) fn install(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, names] = bound(&INSTALL, args)?;
    let _frame = frame(interp)?;
    let builtins = interp.load_module("builtins")?;
    let namespace = attr(interp, &builtins, "__dict__")?;
    let gettext = attr(interp, &this, "gettext")?;
    setitem(interp, &namespace, Value::string("_"), gettext)?;
    if !names.is_none() {
        // for name in allowed & set(names)
        let names = call_builtin(interp, "set", &[names])?;
        for name in ["gettext", "ngettext", "npgettext", "pgettext"] {
            let key = Value::string(name);
            if contains(interp, &names, &key)? {
                let value = attr(interp, &this, name)?;
                setitem(interp, &namespace, key, value)?;
            }
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// GNUTranslations
// ---------------------------------------------------------------------------

/// `GNUTranslations._get_versions(self, version)`.
pub(super) fn get_versions(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [_this, version] = bound(&GET_VERSIONS, args)?;
    let _frame = frame(interp)?;
    if let ValueKind::Int(v) = version.kind()
        && v >= 0
    {
        return Ok(Value::tuple(vec![
            Value::int(v >> 16),
            Value::int(v & 0xffff),
        ]));
    }
    let major = interp.eval_binary(version.clone(), BinaryOp::RShift, Value::int(16))?;
    let minor = interp.eval_binary(version, BinaryOp::BitAnd, Value::int(0xffff))?;
    Ok(Value::tuple(vec![major, minor]))
}

/// `str(data, charset)`.
fn decode(interp: &mut Interpreter, data: &[u8], charset: &Value) -> Result<Value> {
    match str_text(charset) {
        Some(name) => pyrust_builtins::bytes::decode_bytes(data, &name, "strict"),
        None => call_builtin(
            interp,
            "str",
            &[Value::bytes(data.to_vec()), charset.clone()],
        ),
    }
}

/// `buf = fp.read()` as bytes, raising what `len(buf)` / `unpack('<I',
/// buf[:4])` raise for an object that is not bytes-like.
fn read_buffer(interp: &mut Interpreter, buf: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(data) = buf.kind() {
        return Ok(data.as_ref().clone());
    }
    // buflen = len(buf)
    len_of(interp, buf)?;
    if let Some(data) = crate::interpreter::try_extract_buffer_bytes(interp, buf)? {
        return Ok(data);
    }
    // unpack('<I', buf[:4])
    let head = getitem(
        interp,
        buf,
        crate::interpreter::make_slice_value(None, Some(Value::int(4)), None),
    )?;
    Err(struct_unpack_error(interp, "<I", head))
}

/// `unpack(fmt, buf[start:start + 4 * count])` as `u32`s.
fn unpack_u32s<const N: usize>(
    interp: &mut Interpreter,
    buf: &[u8],
    start: usize,
    big_endian: bool,
    fmt: &str,
) -> Result<[u32; N]> {
    let end = start.saturating_add(4 * N);
    if end > buf.len() {
        let lo = start.min(buf.len());
        let chunk = Value::bytes(buf[lo..end.min(buf.len())].to_vec());
        return Err(struct_unpack_error(interp, fmt, chunk));
    }
    Ok(std::array::from_fn(|i| {
        let at = start + 4 * i;
        let word = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
        if big_endian {
            u32::from_be_bytes(word)
        } else {
            u32::from_le_bytes(word)
        }
    }))
}

/// The `Content-Type` / `Plural-Forms` metadata of the `""` entry.
fn parse_header(interp: &mut Interpreter, this: &Value, tmsg: &[u8]) -> Result<()> {
    let mut lastk: Option<String> = None;
    for b_item in tmsg.split(|&b| b == b'\n') {
        let decoded = pyrust_builtins::bytes::decode_bytes(b_item, "utf-8", "strict")?;
        let item = py_strip(decoded.as_str().unwrap_or_default()).to_string();
        if item.is_empty() {
            continue;
        }
        // Skip over comment lines:
        if item.starts_with("#-#-#-#-#") && item.ends_with("#-#-#-#-#") {
            continue;
        }
        let mut kv: Option<(String, String)> = None;
        if let Some((k, v)) = item.split_once(':') {
            let k = py_strip(k).to_lowercase();
            let v = py_strip(v).to_string();
            let info = attr(interp, this, "_info")?;
            setitem(interp, &info, Value::string(&k), Value::string(&v))?;
            lastk = Some(k.clone());
            kv = Some((k, v));
        } else if let Some(key) = lastk.as_ref().filter(|k| !k.is_empty()) {
            // self._info[lastk] += '\n' + item
            let info = attr(interp, this, "_info")?;
            let key = Value::string(key);
            let old = getitem(interp, &info, key.clone())?;
            let addition = Value::string(format!("\n{item}"));
            let new = match old.as_str() {
                Some(old) => Value::string(format!("{old}\n{item}")),
                None => interp.eval_binary(old, BinaryOp::Add, addition)?,
            };
            setitem(interp, &info, key, new)?;
        }
        let Some((k, v)) = kv else {
            continue;
        };
        if k == "content-type" {
            let charset = v.split("charset=").nth(1).ok_or_else(index_error)?;
            set_attr(interp, this, "_charset", Value::string(charset))?;
        } else if k == "plural-forms" {
            let part = v.split(';').nth(1).ok_or_else(index_error)?;
            let plural = part.split("plural=").nth(1).ok_or_else(index_error)?;
            let compiled = call_global(
                interp,
                "c2py",
                super::c2py_fn,
                &pos(&[Value::string(plural)]),
            )?;
            set_attr(interp, this, "plural", compiled)?;
        }
    }
    Ok(())
}

/// `GNUTranslations._parse(self, fp)`.
pub(super) fn gnu_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, fp] = bound(&GNU_PARSE, args)?;
    let _frame = frame(interp)?;
    let filename = getattr_opt(interp, &fp, "name")?.unwrap_or_else(|| Value::string(""));
    let catalog = Value::dict(PyDict::default());
    set_attr(interp, &this, "_catalog", catalog.clone())?;
    set_attr(interp, &this, "plural", make_function(germanic(), true)?)?;
    let raw = method(interp, &fp, "read", &[])?;
    let buf = read_buffer(interp, &raw)?;
    let buflen = buf.len() as u64;

    // Are we big endian or little endian?
    let [magic] = unpack_u32s::<1>(interp, &buf, 0, false, "<I")?;
    let magic = Value::int(i64::from(magic));
    let le_magic = attr(interp, &this, "LE_MAGIC")?;
    let big_endian = if equal(interp, &magic, &le_magic)? {
        false
    } else {
        let be_magic = attr(interp, &this, "BE_MAGIC")?;
        if equal(interp, &magic, &be_magic)? {
            true
        } else {
            return Err(os_error(interp, "Bad magic number".to_string(), &filename));
        }
    };
    let (fmt4, ii) = if big_endian {
        (">4I", ">II")
    } else {
        ("<4I", "<II")
    };
    let [version, msgcount, masteridx, transidx] =
        unpack_u32s::<4>(interp, &buf, 4, big_endian, fmt4)?;

    let versions = method(
        interp,
        &this,
        "_get_versions",
        &[Value::int(i64::from(version))],
    )?;
    let (major_version, _minor_version) = unpack2(interp, &versions)?;
    let accepted = attr(interp, &this, "VERSIONS")?;
    if !contains(interp, &accepted, &major_version)? {
        let major = str_of(interp, &major_version)?;
        return Err(os_error(
            interp,
            format!("Bad version number {major}"),
            &filename,
        ));
    }

    // Now put all messages from the .mo file buffer into the catalog
    // dictionary.
    let mut masteridx = u64::from(masteridx);
    let mut transidx = u64::from(transidx);
    for _ in 0..msgcount {
        let start = usize::try_from(masteridx).unwrap_or(usize::MAX);
        let [mlen, moff] = unpack_u32s::<2>(interp, &buf, start, big_endian, ii)?;
        let mend = u64::from(moff) + u64::from(mlen);
        let start = usize::try_from(transidx).unwrap_or(usize::MAX);
        let [tlen, toff] = unpack_u32s::<2>(interp, &buf, start, big_endian, ii)?;
        let tend = u64::from(toff) + u64::from(tlen);
        if !(mend < buflen && tend < buflen) {
            return Err(os_error(interp, "File is corrupt".to_string(), &filename));
        }
        let msg = &buf[moff as usize..mend as usize];
        let tmsg = &buf[toff as usize..tend as usize];
        // See if we're looking at GNU .mo conventions for metadata
        if mlen == 0 {
            parse_header(interp, &this, tmsg)?;
        }
        let charset = attr(interp, &this, "_charset")?;
        let charset = if truthy(interp, &charset)? {
            charset
        } else {
            Value::string("ascii")
        };
        if msg.contains(&0) {
            // Plural forms
            let mut parts = msg.split(|&b| b == 0);
            let msgid1 = parts.next().unwrap_or_default();
            if parts.count() != 1 {
                return Err(value_error("too many values to unpack (expected 2)"));
            }
            let msgid1 = decode(interp, msgid1, &charset)?;
            for (i, x) in tmsg.split(|&b| b == 0).enumerate() {
                let value = decode(interp, x, &charset)?;
                let key = Value::tuple(vec![msgid1.clone(), Value::int(i as i64)]);
                interp.dict_set_value(&catalog, key, value)?;
            }
        } else {
            let value = decode(interp, tmsg, &charset)?;
            let key = decode(interp, msg, &charset)?;
            interp.dict_set_value(&catalog, key, value)?;
        }
        // advance to next entry in the seek tables
        masteridx += 8;
        transidx += 8;
    }
    Ok(Value::none())
}

/// `catalog.get(key, missing)`: `None` for `missing`.
fn catalog_get(interp: &mut Interpreter, catalog: &Value, key: &Value) -> Result<Option<Value>> {
    if catalog.as_dict().is_some() {
        return Ok(interp.dict_lookup_value(catalog, key)?.map(|(_, v)| v));
    }
    let missing = call_builtin(interp, "object", &[])?;
    let found = method(interp, catalog, "get", &[key.clone(), missing.clone()])?;
    Ok((!found.is_identical_to(&missing)).then_some(found))
}

/// `self._catalog[key]` with `KeyError` as `None`.
fn catalog_item(
    interp: &mut Interpreter,
    this: &Value,
    msgid: Value,
    n: &Value,
) -> Result<Option<Value>> {
    let outcome = try_except(interp, "KeyError", |interp| {
        let catalog = attr(interp, this, "_catalog")?;
        let index = method(interp, this, "plural", std::slice::from_ref(n))?;
        let key = Value::tuple(vec![msgid, index]);
        if catalog.as_dict().is_some() {
            return Ok(interp.dict_lookup_value(&catalog, &key)?.map(|(_, v)| v));
        }
        getitem(interp, &catalog, key).map(Some)
    })?;
    Ok(outcome.ok().flatten())
}

/// `self.CONTEXT % (context, message)`.
fn context_id(
    interp: &mut Interpreter,
    this: &Value,
    context: &Value,
    message: &Value,
) -> Result<Value> {
    let fmt = attr(interp, this, "CONTEXT")?;
    if fmt.as_str() == Some("%s\x04%s")
        && let (Some(c), Some(m)) = (context.as_str(), message.as_str())
    {
        return Ok(Value::string(format!("{c}\x04{m}")));
    }
    interp.eval_binary(
        fmt,
        BinaryOp::Mod,
        Value::tuple(vec![context.clone(), message.clone()]),
    )
}

/// The lookup of `gettext` / `pgettext`: `catalog[msgid]`, then the
/// singular of a plural entry `catalog[(msgid, self.plural(1))]`.
fn singular(interp: &mut Interpreter, this: &Value, msgid: &Value) -> Result<Option<Value>> {
    let catalog = attr(interp, this, "_catalog")?;
    if let Some(found) = catalog_get(interp, &catalog, msgid)? {
        return Ok(Some(found));
    }
    let catalog = attr(interp, this, "_catalog")?;
    let index = method(interp, this, "plural", &[Value::int(1)])?;
    catalog_get(interp, &catalog, &Value::tuple(vec![msgid.clone(), index]))
}

/// `GNUTranslations.gettext(self, message)`.
pub(super) fn gnu_gettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, message] = bound(&GNU_GETTEXT, args)?;
    let _frame = frame(interp)?;
    if let Some(found) = singular(interp, &this, &message)? {
        return Ok(found);
    }
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "gettext", &[message]),
        None => Ok(message),
    }
}

/// `GNUTranslations.ngettext(self, msgid1, msgid2, n)`.
pub(super) fn gnu_ngettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, msgid1, msgid2, n] = bound(&GNU_NGETTEXT, args)?;
    let _frame = frame(interp)?;
    if let Some(found) = catalog_item(interp, &this, msgid1.clone(), &n)? {
        return Ok(found);
    }
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "ngettext", &[msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}

/// `GNUTranslations.pgettext(self, context, message)`.
pub(super) fn gnu_pgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, context, message] = bound(&GNU_PGETTEXT, args)?;
    let _frame = frame(interp)?;
    let ctxt_msg_id = context_id(interp, &this, &context, &message)?;
    if let Some(found) = singular(interp, &this, &ctxt_msg_id)? {
        return Ok(found);
    }
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "pgettext", &[context, message]),
        None => Ok(message),
    }
}

/// `GNUTranslations.npgettext(self, context, msgid1, msgid2, n)`.
pub(super) fn gnu_npgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, context, msgid1, msgid2, n] = bound(&GNU_NPGETTEXT, args)?;
    let _frame = frame(interp)?;
    let ctxt_msg_id = context_id(interp, &this, &context, &msgid1)?;
    if let Some(found) = catalog_item(interp, &this, ctxt_msg_id, &n)? {
        return Ok(found);
    }
    match fallback(interp, &this)? {
        Some(fb) => method(interp, &fb, "npgettext", &[context, msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}
