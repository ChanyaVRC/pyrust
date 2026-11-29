// `difflib` module — 100% native Rust port of CPython 3.12.3's
// `Lib/difflib.py` (issues #3147, #3532).
//
// The public surface is the source's: `SequenceMatcher`, `Differ`,
// `HtmlDiff`, `Match`, `get_close_matches`, `ndiff`, `restore`,
// `unified_diff`, `context_diff`, `diff_bytes`, `IS_LINE_JUNK`,
// `IS_CHARACTER_JUNK`, the private helpers (`_mdiff`, `_check_types`,
// `_format_range_*`, `_keep_original_ws`, `_calculate_ratio`, the HTML
// templates) and the `_nlargest` / `_namedtuple` / `GenericAlias` aliases,
// in the source's namespace order.  No Python-source injection.
//
// The work is split under `bodies/difflib/`:
// - `matcher`: the matching algorithm over interned elements (`__chain_b`,
//   `find_longest_match`, matching blocks, opcodes, ratios) and the internal
//   matcher the module's own functions use;
// - `seqmatcher`: the Python-visible `SequenceMatcher` (attribute-faithful,
//   with a generic path for hand-modified state) and `get_close_matches`;
// - `differ`: `Differ`'s lazy delta machine, `ndiff`, `restore` and the junk
//   predicates;
// - `unified`: `unified_diff`, `context_diff`, `diff_bytes`, `_check_types`;
// - `html`: `_mdiff` and `HtmlDiff`;
// - `dispatch` (`self.<method>` resolution), `args` (CPython argument
//   binding), `support` (interpreter plumbing), `docs` (CPython's docstrings
//   and templates).
//
// Reference: <https://docs.python.org/3.12/library/difflib.html>

#[path = "difflib/args.rs"]
mod args;
#[path = "difflib/differ.rs"]
mod differ;
#[path = "difflib/dispatch.rs"]
mod dispatch;
#[path = "difflib/docs.rs"]
mod docs;
#[path = "difflib/html.rs"]
mod html;
#[path = "difflib/matcher.rs"]
mod matcher;
#[path = "difflib/seqmatcher.rs"]
mod seqmatcher;
#[path = "difflib/support.rs"]
pub(crate) mod support;
#[path = "difflib/unified.rs"]
mod unified;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

use self::args::bind;
use self::support::{State, call, call_kw, install_state};

/// `difflib.__all__`.
const ALL: [&str; 12] = [
    "get_close_matches",
    "ndiff",
    "restore",
    "SequenceMatcher",
    "Differ",
    "IS_CHARACTER_JUNK",
    "IS_LINE_JUNK",
    "context_diff",
    "unified_diff",
    "diff_bytes",
    "HtmlDiff",
    "Match",
];

/// The module namespace after the dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "__all__",
    "_nlargest",
    "_namedtuple",
    "GenericAlias",
    "Match",
    "_calculate_ratio",
    "SequenceMatcher",
    "get_close_matches",
    "_keep_original_ws",
    "Differ",
    "IS_LINE_JUNK",
    "IS_CHARACTER_JUNK",
    "_format_range_unified",
    "unified_diff",
    "_format_range_context",
    "context_diff",
    "_check_types",
    "diff_bytes",
    "ndiff",
    "_mdiff",
    "_file_template",
    "_styles",
    "_table_template",
    "_legend",
    "HtmlDiff",
    "restore",
    "_test",
];

/// `SequenceMatcher.__dict__` in CPython's order.
const SEQUENCE_MATCHER_ORDER: &[&str] = &[
    "__module__",
    "__doc__",
    "__init__",
    "set_seqs",
    "set_seq1",
    "set_seq2",
    "_SequenceMatcher__chain_b",
    "find_longest_match",
    "get_matching_blocks",
    "get_opcodes",
    "get_grouped_opcodes",
    "ratio",
    "quick_ratio",
    "real_quick_ratio",
    "__class_getitem__",
];

/// `Differ.__dict__` in CPython's order.
const DIFFER_ORDER: &[&str] = &[
    "__module__",
    "__doc__",
    "__init__",
    "compare",
    "_dump",
    "_plain_replace",
    "_fancy_replace",
    "_fancy_helper",
    "_qformat",
];

/// `HtmlDiff.__dict__` in CPython's order.
const HTML_DIFF_ORDER: &[&str] = &[
    "__module__",
    "__doc__",
    "_file_template",
    "_styles",
    "_table_template",
    "_legend",
    "_default_prefix",
    "__init__",
    "make_file",
    "_tab_newline_replace",
    "_split_line",
    "_line_wrapper",
    "_collect_lines",
    "_format_line",
    "_make_prefix",
    "_convert_flags",
    "make_table",
];

/// The docstring of a native `difflib` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn all_list() -> Value {
    Value::list(ALL.into_iter().map(Value::string).collect())
}

/// `_calculate_ratio(matches, length)`.
fn calculate_ratio_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::CALCULATE_RATIO, args)?;
    let matches = bound.or_none(0);
    let length = bound.or_none(1);
    seqmatcher::calculate_ratio(interp, &matches, &length)
}

/// `_test()`: `doctest.testmod(difflib)`.
fn test_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&args::TEST, args)?;
    let doctest = interp.load_module("doctest")?;
    let difflib = interp.load_module("difflib")?;
    let testmod = interp.get_attr(&doctest, "testmod")?;
    call(interp, testmod, &[difflib])
}

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("difflib: missing {name}")))
}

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

/// Wire the module the way `Lib/difflib.py` builds it on import: the
/// imported aliases, `Match`, `SequenceMatcher.__class_getitem__`, the
/// namespace order, and the module state the native code compares against.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let heapq = interp.load_module("heapq")?;
    let nlargest = interp.get_attr(&heapq, "nlargest")?;
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let types = interp.load_module("types")?;
    let generic_alias = interp.get_attr(&types, "GenericAlias")?;
    let match_class = call_kw(
        interp,
        namedtuple.clone(),
        &[Value::string("Match"), Value::string("a b size")],
        &[("module", Value::string("difflib"))],
    )?;
    let ValueKind::PyClass(match_rc) = match_class.kind() else {
        return Err(PyError::runtime("difflib: Match is not a class".into()));
    };
    let match_rc = Rc::clone(match_rc);

    let builtins = interp.load_module("builtins")?;
    let classmethod = interp.get_attr(&builtins, "classmethod")?;
    let class_getitem = call(interp, classmethod, std::slice::from_ref(&generic_alias))?;

    let sequence_matcher = module_value(module, "SequenceMatcher")?;
    let differ = module_value(module, "Differ")?;
    let html_diff = module_value(module, "HtmlDiff")?;
    for (class, order) in [
        (&sequence_matcher, SEQUENCE_MATCHER_ORDER),
        (&differ, DIFFER_ORDER),
        (&html_diff, HTML_DIFF_ORDER),
    ] {
        if let ValueKind::PyClass(class) = class.kind() {
            let mut class = class.borrow_mut();
            if order == SEQUENCE_MATCHER_ORDER {
                class
                    .attrs
                    .insert("__class_getitem__".to_string(), class_getitem.clone());
            }
            reorder(&mut class.attrs, order);
            class.bump_mutation_version();
        }
    }

    {
        let mut m = module.borrow_mut();
        m.insert_attr("_nlargest".to_string(), nlargest);
        m.insert_attr("_namedtuple".to_string(), namedtuple);
        m.insert_attr("GenericAlias".to_string(), generic_alias);
        m.insert_attr("Match".to_string(), match_class);
        m.insert_attr("__all__".to_string(), all_list());
        reorder(&mut m.attrs, NAMESPACE_ORDER);
    }

    install_state(State {
        match_class: match_rc,
        sequence_matcher,
        differ,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "_file_template" => Value::string(docs::FILE_TEMPLATE),
        "_styles" => Value::string(docs::STYLES),
        "_table_template" => Value::string(docs::TABLE_TEMPLATE),
        "_legend" => Value::string(docs::LEGEND),
    }

    class SequenceMatcher {
        constants {
            "__doc__" => Value::string(docs::SEQUENCE_MATCHER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            seqmatcher::init(_interp, args)
        }

        fn set_seqs(args) -> Result<Value> {
            seqmatcher::set_seqs_method(_interp, args)
        }

        fn set_seq1(args) -> Result<Value> {
            seqmatcher::set_seq1_method(_interp, args)
        }

        fn set_seq2(args) -> Result<Value> {
            seqmatcher::set_seq2_method(_interp, args)
        }

        #[py_name = "_SequenceMatcher__chain_b"]
        fn chain_b(args) -> Result<Value> {
            seqmatcher::chain_b_method(_interp, args)
        }

        fn find_longest_match(args) -> Result<Value> {
            seqmatcher::find_longest_match_method(_interp, args)
        }

        fn get_matching_blocks(args) -> Result<Value> {
            seqmatcher::get_matching_blocks_method(_interp, args)
        }

        fn get_opcodes(args) -> Result<Value> {
            seqmatcher::get_opcodes_method(_interp, args)
        }

        fn get_grouped_opcodes(args) -> Result<Value> {
            seqmatcher::get_grouped_opcodes_method(_interp, args)
        }

        fn ratio(args) -> Result<Value> {
            seqmatcher::ratio_method(_interp, args)
        }

        fn quick_ratio(args) -> Result<Value> {
            seqmatcher::quick_ratio_method(_interp, args)
        }

        fn real_quick_ratio(args) -> Result<Value> {
            seqmatcher::real_quick_ratio_method(_interp, args)
        }
    }

    class Differ {
        constants {
            "__doc__" => Value::string(docs::DIFFER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            differ::init(_interp, args)
        }

        fn compare(args) -> Result<Value> {
            differ::compare_method(_interp, args)
        }

        fn _dump(args) -> Result<Value> {
            differ::dump_method(_interp, args)
        }

        fn _plain_replace(args) -> Result<Value> {
            differ::plain_replace_method(_interp, args)
        }

        fn _fancy_replace(args) -> Result<Value> {
            differ::fancy_replace_method(_interp, args)
        }

        fn _fancy_helper(args) -> Result<Value> {
            differ::fancy_helper_method(_interp, args)
        }

        fn _qformat(args) -> Result<Value> {
            differ::qformat_method(_interp, args)
        }
    }

    class HtmlDiff {
        constants {
            "__doc__" => Value::string(docs::HTML_DIFF_DOC),
            "_file_template" => Value::string(docs::FILE_TEMPLATE),
            "_styles" => Value::string(docs::STYLES),
            "_table_template" => Value::string(docs::TABLE_TEMPLATE),
            "_legend" => Value::string(docs::LEGEND),
            "_default_prefix" => Value::int(0),
        }

        fn __init__(args) -> Result<Value> {
            html::init(_interp, args)
        }

        fn make_file(args) -> Result<Value> {
            html::make_file(_interp, args)
        }

        fn _tab_newline_replace(args) -> Result<Value> {
            html::tab_newline_replace(_interp, args)
        }

        fn _split_line(args) -> Result<Value> {
            html::split_line(_interp, args)
        }

        fn _line_wrapper(args) -> Result<Value> {
            html::line_wrapper(_interp, args)
        }

        fn _collect_lines(args) -> Result<Value> {
            html::collect_lines(_interp, args)
        }

        fn _format_line(args) -> Result<Value> {
            html::format_line(_interp, args)
        }

        fn _make_prefix(args) -> Result<Value> {
            html::make_prefix(_interp, args)
        }

        fn _convert_flags(args) -> Result<Value> {
            html::convert_flags(_interp, args)
        }

        fn make_table(args) -> Result<Value> {
            html::make_table(_interp, args)
        }
    }

    fn _calculate_ratio(args) -> Result<Value> {
        calculate_ratio_fn(_interp, args)
    }

    fn get_close_matches(args) -> Result<Value> {
        seqmatcher::get_close_matches(_interp, args)
    }

    fn _keep_original_ws(args) -> Result<Value> {
        differ::keep_original_ws_fn(_interp, args)
    }

    #[py_name = "IS_LINE_JUNK"]
    fn is_line_junk(args) -> Result<Value> {
        differ::is_line_junk(_interp, args)
    }

    #[py_name = "IS_CHARACTER_JUNK"]
    fn is_character_junk(args) -> Result<Value> {
        differ::is_character_junk(_interp, args)
    }

    fn _format_range_unified(args) -> Result<Value> {
        unified::format_range_unified_fn(_interp, args)
    }

    fn unified_diff(args) -> Result<Value> {
        unified::unified_diff(_interp, args)
    }

    fn _format_range_context(args) -> Result<Value> {
        unified::format_range_context_fn(_interp, args)
    }

    fn context_diff(args) -> Result<Value> {
        unified::context_diff(_interp, args)
    }

    fn _check_types(args) -> Result<Value> {
        unified::check_types_fn(_interp, args)
    }

    fn diff_bytes(args) -> Result<Value> {
        unified::diff_bytes(_interp, args)
    }

    fn ndiff(args) -> Result<Value> {
        differ::ndiff(_interp, args)
    }

    fn _mdiff(args) -> Result<Value> {
        html::mdiff(_interp, args)
    }

    fn restore(args) -> Result<Value> {
        differ::restore(_interp, args)
    }

    fn _test(args) -> Result<Value> {
        test_fn(_interp, args)
    }
}
