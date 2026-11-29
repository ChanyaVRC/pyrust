//! Interpreter plumbing for the native `configparser` port: the
//! per-interpreter module state, calls, mapping / sequence access with fast
//! paths for the builtin containers, `str` helpers that are safe on lone
//! surrogates, and exception construction and chaining.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::mp_rt::py_contains;
use crate::builtin_modules::operator::{delitem_value, getitem_value, setitem_value};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, is_stop_iteration_error, key_to_value,
    make_iterator,
};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// One active Python frame of a natively implemented `def`.
pub(super) fn frame(interp: &Interpreter) -> Result<impl Sized + use<>> {
    interp.enter_native_frame()
}

// --- per-interpreter state ---------------------------------------------------

/// What one import of `configparser` created: the module (whose globals
/// the methods read, as the source's functions do), its classes, the
/// `_UNSET` sentinel the `def`s use as their default, and the objects the
/// native fast paths compare against.
pub(super) struct Generation {
    pub(super) module: Rc<RefCell<PyModule>>,
    /// Every class the module defines.
    pub(super) classes: Vec<Rc<RefCell<PyClass>>>,
    /// `_UNSET` (the default of `fallback=`, `interpolation=`, ...).
    pub(super) unset: Value,
    /// `DEFAULTSECT` as defined (the `default_section=` default).
    pub(super) defaultsect: Value,
    /// `('=', ':')` and `('#', ';')`, the `__init__` defaults.
    pub(super) default_delimiters: Value,
    pub(super) default_comment_prefixes: Value,
    /// `RawConfigParser.SECTCRE`, `OPTCRE`, `OPTCRE_NV`, `NONSPACECRE`.
    pub(super) sectcre: Value,
    pub(super) optcre: Value,
    pub(super) optcre_nv: Value,
    pub(super) nonspacecre: Value,
    /// `BasicInterpolation._KEYCRE` / `ExtendedInterpolation._KEYCRE`.
    pub(super) basic_keycre: Value,
    pub(super) extended_keycre: Value,
    /// `ConverterMapping.GETTERCRE`.
    pub(super) gettercre: Value,
    /// `RawConfigParser._OPT_TMPL` / `_OPT_NV_TMPL` as defined.
    pub(super) opt_tmpl: Value,
    pub(super) opt_nv_tmpl: Value,
    /// `collections.ChainMap` (the module's `_ChainMap`) and `io.StringIO`.
    pub(super) chain_map: Value,
    pub(super) string_io: Value,
    /// `builtins.int`, `builtins.float`, `builtins.dict`, `builtins.list`.
    pub(super) int_type: Value,
    pub(super) float_type: Value,
    pub(super) dict_type: Value,
    pub(super) list_type: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the native methods read their module's globals (exception
//     classes, `SectionProxy`, `_UNSET`, ...) and compare `self.SECTCRE` and
//     friends against the patterns the module compiled, to know when they
//     may match natively.
// (b) One entry per module generation: a re-import after
//     `del sys.modules["configparser"]` creates new classes, and instances
//     of the old ones keep using the old module.  The entries are modules,
//     classes and compiled patterns, which pin no user data.
pyrust_core::gil_local! {
    static GENERATIONS: RefCell<Vec<Rc<Generation>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn register_generation(generation: Generation) {
    GENERATIONS.with(|all| all.borrow_mut().push(Rc::new(generation)));
}

fn class_of(this: &Value) -> Option<Rc<RefCell<PyClass>>> {
    this.as_py_instance_rc()
        .map(|instance| Rc::clone(&instance.borrow().class))
}

/// The generation whose classes `this` is an instance of (the latest one
/// for an unrelated object).
pub(super) fn generation_for(this: &Value) -> Result<Rc<Generation>> {
    GENERATIONS
        .with(|all| {
            let all = all.borrow();
            if all.len() > 1
                && let Some(class) = class_of(this)
            {
                let mro = crate::interpreter::c3_linearize_classes(&class);
                for generation in all.iter().rev() {
                    if mro
                        .iter()
                        .any(|c| generation.classes.iter().any(|g| Rc::ptr_eq(c, g)))
                    {
                        return Some(Rc::clone(generation));
                    }
                }
            }
            all.last().cloned()
        })
        .ok_or_else(|| PyError::runtime("configparser: module state not initialised".into()))
}

/// Whether `value` is one generation's stock pattern picked by `pick`.
pub(super) fn is_stock(value: &Value, pick: fn(&Generation) -> &Value) -> bool {
    GENERATIONS.with(|all| {
        all.borrow()
            .iter()
            .any(|generation| pick(generation).is_identical_to(value))
    })
}

impl Generation {
    /// A global of the module, read when the source reads it so that
    /// patching the module behaves as in CPython.
    pub(super) fn global(&self, name: &str) -> Result<Value> {
        let value = self.module.borrow().get_attr_value(name);
        value.ok_or_else(|| {
            PyError::name_error(
                "NameError",
                format!("name '{name}' is not defined"),
                Some(name.to_string()),
            )
        })
    }

    /// `value is _UNSET`.
    pub(super) fn is_unset(&self, value: &Value) -> bool {
        value.is_identical_to(&self.unset)
    }

    /// One of the module's classes by name, as created at import.
    pub(super) fn class(&self, name: &str) -> Option<&Rc<RefCell<PyClass>>> {
        self.classes.iter().find(|c| c.borrow().name == name)
    }
}

// --- calls ---------------------------------------------------------------------

pub(super) fn positional(pos: &[Value]) -> Vec<ExpandedCallArg> {
    pos.iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

/// `callee(*pos)`.
pub(super) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    interp.call_function_expanded(callee, &positional(pos))
}

/// `callee(*pos, **kw)`.
pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut args = positional(pos);
    args.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &args)
}

/// `callee(*pos, **kw, **extra)` (`extra` is a `**kwargs` passed along).
pub(super) fn call_kw_extra(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
    extra: &[(String, Value)],
) -> Result<Value> {
    if let Some((name, _)) = extra
        .iter()
        .find(|(name, _)| kw.iter().any(|(k, _)| k == name))
    {
        return Err(type_error(format!(
            "{}() got multiple values for keyword argument '{name}'",
            callable_name(interp, &callee)
        )));
    }
    let mut args = positional(pos);
    args.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    args.extend(extra.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &args)
}

/// The `__qualname__` CPython's `got multiple values for keyword argument`
/// message names.
fn callable_name(interp: &mut Interpreter, callee: &Value) -> String {
    interp
        .get_attr(callee, "__qualname__")
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "function".to_string())
}

/// `target.name(*pos)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `builtins.<name>(*pos)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let callee = interp.get_attr(&builtins, name)?;
    call(interp, callee, pos)
}

// --- cached attribute lookup ------------------------------------------------------

/// What looking `name` up on a class's MRO gives, as `object.__getattribute__`
/// sees it.
#[derive(Clone)]
pub(super) enum ClassAttr {
    /// The MRO defines no attribute `name`.
    Missing,
    /// The MRO's attribute `name`; `plain` when its type has no `__get__`
    /// (it is then returned as is unless the instance dict shadows it).
    Found { value: Value, plain: bool },
    /// The class defines a custom `__getattribute__`: only the interpreter's
    /// lookup is exact.
    Custom,
}

/// `(class, name, lookup, class_version, class_epoch)`.
type ClassAttrEntry = (
    std::rc::Weak<RefCell<PyClass>>,
    &'static str,
    ClassAttr,
    u64,
    u64,
);

/// Bounded so classes created in a loop cannot grow the table without limit.
const CLASS_ATTR_CAPACITY: usize = 128;

// Per-interpreter state (`gil_local!`):
// (a) Why: the source reads `self.<attr>` (and calls `self.<method>`) for
//     almost every step, and a generic attribute lookup walks the
//     `collections.abc` MRO of the parser classes two or three times; this
//     remembers the class-level outcome, standing in for the VM's per-site
//     attribute caches which native code does not have.
// (b) Entries hold weak class references validated by the class mutation
//     version and the global class epoch, so a stale or foreign entry is a
//     miss; the cached values are class attributes (patterns, functions),
//     never user documents.
pyrust_core::gil_local! {
    static CLASS_ATTRS: RefCell<Vec<ClassAttrEntry>> = const { RefCell::new(Vec::new()) };
}

/// Whether instances of the type of `value` see a `__get__` (a descriptor).
fn has_get(value: &Value) -> bool {
    match value.kind() {
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::Tuple(_)
        | ValueKind::List(_)
        | ValueKind::Dict(_)
        | ValueKind::Set(_) => false,
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            crate::interpreter::lookup_class_attr(&class, "__get__").is_some()
        }
        _ => true,
    }
}

/// The MRO lookup of `name` on `class` (cached).
pub(super) fn class_attr(class: &Rc<RefCell<PyClass>>, name: &'static str) -> ClassAttr {
    let version = class.borrow().mutation_version.get();
    let cached = CLASS_ATTRS.with(|entries| {
        entries
            .borrow()
            .iter()
            .find(|(weak, cached, _, v, e)| {
                weak.as_ptr() == Rc::as_ptr(class)
                    && *cached == name
                    && pyrust_core::class_cache_stamp_matches(version, *v, *e)
            })
            .map(|(_, _, lookup, _, _)| lookup.clone())
    });
    if let Some(lookup) = cached {
        return lookup;
    }
    let custom = crate::interpreter::lookup_class_attr(class, "__getattribute__")
        .is_some_and(|value| crate::interpreter::is_custom_getattribute(&value));
    let lookup = if custom {
        ClassAttr::Custom
    } else {
        match crate::interpreter::lookup_class_attr(class, name) {
            None => ClassAttr::Missing,
            Some(value) => {
                let plain = !has_get(&value);
                ClassAttr::Found { value, plain }
            }
        }
    };
    if let Some((v, e)) = pyrust_core::class_cache_stamp(version) {
        CLASS_ATTRS.with(|entries| {
            let mut entries = entries.borrow_mut();
            entries.retain(|(weak, cached, ..)| {
                weak.strong_count() > 0 && !(weak.as_ptr() == Rc::as_ptr(class) && *cached == name)
            });
            if entries.len() >= CLASS_ATTR_CAPACITY {
                entries.remove(0);
            }
            entries.push((Rc::downgrade(class), name, lookup.clone(), v, e));
        });
    }
    lookup
}

/// `self.<name>`: read straight from the instance dict or the class when no
/// descriptor or custom `__getattribute__` can intercept the lookup, else
/// through the interpreter.
pub(super) fn attr(interp: &mut Interpreter, this: &Value, name: &'static str) -> Result<Value> {
    if let Some(instance) = this.as_py_instance_rc() {
        let (class, own) = {
            let instance = instance.borrow();
            (
                Rc::clone(&instance.class),
                instance.attrs.get(name).cloned(),
            )
        };
        match (class_attr(&class, name), own) {
            (ClassAttr::Missing, Some(own)) => return Ok(own),
            (ClassAttr::Found { plain: true, .. }, Some(own)) => return Ok(own),
            (ClassAttr::Found { value, plain: true }, None) => return Ok(value),
            _ => {}
        }
    }
    interp.get_attr(this, name)
}

/// `self.<name> = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(this.clone(), name, value)
}

// --- truth, identity, comparison ----------------------------------------------

pub(super) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Bool(b) => Ok(b),
        ValueKind::None => Ok(false),
        ValueKind::Int(n) => Ok(n != 0),
        ValueKind::Str(s) => Ok(!s.is_empty()),
        _ => interp.truthy_value(value),
    }
}

/// `a == b` as a truth value, natively for two `str`s.
pub(super) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a != b` as a truth value, natively for two `str`s.
pub(super) fn not_equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x != y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Ne, b.clone())?;
    truthy(interp, &result)
}

/// `a > b` as a truth value, natively for two `int`s.
pub(super) fn greater(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x > y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Gt, b.clone())?;
    truthy(interp, &result)
}

/// `a + b`, natively for two `int`s and two `str`s.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind())
        && let Some(sum) = x.checked_add(y)
    {
        return Ok(Value::int(sum));
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        let mut out = String::with_capacity(x.len() + y.len());
        out.push_str(x);
        out.push_str(y);
        return Ok(Value::string(out));
    }
    interp.eval_binary(a.clone(), BinaryOp::Add, b.clone())
}

/// `fmt % args` through the interpreter's `%` operator.
pub(super) fn percent(interp: &mut Interpreter, fmt: &str, args: Value) -> Result<Value> {
    interp.eval_binary(Value::string(fmt), BinaryOp::Mod, args)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), cls.clone()],
    )?;
    truthy(interp, &result)
}

// --- text ------------------------------------------------------------------------

/// The text of a `str` or `str` subclass instance.
pub(super) fn str_text(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        _ => builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string)),
    }
}

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    value.is_str() || builtin_data_backing(value).is_some_and(|backing| backing.is_str())
}

/// `str(value)` (an exact `str` is returned as is).
pub(super) fn to_str(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if value.is_str() {
        return Ok(value.clone());
    }
    call_builtin(interp, "str", std::slice::from_ref(value))
}

/// The text of `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let text = to_str(interp, value)?;
    Ok(str_text(&text).unwrap_or_default())
}

/// `repr(value)`.
pub(super) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(s) = value.as_str() {
        return Ok(Value::string(s).repr_raw());
    }
    if value.is_none() {
        return Ok("None".to_string());
    }
    crate::interpreter::render_value_repr(interp, value)
}

/// `format(value, '')` (`'{}'.format(value)`).
pub(super) fn format_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(s) = value.as_str() {
        return Ok(s.to_string());
    }
    if let ValueKind::Int(n) = value.kind() {
        return Ok(n.to_string());
    }
    let text = call_builtin(interp, "format", &[value.clone(), Value::string("")])?;
    Ok(str_text(&text).unwrap_or_default())
}

/// `type(value)` rendered as `str(type(value))` (`<class 'int'>`).
pub(super) fn type_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let class = call_builtin(interp, "type", std::slice::from_ref(value))?;
    str_of(interp, &class)
}

/// `s.lower()` of a `str`.
pub(super) fn lower_str(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        pyrust_builtins::string::unicode_lower(s)
    }
}

/// `value.lower()`.
pub(super) fn lower(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(s) = value.as_str() {
        if s.is_ascii() && !s.bytes().any(|b| b.is_ascii_uppercase()) {
            return Ok(value.clone());
        }
        return Ok(Value::string(lower_str(s)));
    }
    call_method(interp, value, "lower", &[])
}

/// Python whitespace (`str.isspace()`, `\s` of a `str` regex).
pub(super) fn is_space(cp: u32) -> bool {
    pyrust_builtins::string::is_python_space_cp(cp)
}

/// The code points of `s` (lone surrogates included).
pub(super) fn codepoints(s: &str) -> Vec<u32> {
    if s.is_ascii() {
        s.bytes().map(u32::from).collect()
    } else {
        pyrust_core::cesu8_codepoints(s).collect()
    }
}

/// An exact `str` with its code points, sliced by code-point index.
pub(super) struct Text {
    value: Value,
    pub(super) cps: Vec<u32>,
    /// Byte offset of every code point (plus the end); `None` for ASCII.
    offsets: Option<Vec<usize>>,
}

impl Text {
    /// `None` unless `value` is an exact `str`.
    pub(super) fn new(value: &Value) -> Option<Text> {
        let s = value.as_str()?;
        if s.is_ascii() {
            return Some(Text {
                value: value.clone(),
                cps: s.bytes().map(u32::from).collect(),
                offsets: None,
            });
        }
        let mut cps = Vec::with_capacity(s.len());
        let mut offsets = Vec::with_capacity(s.len() + 1);
        let mut offset = 0;
        while let Some((cp, next)) = pyrust_core::cesu8_next_codepoint(s, offset) {
            cps.push(cp);
            offsets.push(offset);
            offset = next;
        }
        offsets.push(s.len());
        Some(Text {
            value: value.clone(),
            cps,
            offsets: Some(offsets),
        })
    }

    pub(super) fn len(&self) -> usize {
        self.cps.len()
    }

    fn byte(&self, cp: usize) -> usize {
        match &self.offsets {
            None => cp,
            Some(offsets) => offsets[cp],
        }
    }

    /// `s[a:b]` as text.
    pub(super) fn str_slice(&self, a: usize, b: usize) -> &str {
        let s = self.value.as_str().unwrap_or_default();
        &s[self.byte(a)..self.byte(b)]
    }

    /// `s[a:b]` (the string itself for the full range).
    pub(super) fn slice(&self, a: usize, b: usize) -> Value {
        if a == 0 && b == self.len() {
            return self.value.clone();
        }
        Value::string(self.str_slice(a, b))
    }

    /// `s.strip()` as a code-point range of `s[a:b]`.
    pub(super) fn strip_range(&self, a: usize, b: usize) -> (usize, usize) {
        let mut lo = a;
        let mut hi = b;
        while lo < hi && is_space(self.cps[lo]) {
            lo += 1;
        }
        while hi > lo && is_space(self.cps[hi - 1]) {
            hi -= 1;
        }
        (lo, hi)
    }

    /// `s.find(sub, start)` over code points.
    pub(super) fn find(&self, sub: &[u32], start: usize) -> Option<usize> {
        find_cps(&self.cps, sub, start)
    }
}

/// `str.find(sub, start)` over code points (`None` for `-1`).
pub(super) fn find_cps(hay: &[u32], sub: &[u32], start: usize) -> Option<usize> {
    if start > hay.len() {
        return None;
    }
    if sub.is_empty() {
        return Some(start);
    }
    hay[start..]
        .windows(sub.len())
        .position(|w| w == sub)
        .map(|p| p + start)
}

/// `s` with leading (`left`) and trailing (`right`) whitespace removed.
pub(super) fn strip_str(s: &str, left: bool, right: bool) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut end = 0;
    let mut offset = 0;
    let mut seen = false;
    while let Some((cp, next)) = pyrust_core::cesu8_next_codepoint(s, offset) {
        if !is_space(cp) {
            if !seen {
                start = offset;
                seen = true;
            }
            end = next;
        }
        offset = next;
    }
    if !seen {
        return if left || right { "" } else { s };
    }
    let lo = if left { start } else { 0 };
    let hi = if right { end } else { bytes.len() };
    &s[lo..hi]
}

/// `value.strip()`.
pub(super) fn strip(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(s) = value.as_str() {
        let stripped = strip_str(s, true, true);
        if stripped.len() == s.len() {
            return Ok(value.clone());
        }
        return Ok(Value::string(stripped));
    }
    call_method(interp, value, "strip", &[])
}

/// `value.rstrip()`.
pub(super) fn rstrip(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(s) = value.as_str() {
        let stripped = strip_str(s, false, true);
        if stripped.len() == s.len() {
            return Ok(value.clone());
        }
        return Ok(Value::string(stripped));
    }
    call_method(interp, value, "rstrip", &[])
}

/// `needle in value` for a literal `str` needle.
pub(super) fn str_in(interp: &mut Interpreter, needle: &str, value: &Value) -> Result<bool> {
    if let Some(s) = value.as_str() {
        return Ok(s.contains(needle));
    }
    py_contains(interp, value.clone(), Value::string(needle))
}

/// `"".join(items)` (`sep.join(items)`).
pub(super) fn join(interp: &mut Interpreter, sep: &str, items: &Value) -> Result<Value> {
    if let Some(Some(text)) = items.list_with(|items| {
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            out.push_str(item.as_str()?);
        }
        Some(out)
    }) {
        return Ok(Value::string(text));
    }
    call_method(
        interp,
        &Value::string(sep),
        "join",
        std::slice::from_ref(items),
    )
}

// --- containers ----------------------------------------------------------------

fn is_exact_dict(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Dict(_))
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    if is_exact_dict(obj) {
        return match interp.dict_lookup_value(obj, key)? {
            Some((_, value)) => Ok(value),
            None => Err(PyError::key_error(key.clone())),
        };
    }
    getitem_value(interp, obj.clone(), key.clone())
}

/// `try: obj[key] except KeyError:` — `Ok(Err(error))` when a `KeyError`
/// was raised.
pub(super) fn try_getitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: &Value,
) -> Result<std::result::Result<Value, PyError>> {
    if is_exact_dict(obj) {
        return Ok(match interp.dict_lookup_value(obj, key)? {
            Some((_, value)) => Ok(value),
            None => Err(PyError::key_error(key.clone())),
        });
    }
    let obj = obj.clone();
    let key = key.clone();
    try_except(
        interp,
        |interp| getitem_value(interp, obj, key),
        |_, err| err.class_name_is("KeyError"),
    )
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    if is_exact_dict(obj) {
        return interp.dict_set_value(obj, key, value);
    }
    setitem_value(interp, obj.clone(), key, value)
}

/// `del obj[key]`.
pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<()> {
    delitem_value(interp, obj.clone(), key)
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    if is_exact_dict(container) {
        return Ok(interp.dict_lookup_value(container, item)?.is_some());
    }
    if matches!(container.kind(), ValueKind::Set(_)) {
        return Ok(interp.set_lookup_value(container, item)?.is_some());
    }
    py_contains(interp, container.clone(), item.clone())
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    match value.kind() {
        ValueKind::Dict(d) => return Ok(Value::int(d.len() as i64)),
        ValueKind::List(items) => return Ok(Value::int(items.len() as i64)),
        _ => {}
    }
    call_builtin(interp, "len", std::slice::from_ref(value))
}

/// `set.add(item)` on a `set` created by this module.
pub(super) fn set_add(interp: &mut Interpreter, set: &Value, item: Value) -> Result<()> {
    interp.set_insert_value(set, item)
}

/// A new empty `set`.
pub(super) fn new_set() -> Value {
    Value::set(crate::value::PySet::default())
}

/// A new empty `dict`.
pub(super) fn new_dict() -> Value {
    Value::dict(crate::value::PyDict::default())
}

/// `lst.append(item)`.
pub(super) fn append(interp: &mut Interpreter, list: &Value, item: Value) -> Result<()> {
    if matches!(list.kind(), ValueKind::List(_)) {
        list.list_with_mut(|items| items.push(item));
        return Ok(());
    }
    call_method(interp, list, "append", &[item])?;
    Ok(())
}

/// `list(value)`.
pub(super) fn collect(interp: &mut Interpreter, value: &Value) -> Result<Vec<Value>> {
    if let Some(items) = value.list_with(Vec::clone) {
        return Ok(items);
    }
    if let Some(items) = value.as_tuple() {
        return Ok(items.to_vec());
    }
    interp.collect_iterable(value)
}

/// The `(key, value)` entries of an exact `dict`.
pub(super) fn dict_entries(value: &Value) -> Option<Vec<(Value, Value)>> {
    if !is_exact_dict(value) {
        return None;
    }
    value.dict_with(|d| {
        d.iter()
            .map(|(k, v)| (key_to_value(k.clone()), v.clone()))
            .collect()
    })
}

/// The keys of an exact `dict`.
pub(super) fn dict_keys(value: &Value) -> Option<Vec<Value>> {
    if !is_exact_dict(value) {
        return None;
    }
    value.dict_with(|d| d.iter().map(|(k, _)| key_to_value(k.clone())).collect())
}

/// `x0, x1 = value`.
pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    let items = match value.as_tuple() {
        Some(items) => items.to_vec(),
        None => {
            if matches!(
                value.kind(),
                ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_)
            ) {
                return Err(type_error(format!(
                    "cannot unpack non-iterable {} object",
                    crate::interpreter::value_type_name_str(value)
                )));
            }
            collect(interp, value)?
        }
    };
    match items.len() {
        2 => Ok((items[0].clone(), items[1].clone())),
        n if n < 2 => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {n})"
        ))),
        _ => Err(value_error("too many values to unpack (expected 2)")),
    }
}

/// A lazily stepped Python iterator.
pub(super) struct PyIter(Value);

impl PyIter {
    /// `iter(value)`.
    pub(super) fn new(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        Ok(Self(make_iterator(interp, value)?))
    }

    /// `next(it)`, `None` at exhaustion.
    pub(super) fn next(&self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match interp.call_next(&self.0, None) {
            Ok(value) => Ok(Some(value)),
            Err(err) if is_stop_iteration_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

/// The `(key, value)` pairs of `mapping.items()`, iterated lazily unless
/// `mapping` is an exact `dict`.
pub(super) enum Items {
    Native(std::vec::IntoIter<(Value, Value)>),
    Python(PyIter),
}

impl Items {
    pub(super) fn of(interp: &mut Interpreter, mapping: &Value) -> Result<Self> {
        if let Some(entries) = dict_entries(mapping) {
            return Ok(Items::Native(entries.into_iter()));
        }
        Self::live(interp, mapping)
    }

    /// `mapping.items()` iterated by the interpreter (Python code may run
    /// between the steps and mutate the mapping).
    pub(super) fn live(interp: &mut Interpreter, mapping: &Value) -> Result<Self> {
        let items = call_method(interp, mapping, "items", &[])?;
        Ok(Items::Python(PyIter::new(interp, &items)?))
    }

    pub(super) fn next(&mut self, interp: &mut Interpreter) -> Result<Option<(Value, Value)>> {
        match self {
            Items::Native(entries) => Ok(entries.next()),
            Items::Python(iter) => match iter.next(interp)? {
                Some(pair) => Ok(Some(unpack2(interp, &pair)?)),
                None => Ok(None),
            },
        }
    }
}

// --- exceptions --------------------------------------------------------------------

/// `try: f() except <accepted>:` — `Ok(Err(error))` when the raised
/// exception is accepted.  A handled exception's captured traceback frames
/// are dropped, as leaving an `except` clause does.
pub(super) fn try_except<T>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
    accept: impl FnOnce(&mut Interpreter, &PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f(interp) {
        Ok(value) => Ok(Ok(value)),
        Err(err) if accept(interp, &err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

/// Whether `err` is an instance of the class `class` (a module global such
/// as `NoSectionError`, or a tuple of classes).
pub(super) fn error_matches(interp: &mut Interpreter, err: &PyError, class: &Value) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    isinstance(interp, &exc, class).unwrap_or(false)
}

/// `err` as an exception instance.
pub(super) fn exception_value(interp: &mut Interpreter, err: PyError) -> Result<Value> {
    interp.materialize_pyerror(err)
}

/// `raise <class>(*args)` for a module-global exception class.
pub(super) fn raise_global(
    interp: &mut Interpreter,
    generation: &Generation,
    name: &str,
    args: &[Value],
) -> PyError {
    match generation
        .global(name)
        .and_then(|class| call(interp, class, args))
    {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// Mark `exc` as raised while handling `context` (an implicit
/// `__context__`), optionally `from None`.
pub(super) fn chain(
    interp: &mut Interpreter,
    exc: PyError,
    context: PyError,
    from_none: bool,
) -> PyError {
    let result = (|| -> Result<PyError> {
        let exc_value = exception_value(interp, exc)?;
        let context = exception_value(interp, context)?;
        if let Some(outer) = interp.active_exception.clone()
            && !outer.is_identical_to(&context)
            && interp.get_attr(&context, "__context__")?.is_none()
        {
            interp.assign_attr(context.clone(), "__context__", outer)?;
        }
        interp.assign_attr(exc_value.clone(), "__context__", context)?;
        if from_none {
            interp.assign_attr(exc_value.clone(), "__cause__", Value::none())?;
            interp.assign_attr(
                exc_value.clone(),
                "__suppress_context__",
                Value::bool_(true),
            )?;
        }
        Ok(PyError::raised(exc_value))
    })();
    match result {
        Ok(err) | Err(err) => err,
    }
}
