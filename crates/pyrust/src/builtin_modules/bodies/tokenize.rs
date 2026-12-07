// `tokenize` module — 100% native Rust implementation of CPython 3.12.3's
// `Lib/tokenize.py` (issues #3204, #3479).
//
// The tokenizer proper is the stateful native lexer in `tokenize/lexer.rs`
// (shared with `ast` and `tabnanny`).  This file is the module surface around
// it, mirroring the CPython source: `TokenInfo` (a real subclass of a
// `collections.namedtuple`), `TokenError`, `StopTokenizing`, `Untokenizer` and
// `untokenize`, `detect_encoding`, `open`, and the lazy `tokenize()` /
// `generate_tokens()` generators.  The `token` constants and functions are
// re-exported the way `from token import *` does.
//
// Like the Python source, every callable looks module-level helpers up through
// the module namespace (`tok_name`, `EXACT_TOKEN_TYPES`, `lookup`,
// `TextIOWrapper`, `detect_encoding`, `Untokenizer`, ...), so patching them
// behaves as in CPython.
//
// Namespace note: `cookie_re`, `blank_re`, `_compile`, `re`, `functools`,
// `_itertools`, and all 34 CPython 3.12.3 regex constants/tables plus
// `group`/`any`/`maybe`/`_all_string_prefixes`/`_transform_msg` are bound on
// module load for full CPython 3.12.3 parity; `detect_encoding()` still uses
// the fast native PEP 263 scanner.
//
// Reference: <https://docs.python.org/3.12/library/tokenize.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_builtin_exception_subclass, instantiate_exception,
    lookup_exc_class, render_value_repr,
};
use crate::value::{PyClass, PyDict, PyKey, PyModule, PySet, Value, ValueKind};

#[path = "tokenize/encoding.rs"]
mod encoding;
#[path = "tokenize/lexer.rs"]
pub(crate) mod lexer;
#[path = "tokenize/stream.rs"]
mod stream;
#[path = "tokenize/untokenizer.rs"]
mod untokenizer;

type ClassRc = Rc<RefCell<PyClass>>;

const MODULE_DOC: &str = "Tokenization help for Python programs.\n\n\
tokenize(readline) is a generator that breaks a stream of bytes into\n\
Python tokens.  It decodes the bytes according to PEP-0263 for\n\
determining source file encoding.\n\n\
It accepts a readline-like method which is called repeatedly to get the\n\
next line of input (or b\"\" for EOF).  It generates 5-tuples with these\n\
members:\n\n\
    the token type (see token.py)\n\
    the token (a string)\n\
    the starting (row, column) indices of the token (a 2-tuple of ints)\n\
    the ending (row, column) indices of the token (a 2-tuple of ints)\n\
    the original line (string)\n\n\
It is designed to match the working of the Python tokenizer exactly, except\n\
that it produces COMMENT tokens for comments and gives type OP for all\n\
operators.  Additionally, all token lists start with an ENCODING token\n\
which tells you which encoding was used to decode the bytes stream.\n";

const AUTHOR: &str = "Ka-Ping Yee <ping@lfw.org>";
const CREDITS: &str = "GvR, ESR, Tim Peters, Thomas Wouters, Fred Drake, \
Skip Montanaro, Raymond Hettinger, Trent Nelson, Michael Foord";

/// The names `__all__` adds to `token.__all__`.
const EXTRA_ALL: [&str; 5] = [
    "tokenize",
    "generate_tokens",
    "detect_encoding",
    "untokenize",
    "TokenInfo",
];

// Token types the native code compares against (`Lib/token.py` values).
const TOK_OP: i64 = lexer::TOK_OP;
const TOK_ENCODING: i64 = 67;

// Per-interpreter state (`gil_local!`):
// (a) Why: the lazy generators and `TokenInfo` constructors are native
//     helpers without a module reference, yet they build `TokenInfo`
//     instances and raise `TokenError`.
// (b) Every generation is kept (a re-import after `del sys.modules[...]`
//     creates new classes); the newest one is used, like CPython's module
//     global lookup after a reload.
pyrust_core::gil_local! {
    static TOKEN_INFO_CLASSES: RefCell<Vec<ClassRc>> = const { RefCell::new(Vec::new()) };
    static TOKEN_ERROR_CLASSES: RefCell<Vec<ClassRc>> = const { RefCell::new(Vec::new()) };
}

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

// The `def`s of `Lib/tokenize.py`: CPython reports arity errors for these in
// the interpreter's `initialize_locals` wording, not the macro's.
const SIG_TOKENIZE: Sig = sig("tokenize", &["readline"], 0);
const SIG_GENERATE_TOKENS: Sig = sig("generate_tokens", &["readline"], 0);
const SIG_DETECT_ENCODING: Sig = sig("detect_encoding", &["readline"], 0);
const SIG_OPEN: Sig = sig("open", &["filename"], 0);
const SIG_UNTOKENIZE: Sig = sig("untokenize", &["iterable"], 0);
const SIG_GET_NORMAL_NAME: Sig = sig("_get_normal_name", &["orig_enc"], 0);
const SIG_ALL_STRING_PREFIXES: Sig = sig("_all_string_prefixes", &[], 0);
const SIG_COMPILE: Sig = sig("_compile", &["expr"], 0);
const SIG_TRANSFORM_MSG: Sig = sig("_transform_msg", &["msg"], 0);
const SIG_MAIN: Sig = sig("main", &[], 0);
const SIG_TOKEN_INFO_REPR: Sig = sig("TokenInfo.__repr__", &["self"], 0);
const SIG_UT_INIT: Sig = sig("Untokenizer.__init__", &["self"], 0);
const SIG_UT_ADD_WHITESPACE: Sig = sig("Untokenizer.add_whitespace", &["self", "start"], 0);
const SIG_UT_ESCAPE_BRACKETS: Sig = sig("Untokenizer.escape_brackets", &["self", "token"], 0);
const SIG_UT_UNTOKENIZE: Sig = sig("Untokenizer.untokenize", &["self", "iterable"], 0);
const SIG_UT_COMPAT: Sig = sig("Untokenizer.compat", &["self", "token", "iterable"], 0);

// ---------------------------------------------------------------------------
// Interpreter plumbing shared by the submodules
// ---------------------------------------------------------------------------

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

/// A builtin function (`len`, `open`, ...), the way the source reaches it
/// through the builtins namespace.
fn builtin(interp: &mut Interpreter, name: &'static str, pos: &[Value]) -> Result<Value> {
    call_pos(interp, Value::builtin_function(name), pos)
}

/// A module-level global of `tokenize` (`tok_name`, `lookup`, ...), read from
/// the live module namespace so that patching it takes effect.
fn module_global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("tokenize")?;
    interp.get_attr(&module, name)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if let Some(text) = value.as_str() {
        return Ok(!text.is_empty());
    }
    interp.truthy_value(value)
}

fn binary(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

fn compare(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    let result = binary(interp, a, op, b)?;
    truthy(interp, &result)
}

/// `str(value)`.
fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    interp.render_value_as_str(value)
}

/// `repr(value)`.
fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    render_value_repr(interp, value)
}

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn syntax_error(msg: impl Into<String>) -> PyError {
    PyError::named("SyntaxError", msg.into())
}

/// Whether `err` is an instance of the built-in exception `name` (or of a
/// subclass of it).
fn error_is(err: &PyError, name: &str) -> bool {
    use pyrust_core::PyErrorKind;
    match err.kind() {
        PyErrorKind::Named(class, _) => class.as_ref() == name,
        PyErrorKind::KeyError(_) => name == "KeyError",
        PyErrorKind::AttributeError { .. } => name == "AttributeError",
        PyErrorKind::Class(class, _) => class_is_builtin_exception_subclass(class, name),
        PyErrorKind::Raised(exc) => match exc.kind() {
            ValueKind::PyInstance(inst) => {
                class_is_builtin_exception_subclass(&inst.borrow().class, name)
            }
            ValueKind::PyClass(class) => class_is_builtin_exception_subclass(class, name),
            _ => false,
        },
        _ => false,
    }
}

/// Run `f`.  An error accepted by `swallow` is handed back as `Ok(Err(err))`
/// after the traceback frames recorded while it unwound are dropped, so the
/// swallowed exception (CPython's `except` clause) does not leak frames into a
/// later, unrelated exception.  Any other error propagates unchanged.
fn try_swallow<T>(
    f: impl FnOnce() -> Result<T>,
    swallow: impl FnOnce(&PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(err) if swallow(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

/// `TokenError(msg, (line, col))`.
fn token_error(msg: String, line: u32, col: u32) -> PyError {
    let args = vec![
        Value::string(msg.as_str()),
        Value::tuple(vec![
            Value::int(i64::from(line)),
            Value::int(i64::from(col)),
        ]),
    ];
    match TOKEN_ERROR_CLASSES.with(|classes| classes.borrow().last().cloned()) {
        Some(class) => PyError::raised(instantiate_exception(class, args)),
        None => PyError::runtime("tokenize is not initialised".to_string()),
    }
}

/// The newest `TokenInfo` class.
fn token_info_class() -> Result<Value> {
    TOKEN_INFO_CLASSES
        .with(|classes| classes.borrow().last().cloned())
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("tokenize is not initialised".to_string()))
}

// ---------------------------------------------------------------------------
// TokenInfo
// ---------------------------------------------------------------------------

/// `TokenInfo.__repr__`.
fn token_info_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let fields = interp.collect_iterable(this)?;
    let mut items: Vec<Value> = fields;
    let ty = items.first().cloned().unwrap_or_else(Value::none);
    // annotated_type = '%d (%s)' % (self.type, tok_name[self.type])
    let tok_name = module_global(interp, "tok_name")?;
    let name = crate::builtin_modules::operator::getitem_value(interp, tok_name, ty.clone())?;
    let annotated = binary(
        interp,
        &Value::string("%d (%s)"),
        BinaryOp::Mod,
        &Value::tuple(vec![ty, name]),
    )?;
    if let Some(first) = items.first_mut() {
        *first = annotated;
    }
    // 'TokenInfo(type=%s, string=%r, start=%r, end=%r, line=%r)' % self._replace(type=annotated_type)
    binary(
        interp,
        &Value::string("TokenInfo(type=%s, string=%r, start=%r, end=%r, line=%r)"),
        BinaryOp::Mod,
        &Value::tuple(items),
    )
}

/// `TokenInfo.exact_type`.
fn token_info_exact_type(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let ty = interp.get_attr(this, "type")?;
    let is_op = match ty.as_int() {
        Some(n) => n == TOK_OP,
        None => compare(interp, &ty, BinaryOp::Eq, &Value::int(TOK_OP))?,
    };
    if is_op {
        let string = interp.get_attr(this, "string")?;
        let exact = module_global(interp, "EXACT_TOKEN_TYPES")?;
        let contains = binary(interp, &string, BinaryOp::In, &exact)?;
        if truthy(interp, &contains)? {
            return crate::builtin_modules::operator::getitem_value(interp, exact, string);
        }
    }
    Ok(ty)
}

/// A failure of the lexer behind `generate_tokens`, raised as
/// `tokenize.generate_tokens` raises it (`TokenError` for a plain syntax
/// error, the `IndentationError` / `TabError` itself otherwise).  Used by
/// `inspect.getblock`, which drives the lexer line by line itself; the
/// `tokenize` module must have been imported.
pub(crate) fn lex_error_for(lexer: &lexer::StatefulLexer, err: lexer::LexError) -> PyError {
    stream::lex_error(lexer, err)
}

// ---------------------------------------------------------------------------
// Module wiring
// ---------------------------------------------------------------------------

/// The 25 valid Python string prefixes matching CPython 3.12.3's
/// `tokenize._all_string_prefixes()`.
const ALL_STRING_PREFIXES: [&str; 25] = [
    "", "b", "B", "r", "R", "u", "U", "f", "F", "br", "bR", "Br", "BR", "rb", "rB", "Rb", "RB",
    "fr", "fR", "Fr", "FR", "rf", "rF", "Rf", "RF",
];

fn regex_group_strs(choices: &[&str]) -> String {
    let mut out = String::from("(");
    for (idx, choice) in choices.iter().enumerate() {
        if idx > 0 {
            out.push('|');
        }
        out.push_str(choice);
    }
    out.push(')');
    out
}

fn regex_any_strs(choices: &[&str]) -> String {
    let mut out = regex_group_strs(choices);
    out.push('*');
    out
}

fn regex_maybe_strs(choices: &[&str]) -> String {
    let mut out = regex_group_strs(choices);
    out.push('?');
    out
}

/// Check that a `*choices` call has no keyword arguments and join as
/// `'(' + '|'.join(choices) + ')'`, matching CPython's `group(*choices)`.
fn py_group(fn_name: &str, args: &[ExpandedCallArg]) -> Result<String> {
    let mut parts: Vec<&str> = Vec::with_capacity(args.len());
    for (idx, arg) in args.iter().enumerate() {
        if let Some(kw) = &arg.name {
            return Err(type_error(format!(
                "{fn_name}() got an unexpected keyword argument '{kw}'"
            )));
        }
        let Some(s) = arg.value.as_str() else {
            return Err(type_error(format!(
                "sequence item {idx}: expected str instance, {} found",
                pyrust_core::error_type_name(&arg.value)
            )));
        };
        parts.push(s);
    }
    Ok(regex_group_strs(&parts))
}

fn all_string_prefixes_set() -> Value {
    let mut set = PySet::default();
    for prefix in ALL_STRING_PREFIXES {
        set.insert(PyKey::str_from(prefix));
    }
    Value::set(set)
}

/// Wire what the CPython source gets from its imports and class statements:
/// the `from token import *` names, `__all__`, the `collections.namedtuple`
/// base of `TokenInfo`, and the `codecs` / `io` / `sys` / `collections` /
/// `re` / `functools` / `itertools` / `builtins.open` module globals plus all
/// CPython 3.12.3 regex constants and tables.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // from token import *; from token import EXACT_TOKEN_TYPES
    let token = interp.load_module("token")?;
    let token_all = interp.get_attr(&token, "__all__")?;
    let names = interp.collect_iterable(&token_all)?;
    let mut exported = Vec::with_capacity(names.len() + EXTRA_ALL.len());
    for name in &names {
        let Some(text) = name.as_str() else { continue };
        let value = interp.get_attr(&token, text)?;
        module.borrow_mut().insert_attr(text.to_string(), value);
        exported.push(name.clone());
    }
    let exact = interp.get_attr(&token, "EXACT_TOKEN_TYPES")?;
    module
        .borrow_mut()
        .insert_attr("EXACT_TOKEN_TYPES".to_string(), exact.clone());
    // __all__ = token.__all__ + ["tokenize", ...]
    exported.extend(EXTRA_ALL.iter().map(Value::string));
    module
        .borrow_mut()
        .insert_attr("__all__".to_string(), Value::list(exported));

    // from builtins import open as _builtin_open; from codecs import lookup,
    // BOM_UTF8; from io import TextIOWrapper; import collections, functools,
    // itertools as _itertools, re, sys
    let codecs = interp.load_module("codecs")?;
    let io = interp.load_module("io")?;
    let collections = interp.load_module("collections")?;
    let functools = interp.load_module("functools")?;
    let itertools = interp.load_module("itertools")?;
    let re_mod = interp.load_module("re")?;
    let sys = interp.load_module("sys")?;
    let lookup = interp.get_attr(&codecs, "lookup")?;
    let bom = interp.get_attr(&codecs, "BOM_UTF8")?;
    for (name, value) in [
        ("_builtin_open", Value::builtin_function("open")),
        ("lookup", lookup),
        ("BOM_UTF8", bom),
        ("collections", collections.clone()),
        ("functools", functools.clone()),
        ("_itertools", itertools),
        ("re", re_mod.clone()),
        ("sys", sys),
    ] {
        module.borrow_mut().insert_attr(name.to_string(), value);
    }
    // This runtime's `io` has no `TextIOWrapper` class (text files come from
    // the builtin `open`), so the name is only bound when it exists;
    // `open()` falls back to reopening the file in text mode.
    if let Ok(text_io_wrapper) = interp.get_attr(&io, "TextIOWrapper") {
        module
            .borrow_mut()
            .insert_attr("TextIOWrapper".to_string(), text_io_wrapper);
    }

    // cookie_re & blank_re
    let re_compile = interp.get_attr(&re_mod, "compile")?;
    let re_ascii = interp.get_attr(&re_mod, "ASCII")?;
    let cookie_re = call_pos(
        interp,
        re_compile.clone(),
        &[
            Value::string(r"^[ \t\f]*#.*?coding[:=][ \t]*([-\w.]+)"),
            re_ascii.clone(),
        ],
    )?;
    let blank_re = call_pos(
        interp,
        re_compile,
        &[
            Value::bytes(br"^[ \t\f]*(?:[#\r\n]|$)".to_vec()),
            re_ascii,
        ],
    )?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("cookie_re".to_string(), cookie_re);
        m.insert_attr("blank_re".to_string(), blank_re);
    }

    // @functools.lru_cache def _compile(expr): return re.compile(expr, re.UNICODE)
    let raw_compile = module.borrow().get_attr_value("_compile");
    if let Some(raw_compile) = raw_compile {
        let lru_cache = interp.get_attr(&functools, "lru_cache")?;
        let cached = call_pos(interp, lru_cache, &[raw_compile])?;
        module
            .borrow_mut()
            .insert_attr("_compile".to_string(), cached);
    }

    // CPython 3.12.3 Lib/tokenize.py regex constants and tables
    let whitespace = r"[ \f\t]*";
    let comment = r"#[^\r\n]*";
    let ignore = format!(
        "{whitespace}{}{}",
        regex_any_strs(&[&format!(r"\\\r?\n{whitespace}")]),
        regex_maybe_strs(&[comment])
    );
    let name_re = r"\w+";

    let hexnumber = r"0[xX](?:_?[0-9a-fA-F])+";
    let binnumber = r"0[bB](?:_?[01])+";
    let octnumber = r"0[oO](?:_?[0-7])+";
    let decnumber = r"(?:0(?:_?0)*|[1-9](?:_?[0-9])*)";
    let intnumber = regex_group_strs(&[hexnumber, binnumber, octnumber, decnumber]);
    let exponent = r"[eE][-+]?[0-9](?:_?[0-9])*";
    let pointfloat = format!(
        "{}{}",
        regex_group_strs(&[
            r"[0-9](?:_?[0-9])*\.(?:[0-9](?:_?[0-9])*)?",
            r"\.[0-9](?:_?[0-9])*",
        ]),
        regex_maybe_strs(&[exponent])
    );
    let expfloat = format!(r"[0-9](?:_?[0-9])*{exponent}");
    let floatnumber = regex_group_strs(&[&pointfloat, &expfloat]);
    let imagnumber = regex_group_strs(&[r"[0-9](?:_?[0-9])*[jJ]", &format!(r"{floatnumber}[jJ]")]);
    let number = regex_group_strs(&[&imagnumber, &floatnumber, &intnumber]);

    let string_prefix = regex_group_strs(&ALL_STRING_PREFIXES);
    let single = r"[^'\\]*(?:\\.[^'\\]*)*'";
    let double = r#"[^"\\]*(?:\\.[^"\\]*)*""#;
    let single3 = r"[^'\\]*(?:(?:\\.|'(?!''))[^'\\]*)*'''";
    let double3 = r#"[^"\\]*(?:(?:\\.|"(?!""))[^"\\]*)*""""#;
    let triple = regex_group_strs(&[
        &format!("{string_prefix}'''"),
        &format!(r#"{string_prefix}""""#),
    ]);
    let string_re = regex_group_strs(&[
        &format!(r"{string_prefix}'[^\n'\\]*(?:\\.[^\n'\\]*)*'"),
        &format!(r#"{string_prefix}"[^\n"\\]*(?:\\.[^\n"\\]*)*""#),
    ]);

    // Special = group(*map(re.escape, sorted(EXACT_TOKEN_TYPES, reverse=True)))
    let mut exact_keys: Vec<String> = interp
        .collect_iterable(&exact)?
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    exact_keys.sort_by(|a, b| b.cmp(a));
    let re_escape = interp.get_attr(&re_mod, "escape")?;
    let mut escaped_ops: Vec<String> = Vec::with_capacity(exact_keys.len());
    for op in &exact_keys {
        let esc = call_pos(interp, re_escape.clone(), &[Value::string(op.as_str())])?;
        if let Some(s) = esc.as_str() {
            escaped_ops.push(s.to_string());
        }
    }
    let escaped_refs: Vec<&str> = escaped_ops.iter().map(String::as_str).collect();
    let special = regex_group_strs(&escaped_refs);
    let funny = regex_group_strs(&[r"\r?\n", &special]);

    let plain_token = regex_group_strs(&[&number, &funny, &string_re, name_re]);
    let token_re = format!("{ignore}{plain_token}");

    let cont_str = regex_group_strs(&[
        &format!(
            r"{string_prefix}'[^\n'\\]*(?:\\.[^\n'\\]*)*{}",
            regex_group_strs(&["'", r"\\\r?\n"])
        ),
        &format!(
            r#"{string_prefix}"[^\n"\\]*(?:\\.[^\n"\\]*)*{}"#,
            regex_group_strs(&["\"", r"\\\r?\n"])
        ),
    ]);
    let pseudo_extras = regex_group_strs(&[r"\\\r?\n|\Z", comment, &triple]);
    let pseudo_token = format!(
        "{whitespace}{}",
        regex_group_strs(&[&pseudo_extras, &number, &funny, &cont_str, name_re])
    );

    let mut endpats = PyDict::default();
    let mut single_quoted = PySet::default();
    let mut triple_quoted = PySet::default();
    for prefix in ALL_STRING_PREFIXES {
        let sq = format!("{prefix}'");
        let dq = format!("{prefix}\"");
        let sq3 = format!("{prefix}'''");
        let dq3 = format!("{prefix}\"\"\"");
        endpats.insert(PyKey::str_from(&sq), Value::string(single));
        endpats.insert(PyKey::str_from(&dq), Value::string(double));
        endpats.insert(PyKey::str_from(&sq3), Value::string(single3));
        endpats.insert(PyKey::str_from(&dq3), Value::string(double3));
        single_quoted.insert(PyKey::str_from(&dq));
        single_quoted.insert(PyKey::str_from(&sq));
        triple_quoted.insert(PyKey::str_from(&dq3));
        triple_quoted.insert(PyKey::str_from(&sq3));
    }

    {
        let mut m = module.borrow_mut();
        for (k, v) in [
            ("Whitespace", Value::string(whitespace)),
            ("Comment", Value::string(comment)),
            ("Ignore", Value::string(ignore)),
            ("Name", Value::string(name_re)),
            ("Hexnumber", Value::string(hexnumber)),
            ("Binnumber", Value::string(binnumber)),
            ("Octnumber", Value::string(octnumber)),
            ("Decnumber", Value::string(decnumber)),
            ("Intnumber", Value::string(intnumber)),
            ("Exponent", Value::string(exponent)),
            ("Pointfloat", Value::string(pointfloat)),
            ("Expfloat", Value::string(expfloat)),
            ("Floatnumber", Value::string(floatnumber)),
            ("Imagnumber", Value::string(imagnumber)),
            ("Number", Value::string(number)),
            ("StringPrefix", Value::string(string_prefix)),
            ("Single", Value::string(single)),
            ("Double", Value::string(double)),
            ("Single3", Value::string(single3)),
            ("Double3", Value::string(double3)),
            ("Triple", Value::string(triple)),
            ("String", Value::string(string_re)),
            ("Special", Value::string(special)),
            ("Funny", Value::string(funny)),
            ("PlainToken", Value::string(plain_token)),
            ("Token", Value::string(token_re)),
            ("ContStr", Value::string(cont_str)),
            ("PseudoExtras", Value::string(pseudo_extras)),
            ("PseudoToken", Value::string(pseudo_token)),
            ("endpats", Value::dict(endpats)),
            ("single_quoted", Value::set(single_quoted)),
            ("triple_quoted", Value::set(triple_quoted)),
        ] {
            m.insert_attr(k.to_string(), v);
        }
    }

    // class TokenInfo(collections.namedtuple('TokenInfo', 'type string start end line')):
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let base = call_pos(
        interp,
        namedtuple,
        &[
            Value::string("TokenInfo"),
            Value::string("type string start end line"),
        ],
    )?;
    interp.assign_attr(base.clone(), "__module__", Value::string("tokenize"))?;
    let ValueKind::PyClass(base_class) = base.kind() else {
        return Err(PyError::runtime(
            "tokenize: namedtuple() did not return a class".to_string(),
        ));
    };
    let class_value = module.borrow().get_attr_value("TokenInfo");
    let Some(class_value) = class_value else {
        return Err(PyError::runtime(
            "tokenize: TokenInfo is missing".to_string(),
        ));
    };
    let ValueKind::PyClass(class) = class_value.kind() else {
        return Err(PyError::runtime(
            "tokenize: TokenInfo is not a class".to_string(),
        ));
    };
    link_class_bases(class, vec![Rc::clone(base_class)]);
    {
        let mut class = class.borrow_mut();
        // `class TokenInfo(...)` has no docstring.
        class.attrs.insert("__doc__".to_string(), Value::none());
        class.bump_mutation_version();
    }
    TOKEN_INFO_CLASSES.with(|classes| classes.borrow_mut().push(Rc::clone(class)));

    // `class TokenError(Exception): pass` has no docstring either.
    for name in ["TokenError", "StopTokenizing"] {
        let error = module.borrow().get_attr_value(name);
        if let Some(error) = error
            && let ValueKind::PyClass(error) = error.kind()
        {
            error
                .borrow_mut()
                .attrs
                .insert("__doc__".to_string(), Value::none());
            if name == "TokenError" {
                TOKEN_ERROR_CLASSES.with(|classes| classes.borrow_mut().push(Rc::clone(error)));
            }
        }
    }
    Ok(())
}

fn tokenize_perror(interp: &mut Interpreter, message: &str) -> Result<()> {
    let stderr = crate::builtin_modules::cli_support::sys_attr(interp, "stderr")?;
    call_method(interp, &stderr, "write", &[Value::string(message)])?;
    call_method(interp, &stderr, "write", &[Value::string("\n")])?;
    Ok(())
}

fn tokenize_error(
    interp: &mut Interpreter,
    message: &str,
    filename: Option<&str>,
    location: Option<(i64, i64)>,
) -> Result<Value> {
    let formatted = match (filename, location) {
        (Some(fname), Some((line, col))) => format!("{fname}:{line}:{col}: error: {message}"),
        (Some(fname), None) => format!("{fname}: error: {message}"),
        _ => format!("error: {message}"),
    };
    tokenize_perror(interp, &formatted)?;
    crate::builtin_modules::cli_support::sys_exit(interp, Value::int(1))
}

fn tokenize_main(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::cli_support::{
        Parser, field, flag, is_instance, print, sys_attr, text,
    };
    use crate::builtin_modules::threading::support::try_catch;

    let parser = Parser::new(interp, &[("prog", text("python -m tokenize"))])?;
    parser.add(
        interp,
        &[],
        &[
            ("dest", text("filename")),
            ("nargs", text("?")),
            ("metavar", text("filename.py")),
            ("help", text("the file to tokenize; defaults to stdin")),
        ],
    )?;
    parser.add(
        interp,
        &["-e", "--exact"],
        &[
            ("dest", text("exact")),
            ("action", text("store_true")),
            ("help", text("display token names using the exact type")),
        ],
    )?;
    let args = parser.parse(interp, None)?;
    let filename_val = field(interp, &args, "filename")?;
    let exact = flag(interp, &args, "exact")?;

    let mut current_filename = String::from("<stdin>");
    let outcome = try_catch(interp, |interp| {
        let tokens = if interp.truthy_value(&filename_val)? {
            let fname = interp.render_value_as_str(&filename_val)?;
            current_filename = fname;
            let file = builtin(interp, "open", &[filename_val.clone(), text("rb")])?;
            let read_res = (|| -> Result<Vec<Value>> {
                let readline = interp.get_attr(&file, "readline")?;
                let tok_fn = module_global(interp, "tokenize")?;
                let stream = call_pos(interp, tok_fn, &[readline])?;
                interp.collect_iterable(&stream)
            })();
            let _ = call_method(interp, &file, "close", &[]);
            read_res?
        } else {
            current_filename = "<stdin>".to_string();
            let stdin = sys_attr(interp, "stdin")?;
            let readline = interp.get_attr(&stdin, "readline")?;
            let gen_fn = module_global(interp, "generate_tokens")?;
            let stream = call_pos(interp, gen_fn, &[readline])?;
            interp.collect_iterable(&stream)?
        };

        let tok_name = module_global(interp, "tok_name")?;
        for token in tokens {
            let token_type = if exact {
                interp.get_attr(&token, "exact_type")?
            } else {
                interp.get_attr(&token, "type")?
            };
            let start_val = interp.get_attr(&token, "start")?;
            let start = interp.collect_iterable(&start_val)?;
            let end_val = interp.get_attr(&token, "end")?;
            let end = interp.collect_iterable(&end_val)?;
            let srow = start.first().and_then(Value::as_int).unwrap_or(0);
            let scol = start.get(1).and_then(Value::as_int).unwrap_or(0);
            let erow = end.first().and_then(Value::as_int).unwrap_or(0);
            let ecol = end.get(1).and_then(Value::as_int).unwrap_or(0);
            let token_range = format!("{srow},{scol}-{erow},{ecol}:");
            let name_val = crate::builtin_modules::operator::getitem_value(
                interp,
                tok_name.clone(),
                token_type,
            )?;
            let name_str = interp.render_value_as_str(&name_val)?;
            let tok_str = interp.get_attr(&token, "string")?;
            let tok_repr = render_value_repr(interp, &tok_str)?;
            let line = format!("{token_range:<20}{name_str:<15}{tok_repr:<15}");
            print(interp, &[Value::string(line)])?;
        }
        Ok(Value::none())
    })?;

    match outcome {
        Ok(v) => Ok(v),
        Err(caught) => {
            if caught.is("IndentationError") {
                return caught.handle(interp, |interp, exc| {
                    let exc_args = interp.get_attr(exc, "args")?;
                    let err_args = interp.collect_iterable(&exc_args)?;
                    let msg = err_args
                        .first()
                        .map(|v| interp.render_value_as_str(v))
                        .transpose()?
                        .unwrap_or_default();
                    let loc = err_args
                        .get(1)
                        .map(|v| interp.collect_iterable(v))
                        .transpose()?
                        .unwrap_or_default();
                    let line = loc.get(1).and_then(Value::as_int).unwrap_or(0);
                    let col = loc.get(2).and_then(Value::as_int).unwrap_or(0);
                    tokenize_error(interp, &msg, Some(&current_filename), Some((line, col)))
                });
            }
            let token_error_cls = module_global(interp, "TokenError")?;
            if is_instance(interp, &caught.exc, &token_error_cls)? {
                return caught.handle(interp, |interp, exc| {
                    let exc_args = interp.get_attr(exc, "args")?;
                    let err_args = interp.collect_iterable(&exc_args)?;
                    let msg = err_args
                        .first()
                        .map(|v| interp.render_value_as_str(v))
                        .transpose()?
                        .unwrap_or_default();
                    let loc = err_args
                        .get(1)
                        .map(|v| interp.collect_iterable(v))
                        .transpose()?
                        .unwrap_or_default();
                    let line = loc.first().and_then(Value::as_int).unwrap_or(0);
                    let col = loc.get(1).and_then(Value::as_int).unwrap_or(0);
                    tokenize_error(interp, &msg, Some(&current_filename), Some((line, col)))
                });
            }
            if caught.is("SyntaxError") {
                return caught.handle(interp, |interp, exc| {
                    let msg = interp.render_value_as_str(exc)?;
                    tokenize_error(interp, &msg, Some(&current_filename), None)
                });
            }
            if caught.is("OSError") {
                return caught.handle(interp, |interp, exc| {
                    let msg = interp.render_value_as_str(exc)?;
                    tokenize_error(interp, &msg, None, None)
                });
            }
            if caught.is("KeyboardInterrupt") {
                return caught.handle(interp, |interp, _| {
                    print(interp, &[text("interrupted\n")])?;
                    Ok(Value::none())
                });
            }
            if caught.is("Exception") {
                return Err(caught.handle_then_reraise(interp, |interp, exc| {
                    let msg = interp.render_value_as_str(exc)?;
                    tokenize_perror(interp, &format!("unexpected error: {msg}"))
                }));
            }
            Err(caught.reraise())
        }
    }
}

pyrust_module! {
    exception TokenError;
    exception StopTokenizing;

    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__author__" => Value::string(AUTHOR),
        "__credits__" => Value::string(CREDITS),
        "tabsize" => Value::int(8),
    }

    fn group(args) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(py_group("group", args)?))
    }

    fn any(args) -> Result<Value> {
        let _ = _interp;
        let mut s = py_group("any", args)?;
        s.push('*');
        Ok(Value::string(s))
    }

    fn maybe(args) -> Result<Value> {
        let _ = _interp;
        let mut s = py_group("maybe", args)?;
        s.push('?');
        Ok(Value::string(s))
    }

    fn _all_string_prefixes(args) -> Result<Value> {
        let _ = _interp;
        args::bind(&SIG_ALL_STRING_PREFIXES, args)?;
        Ok(all_string_prefixes_set())
    }

    fn _compile(args) -> Result<Value> {
        let mut b = args::bind(&SIG_COMPILE, args)?;
        let expr = b.take_or_none(0);
        let re_mod = module_global(_interp, "re")?;
        let re_compile = _interp.get_attr(&re_mod, "compile")?;
        let re_unicode = _interp.get_attr(&re_mod, "UNICODE")?;
        call_pos(_interp, re_compile, &[expr, re_unicode])
    }

    fn _transform_msg(args) -> Result<Value> {
        let mut b = args::bind(&SIG_TRANSFORM_MSG, args)?;
        let msg = b.take_or_none(0);
        let needle = Value::string("unterminated triple-quoted string literal");
        let contains = binary(_interp, &needle, BinaryOp::In, &msg)?;
        if truthy(_interp, &contains)? {
            return Ok(Value::string("EOF in multi-line string"));
        }
        Ok(msg)
    }

    fn _get_normal_name(args) -> Result<Value> {
        let mut b = args::bind(&SIG_GET_NORMAL_NAME, args)?;
        let orig_enc = b.take_or_none(0);
        encoding::get_normal_name(_interp, &orig_enc)
    }

    fn detect_encoding(args) -> Result<Value> {
        let mut b = args::bind(&SIG_DETECT_ENCODING, args)?;
        let readline = b.take_or_none(0);
        encoding::detect_encoding(_interp, &readline)
    }

    #[py_name = "open"]
    fn open_file(args) -> Result<Value> {
        let mut b = args::bind(&SIG_OPEN, args)?;
        let filename = b.take_or_none(0);
        encoding::open_file(_interp, &filename)
    }

    fn tokenize(args) -> Result<Value> {
        let mut b = args::bind(&SIG_TOKENIZE, args)?;
        let readline = b.take_or_none(0);
        Ok(stream::make_stream(readline, true))
    }

    fn generate_tokens(args) -> Result<Value> {
        let mut b = args::bind(&SIG_GENERATE_TOKENS, args)?;
        let readline = b.take_or_none(0);
        Ok(stream::make_stream(readline, false))
    }

    fn untokenize(args) -> Result<Value> {
        let mut b = args::bind(&SIG_UNTOKENIZE, args)?;
        let iterable = b.take_or_none(0);
        untokenizer::untokenize(_interp, iterable)
    }

    fn main(args) -> Result<Value> {
        args::bind(&SIG_MAIN, args)?;
        tokenize_main(_interp)
    }

    class TokenInfo {
        fn __repr__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TOKEN_INFO_REPR, args)?;
            let this = b.take_or_none(0);
            token_info_repr(_interp, &this)
        }

        #[getter]
        fn exact_type(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            token_info_exact_type(_interp, self_val.0)
        }
    }

    class Untokenizer {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_UT_INIT, args)?;
            let this = b.take_or_none(0);
            untokenizer::init(_interp, &this)?;
            Ok(Value::none())
        }

        fn add_whitespace(args) -> Result<Value> {
            let mut b = args::bind(&SIG_UT_ADD_WHITESPACE, args)?;
            let this = b.take_or_none(0);
            let start = b.take_or_none(1);
            untokenizer::add_whitespace(_interp, &this, &start)?;
            Ok(Value::none())
        }

        fn escape_brackets(args) -> Result<Value> {
            let mut b = args::bind(&SIG_UT_ESCAPE_BRACKETS, args)?;
            let _this = b.take_or_none(0);
            let token = b.take_or_none(1);
            untokenizer::escape_brackets(_interp, &token)
        }

        fn untokenize(args) -> Result<Value> {
            let mut b = args::bind(&SIG_UT_UNTOKENIZE, args)?;
            let this = b.take_or_none(0);
            let iterable = b.take_or_none(1);
            untokenizer::untokenize_method(_interp, &this, &iterable)
        }

        fn compat(args) -> Result<Value> {
            let mut b = args::bind(&SIG_UT_COMPAT, args)?;
            let this = b.take_or_none(0);
            let token = b.take_or_none(1);
            let iterable = b.take_or_none(2);
            untokenizer::compat(_interp, &this, &token, &iterable)?;
            Ok(Value::none())
        }
    }
}
