// `email._parseaddr` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/_parseaddr.py` (issue #3610); no Python source is injected.
//
// The surface is the source's: `__all__`, the `time` / `calendar` imports,
// `SPACE`, `EMPTYSTRING`, `COMMASPACE`, `_monthnames`, `_daynames`,
// `_timezones`, `parsedate_tz`, `_parsedate_tz`, `parsedate`, `mktime_tz`,
// `quote`, and the `AddrlistClass` / `AddressList` address parsers, with
// CPython's docstrings and namespace order.  `email.utils` re-exports
// `quote`, `mktime_tz`, `parsedate`, `parsedate_tz`, `_parsedate_tz` and
// `AddressList` (as `_AddressList`) from here, as in CPython.
//
// The parser methods keep the instance state of the source (`self.field`,
// `self.pos`, `self.commentlist`, ...) and call each other through `self`
// when a subclass or the instance overrides one of them.
//
// Layout of `bodies/email_parseaddr/`: `dates` (date parsing), `addrlist`
// (the address parsers), `support` (Python operations shared with
// `email.utils`), `docs` (CPython's docstrings), `tests` (Rust unit tests).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/_parseaddr.py>

#[path = "email_parseaddr/addrlist.rs"]
mod addrlist;
#[path = "email_parseaddr/dates.rs"]
mod dates;
#[path = "email_parseaddr/docs.rs"]
mod docs;
#[path = "email_parseaddr/support.rs"]
pub(crate) mod support;
#[cfg(test)]
#[path = "email_parseaddr/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

use addrlist::M;
use support::{Sig, bind, method, s, sig, text_of};

pub(crate) use dates::parsedate_tz_list;

/// `__all__`.
const ALL: [&str; 4] = ["mktime_tz", "parsedate", "parsedate_tz", "quote"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 17] = [
    "__doc__",
    "__all__",
    "time",
    "calendar",
    "SPACE",
    "EMPTYSTRING",
    "COMMASPACE",
    "_monthnames",
    "_daynames",
    "_timezones",
    "parsedate_tz",
    "_parsedate_tz",
    "parsedate",
    "mktime_tz",
    "quote",
    "AddrlistClass",
    "AddressList",
];

const PARSEDATE_TZ: Sig = sig("parsedate_tz", &["data"], 0);
const PRIVATE_PARSEDATE_TZ: Sig = sig("_parsedate_tz", &["data"], 0);
const PARSEDATE: Sig = sig("parsedate", &["data"], 0);
const MKTIME_TZ: Sig = sig("mktime_tz", &["data"], 0);
const QUOTE: Sig = sig("quote", &["str"], 0);

/// The docstring of a native `email._parseaddr` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the module functions (what `inspect.signature`
/// reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let text = match registry_key.strip_prefix("email._parseaddr.")? {
        "parsedate_tz" | "_parsedate_tz" | "parsedate" | "mktime_tz" => "(data)",
        "quote" => "(str)",
        _ => return None,
    };
    Some(s(text))
}

/// `quote(str)`: turn backslash and double quote characters into quoted
/// pairs.
pub(crate) fn quote_value(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(text) = text_of(value) {
        return Ok(s(&support::quote_text(&text)));
    }
    // str.replace('\\', '\\\\').replace('"', '\\"') on whatever it is.
    let step = method(interp, value, "replace", &[s("\\"), s("\\\\")])?;
    method(interp, &step, "replace", &[s("\""), s("\\\"")])
}

fn class_of(
    module: &Rc<RefCell<PyModule>>,
    name: &str,
) -> Option<Rc<RefCell<crate::value::PyClass>>> {
    let value = module.borrow().get_attr_value(name)?;
    match value.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}

fn timezones_dict() -> Value {
    let mut d = PyDict::default();
    for (name, offset) in dates::TIMEZONES {
        d.insert(PyKey::str_from(name), Value::int(offset));
    }
    Value::dict(d)
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(|item| s(item)).collect())
}

/// Bind what `Lib/email/_parseaddr.py` gets from its imports and
/// module-level statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import time, calendar
    let time = interp.load_module("time")?;
    let calendar = interp.load_module("calendar")?;

    let addrlist_class = class_of(module, "AddrlistClass");
    let address_list = class_of(module, "AddressList");
    if let (Some(addrlist_class), Some(address_list)) = (&addrlist_class, &address_list) {
        addrlist_class
            .borrow_mut()
            .attrs
            .insert("__doc__".to_string(), s(docs::ADDRLISTCLASS_DOC));
        address_list
            .borrow_mut()
            .attrs
            .insert("__doc__".to_string(), s(docs::ADDRESSLIST_DOC));
        addrlist::install(addrlist_class, address_list);
    }

    let mut m = module.borrow_mut();
    for (name, value) in [
        ("__doc__", s(docs::MODULE_DOC)),
        ("__all__", str_list(&ALL)),
        ("time", time),
        ("calendar", calendar),
        ("SPACE", s(" ")),
        ("EMPTYSTRING", s("")),
        ("COMMASPACE", s(", ")),
        ("_monthnames", str_list(&dates::MONTHNAMES)),
        ("_daynames", str_list(&dates::DAYNAMES)),
        ("_timezones", timezones_dict()),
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

fn data_arg(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(sig, args)?;
    Ok(b.req(0))
}

pyrust_module! {
    fn parsedate_tz(args) -> Result<Value> {
        let data = data_arg(&PARSEDATE_TZ, args)?;
        dates::parsedate_tz(_interp, &data)
    }

    fn _parsedate_tz(args) -> Result<Value> {
        let data = data_arg(&PRIVATE_PARSEDATE_TZ, args)?;
        Ok(dates::parsedate_tz_list(_interp, &data)?.unwrap_or_else(Value::none))
    }

    fn parsedate(args) -> Result<Value> {
        let data = data_arg(&PARSEDATE, args)?;
        dates::parsedate(_interp, &data)
    }

    fn mktime_tz(args) -> Result<Value> {
        let data = data_arg(&MKTIME_TZ, args)?;
        dates::mktime_tz(_interp, &data)
    }

    fn quote(args) -> Result<Value> {
        let value = data_arg(&QUOTE, args)?;
        quote_value(_interp, &value)
    }

    class AddrlistClass {
        fn __init__(args) -> Result<Value> {
            addrlist::init(_interp, args)
        }

        fn gotonext(args) -> Result<Value> {
            addrlist::entry(_interp, M::Gotonext, args)
        }

        fn getaddrlist(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getaddrlist, args)
        }

        fn getaddress(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getaddress, args)
        }

        fn getrouteaddr(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getrouteaddr, args)
        }

        fn getaddrspec(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getaddrspec, args)
        }

        fn getdomain(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getdomain, args)
        }

        fn getdelimited(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getdelimited, args)
        }

        fn getquote(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getquote, args)
        }

        fn getcomment(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getcomment, args)
        }

        fn getdomainliteral(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getdomainliteral, args)
        }

        fn getatom(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getatom, args)
        }

        fn getphraselist(args) -> Result<Value> {
            addrlist::entry(_interp, M::Getphraselist, args)
        }
    }

    class AddressList : "AddrlistClass" {
        fn __init__(args) -> Result<Value> {
            addrlist::al_init(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            addrlist::al_len(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            addrlist::al_add(_interp, args)
        }

        fn __iadd__(args) -> Result<Value> {
            addrlist::al_iadd(_interp, args)
        }

        fn __sub__(args) -> Result<Value> {
            addrlist::al_sub(_interp, args)
        }

        fn __isub__(args) -> Result<Value> {
            addrlist::al_isub(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            addrlist::al_getitem(_interp, args)
        }
    }
}
