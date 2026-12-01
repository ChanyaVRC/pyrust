// `email.message` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/message.py` (issues #3211, #3620); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`binascii`, `re`,
// `quopri`, `BytesIO`, `StringIO`, `utils`, `errors`, `compat32`,
// `_charset`, `decode_b`, `Charset`), `SEMISPACE`, `tspecials`, the helpers
// `_splitparam`, `_formatparam`, `_parseparam`, `_unquotevalue`,
// `_decode_uu`, and the classes `Message`, `MIMEPart` and `EmailMessage`,
// with CPython's docstrings, signatures (`__text_signature__`) and namespace
// order.  `decode_b` (from `email._encoded_words`, which PyRust does not
// ship) is a native function of this module.
//
// As in the source, a message keeps its state in the instance `__dict__`
// and every `self.<method>(...)` is a real attribute lookup, so Python
// subclasses (`http.client.HTTPMessage`, the `email.mime` classes, user
// classes) work unchanged.  `as_string` / `as_bytes` serialize through
// `email.generator`, and `walk`, `__iter__`, `_find_body`,
// `iter_attachments` and `iter_parts` are lazy generators.
//
// Layout of `bodies/email_message/`: `support` (module state and Python
// operations), `params` (MIME parameter helpers), `payload` (payload
// methods and decoders), `message` (the rest of `Message`), `mimepart`
// (`MIMEPart`, `EmailMessage`), `docs` (CPython's docstrings and
// signatures), `tests` (Rust unit tests).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/message.py>

#[path = "email_message/docs.rs"]
mod docs;
#[path = "email_message/message.rs"]
mod message;
#[path = "email_message/mimepart.rs"]
mod mimepart;
#[path = "email_message/params.rs"]
mod params;
#[path = "email_message/payload.rs"]
mod payload;
#[path = "email_message/support.rs"]
mod support;
#[cfg(test)]
#[path = "email_message/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 2] = ["Message", "EmailMessage"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 24] = [
    "__doc__",
    "__package__",
    "__all__",
    "binascii",
    "re",
    "quopri",
    "BytesIO",
    "StringIO",
    "utils",
    "errors",
    "compat32",
    "_charset",
    "decode_b",
    "Charset",
    "SEMISPACE",
    "tspecials",
    "_splitparam",
    "_formatparam",
    "_parseparam",
    "_unquotevalue",
    "_decode_uu",
    "Message",
    "MIMEPart",
    "EmailMessage",
];

/// `MIMEPart.__dict__` in CPython's order.
const MIMEPART_ORDER: [&str; 23] = [
    "__module__",
    "__init__",
    "as_string",
    "__str__",
    "is_attachment",
    "_find_body",
    "get_body",
    "_body_types",
    "iter_attachments",
    "iter_parts",
    "get_content",
    "set_content",
    "_make_multipart",
    "make_related",
    "make_alternative",
    "make_mixed",
    "_add_multipart",
    "add_related",
    "add_alternative",
    "add_attachment",
    "clear",
    "clear_content",
    "__doc__",
];

/// `EmailMessage.__dict__` in CPython's order.
const EMAIL_MESSAGE_ORDER: [&str; 3] = ["__module__", "set_content", "__doc__"];

/// `tspecials`: characters that force quoting of a parameter value.
const TSPECIALS_PATTERN: &str = r#"[ \(\)<>@,;:\\"/\[\]\?=]"#;

/// The docstring of a native `email.message` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the module functions and class methods (what
/// `inspect.signature` reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("email.message.")?;
    docs::text_signature(function).map(Value::string)
}

/// A class of this module.
fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .attrs
        .get(name)
        .cloned()
        .ok_or_else(|| PyError::runtime(format!("email.message: missing {name}")))
}

/// Put the attributes of `class` in CPython's `__dict__` order.
fn order_class(class: &Value, order: &[&str]) {
    let ValueKind::PyClass(class) = class.kind() else {
        return;
    };
    let mut class = class.borrow_mut();
    for name in order.iter().rev() {
        if let Some(value) = class.attrs.shift_remove(*name) {
            class.attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    class.bump_mutation_version();
}

/// Bind what `Lib/email/message.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    use support::{call, s, tuple};

    // import binascii, re, quopri
    let binascii = interp.load_module("binascii")?;
    let re = interp.load_module("re")?;
    let quopri = interp.load_module("quopri")?;
    // from io import BytesIO, StringIO
    let io = interp.load_module("io")?;
    let bytes_io = interp.get_attr(&io, "BytesIO")?;
    let string_io = interp.get_attr(&io, "StringIO")?;
    // from email import utils, errors
    let utils = interp.load_module("email.utils")?;
    let errors = interp.load_module("email.errors")?;
    // from email._policybase import compat32
    let policybase = interp.load_module("email._policybase")?;
    let compat32 = interp.get_attr(&policybase, "compat32")?;
    // from email import charset as _charset; Charset = _charset.Charset
    let charset_module = interp.load_module("email.charset")?;
    let charset_class = interp.get_attr(&charset_module, "Charset")?;
    // tspecials = re.compile(r'[ \(\)<>@,;:\\"/\[\]\?=]')
    let compile = interp.get_attr(&re, "compile")?;
    let tspecials = call(interp, compile, &[s(TSPECIALS_PATTERN)])?;

    let mimepart = class_of(module, "MIMEPart")?;
    let email_message = class_of(module, "EmailMessage")?;

    // MIMEPart._body_types
    let body_types = Value::list(
        [
            ("text", "plain"),
            ("text", "html"),
            ("multipart", "related"),
            ("multipart", "alternative"),
        ]
        .iter()
        .map(|(a, b)| tuple(vec![s(a), s(b)]))
        .collect(),
    );
    let body_types = crate::builtin_modules::email_parseaddr::support::call_builtin(
        interp,
        "set",
        &[body_types],
    )?;
    if let ValueKind::PyClass(class) = mimepart.kind() {
        class
            .borrow_mut()
            .attrs
            .insert("_body_types".to_string(), body_types);
    }
    order_class(&mimepart, &MIMEPART_ORDER);
    order_class(&email_message, &EMAIL_MESSAGE_ORDER);

    let missing =
        crate::builtin_modules::email_parseaddr::support::call_builtin(interp, "object", &[])?;
    support::install(support::Generation {
        module: Rc::clone(module),
        compat32: compat32.clone(),
        mimepart,
        email_message,
        missing,
    });

    let mut m = module.borrow_mut();
    let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
    for (name, value) in [
        ("__doc__", Value::string(docs::MODULE_DOC)),
        ("__all__", all),
        ("binascii", binascii),
        ("re", re),
        ("quopri", quopri),
        ("BytesIO", bytes_io),
        ("StringIO", string_io),
        ("utils", utils),
        ("errors", errors),
        ("compat32", compat32),
        ("_charset", charset_module),
        ("Charset", charset_class),
        ("SEMISPACE", Value::string("; ")),
        ("tspecials", tspecials),
    ] {
        m.insert_attr(name.to_string(), value);
    }
    let attrs = &mut m.attrs;
    for name in MODULE_ORDER.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("email"),
    }

    fn _splitparam(args) -> Result<Value> {
        params::splitparam_entry(_interp, args)
    }

    fn _formatparam(args) -> Result<Value> {
        params::formatparam_entry(_interp, args)
    }

    fn _parseparam(args) -> Result<Value> {
        params::parseparam_entry(_interp, args)
    }

    fn _unquotevalue(args) -> Result<Value> {
        params::unquotevalue_entry(_interp, args)
    }

    fn _decode_uu(args) -> Result<Value> {
        payload::decode_uu_entry(_interp, args)
    }

    fn decode_b(args) -> Result<Value> {
        payload::decode_b_entry(_interp, args)
    }

    class Message {
        constants {
            "__doc__" => Value::string(docs::MESSAGE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            message::init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            message::dunder_str(_interp, args)
        }

        fn as_string(args) -> Result<Value> {
            message::as_string(_interp, args)
        }

        fn __bytes__(args) -> Result<Value> {
            message::dunder_bytes(_interp, args)
        }

        fn as_bytes(args) -> Result<Value> {
            message::as_bytes(_interp, args)
        }

        fn is_multipart(args) -> Result<Value> {
            message::is_multipart(_interp, args)
        }

        fn set_unixfrom(args) -> Result<Value> {
            message::set_unixfrom(_interp, args)
        }

        fn get_unixfrom(args) -> Result<Value> {
            message::get_unixfrom(_interp, args)
        }

        fn attach(args) -> Result<Value> {
            message::attach(_interp, args)
        }

        fn get_payload(args) -> Result<Value> {
            payload::get_payload(_interp, args)
        }

        fn set_payload(args) -> Result<Value> {
            payload::set_payload(_interp, args)
        }

        fn set_charset(args) -> Result<Value> {
            payload::set_charset(_interp, args)
        }

        fn get_charset(args) -> Result<Value> {
            message::get_charset(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            message::dunder_len(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            message::dunder_getitem(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            message::dunder_setitem(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            message::dunder_delitem(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            message::dunder_contains(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            message::dunder_iter(_interp, args)
        }

        fn keys(args) -> Result<Value> {
            message::keys(_interp, args)
        }

        fn values(args) -> Result<Value> {
            message::values(_interp, args)
        }

        fn items(args) -> Result<Value> {
            message::items(_interp, args)
        }

        fn get(args) -> Result<Value> {
            message::get(_interp, args)
        }

        fn set_raw(args) -> Result<Value> {
            message::set_raw(_interp, args)
        }

        fn raw_items(args) -> Result<Value> {
            message::raw_items(_interp, args)
        }

        fn get_all(args) -> Result<Value> {
            message::get_all(_interp, args)
        }

        fn add_header(args) -> Result<Value> {
            message::add_header(_interp, args)
        }

        fn replace_header(args) -> Result<Value> {
            message::replace_header(_interp, args)
        }

        fn get_content_type(args) -> Result<Value> {
            message::get_content_type(_interp, args)
        }

        fn get_content_maintype(args) -> Result<Value> {
            message::get_content_maintype(_interp, args)
        }

        fn get_content_subtype(args) -> Result<Value> {
            message::get_content_subtype(_interp, args)
        }

        fn get_default_type(args) -> Result<Value> {
            message::get_default_type(_interp, args)
        }

        fn set_default_type(args) -> Result<Value> {
            message::set_default_type(_interp, args)
        }

        fn _get_params_preserve(args) -> Result<Value> {
            message::get_params_preserve(_interp, args)
        }

        fn get_params(args) -> Result<Value> {
            message::get_params(_interp, args)
        }

        fn get_param(args) -> Result<Value> {
            message::get_param(_interp, args)
        }

        fn set_param(args) -> Result<Value> {
            message::set_param(_interp, args)
        }

        fn del_param(args) -> Result<Value> {
            message::del_param(_interp, args)
        }

        fn set_type(args) -> Result<Value> {
            message::set_type(_interp, args)
        }

        fn get_filename(args) -> Result<Value> {
            message::get_filename(_interp, args)
        }

        fn get_boundary(args) -> Result<Value> {
            message::get_boundary(_interp, args)
        }

        fn set_boundary(args) -> Result<Value> {
            message::set_boundary(_interp, args)
        }

        fn get_content_charset(args) -> Result<Value> {
            message::get_content_charset(_interp, args)
        }

        fn get_charsets(args) -> Result<Value> {
            message::get_charsets(_interp, args)
        }

        fn get_content_disposition(args) -> Result<Value> {
            message::get_content_disposition(_interp, args)
        }

        fn walk(args) -> Result<Value> {
            message::walk(_interp, args)
        }
    }

    class MIMEPart : "Message" {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            mimepart::init(_interp, args)
        }

        fn as_string(args) -> Result<Value> {
            mimepart::as_string(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            mimepart::dunder_str(_interp, args)
        }

        fn is_attachment(args) -> Result<Value> {
            mimepart::is_attachment(_interp, args)
        }

        fn _find_body(args) -> Result<Value> {
            mimepart::find_body(_interp, args)
        }

        fn get_body(args) -> Result<Value> {
            mimepart::get_body(_interp, args)
        }

        fn iter_attachments(args) -> Result<Value> {
            mimepart::iter_attachments(_interp, args)
        }

        fn iter_parts(args) -> Result<Value> {
            mimepart::iter_parts(_interp, args)
        }

        fn get_content(args) -> Result<Value> {
            mimepart::get_content(_interp, args)
        }

        fn set_content(args) -> Result<Value> {
            mimepart::set_content(_interp, args)
        }

        fn _make_multipart(args) -> Result<Value> {
            mimepart::make_multipart(_interp, args)
        }

        fn make_related(args) -> Result<Value> {
            mimepart::make_related(_interp, args)
        }

        fn make_alternative(args) -> Result<Value> {
            mimepart::make_alternative(_interp, args)
        }

        fn make_mixed(args) -> Result<Value> {
            mimepart::make_mixed(_interp, args)
        }

        fn _add_multipart(args) -> Result<Value> {
            mimepart::add_multipart(_interp, args)
        }

        fn add_related(args) -> Result<Value> {
            mimepart::add_related(_interp, args)
        }

        fn add_alternative(args) -> Result<Value> {
            mimepart::add_alternative(_interp, args)
        }

        fn add_attachment(args) -> Result<Value> {
            mimepart::add_attachment(_interp, args)
        }

        fn clear(args) -> Result<Value> {
            mimepart::clear(_interp, args)
        }

        fn clear_content(args) -> Result<Value> {
            mimepart::clear_content(_interp, args)
        }
    }

    class EmailMessage : "MIMEPart" {
        constants {
            "__doc__" => Value::none(),
        }

        fn set_content(args) -> Result<Value> {
            mimepart::email_set_content(_interp, args)
        }
    }
}
