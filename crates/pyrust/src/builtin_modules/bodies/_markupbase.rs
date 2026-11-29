// `_markupbase` module — 100% native Rust port of CPython 3.12.3's
// `Lib/_markupbase.py` (issue #3524); no Python source is injected.
//
// `ParserBase` provides the position tracking (`reset` / `getpos` /
// `updatepos`) and the SGML declaration scanners (`parse_declaration`,
// `parse_marked_section`, `parse_comment`, the `<!DOCTYPE ...[...]>`
// internal-subset parsers and `_scan_name`) that `html.parser.HTMLParser`
// builds on.  The implementation lives with `HTMLParser`'s in
// `html_parser/markup.rs`, sharing its `self.<method>` dispatch, so every
// call the source makes through `self` can be overridden by a subclass.
// The module-level regular expressions are compiled for the namespace;
// the scanners match them natively.
//
// Reference: CPython `Lib/_markupbase.py` (no documented public API).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::html_parser::dispatch::{self, Id};
use crate::builtin_modules::html_parser::{compile, docs, method_entry, reorder, sig};
use crate::builtin_modules::json::args::Sig;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const SELF_I_DECL: &[&str] = &["self", "i", "declstartpos"];

/// `(method, signature)` of every `ParserBase` method.
const SIGS: &[(Id, Sig)] = &[
    (Id::PbInit, sig("ParserBase.__init__", &["self"], 0)),
    (Id::PbReset, sig("ParserBase.reset", &["self"], 0)),
    (Id::Getpos, sig("ParserBase.getpos", &["self"], 0)),
    (
        Id::Updatepos,
        sig("ParserBase.updatepos", &["self", "i", "j"], 0),
    ),
    (
        Id::ParseDeclaration,
        sig("ParserBase.parse_declaration", &["self", "i"], 0),
    ),
    (
        Id::ParseMarkedSection,
        sig(
            "ParserBase.parse_marked_section",
            &["self", "i", "report"],
            1,
        ),
    ),
    (
        Id::ParseComment,
        sig("ParserBase.parse_comment", &["self", "i", "report"], 1),
    ),
    (
        Id::ParseDoctypeSubset,
        sig("ParserBase._parse_doctype_subset", SELF_I_DECL, 0),
    ),
    (
        Id::ParseDoctypeElement,
        sig("ParserBase._parse_doctype_element", SELF_I_DECL, 0),
    ),
    (
        Id::ParseDoctypeAttlist,
        sig("ParserBase._parse_doctype_attlist", SELF_I_DECL, 0),
    ),
    (
        Id::ParseDoctypeNotation,
        sig("ParserBase._parse_doctype_notation", SELF_I_DECL, 0),
    ),
    (
        Id::ParseDoctypeEntity,
        sig("ParserBase._parse_doctype_entity", SELF_I_DECL, 0),
    ),
    (Id::ScanName, sig("ParserBase._scan_name", SELF_I_DECL, 0)),
    (
        Id::PbUnknownDecl,
        sig("ParserBase.unknown_decl", &["self", "data"], 0),
    ),
];

fn entry(interp: &mut Interpreter, id: Id, args: &[ExpandedCallArg]) -> Result<Value> {
    method_entry(interp, SIGS, id, args)
}

/// `ParserBase.__dict__` order of CPython (after `__module__` / `__doc__`).
const CLASS_ORDER: &[&str] = &[
    "__init__",
    "reset",
    "getpos",
    "updatepos",
    "_decl_otherchars",
    "parse_declaration",
    "parse_marked_section",
    "parse_comment",
    "_parse_doctype_subset",
    "_parse_doctype_element",
    "_parse_doctype_attlist",
    "_parse_doctype_notation",
    "_parse_doctype_entity",
    "_scan_name",
    "unknown_decl",
];

/// The module-level patterns: `(name, pattern, bound to .match)`.
const PATTERNS: &[(&str, &str, bool)] = &[
    ("_declname_match", "[a-zA-Z][-_.a-zA-Z0-9]*\\s*", true),
    (
        "_declstringlit_match",
        "(\\'[^\\']*\\'|\"[^\"]*\")\\s*",
        true,
    ),
    ("_commentclose", "--\\s*>", false),
    ("_markedsectionclose", "]\\s*]\\s*>", false),
    ("_msmarkedsectionclose", "]\\s*>", false),
];

/// The docstring of a native `_markupbase` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::markupbase_doc(registry_key)
}

/// Bind the compiled patterns (`import re` ... `del re`), put the namespaces
/// in CPython's order and record the native methods for `self.<method>`
/// resolution.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re = interp.load_module("re")?;
    let mut globals = Vec::new();
    for (name, pattern, bound_match) in PATTERNS {
        let compiled = compile(interp, &re, pattern, false)?;
        let value = if *bound_match {
            interp.get_attr(&compiled, "match")?
        } else {
            compiled
        };
        globals.push((*name, value));
    }
    let class = crate::builtin_modules::html_parser::class_of(module, "ParserBase")?;
    reorder(&mut class.borrow_mut().attrs, CLASS_ORDER);
    class.borrow().bump_mutation_version();
    {
        let mut module = module.borrow_mut();
        for (name, value) in globals {
            module.insert_attr(name.to_string(), value);
        }
        let mut order: Vec<&str> = PATTERNS.iter().map(|(name, _, _)| *name).collect();
        order.push("ParserBase");
        reorder(&mut module.attrs, &order);
    }
    dispatch::register_markupbase(class, Rc::clone(module));
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MARKUPBASE_DOC),
    }

    class ParserBase {
        constants {
            "__doc__" => Value::string(docs::PARSER_BASE_CLASS_DOC),
            "_decl_otherchars" => Value::string(""),
        }

        fn __init__(args) -> Result<Value> {
            entry(_interp, Id::PbInit, args)
        }

        fn reset(args) -> Result<Value> {
            entry(_interp, Id::PbReset, args)
        }

        fn getpos(args) -> Result<Value> {
            entry(_interp, Id::Getpos, args)
        }

        fn updatepos(args) -> Result<Value> {
            entry(_interp, Id::Updatepos, args)
        }

        fn parse_declaration(args) -> Result<Value> {
            entry(_interp, Id::ParseDeclaration, args)
        }

        fn parse_marked_section(args) -> Result<Value> {
            entry(_interp, Id::ParseMarkedSection, args)
        }

        fn parse_comment(args) -> Result<Value> {
            entry(_interp, Id::ParseComment, args)
        }

        fn _parse_doctype_subset(args) -> Result<Value> {
            entry(_interp, Id::ParseDoctypeSubset, args)
        }

        fn _parse_doctype_element(args) -> Result<Value> {
            entry(_interp, Id::ParseDoctypeElement, args)
        }

        fn _parse_doctype_attlist(args) -> Result<Value> {
            entry(_interp, Id::ParseDoctypeAttlist, args)
        }

        fn _parse_doctype_notation(args) -> Result<Value> {
            entry(_interp, Id::ParseDoctypeNotation, args)
        }

        fn _parse_doctype_entity(args) -> Result<Value> {
            entry(_interp, Id::ParseDoctypeEntity, args)
        }

        fn _scan_name(args) -> Result<Value> {
            entry(_interp, Id::ScanName, args)
        }

        fn unknown_decl(args) -> Result<Value> {
            entry(_interp, Id::PbUnknownDecl, args)
        }
    }
}
