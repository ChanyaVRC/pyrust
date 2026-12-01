// `email.parser` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/parser.py` (issues #3211, #3621); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`StringIO`,
// `TextIOWrapper`, `FeedParser`, `BytesFeedParser`, `compat32`) and the
// classes `Parser`, `HeaderParser`, `BytesParser` and `BytesHeaderParser`,
// with CPython's docstrings, signatures (`__text_signature__`) and namespace
// order.  As in the source, the methods read `FeedParser`, `StringIO`,
// `TextIOWrapper` and `Parser` through the module namespace at call time and
// every `self.<method>(...)` is a real attribute lookup, so Python
// subclasses work unchanged.
//
// Layout of `bodies/email_parser/`: `docs` (CPython's docstrings and
// signatures).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/parser.py>

#[path = "email_parser/docs.rs"]
mod docs;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::{call, call_kw, method, truthy};
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_general, sig_star_kw};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 6] = [
    "Parser",
    "HeaderParser",
    "BytesParser",
    "BytesHeaderParser",
    "FeedParser",
    "BytesFeedParser",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 12] = [
    "__doc__",
    "__package__",
    "__all__",
    "StringIO",
    "TextIOWrapper",
    "FeedParser",
    "BytesFeedParser",
    "compat32",
    "Parser",
    "HeaderParser",
    "BytesParser",
    "BytesHeaderParser",
];

/// `Parser.__dict__` in CPython's order.
const PARSER_ORDER: [&str; 5] = ["__module__", "__init__", "parse", "parsestr", "__doc__"];

/// `HeaderParser.__dict__` in CPython's order.
const HEADER_PARSER_ORDER: [&str; 4] = ["__module__", "parse", "parsestr", "__doc__"];

/// `BytesParser.__dict__` in CPython's order.
const BYTES_PARSER_ORDER: [&str; 5] = ["__module__", "__init__", "parse", "parsebytes", "__doc__"];

/// `BytesHeaderParser.__dict__` in CPython's order.
const BYTES_HEADER_PARSER_ORDER: [&str; 4] = ["__module__", "parse", "parsebytes", "__doc__"];

/// `def __init__(self, _class=None, *, policy=compat32)`.
const PARSER_INIT: Sig = sig_general(
    "Parser.__init__",
    &["self", "_class"],
    1,
    false,
    &["policy"],
    false,
);
/// `def parse(self, fp, headersonly=False)`.
const PARSER_PARSE: Sig = sig("Parser.parse", &["self", "fp", "headersonly"], 1);
/// `def parsestr(self, text, headersonly=False)`.
const PARSER_PARSESTR: Sig = sig("Parser.parsestr", &["self", "text", "headersonly"], 1);
/// `def parse(self, fp, headersonly=True)`.
const HEADER_PARSE: Sig = sig("HeaderParser.parse", &["self", "fp", "headersonly"], 1);
/// `def parsestr(self, text, headersonly=True)`.
const HEADER_PARSESTR: Sig = sig("HeaderParser.parsestr", &["self", "text", "headersonly"], 1);
/// `def __init__(self, *args, **kw)`.
const BYTES_INIT: Sig = sig_star_kw("BytesParser.__init__", &["self"], 0);
/// `def parse(self, fp, headersonly=False)`.
const BYTES_PARSE: Sig = sig("BytesParser.parse", &["self", "fp", "headersonly"], 1);
/// `def parsebytes(self, text, headersonly=False)`.
const BYTES_PARSEBYTES: Sig = sig(
    "BytesParser.parsebytes",
    &["self", "text", "headersonly"],
    1,
);
/// `def parse(self, fp, headersonly=True)`.
const BYTES_HEADER_PARSE: Sig = sig("BytesHeaderParser.parse", &["self", "fp", "headersonly"], 1);
/// `def parsebytes(self, text, headersonly=True)`.
const BYTES_HEADER_PARSEBYTES: Sig = sig(
    "BytesHeaderParser.parsebytes",
    &["self", "text", "headersonly"],
    1,
);

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `FeedParser`, `StringIO`, `TextIOWrapper` and `Parser` through its
//     module namespace at call time, and `Parser.__init__` keeps the
//     `compat32` default it was defined with.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module and the policy default only, no user
//     data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

/// What the native methods of the most recently imported `email.parser`
/// module share.
struct Generation {
    /// The module namespace: the source's globals.
    module: Rc<RefCell<PyModule>>,
    /// The `compat32` object `Parser.__init__` captured as its default.
    compat32: Value,
}

/// The current module generation.
fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email.parser: module is not initialised".into()))
}

/// A global of the `email.parser` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let value = generation()?.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// The docstring of a native `email.parser` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the class methods (what `inspect.signature`
/// reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("email.parser.")?;
    docs::text_signature(function).map(Value::string)
}

/// Put the attributes of `class` in CPython's `__dict__` order.
fn order_class(module: &Rc<RefCell<PyModule>>, name: &str, order: &[&str]) {
    let Some(class) = module.borrow().attrs.get(name).cloned() else {
        return;
    };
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

/// Bind what `Lib/email/parser.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // from io import StringIO, TextIOWrapper
    let io = interp.load_module("io")?;
    let string_io = interp.get_attr(&io, "StringIO")?;
    let text_io_wrapper = match interp.get_attr(&io, "TextIOWrapper") {
        Ok(cls) => cls,
        Err(_) => Value::py_class(crate::builtin_modules::bz2::detached_text_io_wrapper_class(
            interp,
        )?),
    };
    // from email.feedparser import FeedParser, BytesFeedParser
    let feedparser = interp.load_module("email.feedparser")?;
    let feed_parser = interp.get_attr(&feedparser, "FeedParser")?;
    let bytes_feed_parser = interp.get_attr(&feedparser, "BytesFeedParser")?;
    // from email._policybase import compat32
    let policybase = interp.load_module("email._policybase")?;
    let compat32 = interp.get_attr(&policybase, "compat32")?;

    for (name, order) in [
        ("Parser", &PARSER_ORDER[..]),
        ("HeaderParser", &HEADER_PARSER_ORDER[..]),
        ("BytesParser", &BYTES_PARSER_ORDER[..]),
        ("BytesHeaderParser", &BYTES_HEADER_PARSER_ORDER[..]),
    ] {
        order_class(module, name, order);
    }

    STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(Generation {
            module: Rc::clone(module),
            compat32: compat32.clone(),
        }));
    });

    let mut m = module.borrow_mut();
    let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
    for (name, value) in [
        ("__doc__", Value::string(docs::MODULE_DOC)),
        ("__all__", all),
        ("StringIO", string_io),
        ("TextIOWrapper", text_io_wrapper),
        ("FeedParser", feed_parser),
        ("BytesFeedParser", bytes_feed_parser),
        ("compat32", compat32),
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

/// `Parser(*args, **kw)` through the module global.
fn call_parser(interp: &mut Interpreter, pos: &[Value], kw: &[(String, Value)]) -> Result<Value> {
    let parser = global("Parser")?;
    let kw: Vec<(&str, Value)> = kw.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    call_kw(interp, parser, pos, &kw)
}

/// `Parser.__init__(self, _class=None, *, policy=compat32)`.
fn parser_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PARSER_INIT, args)?;
    let this = b.req(0);
    let class = b.or_none(1);
    // The default is the `compat32` object of the definition time.
    let generation = generation()?;
    let policy = b.or(2, || generation.compat32.clone());
    interp.assign_attr(this.clone(), "_class", class)?;
    interp.assign_attr(this, "policy", policy)?;
    Ok(Value::none())
}

/// `Parser.parse(self, fp, headersonly=False)`.
fn parser_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PARSER_PARSE, args)?;
    let this = b.req(0);
    let fp = b.req(1);
    let headersonly = b.or(2, || Value::bool_(false));
    // feedparser = FeedParser(self._class, policy=self.policy)
    let feed_parser = global("FeedParser")?;
    let class = interp.get_attr(&this, "_class")?;
    let policy = interp.get_attr(&this, "policy")?;
    let feedparser = call_kw(interp, feed_parser, &[class], &[("policy", policy)])?;
    // if headersonly: feedparser._set_headersonly()
    if truthy(interp, &headersonly)? {
        method(interp, &feedparser, "_set_headersonly", &[])?;
    }
    // while data := fp.read(8192): feedparser.feed(data)
    loop {
        let data = method(interp, &fp, "read", &[Value::int(8192)])?;
        if !truthy(interp, &data)? {
            break;
        }
        method(interp, &feedparser, "feed", &[data])?;
    }
    method(interp, &feedparser, "close", &[])
}

/// `Parser.parsestr(self, text, headersonly=False)`.
fn parser_parsestr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PARSER_PARSESTR, args)?;
    let this = b.req(0);
    let text = b.req(1);
    let headersonly = b.or(2, || Value::bool_(false));
    // return self.parse(StringIO(text), headersonly=headersonly)
    let string_io = global("StringIO")?;
    let fp = call(interp, string_io, &[text])?;
    let parse = interp.get_attr(&this, "parse")?;
    call_kw(interp, parse, &[fp], &[("headersonly", headersonly)])
}

/// `HeaderParser.parse(self, fp, headersonly=True)`.
fn header_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_PARSE, args)?;
    let this = b.req(0);
    let fp = b.req(1);
    let _ = b.or(2, || Value::bool_(true));
    // return Parser.parse(self, fp, True)
    let parser = global("Parser")?;
    let parse = interp.get_attr(&parser, "parse")?;
    call(interp, parse, &[this, fp, Value::bool_(true)])
}

/// `HeaderParser.parsestr(self, text, headersonly=True)`.
fn header_parsestr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_PARSESTR, args)?;
    let this = b.req(0);
    let text = b.req(1);
    let _ = b.or(2, || Value::bool_(true));
    // return Parser.parsestr(self, text, True)
    let parser = global("Parser")?;
    let parsestr = interp.get_attr(&parser, "parsestr")?;
    call(interp, parsestr, &[this, text, Value::bool_(true)])
}

/// `BytesParser.__init__(self, *args, **kw)`.
fn bytes_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BYTES_INIT, args)?;
    let this = b.req(0);
    // self.parser = Parser(*args, **kw)
    let parser = call_parser(interp, &b.var_pos, &b.var_kw)?;
    interp.assign_attr(this, "parser", parser)?;
    Ok(Value::none())
}

/// `BytesParser.parse(self, fp, headersonly=False)`.
fn bytes_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BYTES_PARSE, args)?;
    let this = b.req(0);
    let fp = b.req(1);
    let headersonly = b.or(2, || Value::bool_(false));
    // fp = TextIOWrapper(fp, encoding='ascii', errors='surrogateescape')
    let wrapper = global("TextIOWrapper")?;
    let fp = call_kw(
        interp,
        wrapper,
        &[fp],
        &[
            ("encoding", Value::string("ascii")),
            ("errors", Value::string("surrogateescape")),
        ],
    )?;
    // try: return self.parser.parse(fp, headersonly)
    // finally: fp.detach()
    let result = (|| {
        let parser = interp.get_attr(&this, "parser")?;
        method(interp, &parser, "parse", &[fp.clone(), headersonly])
    })();
    method(interp, &fp, "detach", &[])?;
    result
}

/// `BytesParser.parsebytes(self, text, headersonly=False)`.
fn bytes_parsebytes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BYTES_PARSEBYTES, args)?;
    let this = b.req(0);
    let text = b.req(1);
    let headersonly = b.or(2, || Value::bool_(false));
    // text = text.decode('ASCII', errors='surrogateescape')
    let decode = interp.get_attr(&text, "decode")?;
    let text = call_kw(
        interp,
        decode,
        &[Value::string("ASCII")],
        &[("errors", Value::string("surrogateescape"))],
    )?;
    // return self.parser.parsestr(text, headersonly)
    let parser = interp.get_attr(&this, "parser")?;
    method(interp, &parser, "parsestr", &[text, headersonly])
}

/// `BytesHeaderParser.parse(self, fp, headersonly=True)`.
fn bytes_header_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BYTES_HEADER_PARSE, args)?;
    let this = b.req(0);
    let fp = b.req(1);
    let _ = b.or(2, || Value::bool_(true));
    // return BytesParser.parse(self, fp, headersonly=True)
    let parser = global("BytesParser")?;
    let parse = interp.get_attr(&parser, "parse")?;
    call_kw(
        interp,
        parse,
        &[this, fp],
        &[("headersonly", Value::bool_(true))],
    )
}

/// `BytesHeaderParser.parsebytes(self, text, headersonly=True)`.
fn bytes_header_parsebytes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BYTES_HEADER_PARSEBYTES, args)?;
    let this = b.req(0);
    let text = b.req(1);
    let _ = b.or(2, || Value::bool_(true));
    // return BytesParser.parsebytes(self, text, headersonly=True)
    let parser = global("BytesParser")?;
    let parsebytes = interp.get_attr(&parser, "parsebytes")?;
    call_kw(
        interp,
        parsebytes,
        &[this, text],
        &[("headersonly", Value::bool_(true))],
    )
}

pyrust_module! {
    constants {
        "__package__" => Value::string("email"),
    }

    class Parser {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            parser_init(_interp, args)
        }

        fn parse(args) -> Result<Value> {
            parser_parse(_interp, args)
        }

        fn parsestr(args) -> Result<Value> {
            parser_parsestr(_interp, args)
        }
    }

    class HeaderParser : "Parser" {
        constants {
            "__doc__" => Value::none(),
        }

        fn parse(args) -> Result<Value> {
            header_parse(_interp, args)
        }

        fn parsestr(args) -> Result<Value> {
            header_parsestr(_interp, args)
        }
    }

    class BytesParser {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            bytes_init(_interp, args)
        }

        fn parse(args) -> Result<Value> {
            bytes_parse(_interp, args)
        }

        fn parsebytes(args) -> Result<Value> {
            bytes_parsebytes(_interp, args)
        }
    }

    class BytesHeaderParser : "BytesParser" {
        constants {
            "__doc__" => Value::none(),
        }

        fn parse(args) -> Result<Value> {
            bytes_header_parse(_interp, args)
        }

        fn parsebytes(args) -> Result<Value> {
            bytes_header_parsebytes(_interp, args)
        }
    }
}
