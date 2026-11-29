//! The `PrettyPrinter` algorithm of CPython 3.12.3 `Lib/pprint.py`: `_format`,
//! the `_pprint_*` handlers of `_dispatch`, the item formatters, `_repr`,
//! `format` and `_safe_repr`.
//!
//! Every `self.<method>(...)` of the source goes through [`resolve`]: while it
//! finds this module's native method the call stays in Rust, otherwise the
//! Python-level attribute (a subclass override, an instance attribute, ...)
//! is called with Python arguments, exactly where the source calls it.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{Interpreter, key_to_value};
use crate::value::{Value, ValueKind};

use super::dispatch::{NativeId, builtin_reprs, handler_id, resolve};
use super::support::{
    Fmt, Stream, Triple, attr_int, builtin, call, call_builtin, call_method, char_len, compare,
    ctx_contains, ctx_copy, ctx_del, ctx_set, getattr_or_none, global, id_of, len_of, name_of,
    new_context, recursion_text, repr_text, safe_sort, spaces, str_of, str_text, truthy,
    try_swallow, type_error, type_of, unpack,
};

/// The `indent`, `allowance` and `level` arguments of a `_format`-shaped call.
#[derive(Clone, Copy)]
pub(super) struct At {
    pub(super) indent: i64,
    pub(super) allowance: i64,
    pub(super) level: i64,
}

impl At {
    pub(super) const TOP: At = At {
        indent: 0,
        allowance: 0,
        level: 0,
    };

    fn indent(self, indent: i64) -> At {
        At { indent, ..self }
    }

    fn allowance(self, allowance: i64) -> At {
        At { allowance, ..self }
    }

    fn level(self, level: i64) -> At {
        At { level, ..self }
    }
}

/// The `maxlevels` and `level` arguments of `format` / `_safe_repr`.
#[derive(Clone, Copy)]
pub(super) struct Depth<'a> {
    pub(super) maxlevels: &'a Value,
    pub(super) level: i64,
}

/// `(self, object, stream, indent, allowance, context, level)` handlers.
pub(super) type Handler =
    fn(&mut Interpreter, &Value, &Value, &mut Stream, At, &Value) -> Result<()>;

/// The native implementation of a `_format`-shaped method.
pub(super) fn native_handler(id: NativeId) -> Option<Handler> {
    Some(match id {
        NativeId::Format => format_,
        NativeId::PprintDataclass => pprint_dataclass,
        NativeId::PprintDict => pprint_dict,
        NativeId::PprintOrderedDict => pprint_ordered_dict,
        NativeId::PprintList => pprint_list,
        NativeId::PprintTuple => pprint_tuple,
        NativeId::PprintSet => pprint_set,
        NativeId::PprintStr => pprint_str,
        NativeId::PprintBytes => pprint_bytes,
        NativeId::PprintBytearray => pprint_bytearray,
        NativeId::PprintMappingproxy => pprint_mappingproxy,
        NativeId::PprintSimplenamespace => pprint_simplenamespace,
        NativeId::PprintDefaultDict => pprint_default_dict,
        NativeId::PprintCounter => pprint_counter,
        NativeId::PprintChainMap => pprint_chain_map,
        NativeId::PprintDeque => pprint_deque,
        NativeId::PprintUserDict | NativeId::PprintUserList | NativeId::PprintUserString => {
            pprint_user_data
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// `self.<method>(...)` calls
// ---------------------------------------------------------------------------

/// `f([self,] object, stream, indent, allowance, context, level)` for a
/// Python-level callable.
fn py_handler_call(
    interp: &mut Interpreter,
    f: Value,
    this: Option<&Value>,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let stream = stream.value(interp)?;
    let mut args = Vec::with_capacity(7);
    args.extend(this.cloned());
    args.extend([
        object.clone(),
        stream,
        Value::int(at.indent),
        Value::int(at.allowance),
        context.clone(),
        Value::int(at.level),
    ]);
    call(interp, f, &args)?;
    Ok(())
}

/// `self.<id>(object, stream, indent, allowance, context, level)` for a
/// handler-shaped method.
fn call_handler(
    interp: &mut Interpreter,
    this: &Value,
    id: NativeId,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    match (resolve(interp, this, id)?, native_handler(id)) {
        (None, Some(native)) => native(interp, this, object, stream, at, context),
        (Some(f), _) => py_handler_call(interp, f, None, object, stream, at, context),
        (None, None) => {
            let f = interp.get_attr(this, id.name())?;
            py_handler_call(interp, f, None, object, stream, at, context)
        }
    }
}

/// `self._format(object, stream, indent, allowance, context, level)`.
pub(super) fn call_format(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    call_handler(interp, this, NativeId::Format, object, stream, at, context)
}

/// `self._repr(object, context, level)`.
pub(super) fn call_repr(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    level: i64,
) -> Result<Value> {
    match resolve(interp, this, NativeId::Repr)? {
        None => repr_(interp, this, object, context, level),
        Some(f) => call(
            interp,
            f,
            &[object.clone(), context.clone(), Value::int(level)],
        ),
    }
}

/// `self.format(object, context, maxlevels, level)`.
pub(super) fn call_format_method(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Fmt> {
    match resolve(interp, this, NativeId::FormatMethod)? {
        None => format_method(interp, this, object, context, depth),
        Some(f) => Ok(Fmt::Py(call(
            interp,
            f,
            &[
                object.clone(),
                context.clone(),
                depth.maxlevels.clone(),
                Value::int(depth.level),
            ],
        )?)),
    }
}

/// `self._safe_repr(object, context, maxlevels, level)`.
pub(super) fn call_safe_repr(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Fmt> {
    match resolve(interp, this, NativeId::SafeRepr)? {
        None => Ok(Fmt::Native(safe_repr(
            interp, this, object, context, depth,
        )?)),
        Some(f) => Ok(Fmt::Py(call(
            interp,
            f,
            &[
                object.clone(),
                context.clone(),
                depth.maxlevels.clone(),
                Value::int(depth.level),
            ],
        )?)),
    }
}

/// The `items` argument of `_format_dict_items` / `_format_namespace_items`.
pub(super) enum Pairs {
    /// `(key, value)` pairs built natively (sorted dict items, dataclass
    /// fields); a Python override receives them as a list of 2-tuples.
    Native(Vec<(Value, Value)>),
    /// A Python iterable of pairs (`object.items()`, `most_common()`, ...).
    Py(Value),
}

impl Pairs {
    fn into_value(self) -> Value {
        match self {
            Pairs::Native(pairs) => Value::list(
                pairs
                    .into_iter()
                    .map(|(k, v)| Value::tuple(vec![k, v]))
                    .collect(),
            ),
            Pairs::Py(value) => value,
        }
    }

    fn into_pairs(self, interp: &mut Interpreter) -> Result<Vec<(Value, Value)>> {
        match self {
            Pairs::Native(pairs) => Ok(pairs),
            Pairs::Py(value) => pairs_of(interp, &value),
        }
    }
}

/// `for key, ent in items` over a Python iterable.
pub(super) fn pairs_of(interp: &mut Interpreter, items: &Value) -> Result<Vec<(Value, Value)>> {
    let entries = interp.collect_iterable(items)?;
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in &entries {
        let [k, v] = unpack::<2>(interp, entry)?;
        pairs.push((k, v));
    }
    Ok(pairs)
}

/// `object.items()` as pairs (natively for an exact `dict`).
fn dict_items(interp: &mut Interpreter, object: &Value) -> Result<Vec<(Value, Value)>> {
    if let ValueKind::Dict(dict) = object.kind() {
        return Ok(dict
            .iter()
            .map(|(k, v)| (key_to_value(k.clone()), v.clone()))
            .collect());
    }
    let items = call_method(interp, object, "items", &[])?;
    pairs_of(interp, &items)
}

/// `sorted(object.items(), key=_safe_tuple)`.
///
/// `_safe_tuple` pairs are compared as tuples of `_safe_key`s: two distinct
/// wrappers are never equal, so the order is decided by the keys alone.
fn sorted_items(interp: &mut Interpreter, object: &Value) -> Result<Vec<(Value, Value)>> {
    let items = dict_items(interp, object)?;
    safe_sort(interp, items, |pair| &pair.0)
}

/// `self._format_dict_items(items, stream, indent, allowance, context, level)`.
fn call_format_dict_items(
    interp: &mut Interpreter,
    this: &Value,
    items: Pairs,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    match resolve(interp, this, NativeId::FormatDictItems)? {
        None => {
            let pairs = items.into_pairs(interp)?;
            format_dict_items(interp, this, pairs, stream, at, context)
        }
        Some(f) => py_handler_call(interp, f, None, &items.into_value(), stream, at, context),
    }
}

/// `self._format_namespace_items(items, stream, indent, allowance, context,
/// level)`.
fn call_format_namespace_items(
    interp: &mut Interpreter,
    this: &Value,
    items: Pairs,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    match resolve(interp, this, NativeId::FormatNamespaceItems)? {
        None => {
            let pairs = items.into_pairs(interp)?;
            format_namespace_items(interp, this, pairs, stream, at, context)
        }
        Some(f) => py_handler_call(interp, f, None, &items.into_value(), stream, at, context),
    }
}

/// `self._format_items(items, stream, indent, allowance, context, level)`.
fn call_format_items(
    interp: &mut Interpreter,
    this: &Value,
    items: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    match resolve(interp, this, NativeId::FormatItems)? {
        None => format_items(interp, this, items, stream, at, context),
        Some(f) => py_handler_call(interp, f, None, items, stream, at, context),
    }
}

// ---------------------------------------------------------------------------
// Public methods
// ---------------------------------------------------------------------------

/// `PrettyPrinter.pprint(self, object)`.
pub(super) fn pprint_method(interp: &mut Interpreter, this: &Value, object: &Value) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let stream = interp.get_attr(this, "_stream")?;
    if !stream.is_none() {
        let mut out = Stream::Py(stream);
        call_format(interp, this, object, &mut out, At::TOP, &new_context())?;
        let stream = interp.get_attr(this, "_stream")?;
        call_method(interp, &stream, "write", &[Value::string("\n")])?;
    }
    Ok(())
}

/// `PrettyPrinter.pformat(self, object)`.
pub(super) fn pformat_method(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let mut sio = Stream::Buffer(String::new());
    call_format(interp, this, object, &mut sio, At::TOP, &new_context())?;
    sio.into_text(interp)
}

/// `PrettyPrinter.isrecursive(self, object)`: `self.format(object, {}, 0,
/// 0)[2]`.
pub(super) fn isrecursive_method(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let zero = Value::int(0);
    let depth = Depth {
        maxlevels: &zero,
        level: 0,
    };
    call_format_method(interp, this, object, &new_context(), depth)?.item(interp, 2)
}

/// `PrettyPrinter.isreadable(self, object)`.
pub(super) fn isreadable_method(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let zero = Value::int(0);
    let depth = Depth {
        maxlevels: &zero,
        level: 0,
    };
    let triple = call_format_method(interp, this, object, &new_context(), depth)?.unpack(interp)?;
    // `readable and not recursive`
    if !truthy(interp, &triple.readable)? {
        return Ok(triple.readable);
    }
    Ok(Value::bool_(!truthy(interp, &triple.recursive)?))
}

// ---------------------------------------------------------------------------
// `_format` and the `_dispatch` handlers
// ---------------------------------------------------------------------------

/// `_dataclasses.is_dataclass(object) and not isinstance(object, type) and
/// object.__dataclass_params__.repr and hasattr(object.__repr__,
/// "__wrapped__") and "__create_fn__" in
/// object.__repr__.__wrapped__.__qualname__`.
fn is_repr_dataclass(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    let dataclasses = global(interp, "_dataclasses")?;
    let is_dc = call_method(
        interp,
        &dataclasses,
        "is_dataclass",
        std::slice::from_ref(object),
    )?;
    if !truthy(interp, &is_dc)? {
        return Ok(false);
    }
    let type_class = builtin(interp, "type")?;
    let is_type = call_builtin(interp, "isinstance", &[object.clone(), type_class])?;
    if truthy(interp, &is_type)? {
        return Ok(false);
    }
    let params = interp.get_attr(object, "__dataclass_params__")?;
    let repr_flag = interp.get_attr(&params, "repr")?;
    if !truthy(interp, &repr_flag)? {
        return Ok(false);
    }
    // Check dataclass has generated repr method.
    let method = interp.get_attr(object, "__repr__")?;
    let wrapped = try_swallow(
        || interp.get_attr(&method, "__wrapped__"),
        |err| err.class_name_is("AttributeError"),
    )?;
    let Ok(wrapped) = wrapped else {
        return Ok(false);
    };
    let qualname = interp.get_attr(&wrapped, "__qualname__")?;
    compare(
        interp,
        &Value::string("__create_fn__"),
        BinaryOp::In,
        &qualname,
    )
}

/// `PrettyPrinter._format(self, object, stream, indent, allowance, context,
/// level)`.
pub(super) fn format_(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let objid = id_of(object);
    if ctx_contains(interp, context, objid)? {
        let text = recursion_text(interp, object)?;
        stream.write(interp, &text)?;
        interp.assign_attr(this.clone(), "_recursive", Value::bool_(true))?;
        interp.assign_attr(this.clone(), "_readable", Value::bool_(false))?;
        return Ok(());
    }
    let rep = call_repr(interp, this, object, context, at.level)?;
    let width = attr_int(interp, this, "_width")?;
    let max_width = width.saturating_sub(at.indent).saturating_sub(at.allowance);
    if len_of(interp, &rep)? > max_width {
        let inner = at.level(at.level + 1);
        let dispatch = interp.get_attr(this, "_dispatch")?;
        let typ = type_of(interp, object)?;
        let key = interp.get_attr(&typ, "__repr__")?;
        let p = call_method(interp, &dispatch, "get", &[key, Value::none()])?;
        if !p.is_none() {
            ctx_set(interp, context, objid)?;
            match handler_id(&p).and_then(native_handler) {
                Some(native) => native(interp, this, object, stream, inner, context)?,
                None => py_handler_call(interp, p, Some(this), object, stream, inner, context)?,
            }
            ctx_del(interp, context, objid)?;
            return Ok(());
        } else if is_repr_dataclass(interp, object)? {
            ctx_set(interp, context, objid)?;
            call_handler(
                interp,
                this,
                NativeId::PprintDataclass,
                object,
                stream,
                inner,
                context,
            )?;
            ctx_del(interp, context, objid)?;
            return Ok(());
        }
    }
    stream.write_value(interp, &rep)
}

/// `object.__class__.__name__`.
fn class_name(interp: &mut Interpreter, object: &Value) -> Result<String> {
    let cls = interp.get_attr(object, "__class__")?;
    name_of(interp, &cls)
}

/// `stream.write(repr(object))`.
fn write_repr(interp: &mut Interpreter, stream: &mut Stream, object: &Value) -> Result<()> {
    let rep = repr_text(interp, object)?;
    stream.write(interp, &rep)
}

/// `if self._indent_per_level > 1: write((self._indent_per_level - 1) * ' ')`.
fn write_indent_pad(interp: &mut Interpreter, this: &Value, stream: &mut Stream) -> Result<()> {
    let per_level = attr_int(interp, this, "_indent_per_level")?;
    if per_level > 1 {
        stream.write(interp, &spaces(per_level - 1))?;
    }
    Ok(())
}

fn pprint_dataclass(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let cls_name = class_name(interp, object)?;
    let indent = at.indent + char_len(&cls_name) + 1;
    let dataclasses = global(interp, "_dataclasses")?;
    let fields = call_method(interp, &dataclasses, "fields", std::slice::from_ref(object))?;
    let mut items = Vec::new();
    for field in interp.collect_iterable(&fields)? {
        let shown = interp.get_attr(&field, "repr")?;
        if !truthy(interp, &shown)? {
            continue;
        }
        let name = interp.get_attr(&field, "name")?;
        let Some(attr) = str_of(&name) else {
            return Err(type_error(format!(
                "attribute name must be string, not '{}'",
                pyrust_core::builtin_type_name(&name)
            )));
        };
        let value = interp.get_attr(object, &attr)?;
        items.push((name, value));
    }
    stream.write(interp, &format!("{cls_name}("))?;
    call_format_namespace_items(
        interp,
        this,
        Pairs::Native(items),
        stream,
        at.indent(indent),
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_dict(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    stream.write(interp, "{")?;
    write_indent_pad(interp, this, stream)?;
    let length = len_of(interp, object)?;
    if length != 0 {
        let sort_dicts = interp.get_attr(this, "_sort_dicts")?;
        let items = if truthy(interp, &sort_dicts)? {
            Pairs::Native(sorted_items(interp, object)?)
        } else {
            Pairs::Py(call_method(interp, object, "items", &[])?)
        };
        call_format_dict_items(
            interp,
            this,
            items,
            stream,
            at.allowance(at.allowance + 1),
            context,
        )?;
    }
    stream.write(interp, "}")
}

fn pprint_ordered_dict(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let name = class_name(interp, object)?;
    stream.write(interp, &format!("{name}("))?;
    let items = call_method(interp, object, "items", &[])?;
    let items = Value::list(interp.collect_iterable(&items)?);
    call_format(
        interp,
        this,
        &items,
        stream,
        At {
            indent: at.indent + char_len(&name) + 1,
            allowance: at.allowance + 1,
            level: at.level,
        },
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_list(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    stream.write(interp, "[")?;
    call_format_items(
        interp,
        this,
        object,
        stream,
        at.allowance(at.allowance + 1),
        context,
    )?;
    stream.write(interp, "]")
}

fn pprint_tuple(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    stream.write(interp, "(")?;
    let endchar = if len_of(interp, object)? == 1 {
        ",)"
    } else {
        ")"
    };
    call_format_items(
        interp,
        this,
        object,
        stream,
        at.allowance(at.allowance + endchar.len() as i64),
        context,
    )?;
    stream.write(interp, endchar)
}

fn pprint_set(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let typ = interp.get_attr(object, "__class__")?;
    let set_class = builtin(interp, "set")?;
    let mut indent = at.indent;
    let endchar = if typ.is_identical_to(&set_class) {
        stream.write(interp, "{")?;
        "}"
    } else {
        let name = name_of(interp, &typ)?;
        stream.write(interp, &format!("{name}({{"))?;
        indent += char_len(&name) + 1;
        "})"
    };
    let elements = interp.collect_iterable(object)?;
    let sorted = Value::list(safe_sort(interp, elements, |v| v)?);
    call_format_items(
        interp,
        this,
        &sorted,
        stream,
        At {
            indent,
            allowance: at.allowance + endchar.len() as i64,
            level: at.level,
        },
        context,
    )?;
    stream.write(interp, endchar)
}

/// The byte length of the (generalized UTF-8) code point starting with
/// `lead`.
fn char_width(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// Is the code point at byte `i` of `bytes` matched by the regex `\s`?
fn is_space_at(bytes: &[u8], i: usize) -> bool {
    let lead = bytes[i];
    let width = char_width(lead).min(bytes.len() - i);
    let mut cp = match width {
        1 => u32::from(lead),
        2 => u32::from(lead & 0x1F),
        3 => u32::from(lead & 0x0F),
        _ => u32::from(lead & 0x07),
    };
    for &b in &bytes[i + 1..i + width] {
        cp = (cp << 6) | u32::from(b & 0x3F);
    }
    pyrust_builtins::string::is_python_space_cp(cp)
}

/// `re.findall(r'\S*\s*', line)` without its final empty match: each part is
/// a run of non-whitespace followed by a run of whitespace.
fn split_words(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let start = pos;
        while pos < bytes.len() && !is_space_at(bytes, pos) {
            pos += char_width(bytes[pos]);
        }
        while pos < bytes.len() && is_space_at(bytes, pos) {
            pos += char_width(bytes[pos]);
        }
        let end = pos.min(bytes.len());
        parts.push(&line[start..end]);
        pos = end;
    }
    parts
}

/// `repr(s)` of a `str`.
fn str_repr(s: &str) -> String {
    Value::string(s).repr_raw()
}

/// `object.splitlines(True)`.
fn split_lines(interp: &mut Interpreter, object: &Value) -> Result<Vec<Value>> {
    let lines = call_method(interp, object, "splitlines", &[Value::bool_(true)])?;
    interp.collect_iterable(&lines)
}

fn pprint_str(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    _context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let mut chunks: Vec<String> = Vec::new();
    let lines = split_lines(interp, object)?;
    let (mut indent, mut allowance) = (at.indent, at.allowance);
    if at.level == 1 {
        indent += 1;
        allowance += 1;
    }
    let max_width = attr_int(interp, this, "_width")?.saturating_sub(indent);
    let mut max_width1 = max_width;
    let mut rep = String::new();
    let last_line = lines.len().saturating_sub(1);
    for (i, line) in lines.iter().enumerate() {
        rep = repr_text(interp, line)?;
        if i == last_line {
            max_width1 = max_width1.saturating_sub(allowance);
        }
        if char_len(&rep) <= max_width1 {
            chunks.push(rep.clone());
        } else {
            // A list of alternating (non-space, space) strings
            let Some(text) = str_of(line) else {
                return Err(type_error(format!(
                    "expected string or bytes-like object, got '{}'",
                    pyrust_core::builtin_type_name(line)
                )));
            };
            let parts = split_words(&text);
            let mut max_width2 = max_width;
            let mut current = String::new();
            for (j, part) in parts.iter().enumerate() {
                let candidate = format!("{current}{part}");
                if j + 1 == parts.len() && i == last_line {
                    max_width2 = max_width2.saturating_sub(allowance);
                }
                if char_len(&str_repr(&candidate)) > max_width2 {
                    if !current.is_empty() {
                        chunks.push(str_repr(&current));
                    }
                    current = (*part).to_string();
                } else {
                    current = candidate;
                }
            }
            if !current.is_empty() {
                chunks.push(str_repr(&current));
            }
        }
    }
    if chunks.len() == 1 {
        return stream.write(interp, &rep);
    }
    if at.level == 1 {
        stream.write(interp, "(")?;
    }
    let delim = format!("\n{}", spaces(indent));
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 {
            stream.write(interp, &delim)?;
        }
        stream.write(interp, chunk)?;
    }
    if at.level == 1 {
        stream.write(interp, ")")?;
    }
    Ok(())
}

/// The bytes of a `bytes`-like object (`bytes(object)`).
pub(super) fn bytes_data(interp: &mut Interpreter, object: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(data) = object.kind() {
        return Ok(data.to_vec());
    }
    let converted = call_builtin(interp, "bytes", std::slice::from_ref(object))?;
    match converted.kind() {
        ValueKind::Bytes(data) => Ok(data.to_vec()),
        _ => Ok(crate::interpreter::builtin_data_backing(&converted)
            .and_then(|backing| match backing.kind() {
                ValueKind::Bytes(data) => Some(data.to_vec()),
                _ => None,
            })
            .unwrap_or_default()),
    }
}

/// `repr(b)` of a `bytes`.
fn bytes_repr(data: &[u8]) -> String {
    Value::bytes(data.to_vec()).repr_raw()
}

/// `_wrap_bytes_repr(object, width, allowance)`.
pub(super) fn wrap_bytes_repr(data: &[u8], width: i64, allowance: i64) -> Vec<String> {
    let mut width = width;
    let mut out = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let last = data.len() / 4 * 4;
    for i in (0..data.len()).step_by(4) {
        let part = &data[i..(i + 4).min(data.len())];
        let mut candidate = current.clone();
        candidate.extend_from_slice(part);
        if i == last {
            width = width.saturating_sub(allowance);
        }
        if (bytes_repr(&candidate).len() as i64) > width {
            if !current.is_empty() {
                out.push(bytes_repr(&current));
            }
            current = part.to_vec();
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        out.push(bytes_repr(&current));
    }
    out
}

fn pprint_bytes(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    _context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? <= 4 {
        return write_repr(interp, stream, object);
    }
    let (mut indent, mut allowance) = (at.indent, at.allowance);
    let parens = at.level == 1;
    if parens {
        indent += 1;
        allowance += 1;
        stream.write(interp, "(")?;
    }
    let data = bytes_data(interp, object)?;
    let width = attr_int(interp, this, "_width")?;
    let mut delim = String::new();
    for rep in wrap_bytes_repr(&data, width.saturating_sub(indent), allowance) {
        stream.write(interp, &delim)?;
        stream.write(interp, &rep)?;
        if delim.is_empty() {
            delim = format!("\n{}", spaces(indent));
        }
    }
    if parens {
        stream.write(interp, ")")?;
    }
    Ok(())
}

fn pprint_bytearray(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    stream.write(interp, "bytearray(")?;
    let data = call_builtin(interp, "bytes", std::slice::from_ref(object))?;
    call_handler(
        interp,
        this,
        NativeId::PprintBytes,
        &data,
        stream,
        At {
            indent: at.indent + 10,
            allowance: at.allowance + 1,
            level: at.level + 1,
        },
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_mappingproxy(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    stream.write(interp, "mappingproxy(")?;
    let copy = call_method(interp, object, "copy", &[])?;
    call_format(
        interp,
        this,
        &copy,
        stream,
        At {
            indent: at.indent + 13,
            allowance: at.allowance + 1,
            level: at.level,
        },
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_simplenamespace(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let types = global(interp, "_types")?;
    let namespace_type = interp.get_attr(&types, "SimpleNamespace")?;
    let typ = type_of(interp, object)?;
    let cls_name = if typ.is_identical_to(&namespace_type) {
        // The SimpleNamespace repr is "namespace" instead of the class
        // name, so we do the same here. For subclasses; use the class name.
        "namespace".to_string()
    } else {
        class_name(interp, object)?
    };
    let indent = at.indent + char_len(&cls_name) + 1;
    let namespace = interp.get_attr(object, "__dict__")?;
    let items = call_method(interp, &namespace, "items", &[])?;
    stream.write(interp, &format!("{cls_name}("))?;
    call_format_namespace_items(
        interp,
        this,
        Pairs::Py(items),
        stream,
        at.indent(indent),
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_default_dict(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let factory = interp.get_attr(object, "default_factory")?;
    let rdf = call_repr(interp, this, &factory, context, at.level)?;
    let rdf = str_text(interp, &rdf)?;
    let name = class_name(interp, object)?;
    let indent = at.indent + char_len(&name) + 1;
    stream.write(interp, &format!("{name}({rdf},\n{}", spaces(indent)))?;
    call_handler(
        interp,
        this,
        NativeId::PprintDict,
        object,
        stream,
        At {
            indent,
            allowance: at.allowance + 1,
            level: at.level,
        },
        context,
    )?;
    stream.write(interp, ")")
}

fn pprint_counter(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let name = class_name(interp, object)?;
    stream.write(interp, &format!("{name}({{"))?;
    write_indent_pad(interp, this, stream)?;
    let items = call_method(interp, object, "most_common", &[])?;
    call_format_dict_items(
        interp,
        this,
        Pairs::Py(items),
        stream,
        At {
            indent: at.indent + char_len(&name) + 1,
            allowance: at.allowance + 2,
            level: at.level,
        },
        context,
    )?;
    stream.write(interp, "})")
}

fn pprint_chain_map(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let maps = interp.get_attr(object, "maps")?;
    if len_of(interp, &maps)? == 0 {
        return write_repr(interp, stream, object);
    }
    let name = class_name(interp, object)?;
    stream.write(interp, &format!("{name}("))?;
    let indent = at.indent + char_len(&name) + 1;
    let maps = interp.collect_iterable(&maps)?;
    let last = maps.len() - 1;
    for (i, m) in maps.iter().enumerate() {
        if i == last {
            call_format(
                interp,
                this,
                m,
                stream,
                At {
                    indent,
                    allowance: at.allowance + 1,
                    level: at.level,
                },
                context,
            )?;
            stream.write(interp, ")")?;
        } else {
            call_format(
                interp,
                this,
                m,
                stream,
                At {
                    indent,
                    allowance: 1,
                    level: at.level,
                },
                context,
            )?;
            stream.write(interp, &format!(",\n{}", spaces(indent)))?;
        }
    }
    Ok(())
}

fn pprint_deque(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    if len_of(interp, object)? == 0 {
        return write_repr(interp, stream, object);
    }
    let name = class_name(interp, object)?;
    stream.write(interp, &format!("{name}("))?;
    let indent = at.indent + char_len(&name) + 1;
    stream.write(interp, "[")?;
    let maxlen = interp.get_attr(object, "maxlen")?;
    if maxlen.is_none() {
        call_format_items(
            interp,
            this,
            object,
            stream,
            At {
                indent,
                allowance: at.allowance + 2,
                level: at.level,
            },
            context,
        )?;
        stream.write(interp, "])")
    } else {
        call_format_items(
            interp,
            this,
            object,
            stream,
            At {
                indent,
                allowance: 2,
                level: at.level,
            },
            context,
        )?;
        let rml = call_repr(interp, this, &maxlen, context, at.level)?;
        let rml = str_text(interp, &rml)?;
        stream.write(interp, &format!("],\n{}maxlen={rml})", spaces(indent)))
    }
}

/// `_pprint_user_dict` / `_pprint_user_list` / `_pprint_user_string`.
fn pprint_user_data(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let data = interp.get_attr(object, "data")?;
    call_format(interp, this, &data, stream, at.level(at.level - 1), context)
}

// ---------------------------------------------------------------------------
// The item formatters
// ---------------------------------------------------------------------------

/// `PrettyPrinter._format_dict_items`.
pub(super) fn format_dict_items(
    interp: &mut Interpreter,
    this: &Value,
    items: Vec<(Value, Value)>,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let indent = at.indent + attr_int(interp, this, "_indent_per_level")?;
    let delimnl = format!(",\n{}", spaces(indent));
    let last_index = items.len() as i64 - 1;
    for (i, (key, ent)) in items.into_iter().enumerate() {
        let last = i as i64 == last_index;
        let rep = call_repr(interp, this, &key, context, at.level)?;
        stream.write_value(interp, &rep)?;
        stream.write(interp, ": ")?;
        let rep_len = len_of(interp, &rep)?;
        call_format(
            interp,
            this,
            &ent,
            stream,
            At {
                indent: indent + rep_len + 2,
                allowance: if last { at.allowance } else { 1 },
                level: at.level,
            },
            context,
        )?;
        if !last {
            stream.write(interp, &delimnl)?;
        }
    }
    Ok(())
}

/// `PrettyPrinter._format_namespace_items`.
pub(super) fn format_namespace_items(
    interp: &mut Interpreter,
    this: &Value,
    items: Vec<(Value, Value)>,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let delimnl = format!(",\n{}", spaces(at.indent));
    let last_index = items.len() as i64 - 1;
    for (i, (key, ent)) in items.into_iter().enumerate() {
        let last = i as i64 == last_index;
        stream.write_value(interp, &key)?;
        stream.write(interp, "=")?;
        if ctx_contains(interp, context, id_of(&ent))? {
            // Special-case representation of recursion to match standard
            // recursive dataclass repr.
            stream.write(interp, "...")?;
        } else {
            let key_len = len_of(interp, &key)?;
            call_format(
                interp,
                this,
                &ent,
                stream,
                At {
                    indent: at.indent + key_len + 1,
                    allowance: if last { at.allowance } else { 1 },
                    level: at.level,
                },
                context,
            )?;
        }
        if !last {
            stream.write(interp, &delimnl)?;
        }
    }
    Ok(())
}

/// `iter(items)`, drained.
fn entries_of(interp: &mut Interpreter, items: &Value) -> Result<Vec<Value>> {
    match items.kind() {
        ValueKind::List(entries) => return Ok(entries.clone()),
        ValueKind::Tuple(entries) => return Ok(entries.to_vec()),
        _ => {}
    }
    interp.collect_iterable(items)
}

/// `PrettyPrinter._format_items`.
pub(super) fn format_items(
    interp: &mut Interpreter,
    this: &Value,
    items: &Value,
    stream: &mut Stream,
    at: At,
    context: &Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let indent = at.indent + attr_int(interp, this, "_indent_per_level")?;
    write_indent_pad(interp, this, stream)?;
    let delimnl = format!(",\n{}", spaces(indent));
    let mut delim = String::new();
    let mut width = attr_int(interp, this, "_width")?
        .saturating_sub(indent)
        .saturating_add(1);
    let mut max_width = width;
    let entries = entries_of(interp, items)?;
    let count = entries.len();
    for (i, ent) in entries.iter().enumerate() {
        let last = i + 1 == count;
        if last {
            max_width = max_width.saturating_sub(at.allowance);
            width = width.saturating_sub(at.allowance);
        }
        let compact = interp.get_attr(this, "_compact")?;
        if truthy(interp, &compact)? {
            let rep = call_repr(interp, this, ent, context, at.level)?;
            let w = len_of(interp, &rep)? + 2;
            if width < w {
                width = max_width;
                if !delim.is_empty() {
                    delim.clone_from(&delimnl);
                }
            }
            if width >= w {
                width -= w;
                stream.write(interp, &delim)?;
                delim = ", ".to_string();
                stream.write_value(interp, &rep)?;
                continue;
            }
        }
        stream.write(interp, &delim)?;
        delim.clone_from(&delimnl);
        call_format(
            interp,
            this,
            ent,
            stream,
            At {
                indent,
                allowance: if last { at.allowance } else { 1 },
                level: at.level,
            },
            context,
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `_repr`, `format` and `_safe_repr`
// ---------------------------------------------------------------------------

/// `PrettyPrinter._repr(self, object, context, level)`.
pub(super) fn repr_(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    level: i64,
) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let context = ctx_copy(interp, context)?;
    let maxlevels = interp.get_attr(this, "_depth")?;
    let depth = Depth {
        maxlevels: &maxlevels,
        level,
    };
    let triple = call_format_method(interp, this, object, &context, depth)?.unpack(interp)?;
    if !truthy(interp, &triple.readable)? {
        interp.assign_attr(this.clone(), "_readable", Value::bool_(false))?;
    }
    if truthy(interp, &triple.recursive)? {
        interp.assign_attr(this.clone(), "_recursive", Value::bool_(true))?;
    }
    Ok(triple.repr)
}

/// `PrettyPrinter.format(self, object, context, maxlevels, level)`: `return
/// self._safe_repr(object, context, maxlevels, level)`.
pub(super) fn format_method(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Fmt> {
    let _frame = interp.enter_native_frame()?;
    call_safe_repr(interp, this, object, context, depth)
}

/// `maxlevels and level >= maxlevels`.
fn depth_reached(interp: &mut Interpreter, depth: Depth<'_>) -> Result<bool> {
    match depth.maxlevels.kind() {
        ValueKind::None => Ok(false),
        ValueKind::Int(m) => Ok(m != 0 && depth.level >= m),
        _ => Ok(truthy(interp, depth.maxlevels)?
            && compare(
                interp,
                &Value::int(depth.level),
                BinaryOp::Ge,
                depth.maxlevels,
            )?),
    }
}

/// `a and b`.
fn and_value(interp: &mut Interpreter, a: Value, b: Value) -> Result<Value> {
    if truthy(interp, &a)? { Ok(b) } else { Ok(a) }
}

/// `", ".join(components)`.
fn join_reprs(components: &[Value]) -> Result<String> {
    let mut out = String::new();
    for (i, component) in components.iter().enumerate() {
        let Some(text) = str_of(component) else {
            return Err(type_error(format!(
                "sequence item {i}: expected str instance, {} found",
                pyrust_core::builtin_type_name(component)
            )));
        };
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&text);
    }
    Ok(out)
}

/// `f"{object:_d}"` of an exact `int`.
fn underscore_digits(object: &Value) -> Result<String> {
    pyrust_core::check_int_str_conversion(object)?;
    let digits = match object.kind() {
        ValueKind::Int(n) => n.to_string(),
        ValueKind::BigInt(n) => n.to_string(),
        _ => object.repr_raw(),
    };
    let (sign, digits) = match digits.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", digits.as_str()),
    };
    let mut out = String::with_capacity(sign.len() + digits.len() + digits.len() / 3);
    out.push_str(sign);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('_');
        }
        out.push(digit);
    }
    Ok(out)
}

/// The `int` branch of `_safe_repr`.
fn int_repr(interp: &mut Interpreter, this: &Value, object: &Value, exact: bool) -> Result<Triple> {
    let underscore = interp.get_attr(this, "_underscore_numbers")?;
    if truthy(interp, &underscore)? {
        let text = if exact {
            underscore_digits(object)?
        } else {
            let formatted = call_builtin(interp, "format", &[object.clone(), Value::string("_d")])?;
            str_text(interp, &formatted)?
        };
        return Ok(Triple::new(text, true, false));
    }
    Ok(Triple::new(repr_text(interp, object)?, true, false))
}

/// The `dict` branch of `_safe_repr`.
fn dict_repr(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    exact: bool,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Triple> {
    let empty = if exact {
        object.dict_len() == Some(0)
    } else {
        !truthy(interp, object)?
    };
    if empty {
        return Ok(Triple::new("{}", true, false));
    }
    let objid = id_of(object);
    if depth_reached(interp, depth)? {
        let recursive = ctx_contains(interp, context, objid)?;
        return Ok(Triple::new("{...}", false, recursive));
    }
    if ctx_contains(interp, context, objid)? {
        return Ok(Triple::new(recursion_text(interp, object)?, false, true));
    }
    ctx_set(interp, context, objid)?;
    let mut readable = Value::bool_(true);
    let mut recursive = false;
    let mut components = Vec::new();
    let inner = Depth {
        level: depth.level + 1,
        ..depth
    };
    let sort_dicts = interp.get_attr(this, "_sort_dicts")?;
    let items = if truthy(interp, &sort_dicts)? {
        sorted_items(interp, object)?
    } else {
        dict_items(interp, object)?
    };
    for (k, v) in &items {
        let key = call_format_method(interp, this, k, context, inner)?.unpack(interp)?;
        let value = call_format_method(interp, this, v, context, inner)?.unpack(interp)?;
        let krepr = str_text(interp, &key.repr)?;
        let vrepr = str_text(interp, &value.repr)?;
        components.push(format!("{krepr}: {vrepr}"));
        readable = and_value(interp, readable, key.readable)?;
        readable = and_value(interp, readable, value.readable)?;
        if truthy(interp, &key.recursive)? || truthy(interp, &value.recursive)? {
            recursive = true;
        }
    }
    ctx_del(interp, context, objid)?;
    Ok(Triple {
        repr: Value::string(format!("{{{}}}", components.join(", "))),
        readable,
        recursive: Value::bool_(recursive),
    })
}

/// The `list` / `tuple` branch of `_safe_repr`.
fn seq_repr(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    is_list: bool,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Triple> {
    let exact = matches!(object.kind(), ValueKind::List(_) | ValueKind::Tuple(_));
    let is_empty = |interp: &mut Interpreter| -> Result<bool> {
        match object.kind() {
            ValueKind::List(items) => Ok(items.is_empty()),
            ValueKind::Tuple(items) => Ok(items.is_empty()),
            _ => Ok(!truthy(interp, object)?),
        }
    };
    let (open, close) = if is_list {
        if is_empty(interp)? {
            return Ok(Triple::new("[]", true, false));
        }
        ("[", "]")
    } else if len_of(interp, object)? == 1 {
        ("(", ",)")
    } else {
        if is_empty(interp)? {
            return Ok(Triple::new("()", true, false));
        }
        ("(", ")")
    };
    let objid = id_of(object);
    if depth_reached(interp, depth)? {
        let recursive = ctx_contains(interp, context, objid)?;
        return Ok(Triple::new(format!("{open}...{close}"), false, recursive));
    }
    if ctx_contains(interp, context, objid)? {
        return Ok(Triple::new(recursion_text(interp, object)?, false, true));
    }
    ctx_set(interp, context, objid)?;
    let mut readable = true;
    let mut recursive = false;
    let mut components = Vec::new();
    let inner = Depth {
        level: depth.level + 1,
        ..depth
    };
    let snapshot = if exact {
        None
    } else {
        Some(interp.collect_iterable(object)?)
    };
    let mut index = 0;
    loop {
        // An exact `list` is read live, as its iterator does.
        let item = match &snapshot {
            Some(items) => items.get(index).cloned(),
            None => match object.kind() {
                ValueKind::List(items) => items.get(index).cloned(),
                ValueKind::Tuple(items) => items.get(index).cloned(),
                _ => None,
            },
        };
        let Some(item) = item else { break };
        index += 1;
        let triple = call_format_method(interp, this, &item, context, inner)?.unpack(interp)?;
        components.push(triple.repr);
        if !truthy(interp, &triple.readable)? {
            readable = false;
        }
        if truthy(interp, &triple.recursive)? {
            recursive = true;
        }
    }
    ctx_del(interp, context, objid)?;
    let joined = join_reprs(&components)?;
    Ok(Triple::new(
        format!("{open}{joined}{close}"),
        readable,
        recursive,
    ))
}

/// The fallback of `_safe_repr`: `rep, (rep and not rep.startswith('<')),
/// False`.
fn generic_repr(interp: &mut Interpreter, object: &Value) -> Result<Triple> {
    let rep = repr_text(interp, object)?;
    let readable = if rep.is_empty() {
        Value::string("")
    } else {
        Value::bool_(!rep.starts_with('<'))
    };
    Ok(Triple {
        repr: Value::string(rep),
        readable,
        recursive: Value::bool_(false),
    })
}

/// `issubclass(typ, builtins.<name>)`.
fn is_subclass_of(interp: &mut Interpreter, typ: &Value, name: &str) -> Result<bool> {
    let base = builtin(interp, name)?;
    let result = call_builtin(interp, "issubclass", &[typ.clone(), base])?;
    truthy(interp, &result)
}

/// `PrettyPrinter._safe_repr(self, object, context, maxlevels, level)`.
pub(super) fn safe_repr(
    interp: &mut Interpreter,
    this: &Value,
    object: &Value,
    context: &Value,
    depth: Depth<'_>,
) -> Result<Triple> {
    let _frame = interp.enter_native_frame()?;
    // Exact builtins first: `type(object)` is known without a lookup.
    let exact_scalar = match object.kind() {
        ValueKind::Str(_)
        | ValueKind::Bytes(_)
        | ValueKind::Float(_)
        | ValueKind::Complex(..)
        | ValueKind::Bool(_)
        | ValueKind::None => true,
        ValueKind::BuiltinObject { ops, .. } => {
            ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Bytearray)
        }
        ValueKind::Int(_) | ValueKind::BigInt(_) => return int_repr(interp, this, object, true),
        ValueKind::Dict(_) => return dict_repr(interp, this, object, true, context, depth),
        ValueKind::List(_) => return seq_repr(interp, this, object, true, context, depth),
        ValueKind::Tuple(_) => return seq_repr(interp, this, object, false, context, depth),
        _ => false,
    };
    if exact_scalar {
        // `typ in _builtin_scalars`
        return Ok(Triple::new(repr_text(interp, object)?, true, false));
    }
    let typ = type_of(interp, object)?;
    let r = getattr_or_none(interp, &typ, "__repr__")?;
    let [int_repr_fn, dict_repr_fn, list_repr_fn, tuple_repr_fn] = builtin_reprs(interp)?;
    if r.is_identical_to(&int_repr_fn) && is_subclass_of(interp, &typ, "int")? {
        return int_repr(interp, this, object, false);
    }
    if r.is_identical_to(&dict_repr_fn) && is_subclass_of(interp, &typ, "dict")? {
        return dict_repr(interp, this, object, false, context, depth);
    }
    if r.is_identical_to(&list_repr_fn) && is_subclass_of(interp, &typ, "list")? {
        return seq_repr(interp, this, object, true, context, depth);
    }
    if r.is_identical_to(&tuple_repr_fn) && is_subclass_of(interp, &typ, "tuple")? {
        return seq_repr(interp, this, object, false, context, depth);
    }
    generic_repr(interp, object)
}

/// `int(value)` for the `PrettyPrinter` constructor.
pub(super) fn to_int(interp: &mut Interpreter, value: Value) -> Result<Value> {
    if matches!(value.kind(), ValueKind::Int(_) | ValueKind::BigInt(_)) {
        return Ok(value);
    }
    call_builtin(interp, "int", &[value])
}

#[cfg(test)]
mod tests {
    use super::{split_words, underscore_digits, wrap_bytes_repr};
    use crate::value::Value;

    #[test]
    fn split_words_matches_the_findall_parts() {
        // re.findall(r'\S*\s*', s)[:-1]
        assert_eq!(
            split_words("abc def  ghi\n jkl"),
            ["abc ", "def  ", "ghi\n ", "jkl"]
        );
        assert_eq!(split_words(" lead"), [" ", "lead"]);
        // `\s` is `str.isspace()`: the C0 separators and Unicode spaces count.
        assert_eq!(
            split_words("a\x1cb\u{3000}c\u{a0}"),
            ["a\x1c", "b\u{3000}", "c\u{a0}"]
        );
    }

    #[test]
    fn underscore_digits_groups_by_three() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1000, "1_000"),
            (-1234567, "-1_234_567"),
        ];
        for (n, text) in cases {
            assert_eq!(underscore_digits(&Value::int(n)).unwrap(), text);
        }
    }

    #[test]
    fn wrap_bytes_repr_matches_cpython() {
        // list(pprint._wrap_bytes_repr(b"abcdefghijklmnop", 10, 2))
        assert_eq!(
            wrap_bytes_repr(b"abcdefghijklmnop", 10, 2),
            ["b'abcd'", "b'efgh'", "b'ijkl'", "b'mnop'"]
        );
    }
}
