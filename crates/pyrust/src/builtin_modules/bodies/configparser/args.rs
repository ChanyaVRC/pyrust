//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/configparser.py`.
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
    /// `co_qualname` (`"RawConfigParser.get"`).
    pub(super) qualname: &'static str,
    /// Positional-or-keyword parameters, `self` included.
    pub(super) params: &'static [&'static str],
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `configparser` has a default.
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// A signature with only positional-or-keyword parameters.
pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}

/// A signature with keyword-only parameters (and optionally `**kwargs`).
pub(super) const fn sig_kw(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
    var_kw: bool,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        var_pos: false,
        kwonly,
        var_kw,
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional-or-keyword slots followed by the keyword-only slots,
    /// `None` where the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `dflt()` when it was not passed.
    pub(super) fn or(&mut self, i: usize, dflt: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(dflt)
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.or(i, Value::none)
    }

    /// The bound value of slot `i`, or `dflt` (a default object).
    pub(super) fn or_value(&mut self, i: usize, dflt: &Value) -> Value {
        self.slots[i].take().unwrap_or_else(|| dflt.clone())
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
            None if sig.var_kw => {
                if var_kw.iter().any(|(k, _): &(String, Value)| k == name) {
                    return Err(type_error(format!(
                        "{}() got multiple values for keyword argument '{name}'",
                        sig.qualname
                    )));
                }
                var_kw.push((name.to_string(), arg.value.clone()));
            }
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
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

// ---------------------------------------------------------------------------
// Signatures of every `def` in `Lib/configparser.py`
// ---------------------------------------------------------------------------

const SELF: &[&str] = &["self"];
const SELF_SECTION: &[&str] = &["self", "section"];
const SELF_SECTION_OPTION: &[&str] = &["self", "section", "option"];
const SELF_KEY: &[&str] = &["self", "key"];
const SELF_KEY_VALUE: &[&str] = &["self", "key", "value"];
const GET_KW: &[&str] = &["raw", "vars", "fallback"];
const INTERP_GET: &[&str] = &["self", "parser", "section", "option", "value", "defaults"];
const INTERP_SET: &[&str] = &["self", "parser", "section", "option", "value"];
const INTERPOLATE_SOME: &[&str] = &[
    "self", "parser", "option", "accum", "rest", "section", "map", "depth",
];

// Exceptions.
pub(super) const ERROR_INIT: Sig = sig("Error.__init__", &["self", "msg"], 1);
pub(super) const ERROR_REPR: Sig = sig("Error.__repr__", SELF, 0);
pub(super) const NO_SECTION_INIT: Sig = sig("NoSectionError.__init__", SELF_SECTION, 0);
pub(super) const DUP_SECTION_INIT: Sig = sig(
    "DuplicateSectionError.__init__",
    &["self", "section", "source", "lineno"],
    2,
);
pub(super) const DUP_OPTION_INIT: Sig = sig(
    "DuplicateOptionError.__init__",
    &["self", "section", "option", "source", "lineno"],
    2,
);
pub(super) const NO_OPTION_INIT: Sig =
    sig("NoOptionError.__init__", &["self", "option", "section"], 0);
pub(super) const INTERP_ERROR_INIT: Sig = sig(
    "InterpolationError.__init__",
    &["self", "option", "section", "msg"],
    0,
);
pub(super) const INTERP_MISSING_INIT: Sig = sig(
    "InterpolationMissingOptionError.__init__",
    &["self", "option", "section", "rawval", "reference"],
    0,
);
pub(super) const INTERP_DEPTH_INIT: Sig = sig(
    "InterpolationDepthError.__init__",
    &["self", "option", "section", "rawval"],
    0,
);
pub(super) const PARSING_INIT: Sig = sig("ParsingError.__init__", &["self", "source"], 0);
pub(super) const PARSING_APPEND: Sig = sig("ParsingError.append", &["self", "lineno", "line"], 0);
pub(super) const MISSING_HEADER_INIT: Sig = sig(
    "MissingSectionHeaderError.__init__",
    &["self", "filename", "lineno", "line"],
    0,
);

// Interpolation classes.
pub(super) const I_BEFORE_GET: Sig = sig("Interpolation.before_get", INTERP_GET, 0);
pub(super) const I_BEFORE_SET: Sig = sig("Interpolation.before_set", INTERP_SET, 0);
pub(super) const I_BEFORE_READ: Sig = sig("Interpolation.before_read", INTERP_SET, 0);
pub(super) const I_BEFORE_WRITE: Sig = sig("Interpolation.before_write", INTERP_SET, 0);
pub(super) const BI_BEFORE_GET: Sig = sig("BasicInterpolation.before_get", INTERP_GET, 0);
pub(super) const BI_BEFORE_SET: Sig = sig("BasicInterpolation.before_set", INTERP_SET, 0);
pub(super) const BI_INTERPOLATE_SOME: Sig =
    sig("BasicInterpolation._interpolate_some", INTERPOLATE_SOME, 0);
pub(super) const EI_BEFORE_GET: Sig = sig("ExtendedInterpolation.before_get", INTERP_GET, 0);
pub(super) const EI_BEFORE_SET: Sig = sig("ExtendedInterpolation.before_set", INTERP_SET, 0);
pub(super) const EI_INTERPOLATE_SOME: Sig = sig(
    "ExtendedInterpolation._interpolate_some",
    INTERPOLATE_SOME,
    0,
);
pub(super) const LI_INIT: Sig = Sig {
    qualname: "LegacyInterpolation.__init__",
    params: SELF,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    var_kw: true,
};
pub(super) const LI_BEFORE_GET: Sig = sig(
    "LegacyInterpolation.before_get",
    &["self", "parser", "section", "option", "value", "vars"],
    0,
);
pub(super) const LI_BEFORE_SET: Sig = sig("LegacyInterpolation.before_set", INTERP_SET, 0);
pub(super) const LI_REPLACE: Sig = sig(
    "LegacyInterpolation._interpolation_replace",
    &["match", "parser"],
    0,
);

// RawConfigParser.
pub(super) const RCP_INIT: Sig = sig_kw(
    "RawConfigParser.__init__",
    &["self", "defaults", "dict_type", "allow_no_value"],
    3,
    &[
        "delimiters",
        "comment_prefixes",
        "inline_comment_prefixes",
        "strict",
        "empty_lines_in_values",
        "default_section",
        "interpolation",
        "converters",
    ],
    false,
);
pub(super) const RCP_DEFAULTS: Sig = sig("RawConfigParser.defaults", SELF, 0);
pub(super) const RCP_SECTIONS: Sig = sig("RawConfigParser.sections", SELF, 0);
pub(super) const RCP_ADD_SECTION: Sig = sig("RawConfigParser.add_section", SELF_SECTION, 0);
pub(super) const RCP_HAS_SECTION: Sig = sig("RawConfigParser.has_section", SELF_SECTION, 0);
pub(super) const RCP_OPTIONS: Sig = sig("RawConfigParser.options", SELF_SECTION, 0);
pub(super) const RCP_READ: Sig = sig(
    "RawConfigParser.read",
    &["self", "filenames", "encoding"],
    1,
);
pub(super) const RCP_READ_FILE: Sig = sig("RawConfigParser.read_file", &["self", "f", "source"], 1);
pub(super) const RCP_READ_STRING: Sig = sig(
    "RawConfigParser.read_string",
    &["self", "string", "source"],
    1,
);
pub(super) const RCP_READ_DICT: Sig = sig(
    "RawConfigParser.read_dict",
    &["self", "dictionary", "source"],
    1,
);
pub(super) const RCP_GET: Sig =
    sig_kw("RawConfigParser.get", SELF_SECTION_OPTION, 0, GET_KW, false);
pub(super) const RCP_GET_PRIVATE: Sig = sig_kw(
    "RawConfigParser._get",
    &["self", "section", "conv", "option"],
    0,
    &[],
    true,
);
pub(super) const RCP_GET_CONV: Sig = sig_kw(
    "RawConfigParser._get_conv",
    &["self", "section", "option", "conv"],
    0,
    GET_KW,
    true,
);
pub(super) const RCP_GETINT: Sig = sig_kw(
    "RawConfigParser.getint",
    SELF_SECTION_OPTION,
    0,
    GET_KW,
    true,
);
pub(super) const RCP_GETFLOAT: Sig = sig_kw(
    "RawConfigParser.getfloat",
    SELF_SECTION_OPTION,
    0,
    GET_KW,
    true,
);
pub(super) const RCP_GETBOOLEAN: Sig = sig_kw(
    "RawConfigParser.getboolean",
    SELF_SECTION_OPTION,
    0,
    GET_KW,
    true,
);
pub(super) const RCP_ITEMS: Sig = sig(
    "RawConfigParser.items",
    &["self", "section", "raw", "vars"],
    3,
);
pub(super) const RCP_POPITEM: Sig = sig("RawConfigParser.popitem", SELF, 0);
pub(super) const RCP_OPTIONXFORM: Sig =
    sig("RawConfigParser.optionxform", &["self", "optionstr"], 0);
pub(super) const RCP_HAS_OPTION: Sig = sig("RawConfigParser.has_option", SELF_SECTION_OPTION, 0);
pub(super) const RCP_SET: Sig = sig(
    "RawConfigParser.set",
    &["self", "section", "option", "value"],
    1,
);
pub(super) const RCP_WRITE: Sig = sig(
    "RawConfigParser.write",
    &["self", "fp", "space_around_delimiters"],
    1,
);
pub(super) const RCP_WRITE_SECTION: Sig = sig(
    "RawConfigParser._write_section",
    &["self", "fp", "section_name", "section_items", "delimiter"],
    0,
);
pub(super) const RCP_REMOVE_OPTION: Sig =
    sig("RawConfigParser.remove_option", SELF_SECTION_OPTION, 0);
pub(super) const RCP_REMOVE_SECTION: Sig = sig("RawConfigParser.remove_section", SELF_SECTION, 0);
pub(super) const RCP_GETITEM: Sig = sig("RawConfigParser.__getitem__", SELF_KEY, 0);
pub(super) const RCP_SETITEM: Sig = sig("RawConfigParser.__setitem__", SELF_KEY_VALUE, 0);
pub(super) const RCP_DELITEM: Sig = sig("RawConfigParser.__delitem__", SELF_KEY, 0);
pub(super) const RCP_CONTAINS: Sig = sig("RawConfigParser.__contains__", SELF_KEY, 0);
pub(super) const RCP_LEN: Sig = sig("RawConfigParser.__len__", SELF, 0);
pub(super) const RCP_ITER: Sig = sig("RawConfigParser.__iter__", SELF, 0);
pub(super) const RCP_READ_PRIVATE: Sig = sig("RawConfigParser._read", &["self", "fp", "fpname"], 0);
pub(super) const RCP_JOIN: Sig = sig("RawConfigParser._join_multiline_values", SELF, 0);
pub(super) const RCP_READ_DEFAULTS: Sig =
    sig("RawConfigParser._read_defaults", &["self", "defaults"], 0);
pub(super) const RCP_HANDLE_ERROR: Sig = sig(
    "RawConfigParser._handle_error",
    &["self", "exc", "fpname", "lineno", "line"],
    0,
);
pub(super) const RCP_UNIFY: Sig = sig(
    "RawConfigParser._unify_values",
    &["self", "section", "vars"],
    0,
);
pub(super) const RCP_TO_BOOL: Sig =
    sig("RawConfigParser._convert_to_boolean", &["self", "value"], 0);
pub(super) const RCP_VALIDATE: Sig = sig_kw(
    "RawConfigParser._validate_value_types",
    SELF,
    0,
    &["section", "option", "value"],
    false,
);
pub(super) const RCP_CONVERTERS: Sig = sig("RawConfigParser.converters", SELF, 0);

// ConfigParser.
pub(super) const CP_SET: Sig = sig(
    "ConfigParser.set",
    &["self", "section", "option", "value"],
    1,
);
pub(super) const CP_ADD_SECTION: Sig = sig("ConfigParser.add_section", SELF_SECTION, 0);
pub(super) const CP_READ_DEFAULTS: Sig =
    sig("ConfigParser._read_defaults", &["self", "defaults"], 0);

// SectionProxy.
pub(super) const SP_INIT: Sig = sig("SectionProxy.__init__", &["self", "parser", "name"], 0);
pub(super) const SP_REPR: Sig = sig("SectionProxy.__repr__", SELF, 0);
pub(super) const SP_GETITEM: Sig = sig("SectionProxy.__getitem__", SELF_KEY, 0);
pub(super) const SP_SETITEM: Sig = sig("SectionProxy.__setitem__", SELF_KEY_VALUE, 0);
pub(super) const SP_DELITEM: Sig = sig("SectionProxy.__delitem__", SELF_KEY, 0);
pub(super) const SP_CONTAINS: Sig = sig("SectionProxy.__contains__", SELF_KEY, 0);
pub(super) const SP_LEN: Sig = sig("SectionProxy.__len__", SELF, 0);
pub(super) const SP_ITER: Sig = sig("SectionProxy.__iter__", SELF, 0);
pub(super) const SP_OPTIONS: Sig = sig("SectionProxy._options", SELF, 0);
pub(super) const SP_PARSER: Sig = sig("SectionProxy.parser", SELF, 0);
pub(super) const SP_NAME: Sig = sig("SectionProxy.name", SELF, 0);
pub(super) const SP_GET: Sig = sig_kw(
    "SectionProxy.get",
    &["self", "option", "fallback"],
    1,
    &["raw", "vars", "_impl"],
    true,
);

// ConverterMapping.
pub(super) const CM_INIT: Sig = sig("ConverterMapping.__init__", &["self", "parser"], 0);
pub(super) const CM_GETITEM: Sig = sig("ConverterMapping.__getitem__", SELF_KEY, 0);
pub(super) const CM_SETITEM: Sig = sig("ConverterMapping.__setitem__", SELF_KEY_VALUE, 0);
pub(super) const CM_DELITEM: Sig = sig("ConverterMapping.__delitem__", SELF_KEY, 0);
pub(super) const CM_ITER: Sig = sig("ConverterMapping.__iter__", SELF, 0);
pub(super) const CM_LEN: Sig = sig("ConverterMapping.__len__", SELF, 0);
