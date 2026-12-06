//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/inspect.py`, and the signature table of every native `def`.
//!
//! They are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments, then missing
//! keyword-only arguments.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"Signature.bind"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` / `cls` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters.
    pub(super) kwonly: &'static [&'static str],
    /// The keyword-only parameters without a default.
    pub(super) kwonly_required: &'static [&'static str],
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
        kwonly_required: &[],
        var_kw: false,
    }
}

/// `def qualname(params..., *, kwonly...)`; every keyword-only parameter
/// has a default.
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
        kwonly_required: &[],
        var_kw: false,
    }
}

/// `def qualname(self, /, *args, **kwargs)`.
pub(super) const fn sig_self_star_kw(qualname: &'static str) -> Sig {
    Sig {
        qualname,
        params: &["self"],
        posonly: 1,
        defaults: 0,
        var_pos: true,
        kwonly: &[],
        kwonly_required: &[],
        var_kw: true,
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

    /// The bound value of slot `i`, or the given Python bool.
    pub(super) fn or_bool(&mut self, i: usize, value: bool) -> Value {
        self.or(i, || Value::bool_(value))
    }

    /// The bound value of slot `i`, or the given Python int.
    pub(super) fn or_int(&mut self, i: usize, value: i64) -> Value {
        self.or(i, || Value::int(value))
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
    let mut var_kw: Vec<(String, Value)> = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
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
            Some(i) if i < sig.posonly => {
                if sig.var_kw {
                    var_kw.push((name.to_string(), arg.value.clone()));
                } else {
                    posonly_as_kw.push(sig.params[i]);
                }
            }
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => {
                if var_kw.iter().any(|(k, _)| k == name) {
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
    if !posonly_as_kw.is_empty() {
        return Err(type_error(format!(
            "{}() got some positional-only arguments passed as keyword arguments: '{}'",
            sig.qualname,
            posonly_as_kw.join(", ")
        )));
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
    let missing_kw: Vec<&str> = sig
        .kwonly
        .iter()
        .enumerate()
        .filter(|(i, name)| slots[n + i].is_none() && sig.kwonly_required.contains(name))
        .map(|(_, name)| *name)
        .collect();
    if !missing_kw.is_empty() {
        return Err(type_error(format!(
            "{}() missing {} required keyword-only argument{}: {}",
            sig.qualname,
            missing_kw.len(),
            plural(missing_kw.len()),
            format_names(&missing_kw)
        )));
    }
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

// ---------------------------------------------------------------------------
// The `def`s of `Lib/inspect.py`
// ---------------------------------------------------------------------------

pub(super) const GET_ANNOTATIONS: Sig = sig_kw(
    "get_annotations",
    &["obj"],
    0,
    &["globals", "locals", "eval_str"],
);
pub(super) const ISMODULE: Sig = sig("ismodule", &["object"], 0);
pub(super) const ISCLASS: Sig = sig("isclass", &["object"], 0);
pub(super) const ISMETHOD: Sig = sig("ismethod", &["object"], 0);
pub(super) const ISMETHODDESCRIPTOR: Sig = sig("ismethoddescriptor", &["object"], 0);
pub(super) const ISDATADESCRIPTOR: Sig = sig("isdatadescriptor", &["object"], 0);
pub(super) const ISMEMBERDESCRIPTOR: Sig = sig("ismemberdescriptor", &["object"], 0);
pub(super) const ISGETSETDESCRIPTOR: Sig = sig("isgetsetdescriptor", &["object"], 0);
pub(super) const ISFUNCTION: Sig = sig("isfunction", &["object"], 0);
pub(super) const HAS_CODE_FLAG: Sig = sig("_has_code_flag", &["f", "flag"], 0);
pub(super) const ISGENERATORFUNCTION: Sig = sig("isgeneratorfunction", &["obj"], 0);
pub(super) const HAS_COROUTINE_MARK: Sig = sig("_has_coroutine_mark", &["f"], 0);
pub(super) const MARKCOROUTINEFUNCTION: Sig = sig("markcoroutinefunction", &["func"], 0);
pub(super) const ISCOROUTINEFUNCTION: Sig = sig("iscoroutinefunction", &["obj"], 0);
pub(super) const ISASYNCGENFUNCTION: Sig = sig("isasyncgenfunction", &["obj"], 0);
pub(super) const ISASYNCGEN: Sig = sig("isasyncgen", &["object"], 0);
pub(super) const ISGENERATOR: Sig = sig("isgenerator", &["object"], 0);
pub(super) const ISCOROUTINE: Sig = sig("iscoroutine", &["object"], 0);
pub(super) const ISAWAITABLE: Sig = sig("isawaitable", &["object"], 0);
pub(super) const ISTRACEBACK: Sig = sig("istraceback", &["object"], 0);
pub(super) const ISFRAME: Sig = sig("isframe", &["object"], 0);
pub(super) const ISCODE: Sig = sig("iscode", &["object"], 0);
pub(super) const ISBUILTIN: Sig = sig("isbuiltin", &["object"], 0);
pub(super) const ISMETHODWRAPPER: Sig = sig("ismethodwrapper", &["object"], 0);
pub(super) const ISROUTINE: Sig = sig("isroutine", &["object"], 0);
pub(super) const ISABSTRACT: Sig = sig("isabstract", &["object"], 0);
pub(super) const GETMEMBERS_PRIVATE: Sig =
    sig("_getmembers", &["object", "predicate", "getter"], 0);
pub(super) const GETMEMBERS: Sig = sig("getmembers", &["object", "predicate"], 1);
pub(super) const GETMEMBERS_STATIC: Sig = sig("getmembers_static", &["object", "predicate"], 1);
pub(super) const CLASSIFY_CLASS_ATTRS: Sig = sig("classify_class_attrs", &["cls"], 0);
pub(super) const GETMRO: Sig = sig("getmro", &["cls"], 0);
pub(super) const UNWRAP: Sig = sig_kw("unwrap", &["func"], 0, &["stop"]);
pub(super) const INDENTSIZE: Sig = sig("indentsize", &["line"], 0);
pub(super) const FINDCLASS: Sig = sig("_findclass", &["func"], 0);
pub(super) const FINDDOC: Sig = sig("_finddoc", &["obj"], 0);
pub(super) const GETDOC: Sig = sig("getdoc", &["object"], 0);
pub(super) const CLEANDOC: Sig = sig("cleandoc", &["doc"], 0);
pub(super) const GETFILE: Sig = sig("getfile", &["object"], 0);
pub(super) const GETMODULENAME: Sig = sig("getmodulename", &["path"], 0);
pub(super) const GETSOURCEFILE: Sig = sig("getsourcefile", &["object"], 0);
pub(super) const GETABSFILE: Sig = sig("getabsfile", &["object", "_filename"], 1);
pub(super) const GETMODULE: Sig = sig("getmodule", &["object", "_filename"], 1);
pub(super) const FINDSOURCE: Sig = sig("findsource", &["object"], 0);
pub(super) const GETCOMMENTS: Sig = sig("getcomments", &["object"], 0);
pub(super) const BLOCKFINDER_INIT: Sig = sig("BlockFinder.__init__", &["self"], 0);
pub(super) const BLOCKFINDER_TOKENEATER: Sig = sig(
    "BlockFinder.tokeneater",
    &["self", "type", "token", "srowcol", "erowcol", "line"],
    0,
);
pub(super) const GETBLOCK: Sig = sig("getblock", &["lines"], 0);
pub(super) const GETSOURCELINES: Sig = sig("getsourcelines", &["object"], 0);
pub(super) const GETSOURCE: Sig = sig("getsource", &["object"], 0);
pub(super) const WALKTREE: Sig = sig("walktree", &["classes", "children", "parent"], 0);
pub(super) const GETCLASSTREE: Sig = sig("getclasstree", &["classes", "unique"], 1);
pub(super) const GETARGS: Sig = sig("getargs", &["co"], 0);
pub(super) const GETFULLARGSPEC: Sig = sig("getfullargspec", &["func"], 0);
pub(super) const GETARGVALUES: Sig = sig("getargvalues", &["frame"], 0);
pub(super) const FORMATANNOTATION: Sig = sig("formatannotation", &["annotation", "base_module"], 1);
pub(super) const FORMATANNOTATIONRELATIVETO: Sig =
    sig("formatannotationrelativeto", &["object"], 0);
pub(super) const FORMATARGVALUES: Sig = sig(
    "formatargvalues",
    &[
        "args",
        "varargs",
        "varkw",
        "locals",
        "formatarg",
        "formatvarargs",
        "formatvarkw",
        "formatvalue",
    ],
    4,
);
pub(super) const MISSING_ARGUMENTS: Sig = sig(
    "_missing_arguments",
    &["f_name", "argnames", "pos", "values"],
    0,
);
pub(super) const TOO_MANY: Sig = sig(
    "_too_many",
    &[
        "f_name", "args", "kwonly", "varargs", "defcount", "given", "values",
    ],
    0,
);
pub(super) const GETCALLARGS: Sig = Sig {
    qualname: "getcallargs",
    params: &["func"],
    posonly: 1,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    kwonly_required: &[],
    var_kw: true,
};
pub(super) const GETCLOSUREVARS: Sig = sig("getclosurevars", &["func"], 0);
pub(super) const TRACEBACK_NEW: Sig = sig_kw(
    "Traceback.__new__",
    &[
        "cls",
        "filename",
        "lineno",
        "function",
        "code_context",
        "index",
    ],
    0,
    &["positions"],
);
pub(super) const TRACEBACK_REPR: Sig = sig("Traceback.__repr__", &["self"], 0);
pub(super) const GET_CODE_POSITION_FROM_TB: Sig = sig("_get_code_position_from_tb", &["tb"], 0);
pub(super) const GET_CODE_POSITION: Sig =
    sig("_get_code_position", &["code", "instruction_index"], 0);
pub(super) const GETFRAMEINFO: Sig = sig("getframeinfo", &["frame", "context"], 1);
pub(super) const GETLINENO: Sig = sig("getlineno", &["frame"], 0);
pub(super) const FRAMEINFO_NEW: Sig = sig_kw(
    "FrameInfo.__new__",
    &[
        "cls",
        "frame",
        "filename",
        "lineno",
        "function",
        "code_context",
        "index",
    ],
    0,
    &["positions"],
);
pub(super) const FRAMEINFO_REPR: Sig = sig("FrameInfo.__repr__", &["self"], 0);
pub(super) const GETOUTERFRAMES: Sig = sig("getouterframes", &["frame", "context"], 1);
pub(super) const GETINNERFRAMES: Sig = sig("getinnerframes", &["tb", "context"], 1);
pub(super) const CURRENTFRAME: Sig = sig("currentframe", &[], 0);
pub(super) const MAIN: Sig = sig("_main", &[], 0);
pub(super) const STACK: Sig = sig("stack", &["context"], 1);
pub(super) const TRACE: Sig = sig("trace", &["context"], 1);
pub(super) const STATIC_GETMRO: Sig = sig("_static_getmro", &["klass"], 0);
pub(super) const GET_DUNDER_DICT_OF_CLASS: Sig = sig("_get_dunder_dict_of_class", &["klass"], 0);
pub(super) const CHECK_INSTANCE: Sig = sig("_check_instance", &["obj", "attr"], 0);
pub(super) const CHECK_CLASS: Sig = sig("_check_class", &["klass", "attr"], 0);
pub(super) const SHADOWED_DICT_FROM_MRO_TUPLE: Sig =
    sig("_shadowed_dict_from_mro_tuple", &["mro"], 0);
pub(super) const SHADOWED_DICT: Sig = sig("_shadowed_dict", &["klass"], 0);
pub(super) const GETATTR_STATIC: Sig = sig("getattr_static", &["obj", "attr", "default"], 1);
pub(super) const GETGENERATORSTATE: Sig = sig("getgeneratorstate", &["generator"], 0);
pub(super) const GETGENERATORLOCALS: Sig = sig("getgeneratorlocals", &["generator"], 0);
pub(super) const GETCOROUTINESTATE: Sig = sig("getcoroutinestate", &["coroutine"], 0);
pub(super) const GETCOROUTINELOCALS: Sig = sig("getcoroutinelocals", &["coroutine"], 0);
pub(super) const GETASYNCGENSTATE: Sig = sig("getasyncgenstate", &["agen"], 0);
pub(super) const GETASYNCGENLOCALS: Sig = sig("getasyncgenlocals", &["agen"], 0);
pub(super) const SIGNATURE_GET_USER_DEFINED_METHOD: Sig = sig(
    "_signature_get_user_defined_method",
    &["cls", "method_name"],
    0,
);
pub(super) const SIGNATURE_GET_PARTIAL: Sig = sig(
    "_signature_get_partial",
    &["wrapped_sig", "partial", "extra_args"],
    1,
);
pub(super) const SIGNATURE_BOUND_METHOD: Sig = sig("_signature_bound_method", &["sig"], 0);
pub(super) const SIGNATURE_IS_BUILTIN: Sig = sig("_signature_is_builtin", &["obj"], 0);
pub(super) const SIGNATURE_IS_FUNCTIONLIKE: Sig = sig("_signature_is_functionlike", &["obj"], 0);
pub(super) const SIGNATURE_STRIP_NON_PYTHON_SYNTAX: Sig =
    sig("_signature_strip_non_python_syntax", &["signature"], 0);
pub(super) const SIGNATURE_FROMSTR: Sig = sig(
    "_signature_fromstr",
    &["cls", "obj", "s", "skip_bound_arg"],
    1,
);
pub(super) const SIGNATURE_FROM_BUILTIN: Sig = sig(
    "_signature_from_builtin",
    &["cls", "func", "skip_bound_arg"],
    1,
);
pub(super) const SIGNATURE_FROM_FUNCTION: Sig = sig(
    "_signature_from_function",
    &[
        "cls",
        "func",
        "skip_bound_arg",
        "globals",
        "locals",
        "eval_str",
    ],
    4,
);
pub(super) const DESCRIPTOR_GET: Sig = sig("_descriptor_get", &["descriptor", "obj"], 0);
pub(super) const SIGNATURE_FROM_CALLABLE: Sig = Sig {
    qualname: "_signature_from_callable",
    params: &["obj"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    kwonly: &[
        "follow_wrapper_chains",
        "skip_bound_arg",
        "globals",
        "locals",
        "eval_str",
        "sigcls",
    ],
    kwonly_required: &["sigcls"],
    var_kw: false,
};
pub(super) const KIND_STR: Sig = sig("_ParameterKind.__str__", &["self"], 0);
pub(super) const PARAMETER_INIT: Sig = sig_kw(
    "Parameter.__init__",
    &["self", "name", "kind"],
    0,
    &["default", "annotation"],
);
pub(super) const PARAMETER_REDUCE: Sig = sig("Parameter.__reduce__", &["self"], 0);
pub(super) const PARAMETER_SETSTATE: Sig = sig("Parameter.__setstate__", &["self", "state"], 0);
pub(super) const PARAMETER_REPLACE: Sig = sig_kw(
    "Parameter.replace",
    &["self"],
    0,
    &["name", "kind", "annotation", "default"],
);
pub(super) const PARAMETER_STR: Sig = sig("Parameter.__str__", &["self"], 0);
pub(super) const PARAMETER_REPR: Sig = sig("Parameter.__repr__", &["self"], 0);
pub(super) const PARAMETER_HASH: Sig = sig("Parameter.__hash__", &["self"], 0);
pub(super) const PARAMETER_EQ: Sig = sig("Parameter.__eq__", &["self", "other"], 0);
pub(super) const BA_INIT: Sig = sig(
    "BoundArguments.__init__",
    &["self", "signature", "arguments"],
    0,
);
pub(super) const BA_APPLY_DEFAULTS: Sig = sig("BoundArguments.apply_defaults", &["self"], 0);
pub(super) const BA_EQ: Sig = sig("BoundArguments.__eq__", &["self", "other"], 0);
pub(super) const BA_SETSTATE: Sig = sig("BoundArguments.__setstate__", &["self", "state"], 0);
pub(super) const BA_GETSTATE: Sig = sig("BoundArguments.__getstate__", &["self"], 0);
pub(super) const BA_REPR: Sig = sig("BoundArguments.__repr__", &["self"], 0);
pub(super) const SIGNATURE_INIT: Sig = sig_kw(
    "Signature.__init__",
    &["self", "parameters"],
    1,
    &["return_annotation", "__validate_parameters__"],
);
pub(super) const SIGNATURE_FROM_CALLABLE_METHOD: Sig = sig_kw(
    "Signature.from_callable",
    &["cls", "obj"],
    0,
    &["follow_wrapped", "globals", "locals", "eval_str"],
);
pub(super) const SIGNATURE_REPLACE: Sig = sig_kw(
    "Signature.replace",
    &["self"],
    0,
    &["parameters", "return_annotation"],
);
pub(super) const SIGNATURE_HASH_BASIS: Sig = sig("Signature._hash_basis", &["self"], 0);
pub(super) const SIGNATURE_HASH: Sig = sig("Signature.__hash__", &["self"], 0);
pub(super) const SIGNATURE_EQ: Sig = sig("Signature.__eq__", &["self", "other"], 0);
pub(super) const SIGNATURE_BIND_PRIVATE: Sig = sig_kw(
    "Signature._bind",
    &["self", "args", "kwargs"],
    0,
    &["partial"],
);
pub(super) const SIGNATURE_BIND: Sig = sig_self_star_kw("Signature.bind");
pub(super) const SIGNATURE_BIND_PARTIAL: Sig = sig_self_star_kw("Signature.bind_partial");
pub(super) const SIGNATURE_REDUCE: Sig = sig("Signature.__reduce__", &["self"], 0);
pub(super) const SIGNATURE_SETSTATE: Sig = sig("Signature.__setstate__", &["self", "state"], 0);
pub(super) const SIGNATURE_REPR: Sig = sig("Signature.__repr__", &["self"], 0);
pub(super) const SIGNATURE_STR: Sig = sig("Signature.__str__", &["self"], 0);
pub(super) const SIGNATURE_FN: Sig = sig_kw(
    "signature",
    &["obj"],
    0,
    &["follow_wrapped", "globals", "locals", "eval_str"],
);
