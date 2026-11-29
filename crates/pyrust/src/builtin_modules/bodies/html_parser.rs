// `html.parser` module — 100% native Rust port of CPython 3.12.3's
// `Lib/html/parser.py` (issues #3149, #3524); no Python source is injected.
//
// `HTMLParser` derives from the native `_markupbase.ParserBase` (see
// `_markupbase.rs`; both classes are implemented in `html_parser/`).  The
// port mirrors the CPython source line by line and keeps its late-bound
// structure:
//
// * every `self.<method>(...)` goes back through `self`, running the native
//   method directly while no subclass or instance attribute shadows it
//   (`html_parser/dispatch.rs`), so overriding any handler, `parse_*`,
//   `updatepos`, `set_cdata_mode`, `goahead`, ... behaves as in CPython;
// * the parser state is the instance attributes the source uses, read and
//   written where the source does, and positions are the code-point ints it
//   passes around (`html_parser/text.rs`);
// * the module's regular expressions are still compiled (they are module
//   globals, and `self.interesting` holds one), but the parser matches them
//   with native scanners that reproduce `re`'s spans exactly
//   (`html_parser/scan.rs`) instead of running pyrust's pure-Python `re`;
// * `unescape` is the native `html.unescape`, read through the module global.
//
// Reference: <https://docs.python.org/3.12/library/html.parser.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, Value, ValueKind};

#[path = "html_parser/dispatch.rs"]
pub(crate) mod dispatch;
#[path = "html_parser/docs.rs"]
pub(crate) mod docs;
#[path = "html_parser/markup.rs"]
pub(crate) mod markup;
#[path = "html_parser/parser.rs"]
mod parser;
#[path = "html_parser/scan.rs"]
mod scan;
#[path = "html_parser/support.rs"]
mod support;
#[path = "html_parser/text.rs"]
mod text;

use dispatch::Id;

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

pub(crate) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_INIT: Sig = Sig {
    qualname: "HTMLParser.__init__",
    params: &["self"],
    defaults: 0,
    kwonly: &["convert_charrefs"],
    var_kw: false,
};

const SELF: &[&str] = &["self"];
const SELF_I: &[&str] = &["self", "i"];
const SELF_I_REPORT: &[&str] = &["self", "i", "report"];
const SELF_DATA: &[&str] = &["self", "data"];
const SELF_TAG_ATTRS: &[&str] = &["self", "tag", "attrs"];
const SELF_NAME: &[&str] = &["self", "name"];

/// `(method, signature)` of every `HTMLParser` method but `__init__`.
const SIGS: &[(Id, Sig)] = &[
    (Id::Reset, sig("HTMLParser.reset", SELF, 0)),
    (Id::Feed, sig("HTMLParser.feed", SELF_DATA, 0)),
    (Id::Close, sig("HTMLParser.close", SELF, 0)),
    (
        Id::GetStarttagText,
        sig("HTMLParser.get_starttag_text", SELF, 0),
    ),
    (
        Id::SetCdataMode,
        sig("HTMLParser.set_cdata_mode", &["self", "elem"], 0),
    ),
    (
        Id::ClearCdataMode,
        sig("HTMLParser.clear_cdata_mode", SELF, 0),
    ),
    (Id::Goahead, sig("HTMLParser.goahead", &["self", "end"], 0)),
    (
        Id::ParseHtmlDeclaration,
        sig("HTMLParser.parse_html_declaration", SELF_I, 0),
    ),
    (
        Id::ParseBogusComment,
        sig("HTMLParser.parse_bogus_comment", SELF_I_REPORT, 1),
    ),
    (Id::ParsePi, sig("HTMLParser.parse_pi", SELF_I, 0)),
    (
        Id::ParseStarttag,
        sig("HTMLParser.parse_starttag", SELF_I, 0),
    ),
    (
        Id::CheckForWholeStartTag,
        sig("HTMLParser.check_for_whole_start_tag", SELF_I, 0),
    ),
    (Id::ParseEndtag, sig("HTMLParser.parse_endtag", SELF_I, 0)),
    (
        Id::HandleStartendtag,
        sig("HTMLParser.handle_startendtag", SELF_TAG_ATTRS, 0),
    ),
    (
        Id::HandleStarttag,
        sig("HTMLParser.handle_starttag", SELF_TAG_ATTRS, 0),
    ),
    (
        Id::HandleEndtag,
        sig("HTMLParser.handle_endtag", &["self", "tag"], 0),
    ),
    (
        Id::HandleCharref,
        sig("HTMLParser.handle_charref", SELF_NAME, 0),
    ),
    (
        Id::HandleEntityref,
        sig("HTMLParser.handle_entityref", SELF_NAME, 0),
    ),
    (Id::HandleData, sig("HTMLParser.handle_data", SELF_DATA, 0)),
    (
        Id::HandleComment,
        sig("HTMLParser.handle_comment", SELF_DATA, 0),
    ),
    (
        Id::HandleDecl,
        sig("HTMLParser.handle_decl", &["self", "decl"], 0),
    ),
    (Id::HandlePi, sig("HTMLParser.handle_pi", SELF_DATA, 0)),
    (
        Id::UnknownDecl,
        sig("HTMLParser.unknown_decl", SELF_DATA, 0),
    ),
];

fn sig_of(table: &'static [(Id, Sig)], id: Id) -> &'static Sig {
    &table
        .iter()
        .find(|(entry, _)| *entry == id)
        .expect("every native method has a signature")
        .1
}

/// A native method called from Python: bind the arguments the way a Python
/// `def` would, then run it with `self` and the positional values passed
/// (omitted defaults are filled in by `run_native`).
pub(crate) fn method_entry(
    interp: &mut Interpreter,
    table: &'static [(Id, Sig)],
    id: Id,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let sig = sig_of(table, id);
    let mut b = bind(sig, args)?;
    let this = b.take_or_none(0);
    let rest: Vec<Value> = (1..sig.params.len()).filter_map(|k| b.take(k)).collect();
    markup::run_native(interp, &this, id, &rest)
}

fn entry(interp: &mut Interpreter, id: Id, args: &[ExpandedCallArg]) -> Result<Value> {
    method_entry(interp, SIGS, id, args)
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

/// The module's regular expressions: `(name, pattern, re.VERBOSE)`,
/// character for character as in CPython 3.12.3.
const PATTERNS: &[(&str, &str, bool)] = &[
    ("interesting_normal", "[&<]", false),
    ("incomplete", "&[a-zA-Z#]", false),
    ("entityref", "&([a-zA-Z][-.a-zA-Z0-9]*)[^a-zA-Z0-9]", false),
    (
        "charref",
        "&#(?:[0-9]+|[xX][0-9a-fA-F]+)[^0-9a-fA-F]",
        false,
    ),
    ("starttagopen", "<[a-zA-Z]", false),
    ("piclose", ">", false),
    ("commentclose", "--\\s*>", false),
    (
        "tagfind_tolerant",
        "([a-zA-Z][^\\t\\n\\r\\f />\\x00]*)(?:\\s|/(?!>))*",
        false,
    ),
    (
        "attrfind_tolerant",
        "((?<=[\\'\"\\s/])[^\\s/>][^\\s/=>]*)(\\s*=+\\s*(\\'[^\\']*\\'|\"[^\"]*\"|(?![\\'\"])[^>\\s]*))?(?:\\s|/(?!>))*",
        false,
    ),
    (
        "locatestarttagend_tolerant",
        "\n  <[a-zA-Z][^\\t\\n\\r\\f />\\x00]*       # tag name\n  (?:[\\s/]*                          # optional whitespace before attribute name\n    (?:(?<=['\"\\s/])[^\\s/>][^\\s/=>]*  # attribute name\n      (?:\\s*=+\\s*                    # value indicator\n        (?:'[^']*'                   # LITA-enclosed value\n          |\"[^\"]*\"                   # LIT-enclosed value\n          |(?!['\"])[^>\\s]*           # bare value\n         )\n        \\s*                          # possibly followed by a space\n       )?(?:\\s|/(?!>))*\n     )*\n   )?\n  \\s*                                # trailing whitespace\n",
        true,
    ),
    ("endendtag", ">", false),
    ("endtagfind", "</\\s*([a-zA-Z][-.a-zA-Z0-9:_]*)\\s*>", false),
];

/// `HTMLParser.__dict__` order of CPython (after `__module__` / `__doc__`).
const CLASS_ORDER: &[&str] = &[
    "CDATA_CONTENT_ELEMENTS",
    "__init__",
    "reset",
    "feed",
    "close",
    parser::STARTTAG_TEXT,
    "get_starttag_text",
    "set_cdata_mode",
    "clear_cdata_mode",
    "goahead",
    "parse_html_declaration",
    "parse_bogus_comment",
    "parse_pi",
    "parse_starttag",
    "check_for_whole_start_tag",
    "parse_endtag",
    "handle_startendtag",
    "handle_starttag",
    "handle_endtag",
    "handle_charref",
    "handle_entityref",
    "handle_data",
    "handle_comment",
    "handle_decl",
    "handle_pi",
    "unknown_decl",
];

/// The docstring of a native `html.parser` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::html_parser_doc(registry_key)
}

pub(crate) fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "html.parser: {name} is not a class"
        ))),
    }
}

/// Move `order`'s names, in that order, behind every other entry.
pub(crate) fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.insert((*name).to_string(), value);
        }
    }
}

/// `re.compile(pattern[, re.VERBOSE])`.
pub(crate) fn compile(
    interp: &mut Interpreter,
    re: &Value,
    pattern: &str,
    verbose: bool,
) -> Result<Value> {
    let compile = interp.get_attr(re, "compile")?;
    let mut pos = vec![Value::string(pattern)];
    if verbose {
        pos.push(interp.get_attr(re, "VERBOSE")?);
    }
    support::call(interp, compile, &pos)
}

/// Bind what `Lib/html/parser.py` gets from its imports and module-level
/// assignments (`re`, `_markupbase`, `unescape`, the compiled patterns),
/// derive `HTMLParser` from `_markupbase.ParserBase`, put the namespaces in
/// CPython's order and record the native methods for `self.<method>`
/// resolution.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import re
    // import _markupbase
    // from html import unescape
    let re = interp.load_module("re")?;
    let markupbase = interp.load_module("_markupbase")?;
    let html = interp.load_module("html")?;
    let unescape = interp.get_attr(&html, "unescape")?;
    let mut globals = vec![
        ("re", re.clone()),
        ("_markupbase", markupbase.clone()),
        ("unescape", unescape.clone()),
    ];
    for (name, pattern, verbose) in PATTERNS {
        globals.push((name, compile(interp, &re, pattern, *verbose)?));
    }
    let interesting_normal = globals[3].1.clone();

    // class HTMLParser(_markupbase.ParserBase)
    let class = class_of(module, "HTMLParser")?;
    let ValueKind::PyModule(markupbase_module) = markupbase.kind() else {
        return Err(PyError::runtime(
            "html.parser: _markupbase is not a module".to_string(),
        ));
    };
    let base = class_of(markupbase_module, "ParserBase")?;
    crate::builtin_modules::macros::link_class_bases(&class, vec![base]);
    reorder(&mut class.borrow_mut().attrs, CLASS_ORDER);
    class.borrow().bump_mutation_version();

    {
        let mut module = module.borrow_mut();
        for (name, value) in globals {
            module.insert_attr(name.to_string(), value);
        }
        let mut order = vec!["re", "_markupbase", "unescape", "__all__"];
        order.extend(PATTERNS.iter().map(|(name, _, _)| *name));
        order.push("HTMLParser");
        reorder(&mut module.attrs, &order);
    }
    dispatch::register_html_parser(class, Rc::clone(module), interesting_normal, unescape);
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::HTML_PARSER_DOC),
        "__all__" => Value::list(vec![Value::string("HTMLParser")]),
    }

    class HTMLParser {
        constants {
            "__doc__" => Value::string(docs::HTML_PARSER_CLASS_DOC),
            "CDATA_CONTENT_ELEMENTS" => Value::tuple(vec![Value::string("script"), Value::string("style")]),
            "_HTMLParser__starttag_text" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_INIT, args)?;
            let this = b.take_or_none(0);
            let convert_charrefs = b.take_or(1, || Value::bool_(true));
            markup::run_native(_interp, &this, Id::Init, &[convert_charrefs])
        }

        fn reset(args) -> Result<Value> {
            entry(_interp, Id::Reset, args)
        }

        fn feed(args) -> Result<Value> {
            entry(_interp, Id::Feed, args)
        }

        fn close(args) -> Result<Value> {
            entry(_interp, Id::Close, args)
        }

        fn get_starttag_text(args) -> Result<Value> {
            entry(_interp, Id::GetStarttagText, args)
        }

        fn set_cdata_mode(args) -> Result<Value> {
            entry(_interp, Id::SetCdataMode, args)
        }

        fn clear_cdata_mode(args) -> Result<Value> {
            entry(_interp, Id::ClearCdataMode, args)
        }

        fn goahead(args) -> Result<Value> {
            entry(_interp, Id::Goahead, args)
        }

        fn parse_html_declaration(args) -> Result<Value> {
            entry(_interp, Id::ParseHtmlDeclaration, args)
        }

        fn parse_bogus_comment(args) -> Result<Value> {
            entry(_interp, Id::ParseBogusComment, args)
        }

        fn parse_pi(args) -> Result<Value> {
            entry(_interp, Id::ParsePi, args)
        }

        fn parse_starttag(args) -> Result<Value> {
            entry(_interp, Id::ParseStarttag, args)
        }

        fn check_for_whole_start_tag(args) -> Result<Value> {
            entry(_interp, Id::CheckForWholeStartTag, args)
        }

        fn parse_endtag(args) -> Result<Value> {
            entry(_interp, Id::ParseEndtag, args)
        }

        fn handle_startendtag(args) -> Result<Value> {
            entry(_interp, Id::HandleStartendtag, args)
        }

        fn handle_starttag(args) -> Result<Value> {
            entry(_interp, Id::HandleStarttag, args)
        }

        fn handle_endtag(args) -> Result<Value> {
            entry(_interp, Id::HandleEndtag, args)
        }

        fn handle_charref(args) -> Result<Value> {
            entry(_interp, Id::HandleCharref, args)
        }

        fn handle_entityref(args) -> Result<Value> {
            entry(_interp, Id::HandleEntityref, args)
        }

        fn handle_data(args) -> Result<Value> {
            entry(_interp, Id::HandleData, args)
        }

        fn handle_comment(args) -> Result<Value> {
            entry(_interp, Id::HandleComment, args)
        }

        fn handle_decl(args) -> Result<Value> {
            entry(_interp, Id::HandleDecl, args)
        }

        fn handle_pi(args) -> Result<Value> {
            entry(_interp, Id::HandlePi, args)
        }

        fn unknown_decl(args) -> Result<Value> {
            entry(_interp, Id::UnknownDecl, args)
        }
    }
}
