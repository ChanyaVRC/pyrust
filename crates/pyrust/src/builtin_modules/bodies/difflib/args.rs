//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/difflib.py`.
//!
//! They are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first (duplicates,
//! unknown names), then too many positional arguments, then missing
//! positional arguments.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"SequenceMatcher.ratio"`).
    pub(super) qualname: &'static str,
    /// Positional-or-keyword parameters, `self` included.
    pub(super) params: &'static [&'static str],
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `difflib` has a default.
    pub(super) kwonly: &'static [&'static str],
}

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        var_pos: false,
        kwonly: &[],
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional-or-keyword slots followed by the keyword-only slots,
    /// `None` where the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
}

impl Bound {
    /// The bound value of slot `i`, or `None` when it was not passed.
    pub(super) fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of slot `i`, or `dflt()` when it was not passed.
    pub(super) fn or(&mut self, i: usize, dflt: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(dflt)
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.or(i, Value::none)
    }

    /// The bound value of slot `i`, or the empty `str`.
    pub(super) fn or_empty(&mut self, i: usize) -> Value {
        self.or(i, || Value::string(""))
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `'a'`, `'a' and 'b'`, `'a', 'b', and 'c'` (CPython's `format_missing`).
fn format_names(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        n => format!("{}, and {}", quoted[..n - 1].join(", "), quoted[n - 1]),
    }
}

/// Bind call arguments the way CPython binds a Python function's.
pub(super) fn bind(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n + sig.kwonly.len()];
    let mut var_pos = Vec::new();
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        } else if sig.var_pos {
            var_pos.push(arg.value.clone());
        }
        given += 1;
    }
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .position(|param| *param == name);
        match position {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None => {
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    sig.qualname
                )));
            }
        }
    }
    if given > n && !sig.var_pos {
        let kwonly_given = slots[n..].iter().filter(|s| s.is_some()).count();
        let (takes, plural_s) = if sig.defaults > 0 {
            (format!("from {} to {n}", n - sig.defaults), "s")
        } else {
            (n.to_string(), plural(n))
        };
        let kwonly_sig = if kwonly_given > 0 {
            format!(
                " positional argument{} (and {kwonly_given} keyword-only argument{})",
                plural(given),
                plural(kwonly_given)
            )
        } else {
            String::new()
        };
        return Err(type_error(format!(
            "{}() takes {takes} positional argument{plural_s} but {given}{kwonly_sig} {} given",
            sig.qualname,
            if given == 1 && kwonly_given == 0 {
                "was"
            } else {
                "were"
            }
        )));
    }
    let required = n - sig.defaults;
    let missing: Vec<&str> = (0..required)
        .filter(|&i| slots[i].is_none())
        .map(|i| sig.params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(format!(
            "{}() missing {} required positional argument{}: {}",
            sig.qualname,
            missing.len(),
            plural(missing.len()),
            format_names(&missing)
        )));
    }
    Ok(Bound { slots, var_pos })
}

// --- the `def`s of `Lib/difflib.py` ------------------------------------------------

pub(super) const CALCULATE_RATIO: Sig = sig("_calculate_ratio", &["matches", "length"], 0);

pub(super) const SM_INIT: Sig = sig(
    "SequenceMatcher.__init__",
    &["self", "isjunk", "a", "b", "autojunk"],
    4,
);
pub(super) const SM_SET_SEQS: Sig = sig("SequenceMatcher.set_seqs", &["self", "a", "b"], 0);
pub(super) const SM_SET_SEQ1: Sig = sig("SequenceMatcher.set_seq1", &["self", "a"], 0);
pub(super) const SM_SET_SEQ2: Sig = sig("SequenceMatcher.set_seq2", &["self", "b"], 0);
pub(super) const SM_CHAIN_B: Sig = sig("SequenceMatcher.__chain_b", &["self"], 0);
pub(super) const SM_FIND_LONGEST_MATCH: Sig = sig(
    "SequenceMatcher.find_longest_match",
    &["self", "alo", "ahi", "blo", "bhi"],
    4,
);
pub(super) const SM_GET_MATCHING_BLOCKS: Sig =
    sig("SequenceMatcher.get_matching_blocks", &["self"], 0);
pub(super) const SM_GET_OPCODES: Sig = sig("SequenceMatcher.get_opcodes", &["self"], 0);
pub(super) const SM_GET_GROUPED_OPCODES: Sig =
    sig("SequenceMatcher.get_grouped_opcodes", &["self", "n"], 1);
pub(super) const SM_RATIO: Sig = sig("SequenceMatcher.ratio", &["self"], 0);
pub(super) const SM_QUICK_RATIO: Sig = sig("SequenceMatcher.quick_ratio", &["self"], 0);
pub(super) const SM_REAL_QUICK_RATIO: Sig = sig("SequenceMatcher.real_quick_ratio", &["self"], 0);

pub(super) const GET_CLOSE_MATCHES: Sig = sig(
    "get_close_matches",
    &["word", "possibilities", "n", "cutoff"],
    2,
);
pub(super) const KEEP_ORIGINAL_WS: Sig = sig("_keep_original_ws", &["s", "tag_s"], 0);

pub(super) const DIFFER_INIT: Sig = sig("Differ.__init__", &["self", "linejunk", "charjunk"], 2);
pub(super) const DIFFER_COMPARE: Sig = sig("Differ.compare", &["self", "a", "b"], 0);
pub(super) const DIFFER_DUMP: Sig = sig("Differ._dump", &["self", "tag", "x", "lo", "hi"], 0);
pub(super) const DIFFER_PLAIN_REPLACE: Sig = sig(
    "Differ._plain_replace",
    &["self", "a", "alo", "ahi", "b", "blo", "bhi"],
    0,
);
pub(super) const DIFFER_FANCY_REPLACE: Sig = sig(
    "Differ._fancy_replace",
    &["self", "a", "alo", "ahi", "b", "blo", "bhi"],
    0,
);
pub(super) const DIFFER_FANCY_HELPER: Sig = sig(
    "Differ._fancy_helper",
    &["self", "a", "alo", "ahi", "b", "blo", "bhi"],
    0,
);
pub(super) const DIFFER_QFORMAT: Sig = sig(
    "Differ._qformat",
    &["self", "aline", "bline", "atags", "btags"],
    0,
);

pub(super) const IS_LINE_JUNK: Sig = sig("IS_LINE_JUNK", &["line", "pat"], 1);
pub(super) const IS_CHARACTER_JUNK: Sig = sig("IS_CHARACTER_JUNK", &["ch", "ws"], 1);

pub(super) const FORMAT_RANGE_UNIFIED: Sig = sig("_format_range_unified", &["start", "stop"], 0);
pub(super) const FORMAT_RANGE_CONTEXT: Sig = sig("_format_range_context", &["start", "stop"], 0);
const DIFF_PARAMS: &[&str] = &[
    "a",
    "b",
    "fromfile",
    "tofile",
    "fromfiledate",
    "tofiledate",
    "n",
    "lineterm",
];
pub(super) const UNIFIED_DIFF: Sig = sig("unified_diff", DIFF_PARAMS, 6);
pub(super) const CONTEXT_DIFF: Sig = sig("context_diff", DIFF_PARAMS, 6);
pub(super) const CHECK_TYPES: Sig = Sig {
    qualname: "_check_types",
    params: &["a", "b"],
    defaults: 0,
    var_pos: true,
    kwonly: &[],
};
pub(super) const DIFF_BYTES: Sig = sig(
    "diff_bytes",
    &[
        "dfunc",
        "a",
        "b",
        "fromfile",
        "tofile",
        "fromfiledate",
        "tofiledate",
        "n",
        "lineterm",
    ],
    6,
);
pub(super) const NDIFF: Sig = sig("ndiff", &["a", "b", "linejunk", "charjunk"], 2);
pub(super) const MDIFF: Sig = sig(
    "_mdiff",
    &["fromlines", "tolines", "context", "linejunk", "charjunk"],
    3,
);
pub(super) const RESTORE: Sig = sig("restore", &["delta", "which"], 0);
pub(super) const TEST: Sig = sig("_test", &[], 0);

pub(super) const HTML_INIT: Sig = sig(
    "HtmlDiff.__init__",
    &["self", "tabsize", "wrapcolumn", "linejunk", "charjunk"],
    4,
);
pub(super) const HTML_MAKE_FILE: Sig = Sig {
    qualname: "HtmlDiff.make_file",
    params: &[
        "self",
        "fromlines",
        "tolines",
        "fromdesc",
        "todesc",
        "context",
        "numlines",
    ],
    defaults: 4,
    var_pos: false,
    kwonly: &["charset"],
};
pub(super) const HTML_TAB_NEWLINE_REPLACE: Sig = sig(
    "HtmlDiff._tab_newline_replace",
    &["self", "fromlines", "tolines"],
    0,
);
pub(super) const HTML_SPLIT_LINE: Sig = sig(
    "HtmlDiff._split_line",
    &["self", "data_list", "line_num", "text"],
    0,
);
pub(super) const HTML_LINE_WRAPPER: Sig = sig("HtmlDiff._line_wrapper", &["self", "diffs"], 0);
pub(super) const HTML_COLLECT_LINES: Sig = sig("HtmlDiff._collect_lines", &["self", "diffs"], 0);
pub(super) const HTML_FORMAT_LINE: Sig = sig(
    "HtmlDiff._format_line",
    &["self", "side", "flag", "linenum", "text"],
    0,
);
pub(super) const HTML_MAKE_PREFIX: Sig = sig("HtmlDiff._make_prefix", &["self"], 0);
pub(super) const HTML_CONVERT_FLAGS: Sig = sig(
    "HtmlDiff._convert_flags",
    &[
        "self", "fromlist", "tolist", "flaglist", "context", "numlines",
    ],
    0,
);
pub(super) const HTML_MAKE_TABLE: Sig = sig(
    "HtmlDiff.make_table",
    &[
        "self",
        "fromlines",
        "tolines",
        "fromdesc",
        "todesc",
        "context",
        "numlines",
    ],
    4,
);
