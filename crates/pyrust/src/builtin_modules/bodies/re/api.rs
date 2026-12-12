//! The Python-level surface of `Lib/re/__init__.py`: the module functions,
//! the compiled-pattern caches, `re.error`, `re.RegexFlag` and `re.Scanner`.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use indexmap::{Equivalent, IndexMap};
use rustc_hash::FxBuildHasher;

use super::compiler;
use super::objects::{self, MatchMode, PatternData, PatternKind, Subject};
use super::parser::{
    self, Host, Node, ParseError, SRE_FLAG_DEBUG, SRE_FLAG_TEMPLATE, Seq, State, WarningKind,
};
use crate::builtin_modules::bz2::support::{call, call_kw, swallow};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, lookup_exc_class, value_type_name_str,
};
use crate::value::{PyClass, PyModule, Value, ValueKind};

/// `_MAXCACHE`: the size of the LRU cache of compiled patterns.
const MAXCACHE: usize = 512;
/// `_MAXCACHE2`: the size of the FIFO cache in front of it.
const MAXCACHE2: usize = 256;

/// The deepest `_parse_sub` nesting the native parser recurses into.
const NESTING_CAP: usize = 20_000;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native `re` functions share: the classes of the module.
pub(super) struct ModuleState {
    /// `re.error`.
    pub(super) error: Value,
    pub(super) pattern_class: Rc<RefCell<PyClass>>,
    pub(super) match_class: Rc<RefCell<PyClass>>,
    pub(super) scanner_class: Rc<RefCell<PyClass>>,
}

/// `(type(pattern), pattern, flags)` for the two exact string types.
#[derive(PartialEq, Eq, Hash)]
struct CacheKey {
    is_bytes: bool,
    flags: i64,
    text: Box<[u8]>,
}

struct CacheKeyRef<'a> {
    is_bytes: bool,
    flags: i64,
    text: &'a [u8],
}

impl Hash for CacheKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Field for field what `#[derive(Hash)]` on `CacheKey` feeds.
        self.is_bytes.hash(state);
        self.flags.hash(state);
        self.text.hash(state);
    }
}

impl Equivalent<CacheKey> for CacheKeyRef<'_> {
    fn equivalent(&self, key: &CacheKey) -> bool {
        self.is_bytes == key.is_bytes && self.flags == key.flags && *self.text == *key.text
    }
}

impl CacheKeyRef<'_> {
    fn to_owned(&self) -> CacheKey {
        CacheKey {
            is_bytes: self.is_bytes,
            flags: self.flags,
            text: self.text.into(),
        }
    }
}

/// Cached `(Pattern Value, Rc<PatternData>)` pair so module-level `re.*`
/// functions skip the redundant `pattern_data` native-state read on cache hits.
#[derive(Clone)]
struct CachedPattern {
    value: Value,
    data: Rc<PatternData>,
}

type PatternCache = IndexMap<CacheKey, CachedPattern, FxBuildHasher>;

/// Number of entries in the identity-keyed fast memo in front of `CACHE2`.
/// Every live entry is guaranteed to exist in `CACHE2`; the memo is cleared
/// on `re.purge()` and on any eviction from `CACHE` or `CACHE2`.
const FAST_MEMO_SLOTS: usize = 4;

struct FastMemoEntry {
    /// Strong reference to the exact `str` or `bytes` key object, preventing
    /// allocation reuse (ABA-safe) while the entry lives in the memo.
    pattern: Value,
    flags: i64,
    compiled: CachedPattern,
}

struct FastMemo {
    slots: [Option<FastMemoEntry>; FAST_MEMO_SLOTS],
    next: usize,
}

impl FastMemo {
    const fn new() -> Self {
        Self {
            slots: [None, None, None, None],
            next: 0,
        }
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            *slot = None;
        }
        self.next = 0;
    }

    #[inline]
    fn get<R>(
        &self,
        pattern: &Value,
        flags: i64,
        map: impl FnOnce(&CachedPattern) -> R,
    ) -> Option<R> {
        for slot in &self.slots {
            if let Some(entry) = slot
                && entry.flags == flags
                && entry.pattern.is_identical_to(pattern)
            {
                return Some(map(&entry.compiled));
            }
        }
        None
    }

    fn insert(&mut self, pattern: Value, flags: i64, compiled: CachedPattern) {
        for slot in &mut self.slots {
            if let Some(entry) = slot
                && entry.flags == flags
                && entry.pattern.is_identical_to(&pattern)
            {
                entry.compiled = compiled;
                return;
            }
        }
        let idx = self.next;
        self.slots[idx] = Some(FastMemoEntry {
            pattern,
            flags,
            compiled,
        });
        self.next = (idx + 1) % FAST_MEMO_SLOTS;
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the native functions have no module globals.  They raise the
//     module's `error`, build instances of its `Pattern` / `Match` classes,
//     and share `re._cache` / `re._cache2`, the bounded caches of compiled
//     patterns every module-level function goes through.
// (b) Each interpreter (GIL context) has its own slots; a re-import installs
//     the new module's classes and starts with empty caches, as a freshly
//     executed `re/__init__.py` would.  The caches hold compiled patterns
//     keyed by pattern text and flags (at most `_MAXCACHE` entries), never a
//     subject string; `re.purge()` empties them.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<ModuleState>>> = const { RefCell::new(None) };
    static CACHE: RefCell<PatternCache> = RefCell::new(IndexMap::with_hasher(FxBuildHasher));
    static CACHE2: RefCell<PatternCache> = RefCell::new(IndexMap::with_hasher(FxBuildHasher));
    static FAST_MEMO: RefCell<FastMemo> = const { RefCell::new(FastMemo::new()) };
}

pub(super) fn install_state(state: ModuleState) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(state)));
    purge();
}

pub(super) fn state() -> Result<Rc<ModuleState>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("re: module state is not initialised".into()))
}

/// `re.purge()`.
pub(super) fn purge() {
    FAST_MEMO.with(|memo| memo.borrow_mut().clear());
    CACHE.with(|cache| cache.borrow_mut().clear());
    CACHE2.with(|cache| cache.borrow_mut().clear());
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn index_error(msg: impl Into<String>) -> PyError {
    PyError::named("IndexError", msg.into())
}

/// `re.error(msg, pattern, pos)`, ready to raise.
pub(super) fn re_error(
    interp: &mut Interpreter,
    msg: &str,
    pattern: Option<&Value>,
    pos: Option<usize>,
) -> PyError {
    let raised = (|| {
        let class = state()?.error.clone();
        let args = [
            Value::string(msg),
            pattern.cloned().unwrap_or_else(Value::none),
            pos.map_or_else(Value::none, |p| Value::int(p as i64)),
        ];
        Ok(PyError::raised(call(interp, class, &args)?))
    })();
    raised.unwrap_or_else(|err| err)
}

const SIG_ERROR_INIT: Sig = Sig {
    qualname: "error.__init__",
    params: &["self", "msg", "pattern", "pos"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

/// `(lineno, colno)` of character index `pos` in a `str` / `bytes` pattern.
fn line_col(pattern: &Value, pos: i64) -> Option<(i64, i64, bool)> {
    let pos = usize::try_from(pos).ok()?;
    match pattern.kind() {
        ValueKind::Str(text) => {
            let cut = pyrust_core::str_codepoint_offset(text, pos);
            if cut == text.len() && pyrust_core::str_codepoint_count(text) < pos {
                return None;
            }
            let head = &text.as_bytes()[..cut];
            let lineno = head.iter().filter(|&&b| b == b'\n').count() as i64 + 1;
            let colno = match head.iter().rposition(|&b| b == b'\n') {
                Some(newline) => (pos - pyrust_core::str_codepoint_count(&text[..newline])) as i64,
                None => pos as i64 + 1,
            };
            Some((lineno, colno, text.as_bytes().contains(&b'\n')))
        }
        ValueKind::Bytes(raw) => {
            if pos > raw.len() {
                return None;
            }
            let head = &raw[..pos];
            let lineno = head.iter().filter(|&&b| b == b'\n').count() as i64 + 1;
            let colno = match head.iter().rposition(|&b| b == b'\n') {
                Some(newline) => (pos - newline) as i64,
                None => pos as i64 + 1,
            };
            Some((lineno, colno, raw.contains(&b'\n')))
        }
        _ => None,
    }
}

/// `error.__init__(self, msg, pattern=None, pos=None)`.
pub(super) fn error_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ERROR_INIT, args)?;
    let this = b.take_or_none(0);
    let msg = b.take_or_none(1);
    let pattern = b.take_or_none(2);
    let pos = b.take_or_none(3);
    let mut full = msg.clone();
    let mut lineno = Value::none();
    let mut colno = Value::none();
    if !pattern.is_none() && !pos.is_none() {
        let native = match (msg.as_str(), pos.kind()) {
            (Some(text), ValueKind::Int(p)) => line_col(&pattern, p).map(|lc| (text, p, lc)),
            _ => None,
        };
        match native {
            Some((text, p, (line, col, multiline))) => {
                let mut message = format!("{text} at position {p}");
                if multiline {
                    message.push_str(&format!(" (line {line}, column {col})"));
                }
                full = Value::string(message);
                lineno = Value::int(line);
                colno = Value::int(col);
            }
            None => {
                // The general path, as the Python source spells it.
                use crate::ast::BinaryOp;
                let is_str =
                    pattern.is_str() || builtin_data_backing(&pattern).is_some_and(|b| b.is_str());
                let newline = if is_str {
                    Value::string("\n")
                } else {
                    Value::bytes(vec![b'\n'])
                };
                full = interp.eval_binary(
                    Value::string("%s at position %d"),
                    BinaryOp::Mod,
                    Value::tuple(vec![msg.clone(), pos.clone()]),
                )?;
                let count = interp.get_attr(&pattern, "count")?;
                let count = call(
                    interp,
                    count,
                    &[newline.clone(), Value::int(0), pos.clone()],
                )?;
                lineno = interp.eval_binary(count, BinaryOp::Add, Value::int(1))?;
                let rfind = interp.get_attr(&pattern, "rfind")?;
                let found = call(
                    interp,
                    rfind,
                    &[newline.clone(), Value::int(0), pos.clone()],
                )?;
                colno = interp.eval_binary(pos.clone(), BinaryOp::Sub, found)?;
                let contains = interp.get_attr(&pattern, "__contains__")?;
                let has_newline = call(interp, contains, &[newline])?;
                if interp.truthy_value(&has_newline)? {
                    full = interp.eval_binary(
                        Value::string("%s (line %d, column %d)"),
                        BinaryOp::Mod,
                        Value::tuple(vec![full, lineno.clone(), colno.clone()]),
                    )?;
                }
            }
        }
    }
    // `super().__init__(msg)`
    interp.assign_attr(this.clone(), "args", Value::tuple(vec![full]))?;
    for (name, value) in [
        ("msg", msg),
        ("pattern", pattern),
        ("pos", pos),
        ("lineno", lineno),
        ("colno", colno),
    ] {
        interp.assign_attr(this.clone(), name, value)?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Compilation
// ---------------------------------------------------------------------------

/// The interpreter services of the parser.
pub(super) struct InterpHost<'a> {
    pub(super) interp: &'a mut Interpreter,
}

impl Host for InterpHost<'_> {
    fn lookup_name(&mut self, name: &str) -> Option<u32> {
        let interp = &mut *self.interp;
        let found = swallow(|| {
            let unicodedata = interp.load_module("unicodedata")?;
            let lookup = interp.get_attr(&unicodedata, "lookup")?;
            call(interp, lookup, &[Value::string(name)])
        })?;
        let text = found.as_str()?;
        pyrust_core::cesu8_codepoints(text).next()
    }

    fn repr(&mut self, text: &str) -> String {
        crate::interpreter::render_value_repr(self.interp, &Value::string(text))
            .unwrap_or_else(|_| format!("'{text}'"))
    }
}

/// `warnings.warn(msg, category)` for a warning the parser collected.
fn warn(interp: &mut Interpreter, kind: WarningKind, msg: &str) -> Result<()> {
    let category = match kind {
        WarningKind::Future => "FutureWarning",
    };
    let Some(category) = lookup_exc_class(category) else {
        return Ok(());
    };
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    call_kw(
        interp,
        warn,
        &[Value::string(msg), Value::py_class(category)],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(())
}

/// The characters of a pattern: `(is a str, code points or byte values)`.
fn pattern_chars(pattern: &Value) -> Option<(bool, Vec<u32>)> {
    let backing;
    let value = match pattern.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => pattern,
        _ => {
            backing = builtin_data_backing(pattern)?;
            &backing
        }
    };
    match value.kind() {
        ValueKind::Str(text) => Some((true, pyrust_core::cesu8_codepoints(text).collect())),
        ValueKind::Bytes(raw) => Some((false, raw.iter().map(|&b| u32::from(b)).collect())),
        _ => None,
    }
}

fn nesting_budget(interp: &Interpreter) -> usize {
    crate::interpreter::get_recursion_limit(interp)
        .saturating_sub(crate::interpreter::get_call_depth() + 8)
        .min(NESTING_CAP)
}

fn parse_error(interp: &mut Interpreter, err: ParseError, pattern: &Value) -> PyError {
    match err {
        ParseError::Re { msg, pos } => re_error(interp, &msg, Some(pattern), pos),
        ParseError::Overflow(msg) => PyError::named("OverflowError", msg),
        ParseError::Value(msg) => value_error(msg),
        ParseError::Recursion => PyError::named(
            "RecursionError",
            "maximum recursion depth exceeded".to_string(),
        ),
    }
}

/// `_parser.parse(pattern, flags)` with its warnings issued.
fn parse_pattern(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: u32,
) -> Result<(bool, parser::Parsed)> {
    let Some((istext, chars)) = pattern_chars(pattern) else {
        return Err(type_error(
            "first argument must be string or compiled pattern",
        ));
    };
    let max_nesting = nesting_budget(interp);
    let mut warnings = Vec::new();
    let parsed = {
        let mut host = InterpHost { interp };
        parser::parse(&chars, istext, flags, &mut host, max_nesting, &mut warnings)
    };
    for (kind, msg) in warnings {
        warn(interp, kind, &msg)?;
    }
    match parsed {
        Ok(parsed) => Ok((istext, parsed)),
        Err(err) => Err(parse_error(interp, err, pattern)),
    }
}

/// `_compiler.compile(pattern, flags)`.
fn compile_new(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: u32,
) -> Result<(Value, Option<Rc<PatternData>>)> {
    if flags & SRE_FLAG_DEBUG != 0 {
        let re_compiler = interp.load_module("re._compiler")?;
        let compile_fn = interp.get_attr(&re_compiler, "compile")?;
        let compiled = call(
            interp,
            compile_fn,
            &[pattern.clone(), Value::int(i64::from(flags))],
        )?;
        return Ok((compiled, None));
    }
    let (istext, parsed) = parse_pattern(interp, pattern, flags)?;
    let flags = flags | parsed.state.flags;
    let groups = parsed.state.groups() - 1;
    let prog = compiler::compile(&parsed.seq, flags, groups, &parsed.state.groupwidths)
        .map_err(|err| re_error(interp, &err.0, None, None))?;
    let (value, data) = objects::new_pattern_with_data(PatternData::new(
        prog,
        pattern.clone(),
        flags,
        groups as usize,
        parsed.state.groupdict,
        if istext {
            PatternKind::Str
        } else {
            PatternKind::Bytes
        },
    ))?;
    Ok((value, Some(data)))
}

/// The `flags` argument as an integer (`RegexFlag` is an `int`).
fn flags_int(interp: &mut Interpreter, flags: &Value) -> Result<i64> {
    match flags.kind() {
        ValueKind::Int(value) => Ok(value),
        ValueKind::Bool(value) => Ok(i64::from(value)),
        _ => {
            let backing = builtin_data_backing(flags);
            match backing.as_ref().map(Value::kind) {
                Some(ValueKind::Int(value)) => Ok(value),
                Some(ValueKind::Bool(value)) => Ok(i64::from(value)),
                Some(ValueKind::BigInt(_)) => Err(c_int_overflow()),
                _ if matches!(flags.kind(), ValueKind::BigInt(_)) => Err(c_int_overflow()),
                _ => {
                    // `flags & T` in `_compile` is the first use of a
                    // non-integer `flags`.
                    let module = interp.load_module("re")?;
                    let template_flag = interp.get_attr(&module, "T")?;
                    interp.eval_binary(
                        flags.clone(),
                        crate::ast::BinaryOp::BitAnd,
                        template_flag,
                    )?;
                    Err(type_error(format!(
                        "'{}' object cannot be interpreted as an integer",
                        value_type_name_str(flags)
                    )))
                }
            }
        }
    }
}

fn c_int_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "Python int too large to convert to C int".to_string(),
    )
}

fn c_int(flags: i64) -> Result<u32> {
    i32::try_from(flags)
        .map(|f| f as u32)
        .map_err(|_| c_int_overflow())
}

/// `re._compile(pattern, flags)`.
pub(super) fn compile(interp: &mut Interpreter, pattern: &Value, flags: &Value) -> Result<Value> {
    let flags = flags_int(interp, flags)?;
    compile_flags(interp, pattern, flags, true)
}

/// A `DeprecationWarning` issued by `re/__init__.py` itself (`stacklevel=1`):
/// it belongs to the `re` module, not to the caller.
fn warn_deprecated(interp: &mut Interpreter, msg: &str) -> Result<()> {
    let Some(category) = lookup_exc_class("DeprecationWarning") else {
        return Ok(());
    };
    let warnings = interp.load_module("warnings")?;
    // CPython's default filters ignore a `DeprecationWarning` raised outside
    // `__main__`; pyrust starts with no filters at all, which would show it.
    let filters = interp.get_attr(&warnings, "filters")?;
    if !interp.truthy_value(&filters)? {
        return Ok(());
    }
    let warn_explicit = interp.get_attr(&warnings, "warn_explicit")?;
    call_kw(
        interp,
        warn_explicit,
        &[
            Value::string(msg),
            Value::py_class(category),
            Value::string("re/__init__.py"),
            Value::int(1),
        ],
        &[("module", Value::string("re"))],
    )?;
    Ok(())
}

/// Look up an exact `str`/`bytes` pattern in `FAST_MEMO`, then `CACHE2`, then
/// `CACHE`, projecting the cached entry with `map`.
#[inline]
fn lookup_cached<R>(
    pattern: &Value,
    flags: i64,
    key: &CacheKeyRef<'_>,
    map: impl Fn(&CachedPattern) -> R,
) -> Option<R> {
    if let Some(hit) = FAST_MEMO.with(|memo| memo.borrow().get(pattern, flags, &map)) {
        return Some(hit);
    }
    if let Some(found) = CACHE2.with(|cache| cache.borrow().get(key).cloned()) {
        let out = map(&found);
        FAST_MEMO.with(|memo| memo.borrow_mut().insert(pattern.clone(), flags, found));
        return Some(out);
    }
    // An item in `_cache` moves to the end when it is found.
    let found = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let index = cache.get_index_of(key)?;
        let last = cache.len() - 1;
        cache.move_index(index, last);
        cache.get_index(last).map(|(_, value)| value.clone())
    });
    if let Some(found) = found {
        remember2(key.to_owned(), &found);
        let out = map(&found);
        FAST_MEMO.with(|memo| memo.borrow_mut().insert(pattern.clone(), flags, found));
        return Some(out);
    }
    None
}

/// Slow path of `_compile` after a cache miss (or non-exact-str/bytes pattern).
fn compile_flags_miss(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: i64,
    warn_template: bool,
    key: Option<CacheKeyRef<'_>>,
) -> Result<(Value, Option<Rc<PatternData>>)> {
    if key.is_none() {
        if let Some(pat) = objects::pattern_data(pattern) {
            // `Pattern` with an exact `str`/`bytes`/`None` pattern is always
            // hashable without side effects; only call `hash()` for custom
            // subclasses that may override `__hash__`.
            if !matches!(
                pat.pattern.kind(),
                ValueKind::Str(_) | ValueKind::Bytes(_) | ValueKind::None
            ) {
                call(
                    interp,
                    Value::builtin_function("hash"),
                    std::slice::from_ref(pattern),
                )?;
            }
            if flags != 0 {
                return Err(value_error(
                    "cannot process flags argument with a compiled pattern",
                ));
            }
            return Ok((pattern.clone(), Some(pat)));
        }
        // The cache lookup hashes `(type(pattern), pattern, flags)`.
        call(
            interp,
            Value::builtin_function("hash"),
            std::slice::from_ref(pattern),
        )?;
    }
    if pattern_chars(pattern).is_none() {
        return Err(type_error(
            "first argument must be string or compiled pattern",
        ));
    }
    let flag_bits = c_int(flags)?;
    if warn_template && flag_bits & SRE_FLAG_TEMPLATE != 0 {
        warn_deprecated(
            interp,
            "The re.TEMPLATE/re.T flag is deprecated as it is an undocumented flag \
             without an obvious purpose. Don't use it.",
        )?;
    }
    let (compiled, data) = compile_new(interp, pattern, flag_bits)?;
    if flag_bits & SRE_FLAG_DEBUG != 0 {
        return Ok((compiled, data));
    }
    if let (Some(key), Some(pat)) = (&key, &data) {
        let entry = CachedPattern {
            value: compiled.clone(),
            data: Rc::clone(pat),
        };
        let evicted_primary = CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            let evicted = cache.len() >= MAXCACHE;
            if evicted {
                // Drop the least recently used item.
                cache.shift_remove_index(0);
            }
            cache.insert(key.to_owned(), entry.clone());
            evicted
        });
        if evicted_primary {
            FAST_MEMO.with(|memo| memo.borrow_mut().clear());
        }
        remember2(key.to_owned(), &entry);
        FAST_MEMO.with(|memo| memo.borrow_mut().insert(pattern.clone(), flags, entry));
    }
    Ok((compiled, data))
}

#[inline]
fn cache_key_ref(pattern: &Value, flags: i64) -> Option<CacheKeyRef<'_>> {
    match pattern.kind() {
        ValueKind::Str(text) => Some(CacheKeyRef {
            is_bytes: false,
            flags,
            text: text.as_bytes(),
        }),
        ValueKind::Bytes(raw) => Some(CacheKeyRef {
            is_bytes: true,
            flags,
            text: raw.as_slice(),
        }),
        _ => None,
    }
}

/// The body of `_compile` once `flags` is an integer.  `warn_template` is
/// false inside `re.template()`, which silences the flag's own warning.
fn compile_flags(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: i64,
    warn_template: bool,
) -> Result<Value> {
    let key = cache_key_ref(pattern, flags);
    if let Some(key) = &key
        && let Some(found) = lookup_cached(pattern, flags, key, |entry| entry.value.clone())
    {
        return Ok(found);
    }
    Ok(compile_flags_miss(interp, pattern, flags, warn_template, key)?.0)
}

/// Like `compile_flags`, returning only `Rc<PatternData>` so `re.findall` /
/// `re.split` avoid cloning and dropping the `re.Pattern` `Value` on cache hits.
fn compile_flags_data(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: i64,
    warn_template: bool,
) -> Result<Rc<PatternData>> {
    let key = cache_key_ref(pattern, flags);
    if let Some(key) = &key
        && let Some(pat) = lookup_cached(pattern, flags, key, |entry| Rc::clone(&entry.data))
    {
        return Ok(pat);
    }
    let (compiled, data) = compile_flags_miss(interp, pattern, flags, warn_template, key)?;
    match data {
        Some(pat) => Ok(pat),
        None => compiled_data(&compiled),
    }
}

/// Like `compile_flags`, returning both the `re.Pattern` `Value` and its
/// `Rc<PatternData>` so `re.match`/`search`/`sub`/`finditer` skip `pattern_data`.
fn compile_flags_pair(
    interp: &mut Interpreter,
    pattern: &Value,
    flags: i64,
    warn_template: bool,
) -> Result<(Value, Rc<PatternData>)> {
    let key = cache_key_ref(pattern, flags);
    if let Some(key) = &key
        && let Some(pair) = lookup_cached(pattern, flags, key, |entry| {
            (entry.value.clone(), Rc::clone(&entry.data))
        })
    {
        return Ok(pair);
    }
    let (compiled, data) = compile_flags_miss(interp, pattern, flags, warn_template, key)?;
    let pat = match data {
        Some(pat) => pat,
        None => compiled_data(&compiled)?,
    };
    Ok((compiled, pat))
}

fn remember2(key: CacheKey, compiled: &CachedPattern) {
    let evicted = CACHE2.with(|cache| {
        let mut cache = cache.borrow_mut();
        let evicted = cache.len() >= MAXCACHE2;
        if evicted {
            // Drop the oldest item.
            cache.shift_remove_index(0);
        }
        cache.insert(key, compiled.clone());
        evicted
    });
    if evicted {
        FAST_MEMO.with(|memo| memo.borrow_mut().clear());
    }
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_MATCH: Sig = sig("match", &["pattern", "string", "flags"], 1);
const SIG_FULLMATCH: Sig = sig("fullmatch", &["pattern", "string", "flags"], 1);
const SIG_SEARCH: Sig = sig("search", &["pattern", "string", "flags"], 1);
const SIG_FINDALL: Sig = sig("findall", &["pattern", "string", "flags"], 1);
const SIG_FINDITER: Sig = sig("finditer", &["pattern", "string", "flags"], 1);
const SIG_SUB: Sig = sig("sub", &["pattern", "repl", "string", "count", "flags"], 2);
const SIG_SUBN: Sig = sig("subn", &["pattern", "repl", "string", "count", "flags"], 2);
const SIG_SPLIT: Sig = sig("split", &["pattern", "string", "maxsplit", "flags"], 2);
const SIG_COMPILE: Sig = sig("compile", &["pattern", "flags"], 1);
const SIG_TEMPLATE: Sig = sig("template", &["pattern", "flags"], 1);
const SIG_PRIVATE_COMPILE: Sig = sig("_compile", &["pattern", "flags"], 0);
const SIG_ESCAPE: Sig = sig("escape", &["pattern"], 0);
const SIG_PURGE: Sig = sig("purge", &[], 0);
const SIG_PICKLE: Sig = sig("_pickle", &["p"], 0);

fn zero() -> Value {
    Value::int(0)
}

fn compiled_data(pattern: &Value) -> Result<Rc<PatternData>> {
    objects::pattern_data(pattern)
        .ok_or_else(|| PyError::runtime("re: compiled pattern has no state".into()))
}

/// `re.match` / `re.fullmatch` / `re.search`.
pub(super) fn module_match(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    mode: MatchMode,
) -> Result<Value> {
    match args {
        [p, s] if p.name.is_none() && s.name.is_none() => {
            let (compiled, pat) = compile_flags_pair(interp, &p.value, 0, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return objects::match_once(pat, &compiled, subj, 0, isize::MAX, mode);
        }
        [p, s, f] if p.name.is_none() && s.name.is_none() && f.name.is_none() => {
            let flags = flags_int(interp, &f.value)?;
            let (compiled, pat) = compile_flags_pair(interp, &p.value, flags, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return objects::match_once(pat, &compiled, subj, 0, isize::MAX, mode);
        }
        _ => {}
    }
    let sig = match mode {
        MatchMode::Match => &SIG_MATCH,
        MatchMode::FullMatch => &SIG_FULLMATCH,
        MatchMode::Search => &SIG_SEARCH,
    };
    let mut b = bind(sig, args)?;
    let pattern = b.take_or_none(0);
    let string = b.take_or_none(1);
    let flags = b.take_or(2, zero);
    let flags = flags_int(interp, &flags)?;
    let (compiled, pat) = compile_flags_pair(interp, &pattern, flags, true)?;
    let subj = Subject::new(interp, &pat, &string)?;
    objects::match_once(pat, &compiled, subj, 0, isize::MAX, mode)
}

/// `re.findall(pattern, string, flags=0)`.
pub(super) fn module_findall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    match args {
        [p, s] if p.name.is_none() && s.name.is_none() => {
            let pat = compile_flags_data(interp, &p.value, 0, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::findall_impl(&pat, &subj));
        }
        [p, s, f] if p.name.is_none() && s.name.is_none() && f.name.is_none() => {
            let flags = flags_int(interp, &f.value)?;
            let pat = compile_flags_data(interp, &p.value, flags, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::findall_impl(&pat, &subj));
        }
        _ => {}
    }
    let mut b = bind(&SIG_FINDALL, args)?;
    let pattern = b.take_or_none(0);
    let string = b.take_or_none(1);
    let flags = b.take_or(2, zero);
    let flags = flags_int(interp, &flags)?;
    let pat = compile_flags_data(interp, &pattern, flags, true)?;
    let subj = Subject::new(interp, &pat, &string)?;
    Ok(objects::findall_impl(&pat, &subj))
}

/// `re.finditer(pattern, string, flags=0)`.
pub(super) fn module_finditer(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    match args {
        [p, s] if p.name.is_none() && s.name.is_none() => {
            let (compiled, pat) = compile_flags_pair(interp, &p.value, 0, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::finditer_impl(compiled, pat, subj));
        }
        [p, s, f] if p.name.is_none() && s.name.is_none() && f.name.is_none() => {
            let flags = flags_int(interp, &f.value)?;
            let (compiled, pat) = compile_flags_pair(interp, &p.value, flags, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::finditer_impl(compiled, pat, subj));
        }
        _ => {}
    }
    let mut b = bind(&SIG_FINDITER, args)?;
    let pattern = b.take_or_none(0);
    let string = b.take_or_none(1);
    let flags = b.take_or(2, zero);
    let flags = flags_int(interp, &flags)?;
    let (compiled, pat) = compile_flags_pair(interp, &pattern, flags, true)?;
    let subj = Subject::new(interp, &pat, &string)?;
    Ok(objects::finditer_impl(compiled, pat, subj))
}

/// `re.sub` / `re.subn`.
pub(super) fn module_sub(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    subn: bool,
) -> Result<Value> {
    match args {
        [p, r, s] if p.name.is_none() && r.name.is_none() && s.name.is_none() => {
            let (compiled, pat) = compile_flags_pair(interp, &p.value, 0, true)?;
            return objects::sub_impl(interp, &compiled, pat, &r.value, &s.value, 0, subn);
        }
        [p, r, s, c]
            if p.name.is_none() && r.name.is_none() && s.name.is_none() && c.name.is_none() =>
        {
            let (compiled, pat) = compile_flags_pair(interp, &p.value, 0, true)?;
            let count = objects::ssize(interp, &c.value)?;
            return objects::sub_impl(interp, &compiled, pat, &r.value, &s.value, count, subn);
        }
        [p, r, s, c, f]
            if p.name.is_none()
                && r.name.is_none()
                && s.name.is_none()
                && c.name.is_none()
                && f.name.is_none() =>
        {
            let flags = flags_int(interp, &f.value)?;
            let (compiled, pat) = compile_flags_pair(interp, &p.value, flags, true)?;
            let count = objects::ssize(interp, &c.value)?;
            return objects::sub_impl(interp, &compiled, pat, &r.value, &s.value, count, subn);
        }
        _ => {}
    }
    let mut b = bind(if subn { &SIG_SUBN } else { &SIG_SUB }, args)?;
    let pattern = b.take_or_none(0);
    let repl = b.take_or_none(1);
    let string = b.take_or_none(2);
    let count = b.take_or(3, zero);
    let flags = b.take_or(4, zero);
    let flags = flags_int(interp, &flags)?;
    let (compiled, pat) = compile_flags_pair(interp, &pattern, flags, true)?;
    let count = objects::ssize(interp, &count)?;
    objects::sub_impl(interp, &compiled, pat, &repl, &string, count, subn)
}

/// `re.split(pattern, string, maxsplit=0, flags=0)`.
pub(super) fn module_split(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    match args {
        [p, s] if p.name.is_none() && s.name.is_none() => {
            let pat = compile_flags_data(interp, &p.value, 0, true)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::split_impl(&pat, &subj, 0));
        }
        [p, s, m] if p.name.is_none() && s.name.is_none() && m.name.is_none() => {
            let pat = compile_flags_data(interp, &p.value, 0, true)?;
            let maxsplit = objects::ssize(interp, &m.value)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::split_impl(&pat, &subj, maxsplit));
        }
        [p, s, m, f]
            if p.name.is_none() && s.name.is_none() && m.name.is_none() && f.name.is_none() =>
        {
            let flags = flags_int(interp, &f.value)?;
            let pat = compile_flags_data(interp, &p.value, flags, true)?;
            let maxsplit = objects::ssize(interp, &m.value)?;
            let subj = Subject::new(interp, &pat, &s.value)?;
            return Ok(objects::split_impl(&pat, &subj, maxsplit));
        }
        _ => {}
    }
    let mut b = bind(&SIG_SPLIT, args)?;
    let pattern = b.take_or_none(0);
    let string = b.take_or_none(1);
    let maxsplit = b.take_or(2, zero);
    let flags = b.take_or(3, zero);
    let flags = flags_int(interp, &flags)?;
    let pat = compile_flags_data(interp, &pattern, flags, true)?;
    let maxsplit = objects::ssize(interp, &maxsplit)?;
    let subj = Subject::new(interp, &pat, &string)?;
    Ok(objects::split_impl(&pat, &subj, maxsplit))
}

/// `re.compile(pattern, flags=0)`.
pub(super) fn module_compile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    match args {
        [p] if p.name.is_none() => compile_flags(interp, &p.value, 0, true),
        [p, f] if p.name.is_none() && f.name.is_none() => compile(interp, &p.value, &f.value),
        _ => {
            let mut b = bind(&SIG_COMPILE, args)?;
            let pattern = b.take_or_none(0);
            let flags = b.take_or(1, zero);
            compile(interp, &pattern, &flags)
        }
    }
}

/// `re._compile(pattern, flags)`.
pub(super) fn module_private_compile(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    if let [p, f] = args
        && p.name.is_none()
        && f.name.is_none()
    {
        return compile(interp, &p.value, &f.value);
    }
    let mut b = bind(&SIG_PRIVATE_COMPILE, args)?;
    let pattern = b.take_or_none(0);
    let flags = b.take_or_none(1);
    compile(interp, &pattern, &flags)
}

/// `re.template(pattern, flags=0)`.
pub(super) fn module_template(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TEMPLATE, args)?;
    let pattern = b.take_or_none(0);
    let flags = b.take_or(1, zero);
    warn_deprecated(
        interp,
        "The re.template() function is deprecated as it is an undocumented function \
         without an obvious purpose. Use re.compile() instead.",
    )?;
    // `_compile(pattern, flags | T)` with the flag's own warning silenced.
    let flags = flags_int(interp, &flags)? | i64::from(SRE_FLAG_TEMPLATE);
    compile_flags(interp, &pattern, flags, false)
}

/// `re.purge()`.
pub(super) fn module_purge(args: &[ExpandedCallArg]) -> Result<Value> {
    if !args.is_empty() {
        bind(&SIG_PURGE, args)?;
    }
    purge();
    Ok(Value::none())
}

/// `re._pickle(p)`: `(_compile, (p.pattern, p.flags))`.
pub(super) fn module_pickle(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PICKLE, args)?;
    let p = b.take_or_none(0);
    let pattern = interp.get_attr(&p, "pattern")?;
    let flags = interp.get_attr(&p, "flags")?;
    let module = interp.load_module("re")?;
    let compile = interp.get_attr(&module, "_compile")?;
    Ok(Value::tuple_pair(
        compile,
        Value::tuple_pair(pattern, flags),
    ))
}

/// `_special_chars_map`: the characters `escape` puts a backslash before.
fn is_special(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'?'
            | b'*'
            | b'+'
            | b'-'
            | b'|'
            | b'^'
            | b'$'
            | b'\\'
            | b'.'
            | b'&'
            | b'~'
            | b'#'
            | b' '
            | b'\t'
            | b'\n'
            | b'\r'
            | 0x0B
            | 0x0C
    )
}

fn escape_bytes(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 4);
    for &byte in raw {
        if is_special(byte) {
            out.push(b'\\');
        }
        out.push(byte);
    }
    out
}

/// `re.escape(pattern)`.
pub(super) fn module_escape(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ESCAPE, args)?;
    let pattern = b.take_or_none(0);
    let text = match pattern.as_str() {
        Some(text) => Some(text.to_string()),
        None => builtin_data_backing(&pattern).and_then(|b| b.as_str().map(str::to_string)),
    };
    if let Some(text) = text {
        // Only ASCII characters are special, so the UTF-8 text can be
        // escaped byte by byte.
        let mut out = String::with_capacity(text.len() + text.len() / 4);
        let mut plain = 0;
        for (index, byte) in text.bytes().enumerate() {
            if is_special(byte) {
                out.push_str(&text[plain..index]);
                out.push('\\');
                plain = index;
            }
        }
        out.push_str(&text[plain..]);
        return Ok(Value::string(out));
    }
    match PyBytesLike::try_from_value_with_interp(interp, &pattern, "", "") {
        Ok(buffer) => Ok(Value::bytes(escape_bytes(&buffer))),
        Err(_) => Err(type_error(format!(
            "decoding to str: need a bytes-like object, {} found",
            value_type_name_str(&pattern)
        ))),
    }
}

// ---------------------------------------------------------------------------
// re.Scanner
// ---------------------------------------------------------------------------

const SIG_SCANNER_INIT: Sig = sig("Scanner.__init__", &["self", "lexicon", "flags"], 1);
const SIG_SCANNER_SCAN: Sig = sig("Scanner.scan", &["self", "string"], 0);

/// `for phrase, action in lexicon`.
fn lexicon_items(interp: &mut Interpreter, lexicon: &Value) -> Result<Vec<(Value, Value)>> {
    let list = Value::builtin_function("list");
    let entries = call(interp, list.clone(), std::slice::from_ref(lexicon))?;
    let entries: Vec<Value> = match entries.kind() {
        ValueKind::List(items) => items.clone(),
        _ => Vec::new(),
    };
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let pair = call(interp, list.clone(), &[entry])?;
        let pair: Vec<Value> = match pair.kind() {
            ValueKind::List(values) => values.clone(),
            _ => Vec::new(),
        };
        match <[Value; 2]>::try_from(pair) {
            Ok([phrase, action]) => items.push((phrase, action)),
            Err(pair) if pair.len() < 2 => {
                return Err(value_error(format!(
                    "not enough values to unpack (expected 2, got {})",
                    pair.len()
                )));
            }
            Err(_) => {
                return Err(value_error("too many values to unpack (expected 2)"));
            }
        }
    }
    Ok(items)
}

/// `Scanner.__init__(self, lexicon, flags=0)`.
pub(super) fn scanner_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SCANNER_INIT, args)?;
    let this = b.take_or_none(0);
    let lexicon = b.take_or_none(1);
    let flags = b.take_or(2, zero);
    let flags = c_int(flags_int(interp, &flags)?)?;
    interp.assign_attr(this.clone(), "lexicon", lexicon.clone())?;

    // Combine the phrases into a compound pattern.
    let mut state = State::new(flags);
    let mut branches: Vec<Seq> = Vec::new();
    for (phrase, _action) in lexicon_items(interp, &lexicon)? {
        let gid = state
            .opengroup(None)
            .map_err(|msg| re_error(interp, &msg, None, None))?;
        let (_, parsed) = parse_pattern(interp, &phrase, flags)?;
        // The phrase keeps its own group numbering and widths.
        parser::prime_widths(&parsed.seq, &parsed.state.groupwidths);
        let wrapped = Seq::new(vec![Node::Subpattern {
            group: Some(gid),
            add_flags: 0,
            del_flags: 0,
            p: parsed.seq,
        }]);
        state.closegroup(gid, &wrapped);
        branches.push(wrapped);
    }
    let pattern = Seq::new(vec![Node::Branch(branches)]);
    let groups = state.groups() - 1;
    let prog = compiler::compile(&pattern, state.flags, groups, &state.groupwidths)
        .map_err(|err| re_error(interp, &err.0, None, None))?;
    let scanner = objects::new_pattern(PatternData::new(
        prog,
        Value::none(),
        state.flags,
        groups as usize,
        IndexMap::new(),
        PatternKind::Either,
    ))?;
    interp.assign_attr(this, "scanner", scanner)?;
    Ok(Value::none())
}

/// `Scanner.scan(self, string)`.
pub(super) fn scanner_scan(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SCANNER_SCAN, args)?;
    let this = b.take_or_none(0);
    let string = b.take_or_none(1);
    let mut result = Vec::new();
    // `match = self.scanner.scanner(string).match`
    let pattern = interp.get_attr(&this, "scanner")?;
    let scanner_fn = interp.get_attr(&pattern, "scanner")?;
    let scanner = call(interp, scanner_fn, std::slice::from_ref(&string))?;
    let match_fn = interp.get_attr(&scanner, "match")?;
    let callable = Value::builtin_function("callable");
    let mut i = Value::int(0);
    loop {
        let m = call(interp, match_fn.clone(), &[])?;
        if !interp.truthy_value(&m)? {
            break;
        }
        let end_fn = interp.get_attr(&m, "end")?;
        let j = call(interp, end_fn, &[])?;
        let same = interp.eval_binary(i.clone(), crate::ast::BinaryOp::Eq, j.clone())?;
        if interp.truthy_value(&same)? {
            break;
        }
        let lexicon = interp.get_attr(&this, "lexicon")?;
        let lastindex = interp.get_attr(&m, "lastindex")?;
        let index = interp.eval_binary(lastindex, crate::ast::BinaryOp::Sub, Value::int(1))?;
        let entry = interp.eval_index(&lexicon, index)?;
        let mut action = interp.eval_index(&entry, Value::int(1))?;
        let is_callable = call(interp, callable.clone(), &[action.clone()])?;
        if interp.truthy_value(&is_callable)? {
            interp.assign_attr(this.clone(), "match", m.clone())?;
            let group_fn = interp.get_attr(&m, "group")?;
            let text = call(interp, group_fn, &[])?;
            action = call(interp, action, &[this.clone(), text])?;
        }
        if !action.is_none() {
            result.push(action);
        }
        i = j;
    }
    let rest = interp.eval_index(
        &string,
        crate::interpreter::make_slice_value(Some(i), None, None),
    )?;
    Ok(Value::tuple_pair(Value::list(result), rest))
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

/// `re.__all__`.
pub(super) const ALL: [&str; 31] = [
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
    "error",
    "Pattern",
    "Match",
    "A",
    "I",
    "L",
    "M",
    "S",
    "X",
    "U",
    "ASCII",
    "IGNORECASE",
    "LOCALE",
    "MULTILINE",
    "DOTALL",
    "VERBOSE",
    "UNICODE",
    "NOFLAG",
    "RegexFlag",
];

/// The members of `RegexFlag`, in definition order (aliases follow their
/// canonical name).
const REGEX_FLAGS: [(&str, i64); 18] = [
    ("NOFLAG", 0),
    ("ASCII", 256),
    ("A", 256),
    ("IGNORECASE", 2),
    ("I", 2),
    ("LOCALE", 4),
    ("L", 4),
    ("UNICODE", 32),
    ("U", 32),
    ("MULTILINE", 8),
    ("M", 8),
    ("DOTALL", 16),
    ("S", 16),
    ("VERBOSE", 64),
    ("X", 64),
    ("TEMPLATE", 1),
    ("T", 1),
    ("DEBUG", 128),
];

/// Build `re.RegexFlag` (`enum.IntFlag`, `boundary=KEEP`, `global_enum`) and
/// publish its members on the module.
pub(super) fn install_regex_flag(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let enum_module = interp.load_module("enum")?;
    let int_flag = interp.get_attr(&enum_module, "IntFlag")?;
    let keep = interp.get_attr(&enum_module, "KEEP")?;
    let names = Value::list(
        REGEX_FLAGS
            .iter()
            .map(|(name, value)| Value::tuple(vec![Value::string(name), Value::int(*value)]))
            .collect(),
    );
    let class = call_kw(
        interp,
        int_flag,
        &[Value::string("RegexFlag"), names],
        &[("module", Value::string("re")), ("boundary", keep)],
    )?;
    interp.assign_attr(class.clone(), "__doc__", Value::string("An enumeration."))?;
    // `_numeric_repr_ = hex`
    interp.assign_attr(
        class.clone(),
        "_numeric_repr_",
        Value::builtin_function("hex"),
    )?;
    // `@enum.global_enum`: the module-style repr; the members themselves are
    // published below, in definition order.
    let global_flag_repr = interp.get_attr(&enum_module, "global_flag_repr")?;
    interp.assign_attr(class.clone(), "__repr__", global_flag_repr.clone())?;
    // `__str__ = object.__str__`: `str()` of a flag is its repr.  The runtime
    // renders an int-backed instance whose `__str__` is `object.__str__` as
    // its integer, so the repr function itself is installed.
    interp.assign_attr(class.clone(), "__str__", global_flag_repr)?;
    let mut members = Vec::with_capacity(REGEX_FLAGS.len());
    for (name, _) in REGEX_FLAGS {
        members.push((name, interp.get_attr(&class, name)?));
    }
    let mut module = module.borrow_mut();
    module.insert_attr("RegexFlag".to_string(), class);
    for (name, member) in members {
        module.insert_attr(name.to_string(), member);
    }
    Ok(())
}
