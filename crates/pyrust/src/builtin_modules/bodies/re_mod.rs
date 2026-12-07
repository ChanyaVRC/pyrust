// `re` module — 100% native Rust port of CPython 3.12.3's `Lib/re/`
// (`__init__.py`, `_parser.py`, `_compiler.py`, `_casefix.py`,
// `_constants.py`) and of the `_sre` matching engine (issues #2625, #3664).
//
// The engine lives in `bodies/re/`:
//
// - `parser`: `_parser.py` — the tokenizer, the intermediate form, every
//   `re.error` message and position, replacement-template parsing.
// - `compiler`: `_compiler.py` — flag-dependent lowering to an instruction
//   program (`_optimize_charset`, `REPEAT_ONE` detection, look-behind widths).
// - `vm`: the backtracking matcher with `_sre`'s semantics (greedy / lazy /
//   possessive repeats, atomic groups, look-around, group references,
//   conditionals, `fullmatch` / `must_advance`), iterative over an explicit
//   stack, for one-byte (`bytes`, ASCII `str`) and UTF-8 (`str`) subjects.
// - `unicode`: `_sre`'s case mapping and character classes, `_casefix`.
// - `objects`: `Pattern`, `Match` and the scanner object (`sre.c`).
// - `template`: replacement templates and `sub`'s piece list.
// - `api`: the module functions, the pattern caches (`gil_local!`),
//   `error`, `RegexFlag`, `Scanner`.
// - `docs`: CPython's docstrings.
//
// `re` is a Rust keyword, so the Rust module ident is `re_mod` while the
// Python-level name stays `re` (declared as `"re" as re_mod`).  No Python
// source is injected.
//
// Reference: <https://docs.python.org/3/library/re.html>

#[path = "re/api.rs"]
pub(crate) mod api;
#[path = "re/compiler.rs"]
pub(crate) mod compiler;
#[path = "re/docs.rs"]
mod docs;
#[path = "re/objects.rs"]
pub(crate) mod objects;
#[path = "re/parser.rs"]
pub(crate) mod parser;
#[path = "re/template.rs"]
mod template;
#[cfg(test)]
#[path = "re/tests.rs"]
mod tests;
#[path = "re/unicode.rs"]
pub(crate) mod unicode;
#[path = "re/vm.rs"]
mod vm;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::objects::{MatchMode, SpanPart};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, Value, ValueKind};

/// The docstring of a native `re` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// Assigning to a member of a native type (`T_OBJECT` with `READONLY`).
fn readonly() -> Result<Value> {
    Err(PyError::named(
        "AttributeError",
        "readonly attribute".to_string(),
    ))
}

/// Assigning to a getset attribute that has no setter.
fn not_writable(name: &str, tp_name: &str) -> Result<Value> {
    Err(PyError::named(
        "AttributeError",
        format!("attribute '{name}' of '{tp_name}' objects is not writable"),
    ))
}

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("re: missing class {name}"))),
    }
}

/// The module namespace after the dunders, in the order `re/__init__.py`
/// binds its names.
const NAMESPACE_ORDER: [&str; 39] = [
    "__all__",
    "__version__",
    "RegexFlag",
    "error",
    "match",
    "fullmatch",
    "search",
    "sub",
    "subn",
    "split",
    "findall",
    "finditer",
    "compile",
    "purge",
    "template",
    "escape",
    "Pattern",
    "Match",
    "_compile",
    "_pickle",
    "Scanner",
    "NOFLAG",
    "ASCII",
    "A",
    "IGNORECASE",
    "I",
    "LOCALE",
    "L",
    "UNICODE",
    "U",
    "MULTILINE",
    "M",
    "DOTALL",
    "S",
    "VERBOSE",
    "X",
    "TEMPLATE",
    "T",
    "DEBUG",
];

/// Wire the module the way `re/__init__.py` does on import: name the native
/// types, build `RegexFlag`, register `Pattern` with `copyreg`, and order
/// the namespace.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let pattern_class = module_class(module, "Pattern")?;
    let match_class = module_class(module, "Match")?;
    let scanner_class = module_class(module, "SRE_Scanner")?;
    for (class, tp_name, doc) in [
        (&pattern_class, "re.Pattern", Some(docs::PATTERN_DOC)),
        (&match_class, "re.Match", Some(docs::MATCH_DOC)),
        (&scanner_class, "_sre.SRE_Scanner", None),
    ] {
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        class.non_subclassable_name = Some(tp_name);
        class.slots = Some(indexmap::IndexSet::new());
        match doc {
            Some(doc) => {
                class
                    .attrs
                    .insert("__doc__".to_string(), Value::string(doc));
            }
            None => {
                class.attrs.shift_remove("__doc__");
            }
        }
        class.bump_mutation_version();
    }
    scanner_class
        .borrow_mut()
        .attrs
        .insert("__module__".to_string(), Value::string("_sre"));

    let error = module
        .borrow()
        .get_attr_value("error")
        .ok_or_else(|| PyError::runtime("re: missing error".into()))?;
    if let ValueKind::PyClass(class) = error.kind() {
        let mut class = class.borrow_mut();
        class.error_name = Some("re.error");
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::ERROR_DOC));
    }

    api::install_state(api::ModuleState {
        error,
        pattern_class: Rc::clone(&pattern_class),
        match_class,
        scanner_class,
    });

    {
        let mut m = module.borrow_mut();
        // The scanner type is `_sre.SRE_Scanner`, not a name of `re`.
        m.attrs.shift_remove("SRE_Scanner");
        m.insert_attr("__doc__".to_string(), Value::string(docs::MODULE_DOC));
        m.insert_attr(
            "__all__".to_string(),
            Value::list(api::ALL.into_iter().map(Value::string).collect()),
        );
        m.insert_attr("__version__".to_string(), Value::string("2.2.1"));
    }
    api::install_regex_flag(interp, module)?;

    // `copyreg.pickle(Pattern, _pickle, _compile)`
    let copyreg = interp.load_module("copyreg")?;
    let pickle = interp.get_attr(&copyreg, "pickle")?;
    let reduce = module.borrow().get_attr_value("_pickle");
    let constructor = module.borrow().get_attr_value("_compile");
    if let (Some(reduce), Some(constructor)) = (reduce, constructor) {
        crate::builtin_modules::bz2::support::call(
            interp,
            pickle,
            &[Value::py_class(pattern_class), reduce, constructor],
        )?;
    }

    {
        let mut m = module.borrow_mut();
        for name in NAMESPACE_ORDER {
            if let Some(value) = m.attrs.shift_remove(name) {
                m.attrs.insert(name.to_string(), value);
            }
        }
    }

    // Eagerly load `re` internal submodules matching CPython 3.12.3's
    // `re/__init__.py` (`from . import _compiler, _parser`) so
    // `re._constants`, `re._casefix`, `re._parser`, and `re._compiler` are
    // available as package attributes immediately after `import re`.
    let re_constants = interp.load_module("re._constants")?;
    let re_casefix = interp.load_module("re._casefix")?;
    let re_parser = interp.load_module("re._parser")?;
    let re_compiler = interp.load_module("re._compiler")?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("_constants".to_string(), re_constants);
        m.insert_attr("_casefix".to_string(), re_casefix);
        m.insert_attr("_parser".to_string(), re_parser);
        m.insert_attr("_compiler".to_string(), re_compiler);
    }
    Ok(())
}

pyrust_module! {
    #[py_name = "match"]
    fn match_(args) -> Result<Value> {
        api::module_match(_interp, args, MatchMode::Match)
    }

    fn fullmatch(args) -> Result<Value> {
        api::module_match(_interp, args, MatchMode::FullMatch)
    }

    fn search(args) -> Result<Value> {
        api::module_match(_interp, args, MatchMode::Search)
    }

    fn sub(args) -> Result<Value> {
        api::module_sub(_interp, args, false)
    }

    fn subn(args) -> Result<Value> {
        api::module_sub(_interp, args, true)
    }

    fn split(args) -> Result<Value> {
        api::module_split(_interp, args)
    }

    fn findall(args) -> Result<Value> {
        api::module_findall(_interp, args)
    }

    fn finditer(args) -> Result<Value> {
        api::module_finditer(_interp, args)
    }

    fn compile(args) -> Result<Value> {
        api::module_compile(_interp, args)
    }

    fn purge(args) -> Result<Value> {
        let _ = _interp;
        api::module_purge(args)
    }

    fn template(args) -> Result<Value> {
        api::module_template(_interp, args)
    }

    fn escape(args) -> Result<Value> {
        api::module_escape(_interp, args)
    }

    #[py_name = "_compile"]
    fn private_compile(args) -> Result<Value> {
        api::module_private_compile(_interp, args)
    }

    #[py_name = "_pickle"]
    fn private_pickle(args) -> Result<Value> {
        api::module_pickle(_interp, args)
    }

    class error("Exception") {
        fn __init__(args) -> Result<Value> {
            api::error_init(_interp, args)
        }
    }

    class Pattern {
        fn __new__(_args) -> Result<Value> {
            let _ = _interp;
            Err(type_error("cannot create 're.Pattern' instances"))
        }

        #[py_name = "match"]
        fn match_(args) -> Result<Value> {
            objects::pattern_match(_interp, args, MatchMode::Match)
        }

        fn fullmatch(args) -> Result<Value> {
            objects::pattern_match(_interp, args, MatchMode::FullMatch)
        }

        fn search(args) -> Result<Value> {
            objects::pattern_match(_interp, args, MatchMode::Search)
        }

        fn sub(args) -> Result<Value> {
            objects::pattern_sub(_interp, args, false)
        }

        fn subn(args) -> Result<Value> {
            objects::pattern_sub(_interp, args, true)
        }

        fn findall(args) -> Result<Value> {
            objects::pattern_findall(_interp, args)
        }

        fn split(args) -> Result<Value> {
            objects::pattern_split(_interp, args)
        }

        fn finditer(args) -> Result<Value> {
            objects::pattern_finditer(_interp, args)
        }

        fn scanner(args) -> Result<Value> {
            objects::pattern_scanner(_interp, args)
        }

        fn __copy__(args) -> Result<Value> {
            let _ = _interp;
            objects::copy_self(args, "__copy__")
        }

        fn __deepcopy__(args) -> Result<Value> {
            let _ = _interp;
            objects::copy_self(args, "__deepcopy__")
        }

        fn __reduce_ex__(args) -> Result<Value> {
            objects::reduce_ex(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            objects::pattern_repr(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            objects::pattern_eq(_interp, args, false)
        }

        fn __ne__(args) -> Result<Value> {
            objects::pattern_eq(_interp, args, true)
        }

        fn __hash__(args) -> Result<Value> {
            objects::pattern_hash(_interp, args)
        }

        #[getter]
        fn pattern(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            objects::pattern_attr(_interp, self_val.0, "pattern")
        }

        #[getter]
        fn flags(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            objects::pattern_attr(_interp, self_val.0, "flags")
        }

        #[getter]
        fn groups(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            objects::pattern_attr(_interp, self_val.0, "groups")
        }

        #[getter]
        fn groupindex(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            objects::pattern_attr(_interp, self_val.0, "groupindex")
        }

        #[setter("pattern")]
        fn set_pattern(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("flags")]
        fn set_flags(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("groups")]
        fn set_groups(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("groupindex")]
        fn set_groupindex(
            #[positional_only] _s: PyValueRef<'_>,
            _v: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            not_writable("groupindex", "re.Pattern")
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            objects::class_getitem(_interp, args, "Pattern")
        }
    }

    class Match {
        fn __new__(_args) -> Result<Value> {
            let _ = _interp;
            Err(type_error("cannot create 're.Match' instances"))
        }

        fn group(args) -> Result<Value> {
            objects::match_group(_interp, args)
        }

        fn start(args) -> Result<Value> {
            objects::match_span(_interp, args, SpanPart::Start)
        }

        fn end(args) -> Result<Value> {
            objects::match_span(_interp, args, SpanPart::End)
        }

        fn span(args) -> Result<Value> {
            objects::match_span(_interp, args, SpanPart::Span)
        }

        fn groups(args) -> Result<Value> {
            let _ = _interp;
            objects::match_groups(args)
        }

        fn groupdict(args) -> Result<Value> {
            let _ = _interp;
            objects::match_groupdict(args)
        }

        fn expand(args) -> Result<Value> {
            objects::match_expand(_interp, args)
        }

        fn __copy__(args) -> Result<Value> {
            let _ = _interp;
            objects::copy_self(args, "__copy__")
        }

        fn __deepcopy__(args) -> Result<Value> {
            let _ = _interp;
            objects::copy_self(args, "__deepcopy__")
        }

        fn __reduce_ex__(args) -> Result<Value> {
            objects::reduce_ex(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            objects::match_repr(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            objects::match_getitem(_interp, args)
        }

        #[getter]
        fn string(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "string")
        }

        #[getter]
        fn re(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "re")
        }

        #[getter]
        fn pos(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "pos")
        }

        #[getter]
        fn endpos(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "endpos")
        }

        #[getter]
        fn lastindex(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "lastindex")
        }

        #[getter]
        fn lastgroup(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "lastgroup")
        }

        #[getter]
        fn regs(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::match_attr(self_val.0, "regs")
        }

        #[setter("string")]
        fn set_string(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("re")]
        fn set_re(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("pos")]
        fn set_pos(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("endpos")]
        fn set_endpos(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }

        #[setter("lastindex")]
        fn set_lastindex(
            #[positional_only] _s: PyValueRef<'_>,
            _v: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            not_writable("lastindex", "re.Match")
        }

        #[setter("lastgroup")]
        fn set_lastgroup(
            #[positional_only] _s: PyValueRef<'_>,
            _v: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            not_writable("lastgroup", "re.Match")
        }

        #[setter("regs")]
        fn set_regs(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            not_writable("regs", "re.Match")
        }

        // A match is subscriptable but not iterable (`mp_subscript` only).
        fn __iter__(_args) -> Result<Value> {
            let _ = _interp;
            Err(type_error("'re.Match' object is not iterable"))
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            objects::class_getitem(_interp, args, "Match")
        }
    }

    // `_sre.SRE_Scanner`, the type of `Pattern.scanner()` objects.
    class SRE_Scanner {
        fn __new__(_args) -> Result<Value> {
            let _ = _interp;
            Err(type_error("cannot create '_sre.SRE_Scanner' instances"))
        }

        #[py_name = "match"]
        fn match_(args) -> Result<Value> {
            let _ = _interp;
            objects::scanner_step(args, false)
        }

        fn search(args) -> Result<Value> {
            let _ = _interp;
            objects::scanner_step(args, true)
        }

        #[getter]
        fn pattern(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            objects::scanner_pattern(self_val.0)
        }

        #[setter("pattern")]
        fn set_pattern(#[positional_only] _s: PyValueRef<'_>, _v: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            readonly()
        }
    }

    class Scanner {
        fn __init__(args) -> Result<Value> {
            api::scanner_init(_interp, args)
        }

        fn scan(args) -> Result<Value> {
            api::scanner_scan(_interp, args)
        }
    }
}
