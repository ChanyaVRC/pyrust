// `json.encoder` submodule — 100% native Rust implementation of Python 3.12's
// `json.encoder` module (issues #3251, #3413).
//
// Defines the canonical `JSONEncoder` class (re-exported by `json`, like
// CPython's `from .encoder import JSONEncoder`), plus `encode_basestring`,
// `encode_basestring_ascii`, their `py_` / `c_` aliases, `INFINITY` and
// `ESCAPE_DCT`.  The encoding algorithms live in `bodies/json/encode.rs`:
// `encode()` takes `_json.c`'s one-shot path and `iterencode()` returns a
// lazy generator with `_make_iterencode`'s exact chunking.  Like the
// pure-Python class, every method dispatches through `self`, so subclasses
// may override `default`, `encode` or `iterencode`.
//
// Reference: <https://github.com/python/cpython/blob/3.12/Lib/json/encoder.py>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{self, Sig};
use crate::builtin_modules::json::{docs, encode, support};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyIndex, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey, PyModule, Value, ValueKind};

struct PristineEncoderClass {
    class: Rc<RefCell<PyClass>>,
    encode_fn: Value,
    iterencode_fn: Value,
    default_fn: Value,
    stamp_version: u64,
    stamp_epoch: u64,
    is_pristine: bool,
}

// (a) Why `gil_local!`: `PyClass` and `Value` are `!Send`; mirrors
//     `json_scanner::CLASSES` for single-GIL-group module state.
// (b) Multi-interpreter / reload impact: each `post_load_init` overwrites the
//     slot with the newly created canonical `JSONEncoder` class and its
//     original `encode` / `iterencode` / `default` methods; instances from an
//     earlier generation fail `Rc::ptr_eq` and safely fall back to the generic
//     path.
pyrust_core::gil_local! {
    static PRISTINE_ENCODER_CLASS: RefCell<Option<PristineEncoderClass>> = const { RefCell::new(None) };
}

fn record_pristine_encoder_class(class: Rc<RefCell<PyClass>>) {
    let entry = {
        let cls = class.borrow();
        let encode_fn = cls.attrs.get("encode").cloned();
        let iterencode_fn = cls.attrs.get("iterencode").cloned();
        let default_fn = cls.attrs.get("default").cloned();
        let stamp = pyrust_core::class_cache_stamp(cls.mutation_version.get());
        match (encode_fn, iterencode_fn, default_fn, stamp) {
            (
                Some(encode_fn),
                Some(iterencode_fn),
                Some(default_fn),
                Some((stamp_version, stamp_epoch)),
            ) => Some(PristineEncoderClass {
                class: Rc::clone(&class),
                encode_fn,
                iterencode_fn,
                default_fn,
                stamp_version,
                stamp_epoch,
                is_pristine: true,
            }),
            _ => None,
        }
    };
    PRISTINE_ENCODER_CLASS.with(|slot| *slot.borrow_mut() = entry);
}

#[cold]
#[inline(never)]
fn revalidate_encoder_class(entry: &mut PristineEncoderClass) -> bool {
    let cls = entry.class.borrow();
    let cur_ver = cls.mutation_version.get();
    let pristine = cls.base.is_none()
        && cls.extra_bases.is_empty()
        && cls.metatype.is_none()
        && !cls.attrs.contains_key("__getattribute__")
        && !cls.attrs.contains_key("__getattr__")
        && !cls.attrs.contains_key("skipkeys")
        && !cls.attrs.contains_key("ensure_ascii")
        && !cls.attrs.contains_key("check_circular")
        && !cls.attrs.contains_key("allow_nan")
        && !cls.attrs.contains_key("indent")
        && !cls.attrs.contains_key("sort_keys")
        && cls
            .attrs
            .get("encode")
            .is_some_and(|v| v.is_identical_to(&entry.encode_fn))
        && cls
            .attrs
            .get("iterencode")
            .is_some_and(|v| v.is_identical_to(&entry.iterencode_fn))
        && cls
            .attrs
            .get("default")
            .is_some_and(|v| v.is_identical_to(&entry.default_fn))
        && cls.attrs.get("item_separator").and_then(Value::as_str) == Some(", ")
        && cls.attrs.get("key_separator").and_then(Value::as_str) == Some(": ");
    if let Some((v, e)) = pyrust_core::class_cache_stamp(cur_ver) {
        entry.stamp_version = v;
        entry.stamp_epoch = e;
        entry.is_pristine = pristine;
    } else {
        entry.stamp_version = u64::MAX;
        entry.stamp_epoch = u64::MAX;
        entry.is_pristine = false;
    }
    pristine
}

#[inline]
pub(crate) fn is_pristine_encoder_class(class: &Rc<RefCell<PyClass>>) -> bool {
    PRISTINE_ENCODER_CLASS.with(|slot| {
        let mut guard = slot.borrow_mut();
        let Some(entry) = guard.as_mut() else {
            return false;
        };
        if !Rc::ptr_eq(class, &entry.class) {
            return false;
        }
        let cur_ver = class.borrow().mutation_version.get();
        if pyrust_core::class_cache_stamp_matches(cur_ver, entry.stamp_version, entry.stamp_epoch) {
            return entry.is_pristine;
        }
        revalidate_encoder_class(entry)
    })
}

/// True iff `encoder` is an instance of the pristine canonical `JSONEncoder`
/// with default settings and no `encode` / `iterencode` / `default` or
/// separator overrides.
#[inline]
pub(crate) fn is_pristine_default_encoder(encoder: &Value) -> bool {
    let ValueKind::PyInstance(inst_rc) = encoder.kind() else {
        return false;
    };
    let inst = inst_rc.borrow();
    if !is_pristine_encoder_class(&inst.class) || inst.attrs.is_dict_backed() {
        return false;
    }
    // Fast shape check matching `JSONEncoder.__init__` insertion order when all
    // defaults are untouched: 6 entries, so `encode` / `iterencode` / `default`
    // / `item_separator` / `key_separator` cannot exist on the instance.
    if inst.attrs.inline_len() == 6 {
        let mut exact_shape = true;
        for (idx, expected_key, expected_bool) in [
            (0usize, "skipkeys", Some(false)),
            (1, "ensure_ascii", Some(true)),
            (2, "check_circular", Some(true)),
            (3, "allow_nan", Some(true)),
            (4, "sort_keys", Some(false)),
            (5, "indent", None),
        ] {
            let Some((k, v)) = inst.attrs.get_index(idx) else {
                exact_shape = false;
                break;
            };
            if k.as_ref() != expected_key {
                exact_shape = false;
                break;
            }
            let val_ok = match expected_bool {
                Some(b) => matches!(v.kind(), ValueKind::Bool(actual) if actual == b),
                None => v.is_none(),
            };
            if !val_ok {
                return false;
            }
        }
        if exact_shape {
            return true;
        }
    }
    // Fallback inline check for reordered attributes or explicitly assigned
    // default separators / unrelated extra attributes.
    if inst.attrs.inline_contains_key("encode")
        || inst.attrs.inline_contains_key("iterencode")
        || inst.attrs.inline_contains_key("default")
    {
        return false;
    }
    if let Some(v) = inst.attrs.get("item_separator")
        && v.as_str() != Some(", ")
    {
        return false;
    }
    if let Some(v) = inst.attrs.get("key_separator")
        && v.as_str() != Some(": ")
    {
        return false;
    }
    matches!(
        inst.attrs.get("skipkeys").map(Value::kind),
        Some(ValueKind::Bool(false))
    ) && matches!(
        inst.attrs.get("ensure_ascii").map(Value::kind),
        Some(ValueKind::Bool(true))
    ) && matches!(
        inst.attrs.get("check_circular").map(Value::kind),
        Some(ValueKind::Bool(true))
    ) && matches!(
        inst.attrs.get("allow_nan").map(Value::kind),
        Some(ValueKind::Bool(true))
    ) && matches!(
        inst.attrs.get("sort_keys").map(Value::kind),
        Some(ValueKind::Bool(false))
    ) && inst.attrs.get("indent").is_some_and(Value::is_none)
}

/// Encode `o` directly using the pristine default one-shot configuration.
pub(crate) fn encode_pristine_default(
    interp: &mut Interpreter,
    default_fn: Value,
    o: &Value,
) -> Result<Value> {
    if let Some(text) = o.as_str() {
        return Ok(Value::string(encode::escape(text, true)));
    }
    let opts = encode::Options {
        check_circular: true,
        default_fn,
        ensure_ascii: true,
        allow_nan: true,
        sort_keys: false,
        skipkeys: false,
    };
    let text = encode::encode_one_shot(interp, &opts, ": ", ", ", o)?;
    Ok(Value::string(text))
}

fn make_escape_dct() -> Value {
    let mut d = PyDict::default();
    for (k, v) in [
        ("\\", "\\\\"),
        ("\"", "\\\""),
        ("\x08", "\\b"),
        ("\x0c", "\\f"),
        ("\n", "\\n"),
        ("\r", "\\r"),
        ("\t", "\\t"),
    ] {
        d.insert(PyKey::str_from(k), Value::string(v));
    }
    for i in 0u8..0x20 {
        let key = (i as char).to_string();
        if !d.contains_key(&PyKey::str_from(&key)) {
            d.insert(PyKey::str_from(&key), Value::string(format!("\\u{i:04x}")));
        }
    }
    Value::dict(d)
}

const SIG_INIT: Sig = Sig {
    qualname: "JSONEncoder.__init__",
    params: &["self"],
    defaults: 0,
    kwonly: &[
        "skipkeys",
        "ensure_ascii",
        "check_circular",
        "allow_nan",
        "sort_keys",
        "indent",
        "separators",
        "default",
    ],
    var_kw: false,
};
const SIG_DEFAULT: Sig = Sig {
    qualname: "JSONEncoder.default",
    params: &["self", "o"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_ENCODE: Sig = Sig {
    qualname: "JSONEncoder.encode",
    params: &["self", "o"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_ITERENCODE: Sig = Sig {
    qualname: "JSONEncoder.iterencode",
    params: &["self", "o", "_one_shot"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

/// `JSONEncoder.__init__`.
fn encoder_init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_INIT, call_args)?;
    let this = b.take_or_none(0);
    let values = [
        ("skipkeys", b.take_or(1, || Value::bool_(false))),
        ("ensure_ascii", b.take_or(2, || Value::bool_(true))),
        ("check_circular", b.take_or(3, || Value::bool_(true))),
        ("allow_nan", b.take_or(4, || Value::bool_(true))),
        ("sort_keys", b.take_or(5, || Value::bool_(false))),
    ];
    let indent = b.take_or_none(6);
    let separators = b.take_or_none(7);
    let default = b.take_or_none(8);
    for (name, value) in values {
        interp.assign_attr(this.clone(), name, value)?;
    }
    interp.assign_attr(this.clone(), "indent", indent.clone())?;
    if !separators.is_none() {
        let (item_separator, key_separator) = support::unpack2(interp, &separators)?;
        interp.assign_attr(this.clone(), "item_separator", item_separator)?;
        interp.assign_attr(this.clone(), "key_separator", key_separator)?;
    } else if !indent.is_none() {
        interp.assign_attr(this.clone(), "item_separator", Value::string(","))?;
    }
    if !default.is_none() {
        interp.assign_attr(this, "default", default)?;
    }
    Ok(Value::none())
}

/// `JSONEncoder.encode`.
fn encoder_encode(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    if let [this_arg, o_arg] = call_args
        && this_arg.name.is_none()
        && o_arg.name.is_none()
        && interp.vm_hooks_flags & crate::builtin_modules::json::FRAME_EVENT_HOOKS_MASK == 0
        && is_pristine_default_encoder(&this_arg.value)
        && let Some(default_fn) = crate::builtin_modules::json::pristine_encoder_default_fn()
    {
        return encode_pristine_default(interp, default_fn, &o_arg.value);
    }
    let mut b = args::bind(&SIG_ENCODE, call_args)?;
    let this = b.take_or_none(0);
    let o = b.take_or_none(1);
    if let Some(text) = support::str_text(&o) {
        let ensure_ascii = interp.get_attr(&this, "ensure_ascii")?;
        let ensure_ascii = interp.truthy_value(&ensure_ascii)?;
        return Ok(Value::string(encode::escape(&text, ensure_ascii)));
    }
    let iterencode = interp.get_attr(&this, "iterencode")?;
    let chunks = support::call_kw(
        interp,
        iterencode,
        &[o],
        &[("_one_shot".to_string(), Value::bool_(true))],
    )?;
    let backing = support::unwrap_backing(&chunks);
    let items: Vec<Value> = match backing.kind() {
        ValueKind::List(items) => items.clone(),
        ValueKind::Tuple(items) => items.to_vec(),
        _ => support::collect(interp, &chunks)?,
    };
    support::join_chunks(&items)
}

struct CEncoderState {
    markers: Value,
    default: Value,
    encoder: Value,
    indent: Value,
    key_separator: Value,
    item_separator: Value,
    sort_keys: Value,
    skipkeys: Value,
    allow_nan: bool,
}

fn c_encoder_new(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut positional: Vec<&Value> = Vec::with_capacity(call_args.len());
    for arg in call_args {
        if let Some(name) = &arg.name {
            return Err(PyError::named(
                "TypeError",
                format!("_json.Encoder() takes no keyword arguments (got '{name}')"),
            ));
        }
        positional.push(&arg.value);
    }
    if positional.len() != 10 {
        let given = positional.len().saturating_sub(1);
        return Err(PyError::named(
            "TypeError",
            format!("function takes exactly 9 arguments ({given} given)"),
        ));
    }
    let cls_rc = match positional[0].kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::named(
                "TypeError",
                "_json.Encoder.__new__(X): X is not a type object",
            ));
        }
    };
    let markers = positional[1].clone();
    let default = positional[2].clone();
    let encoder = positional[3].clone();
    let indent = positional[4].clone();
    let key_separator = positional[5].clone();
    let item_separator = positional[6].clone();
    let sort_keys = Value::bool_(interp.truthy_value(positional[7])?);
    let skipkeys = Value::bool_(interp.truthy_value(positional[8])?);
    let allow_nan = interp.truthy_value(positional[9])?;

    if !markers.is_none() && !matches!(markers.kind(), ValueKind::Dict(_)) {
        return Err(PyError::named(
            "TypeError",
            "make_encoder() argument 1 must be dict or None",
        ));
    }
    if !matches!(key_separator.kind(), ValueKind::Str(_)) {
        return Err(PyError::named(
            "TypeError",
            "make_encoder() argument 5 must be str",
        ));
    }
    if !matches!(item_separator.kind(), ValueKind::Str(_)) {
        return Err(PyError::named(
            "TypeError",
            "make_encoder() argument 6 must be str",
        ));
    }

    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls_rc,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(
        &inst,
        CEncoderState {
            markers,
            default,
            encoder,
            indent,
            key_separator,
            item_separator,
            sort_keys,
            skipkeys,
            allow_nan,
        },
    )?;
    Ok(inst)
}

fn c_encoder_call(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: &Value,
    _current_indent_level: i64,
) -> Result<Value> {
    let (
        markers,
        default_fn,
        encoder_fn,
        key_sep_val,
        item_sep_val,
        sort_keys_val,
        skipkeys_val,
        allow_nan,
    ) = with_native_state::<CEncoderState, _>(self_val, "Encoder", |st| {
        Ok((
            st.markers.clone(),
            st.default.clone(),
            st.encoder.clone(),
            st.key_separator.clone(),
            st.item_separator.clone(),
            st.sort_keys.clone(),
            st.skipkeys.clone(),
            st.allow_nan,
        ))
    })?;
    let sort_keys = interp.truthy_value(&sort_keys_val)?;
    let skipkeys = interp.truthy_value(&skipkeys_val)?;

    let key_separator = key_sep_val
        .as_str()
        .ok_or_else(|| PyError::named("TypeError", "key_separator must be str"))?;
    let item_separator = item_sep_val
        .as_str()
        .ok_or_else(|| PyError::named("TypeError", "item_separator must be str"))?;

    let ensure_ascii = match interp.get_attr(&encoder_fn, "__name__") {
        Ok(name_val) => !matches!(
            name_val.as_str(),
            Some("encode_basestring" | "py_encode_basestring")
        ),
        Err(_) => true,
    };

    let opts = encode::Options {
        check_circular: !markers.is_none(),
        default_fn,
        ensure_ascii,
        allow_nan,
        sort_keys,
        skipkeys,
    };
    let text = encode::encode_one_shot(interp, &opts, key_separator, item_separator, obj)?;
    Ok(Value::tuple(vec![Value::string(text)]))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let escape_re = support::call(
        interp,
        compile_fn.clone(),
        &[Value::string(r#"[\x00-\x1f\\"\b\f\n\r\t]"#)],
    )?;
    let escape_ascii_re = support::call(
        interp,
        compile_fn.clone(),
        &[Value::string(r#"([\\"]|[^\ -~])"#)],
    )?;
    let has_utf8_re = support::call(interp, compile_fn, &[Value::bytes(b"[\x80-\xff]".to_vec())])?;
    let mut m = module.borrow_mut();
    // `from _json import encode_basestring as c_encode_basestring`, then
    // `encode_basestring = (c_encode_basestring or py_encode_basestring)`.
    for (alias, source) in [
        ("c_encode_basestring", "encode_basestring"),
        ("c_encode_basestring_ascii", "encode_basestring_ascii"),
    ] {
        if let Some(value) = m.get_attr_value(source) {
            m.insert_attr(alias.to_string(), value);
        }
    }
    if let Some(enc_val) = m.attrs.shift_remove("Encoder") {
        if let ValueKind::PyClass(enc_cls) = enc_val.kind() {
            let mut class = enc_cls.borrow_mut();
            class
                .attrs
                .insert("__module__".to_string(), Value::string("_json"));
            class.error_name = Some("_json.Encoder");
            class.bump_mutation_version();
        }
        m.insert_attr("c_make_encoder".to_string(), enc_val);
    }
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("ESCAPE".to_string(), escape_re);
    m.insert_attr("ESCAPE_ASCII".to_string(), escape_ascii_re);
    m.insert_attr("HAS_UTF8".to_string(), has_utf8_re);
    let order = [
        "re",
        "c_encode_basestring_ascii",
        "c_encode_basestring",
        "c_make_encoder",
        "ESCAPE",
        "ESCAPE_ASCII",
        "HAS_UTF8",
        "ESCAPE_DCT",
        "INFINITY",
        "py_encode_basestring",
        "encode_basestring",
        "py_encode_basestring_ascii",
        "encode_basestring_ascii",
        "JSONEncoder",
    ];
    for name in order {
        if let Some(value) = m.attrs.shift_remove(name) {
            m.attrs.insert(name.to_string(), value);
        }
    }
    if let Some(class) = m
        .get_attr_value("JSONEncoder")
        .and_then(|v| match v.kind() {
            ValueKind::PyClass(cls) => Some(Rc::clone(cls)),
            _ => None,
        })
    {
        record_pristine_encoder_class(class);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::JSON_ENCODER_MODULE_DOC),
        "__package__" => Value::string("json"),
        "ESCAPE_DCT" => make_escape_dct(),
        "INFINITY" => Value::float(f64::INFINITY),
    }

    // `_json.encode_basestring_ascii` / `_json.encode_basestring`, bound as
    // `c_encode_basestring_ascii` / `c_encode_basestring` by `post_load_init`.
    #[py_name = "encode_basestring_ascii"]
    fn c_encode_basestring_ascii(#[positional_only] s: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(encode::escape(s.0.as_ref(), true)))
    }

    #[py_name = "encode_basestring"]
    fn c_encode_basestring(#[positional_only] s: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(encode::escape(s.0.as_ref(), false)))
    }

    /// Return a JSON representation of a Python string
    fn py_encode_basestring(s: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(encode::escape(s.0.as_ref(), false)))
    }

    /// Return an ASCII-only JSON representation of a Python string
    fn py_encode_basestring_ascii(s: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(encode::escape(s.0.as_ref(), true)))
    }

    class JSONEncoder {
        constants {
            "__doc__" => Value::string(docs::JSON_ENCODER_DOC),
            "item_separator" => Value::string(", "),
            "key_separator" => Value::string(": "),
        }

        fn __init__(args) -> Result<Value> {
            encoder_init(_interp, args)
        }

        fn default(args) -> Result<Value> {
            let mut b = args::bind(&SIG_DEFAULT, args)?;
            let o = b.take_or_none(1);
            let name = support::class_name(_interp, &o)?;
            Err(args::type_error(format!(
                "Object of type {name} is not JSON serializable"
            )))
        }

        fn encode(args) -> Result<Value> {
            encoder_encode(_interp, args)
        }

        fn iterencode(args) -> Result<Value> {
            let mut b = args::bind(&SIG_ITERENCODE, args)?;
            let this = b.take_or_none(0);
            let o = b.take_or_none(1);
            let one_shot = match b.take(2) {
                Some(flag) => _interp.truthy_value(&flag)?,
                None => false,
            };
            encode::iterencode(_interp, &this, o, one_shot)
        }
    }

    #[native_state(CEncoderState)]
    class Encoder {
        constants {
            "__doc__" => Value::string("_iterencode(obj, _current_indent_level) -> iterable"),
        }

        fn __new__(args) -> Result<Value> {
            c_encoder_new(_interp, args)
        }

        #[getter]
        fn markers(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.markers.clone())
        }

        #[getter]
        fn default(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.default.clone())
        }

        #[getter]
        fn encoder(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.encoder.clone())
        }

        #[getter]
        fn indent(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.indent.clone())
        }

        #[getter]
        fn key_separator(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.key_separator.clone())
        }

        #[getter]
        fn item_separator(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.item_separator.clone())
        }

        #[getter]
        fn sort_keys(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.sort_keys.clone())
        }

        #[getter]
        fn skipkeys(#[state] st: &CEncoderState) -> Result<Value> {
            Ok(st.skipkeys.clone())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] obj: PyValue,
            #[positional_only] _current_indent_level: PyIndex,
        ) -> Result<Value> {
            let level = _current_indent_level.expect_i64("_iterencode", "_current_indent_level")?;
            c_encoder_call(_interp, self_val.0, &obj.0, level)
        }
    }
}
