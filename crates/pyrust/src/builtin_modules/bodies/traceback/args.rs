//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/traceback.py`.
//!
//! They are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"StackSummary.format"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` / `cls` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `traceback` has a default.
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// `def qualname(params...)` with `defaults` trailing defaults.
pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}

/// `def qualname(params..., *, kwonly...)`.
pub(super) const fn sig_kw(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        kwonly,
        var_kw: false,
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional slots followed by the keyword-only slots, `None` where
    /// the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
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

    /// The bound value of slot `i`, or Python `True`.
    pub(super) fn or_true(&mut self, i: usize) -> Value {
        self.or(i, || Value::bool_(true))
    }

    /// The bound value of slot `i`, or Python `False`.
    pub(super) fn or_false(&mut self, i: usize) -> Value {
        self.or(i, || Value::bool_(false))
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
    let mut var_kw = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig.params[sig.posonly..]
            .iter()
            .chain(sig.kwonly.iter())
            .position(|param| *param == name)
            .map(|i| i + sig.posonly);
        match position {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => var_kw.push((name.to_string(), arg.value.clone())),
            None => {
                // CPython reports every positional-only name passed by
                // keyword at once, before the unexpected keyword itself.
                for other in args {
                    if let Some(other) = other.name.as_deref()
                        && sig.params[..sig.posonly].contains(&other)
                        && !posonly_as_kw.contains(&other)
                    {
                        posonly_as_kw.push(other);
                    }
                }
                if !posonly_as_kw.is_empty() {
                    return Err(type_error(format!(
                        "{}() got some positional-only arguments passed as keyword arguments: '{}'",
                        sig.qualname,
                        posonly_as_kw.join(", ")
                    )));
                }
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
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

// --- the `def`s of `Lib/traceback.py` ----------------------------------------------

pub(super) const PRINT_LIST: Sig = sig("print_list", &["extracted_list", "file"], 1);
pub(super) const FORMAT_LIST: Sig = sig("format_list", &["extracted_list"], 0);
pub(super) const PRINT_TB: Sig = sig("print_tb", &["tb", "limit", "file"], 2);
pub(super) const FORMAT_TB: Sig = sig("format_tb", &["tb", "limit"], 1);
pub(super) const EXTRACT_TB: Sig = sig("extract_tb", &["tb", "limit"], 1);
pub(super) const PARSE_VALUE_TB: Sig = sig("_parse_value_tb", &["exc", "value", "tb"], 0);
pub(super) const PRINT_EXCEPTION: Sig = Sig {
    qualname: "print_exception",
    params: &["exc", "value", "tb", "limit", "file", "chain"],
    posonly: 1,
    defaults: 5,
    var_pos: false,
    kwonly: &[],
    var_kw: false,
};
pub(super) const FORMAT_EXCEPTION: Sig = Sig {
    qualname: "format_exception",
    params: &["exc", "value", "tb", "limit", "chain"],
    posonly: 1,
    defaults: 4,
    var_pos: false,
    kwonly: &[],
    var_kw: false,
};
pub(super) const FORMAT_EXCEPTION_ONLY: Sig = Sig {
    qualname: "format_exception_only",
    params: &["exc", "value"],
    posonly: 1,
    defaults: 1,
    var_pos: false,
    kwonly: &[],
    var_kw: false,
};
pub(super) const FORMAT_FINAL_EXC_LINE: Sig = sig("_format_final_exc_line", &["etype", "value"], 0);
pub(super) const SAFE_STRING: Sig = sig("_safe_string", &["value", "what", "func"], 1);
pub(super) const PRINT_EXC: Sig = sig("print_exc", &["limit", "file", "chain"], 3);
pub(super) const FORMAT_EXC: Sig = sig("format_exc", &["limit", "chain"], 2);
pub(super) const PRINT_LAST: Sig = sig("print_last", &["limit", "file", "chain"], 3);
pub(super) const PRINT_STACK: Sig = sig("print_stack", &["f", "limit", "file"], 3);
pub(super) const FORMAT_STACK: Sig = sig("format_stack", &["f", "limit"], 2);
pub(super) const EXTRACT_STACK: Sig = sig("extract_stack", &["f", "limit"], 2);
pub(super) const CLEAR_FRAMES: Sig = sig("clear_frames", &["tb"], 0);
pub(super) const WALK_STACK: Sig = sig("walk_stack", &["f"], 0);
pub(super) const WALK_TB: Sig = sig("walk_tb", &["tb"], 0);
pub(super) const WALK_TB_WITH_FULL_POSITIONS: Sig = sig("_walk_tb_with_full_positions", &["tb"], 0);
pub(super) const GET_CODE_POSITION: Sig =
    sig("_get_code_position", &["code", "instruction_index"], 0);
pub(super) const BYTE_OFFSET_TO_CHARACTER_OFFSET: Sig =
    sig("_byte_offset_to_character_offset", &["str", "offset"], 0);
pub(super) const EXTRACT_CARET_ANCHORS: Sig =
    sig("_extract_caret_anchors_from_line_segment", &["segment"], 0);
pub(super) const DISPLAY_WIDTH: Sig = sig("_display_width", &["line", "offset"], 0);
pub(super) const SUBSTITUTION_COST: Sig = sig("_substitution_cost", &["ch_a", "ch_b"], 0);
pub(super) const COMPUTE_SUGGESTION_ERROR: Sig = sig(
    "_compute_suggestion_error",
    &["exc_value", "tb", "wrong_name"],
    0,
);
pub(super) const LEVENSHTEIN_DISTANCE: Sig =
    sig("_levenshtein_distance", &["a", "b", "max_cost"], 0);

pub(super) const SENTINEL_REPR: Sig = sig("_Sentinel.__repr__", &["self"], 0);

pub(super) const FS_INIT: Sig = sig_kw(
    "FrameSummary.__init__",
    &["self", "filename", "lineno", "name"],
    0,
    &[
        "lookup_line",
        "locals",
        "line",
        "end_lineno",
        "colno",
        "end_colno",
    ],
);
pub(super) const FS_EQ: Sig = sig("FrameSummary.__eq__", &["self", "other"], 0);
pub(super) const FS_GETITEM: Sig = sig("FrameSummary.__getitem__", &["self", "pos"], 0);
pub(super) const FS_ITER: Sig = sig("FrameSummary.__iter__", &["self"], 0);
pub(super) const FS_REPR: Sig = sig("FrameSummary.__repr__", &["self"], 0);
pub(super) const FS_LEN: Sig = sig("FrameSummary.__len__", &["self"], 0);

pub(super) const SS_EXTRACT: Sig = sig_kw(
    "StackSummary.extract",
    &["klass", "frame_gen"],
    0,
    &["limit", "lookup_lines", "capture_locals"],
);
pub(super) const SS_EXTRACT_EXTENDED: Sig = sig_kw(
    "StackSummary._extract_from_extended_frame_gen",
    &["klass", "frame_gen"],
    0,
    &["limit", "lookup_lines", "capture_locals"],
);
pub(super) const SS_FROM_LIST: Sig = sig("StackSummary.from_list", &["klass", "a_list"], 0);
pub(super) const SS_FORMAT_FRAME_SUMMARY: Sig = sig(
    "StackSummary.format_frame_summary",
    &["self", "frame_summary"],
    0,
);
pub(super) const SS_FORMAT: Sig = sig("StackSummary.format", &["self"], 0);

pub(super) const CTX_INIT: Sig = sig("_ExceptionPrintContext.__init__", &["self"], 0);
pub(super) const CTX_INDENT: Sig = sig("_ExceptionPrintContext.indent", &["self"], 0);
pub(super) const CTX_EMIT: Sig = sig(
    "_ExceptionPrintContext.emit",
    &["self", "text_gen", "margin_char"],
    1,
);

pub(super) const TE_INIT: Sig = sig_kw(
    "TracebackException.__init__",
    &["self", "exc_type", "exc_value", "exc_traceback"],
    0,
    &[
        "limit",
        "lookup_lines",
        "capture_locals",
        "compact",
        "max_group_width",
        "max_group_depth",
        "_seen",
    ],
);
pub(super) const TE_FROM_EXCEPTION: Sig = Sig {
    qualname: "TracebackException.from_exception",
    params: &["cls", "exc"],
    posonly: 0,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    var_kw: true,
};
pub(super) const TE_LOAD_LINES: Sig = sig("TracebackException._load_lines", &["self"], 0);
pub(super) const TE_EQ: Sig = sig("TracebackException.__eq__", &["self", "other"], 0);
pub(super) const TE_STR: Sig = sig("TracebackException.__str__", &["self"], 0);
pub(super) const TE_FORMAT_EXCEPTION_ONLY: Sig =
    sig("TracebackException.format_exception_only", &["self"], 0);
pub(super) const TE_FORMAT_SYNTAX_ERROR: Sig = sig(
    "TracebackException._format_syntax_error",
    &["self", "stype"],
    0,
);
pub(super) const TE_FORMAT: Sig = sig_kw(
    "TracebackException.format",
    &["self"],
    0,
    &["chain", "_ctx"],
);
pub(super) const TE_PRINT: Sig =
    sig_kw("TracebackException.print", &["self"], 0, &["file", "chain"]);
