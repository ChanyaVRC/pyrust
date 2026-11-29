// `urllib.parse` module — 100% native Rust port of CPython 3.12.3's
// `Lib/urllib/parse.py` (issues #3149, #3545); no Python source is injected.
//
// The public surface is the source's: the scheme tables, the result
// classes (`DefragResult`, `SplitResult`, `ParseResult` and their `*Bytes`
// counterparts on `collections.namedtuple` bases and the `_ResultMixin*` /
// `_NetlocResultMixin*` mixins), `urlparse` / `urlsplit` / `urlunparse` /
// `urlunsplit` / `urljoin` / `urldefrag`, the quoting functions, the query
// helpers, `unwrap`, `clear_cache`, the module `__getattr__` (`Quoter`) and
// the legacy `split*` / `_split*` / `to_bytes` helpers, in the source's
// namespace and class-dictionary order.
//
// The port keeps the source's late-bound structure:
// - module globals (`uses_netloc`, `uses_params`, `uses_relative`,
//   `scheme_chars`, the result classes, `urlsplit`, `urlunsplit`, `quote`,
//   `unquote_plus`, ...) are read when the source reads them, so appending to
//   `uses_netloc` or patching a module function behaves as in CPython;
// - `urlsplit` and `_byte_quoter_factory` are real `functools.lru_cache`
//   wrappers around the native functions (`cache_info`, `cache_clear`,
//   typed keys, unhashable-argument errors);
// - every function takes CPython's `def` argument binding and its odd-input
//   behaviour (falsy non-`str` arguments, bytes-like inputs, ...), with
//   native fast paths for `str` and `bytes`.
//
// Deliberate differences: `re`, `ipaddress` and `_asciire` are bound by the
// module `__getattr__` on first access (the native code needs neither, and
// importing them costs more than the rest of the module), `_hextobyte` and
// the `_typeprog` / `_hostprog` / `_portprog` caches stay `None`, and
// `_generate_unquoted_parts` returns an iterator over its parts.
//
// Layout of `bodies/urllib_parse/`: `split` (parsing and joining), `quote`
// (quoting, `_Quoter`, unquoting), `query` (`parse_qs`, `parse_qsl`,
// `urlencode`), `results` (the mixin methods), `coerce` (`_coerce_args` and
// the `str` / `bytes` conversions), `legacy` (`unwrap`, `split*`,
// `to_bytes`, `clear_cache`, `__getattr__`), `support` (interpreter
// plumbing and per-interpreter state), `docs` (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/urllib.parse.html>

#[path = "urllib_parse/coerce.rs"]
mod coerce;
#[path = "urllib_parse/docs.rs"]
mod docs;
#[path = "urllib_parse/legacy.rs"]
mod legacy;
#[path = "urllib_parse/query.rs"]
mod query;
#[path = "urllib_parse/quote.rs"]
mod quote;
#[path = "urllib_parse/results.rs"]
mod results;
#[path = "urllib_parse/split.rs"]
mod split;
#[path = "urllib_parse/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexSet;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyKey, PyModule, PySet, Value, ValueKind};

use legacy::Split;
use results::Flavour;

/// `urllib.parse.__all__`.
const ALL: [&str; 21] = [
    "urlparse",
    "urlunparse",
    "urljoin",
    "urldefrag",
    "urlsplit",
    "urlunsplit",
    "urlencode",
    "parse_qs",
    "parse_qsl",
    "quote",
    "quote_plus",
    "quote_from_bytes",
    "unquote",
    "unquote_plus",
    "unquote_to_bytes",
    "DefragResult",
    "ParseResult",
    "SplitResult",
    "DefragResultBytes",
    "ParseResultBytes",
    "SplitResultBytes",
];

const USES_RELATIVE: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms",
    "prospero", "rtsp", "rtsps", "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];

const USES_NETLOC: &[&str] = &[
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];

const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
    "sip", "sips", "mms", "sftp", "tel",
];

const NON_HIERARCHICAL: &[&str] = &[
    "gopher", "hdl", "mailto", "news", "telnet", "wais", "imap", "snews", "sip", "sips",
];

const USES_QUERY: &[&str] = &[
    "", "http", "wais", "imap", "https", "shttp", "mms", "gopher", "rtsp", "rtsps", "rtspu", "sip",
    "sips",
];

const USES_FRAGMENT: &[&str] = &[
    "", "ftp", "hdl", "http", "gopher", "news", "nntp", "wais", "https", "shttp", "snews", "file",
    "prospero",
];

/// `scheme_chars`.
const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// The module namespace after the import-system dunders, in CPython's order
/// (`re`, `ipaddress` and `_asciire` are bound lazily, see the header).
const NAMESPACE_ORDER: &[&str] = &[
    "namedtuple",
    "functools",
    "math",
    "types",
    "warnings",
    "__all__",
    "uses_relative",
    "uses_netloc",
    "uses_params",
    "non_hierarchical",
    "uses_query",
    "uses_fragment",
    "scheme_chars",
    "_WHATWG_C0_CONTROL_OR_SPACE",
    "_UNSAFE_URL_BYTES_TO_REMOVE",
    "clear_cache",
    "_implicit_encoding",
    "_implicit_errors",
    "_noop",
    "_encode_result",
    "_decode_args",
    "_coerce_args",
    "_ResultMixinStr",
    "_ResultMixinBytes",
    "_NetlocResultMixinBase",
    "_NetlocResultMixinStr",
    "_NetlocResultMixinBytes",
    "_DefragResultBase",
    "_SplitResultBase",
    "_ParseResultBase",
    "ResultBase",
    "DefragResult",
    "SplitResult",
    "ParseResult",
    "DefragResultBytes",
    "SplitResultBytes",
    "ParseResultBytes",
    "urlparse",
    "_splitparams",
    "_splitnetloc",
    "_checknetloc",
    "_check_bracketed_host",
    "urlsplit",
    "urlunparse",
    "urlunsplit",
    "urljoin",
    "urldefrag",
    "_hexdig",
    "_hextobyte",
    "unquote_to_bytes",
    "_unquote_impl",
    "_generate_unquoted_parts",
    "unquote",
    "parse_qs",
    "parse_qsl",
    "unquote_plus",
    "_ALWAYS_SAFE",
    "_ALWAYS_SAFE_BYTES",
    "__getattr__",
    "_Quoter",
    "quote",
    "quote_plus",
    "_byte_quoter_factory",
    "quote_from_bytes",
    "urlencode",
    "to_bytes",
    "_to_bytes",
    "unwrap",
    "splittype",
    "_typeprog",
    "_splittype",
    "splithost",
    "_hostprog",
    "_splithost",
    "splituser",
    "_splituser",
    "splitpasswd",
    "_splitpasswd",
    "splitport",
    "_portprog",
    "_splitport",
    "splitnport",
    "_splitnport",
    "splitquery",
    "_splitquery",
    "splittag",
    "_splittag",
    "splitattr",
    "_splitattr",
    "splitvalue",
    "_splitvalue",
];

/// The class-dictionary order of each class.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    (
        "_ResultMixinStr",
        &["__module__", "__doc__", "__slots__", "encode"],
    ),
    (
        "_ResultMixinBytes",
        &["__module__", "__doc__", "__slots__", "decode"],
    ),
    (
        "_NetlocResultMixinBase",
        &[
            "__module__",
            "__doc__",
            "__slots__",
            "username",
            "password",
            "hostname",
            "port",
            "__class_getitem__",
        ],
    ),
    (
        "_NetlocResultMixinStr",
        &[
            "__module__",
            "__slots__",
            "_userinfo",
            "_hostinfo",
            "__doc__",
        ],
    ),
    (
        "_NetlocResultMixinBytes",
        &[
            "__module__",
            "__slots__",
            "_userinfo",
            "_hostinfo",
            "__doc__",
        ],
    ),
    (
        "DefragResult",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_encoded_counterpart",
        ],
    ),
    (
        "SplitResult",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_encoded_counterpart",
        ],
    ),
    (
        "ParseResult",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_encoded_counterpart",
        ],
    ),
    (
        "DefragResultBytes",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_decoded_counterpart",
        ],
    ),
    (
        "SplitResultBytes",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_decoded_counterpart",
        ],
    ),
    (
        "ParseResultBytes",
        &[
            "__module__",
            "__slots__",
            "geturl",
            "__doc__",
            "_decoded_counterpart",
        ],
    ),
    (
        "_Quoter",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "__missing__",
        ],
    ),
];

/// The classes whose instances have no `__dict__` (`__slots__ = ()`).
const SLOTTED: &[&str] = &[
    "_ResultMixinStr",
    "_ResultMixinBytes",
    "_NetlocResultMixinBase",
    "_NetlocResultMixinStr",
    "_NetlocResultMixinBytes",
    "DefragResult",
    "SplitResult",
    "ParseResult",
    "DefragResultBytes",
    "SplitResultBytes",
    "ParseResultBytes",
];

/// The docstring of a native `urllib.parse` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(Value::string).collect())
}

/// `_ALWAYS_SAFE`: a `frozenset` of byte values.
fn always_safe() -> Value {
    let mut set = PySet::default();
    for &b in quote::ALWAYS_SAFE_BYTES {
        set.insert(PyKey::Int(i64::from(b)));
    }
    pyrust_builtins::frozenset::frozenset(set)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "urllib.parse: {name} is not a class"
        ))),
    }
}

fn class_value(value: &Value, what: &str) -> Result<Rc<RefCell<PyClass>>> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "urllib.parse: {what} is not a class"
        ))),
    }
}

/// Move `order`'s names, in that order, behind every other entry.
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

/// Bind what `Lib/urllib/parse.py` gets from its imports and module-level
/// statements: the named tuple bases and their docstrings, the result class
/// MROs, `__slots__`, the transcoding counterparts, the `lru_cache`
/// wrappers, and CPython's namespace order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // from collections import namedtuple
    // import functools, math, types, warnings
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let functools = interp.load_module("functools")?;
    let math = interp.load_module("math")?;
    let types = interp.load_module("types")?;
    let warnings = interp.load_module("warnings")?;

    // _DefragResultBase = namedtuple('DefragResult', 'url fragment') etc.
    let bases = [
        (
            "_DefragResultBase",
            "DefragResult",
            "url fragment",
            docs::DEFRAGRESULTBASE_DOC,
            docs::DEFRAGRESULTBASE_FIELD_DOCS,
        ),
        (
            "_SplitResultBase",
            "SplitResult",
            "scheme netloc path query fragment",
            docs::SPLITRESULTBASE_DOC,
            docs::SPLITRESULTBASE_FIELD_DOCS,
        ),
        (
            "_ParseResultBase",
            "ParseResult",
            "scheme netloc path params query fragment",
            docs::PARSERESULTBASE_DOC,
            docs::PARSERESULTBASE_FIELD_DOCS,
        ),
    ];
    let mut base_values = Vec::with_capacity(bases.len());
    for (_, typename, fields, doc, field_docs) in bases {
        let base = support::call_kw(
            interp,
            namedtuple.clone(),
            &[Value::string(typename), Value::string(fields)],
            &[("module", Value::string("urllib.parse"))],
        )?;
        interp.assign_attr(base.clone(), "__doc__", Value::string(doc))?;
        for (field, field_doc) in field_docs {
            let descriptor = interp.get_attr(&base, field)?;
            interp.assign_attr(descriptor, "__doc__", Value::string(*field_doc))?;
        }
        base_values.push(base);
    }
    let defrag_base = class_value(&base_values[0], "_DefragResultBase")?;
    let split_base = class_value(&base_values[1], "_SplitResultBase")?;
    let parse_base = class_value(&base_values[2], "_ParseResultBase")?;

    let class = |name: &str| class_of(module, name);
    let mixin_str = class("_ResultMixinStr")?;
    let mixin_bytes = class("_ResultMixinBytes")?;
    let netloc_base = class("_NetlocResultMixinBase")?;
    let netloc_str = class("_NetlocResultMixinStr")?;
    let netloc_bytes = class("_NetlocResultMixinBytes")?;
    let defrag = class("DefragResult")?;
    let split_class = class("SplitResult")?;
    let parse = class("ParseResult")?;
    let defrag_bytes = class("DefragResultBytes")?;
    let split_bytes = class("SplitResultBytes")?;
    let parse_bytes = class("ParseResultBytes")?;

    // class DefragResult(_DefragResultBase, _ResultMixinStr) etc.
    for (cls, base, mixin) in [
        (&defrag, &defrag_base, &mixin_str),
        (&split_class, &split_base, &netloc_str),
        (&parse, &parse_base, &netloc_str),
        (&defrag_bytes, &defrag_base, &mixin_bytes),
        (&split_bytes, &split_base, &netloc_bytes),
        (&parse_bytes, &parse_base, &netloc_bytes),
    ] {
        crate::builtin_modules::macros::link_class_bases(
            cls,
            vec![Rc::clone(base), Rc::clone(mixin)],
        );
    }

    // __class_getitem__ = classmethod(types.GenericAlias)
    let generic_alias = interp.get_attr(&types, "GenericAlias")?;
    let class_getitem = support::call_builtin(interp, "classmethod", &[generic_alias])?;
    netloc_base
        .borrow_mut()
        .attrs
        .insert("__class_getitem__".to_string(), class_getitem);

    // _fix_result_transcoding()
    for (decoded, encoded) in [
        (&defrag, &defrag_bytes),
        (&split_class, &split_bytes),
        (&parse, &parse_bytes),
    ] {
        decoded.borrow_mut().attrs.insert(
            "_encoded_counterpart".to_string(),
            Value::py_class(Rc::clone(encoded)),
        );
        encoded.borrow_mut().attrs.insert(
            "_decoded_counterpart".to_string(),
            Value::py_class(Rc::clone(decoded)),
        );
    }

    for name in SLOTTED {
        let cls = class(name)?;
        let mut cls = cls.borrow_mut();
        cls.slots = Some(IndexSet::new());
        cls.attrs
            .insert("__slots__".to_string(), Value::tuple(Vec::new()));
    }
    for cls in [
        &netloc_str,
        &netloc_bytes,
        &defrag,
        &split_class,
        &parse,
        &defrag_bytes,
        &split_bytes,
        &parse_bytes,
    ] {
        cls.borrow_mut()
            .attrs
            .insert("__doc__".to_string(), Value::none());
    }
    for (name, order) in CLASS_ORDERS {
        let cls = class(name)?;
        let mut cls = cls.borrow_mut();
        reorder(&mut cls.attrs, order);
        cls.bump_mutation_version();
    }

    // @functools.lru_cache(typed=True) def urlsplit(...)
    // @functools.lru_cache def _byte_quoter_factory(safe)
    let lru_cache = interp.get_attr(&functools, "lru_cache")?;
    let urlsplit = module
        .borrow()
        .get_attr_value("urlsplit")
        .ok_or_else(|| PyError::runtime("urllib.parse: urlsplit is missing".into()))?;
    let decorator = support::call_kw(
        interp,
        lru_cache.clone(),
        &[],
        &[("typed", Value::bool_(true))],
    )?;
    let urlsplit = support::call(interp, decorator, &[urlsplit])?;
    let factory = module
        .borrow()
        .get_attr_value("_byte_quoter_factory")
        .ok_or_else(|| PyError::runtime("urllib.parse: _byte_quoter_factory is missing".into()))?;
    let factory = support::call(interp, lru_cache, &[factory])?;

    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("namedtuple", namedtuple),
            ("functools", functools),
            ("math", math),
            ("types", types),
            ("warnings", warnings),
            ("_DefragResultBase", base_values[0].clone()),
            ("_SplitResultBase", base_values[1].clone()),
            ("_ParseResultBase", base_values[2].clone()),
            ("ResultBase", Value::py_class(Rc::clone(&netloc_str))),
            ("urlsplit", urlsplit),
            ("_byte_quoter_factory", factory.clone()),
            ("_ALWAYS_SAFE", always_safe()),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        m.insert_attr(
            "__all__".to_string(),
            Value::list(ALL.iter().map(Value::string).collect()),
        );
        reorder(&mut m.attrs, NAMESPACE_ORDER);
    }

    support::install_state(support::Generation {
        module: Rc::clone(module),
        classes: support::Classes {
            defrag,
            split: split_class,
            parse,
            defrag_bytes,
            split_bytes,
            parse_bytes,
        },
        quoter_factory: factory,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "uses_relative" => str_list(USES_RELATIVE),
        "uses_netloc" => str_list(USES_NETLOC),
        "uses_params" => str_list(USES_PARAMS),
        "non_hierarchical" => str_list(NON_HIERARCHICAL),
        "uses_query" => str_list(USES_QUERY),
        "uses_fragment" => str_list(USES_FRAGMENT),
        "scheme_chars" => Value::string(SCHEME_CHARS),
        "_WHATWG_C0_CONTROL_OR_SPACE" => Value::string(
            (0u8..=0x20).map(char::from).collect::<String>()
        ),
        "_UNSAFE_URL_BYTES_TO_REMOVE" => str_list(&["\t", "\r", "\n"]),
        "_implicit_encoding" => Value::string(coerce::IMPLICIT_ENCODING),
        "_implicit_errors" => Value::string(coerce::IMPLICIT_ERRORS),
        "_hexdig" => Value::string(quote::HEXDIG),
        "_hextobyte" => Value::none(),
        "_ALWAYS_SAFE_BYTES" => Value::bytes(quote::ALWAYS_SAFE_BYTES.to_vec()),
        "_typeprog" => Value::none(),
        "_hostprog" => Value::none(),
        "_portprog" => Value::none(),
    }

    fn clear_cache(args) -> Result<Value> {
        legacy::clear_cache_entry(_interp, args)
    }

    fn _noop(args) -> Result<Value> {
        let _ = _interp;
        coerce::noop_entry(args)
    }

    fn _encode_result(args) -> Result<Value> {
        coerce::encode_result_entry(_interp, args)
    }

    fn _decode_args(args) -> Result<Value> {
        coerce::decode_args_entry(_interp, args)
    }

    fn _coerce_args(args) -> Result<Value> {
        coerce::coerce_args_entry(_interp, args)
    }

    // --- result classes -----------------------------------------------------

    class _ResultMixinStr {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_RESULTMIXINSTR),
        }

        fn encode(args) -> Result<Value> {
            results::encode_entry(_interp, args)
        }
    }

    class _ResultMixinBytes {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_RESULTMIXINBYTES),
        }

        fn decode(args) -> Result<Value> {
            results::decode_entry(_interp, args)
        }
    }

    class _NetlocResultMixinBase {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_NETLOCRESULTMIXINBASE),
        }

        #[getter("username")]
        fn username(args) -> Result<Value> {
            results::username_entry(_interp, args)
        }

        #[getter("password")]
        fn password(args) -> Result<Value> {
            results::password_entry(_interp, args)
        }

        #[getter("hostname")]
        fn hostname(args) -> Result<Value> {
            results::hostname_entry(_interp, args)
        }

        #[getter("port")]
        fn port(args) -> Result<Value> {
            results::port_entry(_interp, args)
        }
    }

    class _NetlocResultMixinStr("_NetlocResultMixinBase", "_ResultMixinStr") {
        #[getter("_userinfo")]
        fn _userinfo(args) -> Result<Value> {
            results::userinfo_entry(_interp, args, Flavour::Str)
        }

        #[getter("_hostinfo")]
        fn _hostinfo(args) -> Result<Value> {
            results::hostinfo_entry(_interp, args, Flavour::Str)
        }
    }

    class _NetlocResultMixinBytes("_NetlocResultMixinBase", "_ResultMixinBytes") {
        #[getter("_userinfo")]
        fn _userinfo(args) -> Result<Value> {
            results::userinfo_entry(_interp, args, Flavour::Bytes)
        }

        #[getter("_hostinfo")]
        fn _hostinfo(args) -> Result<Value> {
            results::hostinfo_entry(_interp, args, Flavour::Bytes)
        }
    }

    class DefragResult {
        fn geturl(args) -> Result<Value> {
            results::defrag_geturl(_interp, args, Flavour::Str)
        }
    }

    class SplitResult {
        fn geturl(args) -> Result<Value> {
            results::netloc_geturl(_interp, args, "SplitResult.geturl", false)
        }
    }

    class ParseResult {
        fn geturl(args) -> Result<Value> {
            results::netloc_geturl(_interp, args, "ParseResult.geturl", true)
        }
    }

    class DefragResultBytes {
        fn geturl(args) -> Result<Value> {
            results::defrag_geturl(_interp, args, Flavour::Bytes)
        }
    }

    class SplitResultBytes {
        fn geturl(args) -> Result<Value> {
            results::netloc_geturl(_interp, args, "SplitResultBytes.geturl", false)
        }
    }

    class ParseResultBytes {
        fn geturl(args) -> Result<Value> {
            results::netloc_geturl(_interp, args, "ParseResultBytes.geturl", true)
        }
    }

    // --- parsing ---------------------------------------------------------------

    fn urlparse(args) -> Result<Value> {
        split::urlparse_entry(_interp, args)
    }

    fn _splitparams(args) -> Result<Value> {
        split::splitparams_entry(_interp, args)
    }

    fn _splitnetloc(args) -> Result<Value> {
        split::splitnetloc_entry(_interp, args)
    }

    fn _checknetloc(args) -> Result<Value> {
        split::checknetloc_entry(_interp, args)
    }

    fn _check_bracketed_host(args) -> Result<Value> {
        split::check_bracketed_host_entry(_interp, args)
    }

    fn urlsplit(args) -> Result<Value> {
        split::urlsplit_entry(_interp, args)
    }

    fn urlunparse(args) -> Result<Value> {
        split::urlunparse_entry(_interp, args)
    }

    fn urlunsplit(args) -> Result<Value> {
        split::urlunsplit_entry(_interp, args)
    }

    fn urljoin(args) -> Result<Value> {
        split::urljoin_entry(_interp, args)
    }

    fn urldefrag(args) -> Result<Value> {
        split::urldefrag_entry(_interp, args)
    }

    // --- unquoting and query strings -------------------------------------------

    fn unquote_to_bytes(args) -> Result<Value> {
        quote::unquote_to_bytes_entry(_interp, args)
    }

    fn _unquote_impl(args) -> Result<Value> {
        quote::unquote_impl_entry(_interp, args)
    }

    fn _generate_unquoted_parts(args) -> Result<Value> {
        quote::generate_unquoted_parts_entry(_interp, args)
    }

    fn unquote(args) -> Result<Value> {
        quote::unquote_entry(_interp, args)
    }

    fn parse_qs(args) -> Result<Value> {
        query::parse_qs_entry(_interp, args)
    }

    fn parse_qsl(args) -> Result<Value> {
        query::parse_qsl_entry(_interp, args)
    }

    fn unquote_plus(args) -> Result<Value> {
        quote::unquote_plus_entry(_interp, args)
    }

    fn __getattr__(args) -> Result<Value> {
        legacy::getattr_entry(_interp, args)
    }

    // --- quoting ----------------------------------------------------------------

    class _Quoter("dict") {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_QUOTER),
        }

        fn __init__(args) -> Result<Value> {
            quote::quoter_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            quote::quoter_repr(_interp, args)
        }

        fn __missing__(args) -> Result<Value> {
            quote::quoter_missing(_interp, args)
        }
    }

    fn quote(args) -> Result<Value> {
        quote::quote_entry(_interp, args)
    }

    fn quote_plus(args) -> Result<Value> {
        quote::quote_plus_entry(_interp, args)
    }

    fn _byte_quoter_factory(args) -> Result<Value> {
        quote::byte_quoter_factory_entry(_interp, args)
    }

    fn quote_from_bytes(args) -> Result<Value> {
        quote::quote_from_bytes_entry(_interp, args)
    }

    fn urlencode(args) -> Result<Value> {
        query::urlencode_entry(_interp, args)
    }

    // --- legacy helpers ---------------------------------------------------------

    fn to_bytes(args) -> Result<Value> {
        legacy::to_bytes_entry(_interp, args)
    }

    fn _to_bytes(args) -> Result<Value> {
        legacy::private_to_bytes_entry(_interp, args)
    }

    fn unwrap(args) -> Result<Value> {
        legacy::unwrap_entry(_interp, args)
    }

    fn splittype(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Type)
    }

    fn _splittype(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Type)
    }

    fn splithost(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Host)
    }

    fn _splithost(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Host)
    }

    fn splituser(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::User)
    }

    fn _splituser(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::User)
    }

    fn splitpasswd(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Passwd)
    }

    fn _splitpasswd(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Passwd)
    }

    fn splitport(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Port)
    }

    fn _splitport(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Port)
    }

    fn splitnport(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::NPort)
    }

    fn _splitnport(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::NPort)
    }

    fn splitquery(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Query)
    }

    fn _splitquery(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Query)
    }

    fn splittag(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Tag)
    }

    fn _splittag(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Tag)
    }

    fn splitattr(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Attr)
    }

    fn _splitattr(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Attr)
    }

    fn splitvalue(args) -> Result<Value> {
        legacy::public_split_entry(_interp, args, Split::Value)
    }

    fn _splitvalue(args) -> Result<Value> {
        legacy::private_split_entry(_interp, args, Split::Value)
    }
}
