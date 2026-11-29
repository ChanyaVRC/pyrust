//! The number formatting APIs of `Lib/locale.py`: the `localeconv` wrapper
//! (with `_override_localeconv`), `_grouping_intervals`, `_group`,
//! `_strip_padding`, `_format`, `_localize`, `format_string`, `currency`,
//! `str`, `delocalize`, `localize`, `atof`, `atoi`, and the `_strcoll` /
//! `_strxfrm` fallbacks.
//!
//! Every call the source makes through a module global (`localeconv()`,
//! `_group(...)`, `_localize(...)`, ...) goes through that global, so a
//! patched one is honoured; the native code runs directly while the global
//! is still this module's function.  `_percent_re` is matched by a scanner
//! that implements the regex
//! `%(?:\((?P<key>.*?)\))?(?P<modifiers>[-#0-9 +*.hlL]*?)[eEfFgGdiouxXcrs%]`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::_locale;
use crate::builtin_modules::json::args::Sig;
use crate::builtin_modules::operator::getitem_value;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ConsumerIterator, ExpandedCallArg, Interpreter, ProviderIterator, value_type_name_str,
};
use crate::value::{Value, ValueKind};

use super::support::{
    add, bind_args, builtin, call, call_builtin, call_global, cp_at, cp_last, cp_len, cp_slice,
    equals, equals_int, getitem, global, join, len_of, less, probe_contains, replace, sig,
    str_text, text_or, truthy, type_error, unpack2, value_error,
};

const LOCALECONV: Sig = sig("localeconv", &[], 0);
const GROUPING_INTERVALS: Sig = sig("_grouping_intervals", &["grouping"], 0);
const GROUP: Sig = sig("_group", &["s", "monetary"], 1);
const STRIP_PADDING: Sig = sig("_strip_padding", &["s", "amount"], 0);
const FORMAT: Sig = sig("_format", &["percent", "value", "grouping", "monetary"], 2);
const LOCALIZE_IMPL: Sig = sig("_localize", &["formatted", "grouping", "monetary"], 2);
const FORMAT_STRING: Sig = sig("format_string", &["f", "val", "grouping", "monetary"], 2);
const CURRENCY: Sig = sig(
    "currency",
    &["val", "symbol", "grouping", "international"],
    3,
);
const STR: Sig = sig("str", &["val"], 0);
const DELOCALIZE: Sig = sig("delocalize", &["string"], 0);
const LOCALIZE: Sig = sig("localize", &["string", "grouping", "monetary"], 2);
const ATOF: Sig = sig("atof", &["string", "func"], 1);
const ATOI: Sig = sig("atoi", &["string"], 0);
const STRCOLL: Sig = sig("_strcoll", &["a", "b"], 0);
const STRXFRM: Sig = sig("_strxfrm", &["s"], 0);

// ---------------------------------------------------------------------------
// localeconv
// ---------------------------------------------------------------------------

/// `localeconv()`: `_localeconv()` updated with `_override_localeconv`.
fn localeconv_value(interp: &mut Interpreter) -> Result<Value> {
    let d = call_global(
        interp,
        "_localeconv",
        "_locale.localeconv",
        &[],
        &[],
        |_| _locale::localeconv_dict(),
    )?;
    let overrides = global("_override_localeconv")?;
    if truthy(interp, &overrides)? {
        super::support::method(interp, &d, "update", &[overrides])?;
    }
    Ok(d)
}

/// `localeconv()`.
pub(super) fn localeconv(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind_args(&LOCALECONV, args)?;
    localeconv_value(interp)
}

/// `localeconv()` through the module global.
fn call_localeconv(interp: &mut Interpreter) -> Result<Value> {
    call_global(
        interp,
        "localeconv",
        "locale.localeconv",
        &[],
        &[],
        localeconv_value,
    )
}

/// `conv[monetary and <mon> or <plain>]`.
fn conv_item(
    interp: &mut Interpreter,
    conv: &Value,
    pick_first: bool,
    first: &str,
    second: &str,
) -> Result<Value> {
    getitem(interp, conv, if pick_first { first } else { second })
}

// ---------------------------------------------------------------------------
// _grouping_intervals
// ---------------------------------------------------------------------------

/// The state of a `_grouping_intervals(grouping)` generator.
struct Intervals {
    grouping: Value,
    iter: Option<ConsumerIterator>,
    last: Option<Value>,
    repeat: bool,
    done: bool,
}

impl Intervals {
    fn new(grouping: Value) -> Self {
        Self {
            grouping,
            iter: None,
            last: None,
            repeat: false,
            done: false,
        }
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.done {
            return Ok(None);
        }
        if self.repeat {
            return Ok(self.last.clone());
        }
        let result = self.advance(interp);
        if !matches!(result, Ok(Some(_))) {
            self.done = true;
        }
        result
    }

    fn advance(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.iter.is_none() {
            self.iter = Some(ConsumerIterator::new(interp, &self.grouping)?);
        }
        let Some(iter) = self.iter.as_mut() else {
            return Ok(None);
        };
        let Some(interval) = iter.next(interp)? else {
            return Ok(None);
        };
        // if grouping is -1, we are done
        if equals_int(interp, &interval, _locale::CHAR_MAX)? {
            return Ok(None);
        }
        // 0: re-use last group ad infinitum
        if equals_int(interp, &interval, 0)? {
            let Some(last) = self.last.clone() else {
                return Err(value_error("invalid grouping"));
            };
            self.repeat = true;
            return Ok(Some(last));
        }
        self.last = Some(interval.clone());
        Ok(Some(interval))
    }
}

fn advance_intervals(
    interp: &mut Interpreter,
    state: &Rc<RefCell<Box<dyn std::any::Any>>>,
) -> Result<Option<Value>> {
    // The state is moved out while Python code runs, so a re-entrant `next()`
    // sees a running generator.
    let taken = state
        .borrow_mut()
        .downcast_mut::<Option<Intervals>>()
        .and_then(Option::take);
    let Some(mut intervals) = taken else {
        return Err(value_error("generator already executing"));
    };
    let result = intervals.next(interp);
    if let Some(slot) = state.borrow_mut().downcast_mut::<Option<Intervals>>() {
        *slot = Some(intervals);
    }
    result
}

/// `_grouping_intervals(grouping)`: a generator.
pub(super) fn grouping_intervals(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let grouping = bind_args(&GROUPING_INTERVALS, args)?.take_or_none(0);
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Intervals::new(grouping))),
        advance_intervals,
        "generator",
        "generator",
        None,
    ))))
}

/// `for interval in _grouping_intervals(grouping)` through the module global.
enum IntervalSource {
    Native(Intervals),
    Python(ConsumerIterator),
}

impl IntervalSource {
    fn new(interp: &mut Interpreter, grouping: &Value) -> Result<Self> {
        let callee = global("_grouping_intervals")?;
        if matches!(
            callee.kind(),
            ValueKind::BuiltinFunction(key) if key == "locale._grouping_intervals"
        ) {
            return Ok(Self::Native(Intervals::new(grouping.clone())));
        }
        let iterable = call(interp, callee, std::slice::from_ref(grouping))?;
        Ok(Self::Python(ConsumerIterator::new(interp, &iterable)?))
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            Self::Native(intervals) => intervals.next(interp),
            Self::Python(iter) => iter.next(interp),
        }
    }
}

// ---------------------------------------------------------------------------
// _group / _strip_padding
// ---------------------------------------------------------------------------

/// A slice bound (`s[-interval:]`): an `int`, or an object with `__index__`.
fn slice_index(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Int(n) => return Ok(n),
        ValueKind::Bool(b) => return Ok(i64::from(b)),
        _ => {}
    }
    let index = interp.value_to_index(value, |_| {
        type_error("slice indices must be integers or None or have an __index__ method")
    })?;
    Ok(match index.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        ValueKind::BigInt(n) => {
            use num_traits::Signed;
            if n.is_negative() { i64::MIN } else { i64::MAX }
        }
        _ => 0,
    })
}

fn is_digit_cp(cp: u32) -> bool {
    (u32::from(b'0')..=u32::from(b'9')).contains(&cp)
}

/// `s.rstrip()`.
fn py_rstrip(s: &str) -> &str {
    let mut end = s.len();
    while let Some((cp, prev)) = pyrust_core::cesu8_prev_codepoint(s, end)
        && pyrust_builtins::string::is_python_space_cp(cp)
    {
        end = prev;
    }
    &s[..end]
}

/// The text of a `str` the source indexes (`s[-1]`), failing as that
/// subscription does for a non-`str`.
fn indexed_text(interp: &mut Interpreter, value: &Value, index: i64) -> Result<String> {
    text_or(interp, value, |interp, v| {
        getitem_value(interp, v.clone(), Value::int(index))
    })
}

/// `_group(s, monetary=False)`: perform the grouping from right to left.
fn group_value(interp: &mut Interpreter, s: &Value, monetary: &Value) -> Result<Value> {
    let conv = call_localeconv(interp)?;
    let mon = truthy(interp, monetary)?;
    let thousands_sep = conv_item(interp, &conv, mon, "mon_thousands_sep", "thousands_sep")?;
    let grouping = conv_item(interp, &conv, mon, "mon_grouping", "grouping")?;
    if !truthy(interp, &grouping)? {
        return Ok(Value::tuple(vec![s.clone(), Value::int(0)]));
    }
    let text = indexed_text(interp, s, -1)?;
    let (mut s, right_spaces) = if cp_last(&text)? == u32::from(b' ') {
        let stripped = py_rstrip(&text);
        (stripped.to_string(), text[stripped.len()..].to_string())
    } else {
        (text, String::new())
    };
    let mut left_spaces = String::new();
    let mut groups: Vec<String> = Vec::new();
    let mut intervals = IntervalSource::new(interp, &grouping)?;
    while let Some(interval) = intervals.next(interp)? {
        if s.is_empty() || !cp_last(&s).is_ok_and(is_digit_cp) {
            // only non-digit characters remain (sign, spaces)
            left_spaces = std::mem::take(&mut s);
            break;
        }
        let k = slice_index(interp, &interval)?;
        let neg = k.checked_neg().unwrap_or(i64::MAX);
        groups.push(cp_slice(&s, Some(neg), None));
        s = cp_slice(&s, None, Some(neg));
    }
    if !s.is_empty() {
        groups.push(s);
    }
    groups.reverse();
    let groups: Vec<Value> = groups.into_iter().map(Value::string).collect();
    let joined = join(interp, &thousands_sep, &groups)?;
    let left = add(interp, &Value::string(left_spaces), &joined)?;
    let text = add(interp, &left, &Value::string(right_spaces))?;
    let sep_len = len_of(interp, &thousands_sep)?;
    let count = groups.len() as i64 - 1;
    let seps = match sep_len.as_int() {
        Some(n) => Value::int(n.saturating_mul(count)),
        None => interp.eval_binary(sep_len, BinaryOp::Mul, Value::int(count))?,
    };
    Ok(Value::tuple(vec![text, seps]))
}

/// `_group(s, monetary=False)`.
pub(super) fn group(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&GROUP, args)?;
    let s = b.take_or_none(0);
    let monetary = b.take_or(1, || Value::bool_(false));
    group_value(interp, &s, &monetary)
}

fn call_group(interp: &mut Interpreter, s: &Value, monetary: &Value) -> Result<Value> {
    call_global(
        interp,
        "_group",
        "locale._group",
        std::slice::from_ref(s),
        &[("monetary", monetary.clone())],
        |interp| group_value(interp, s, monetary),
    )
}

/// `amount -= 1`.
fn decrement(interp: &mut Interpreter, amount: &Value) -> Result<Value> {
    if let ValueKind::Int(n) = amount.kind()
        && let Some(n) = n.checked_sub(1)
    {
        return Ok(Value::int(n));
    }
    interp.eval_binary(amount.clone(), BinaryOp::Sub, Value::int(1))
}

/// `_strip_padding(s, amount)`: strip a given amount of excess padding.
fn strip_padding_value(interp: &mut Interpreter, s: &Value, amount: &Value) -> Result<Value> {
    let text = indexed_text(interp, s, 0)?;
    let space = u32::from(b' ');
    let mut amount = amount.clone();
    let mut lpos: i64 = 0;
    while truthy(interp, &amount)? && cp_at(&text, lpos)? == space {
        lpos += 1;
        amount = decrement(interp, &amount)?;
    }
    let mut rpos = cp_len(&text) as i64 - 1;
    while truthy(interp, &amount)? && cp_at(&text, rpos)? == space {
        rpos -= 1;
        amount = decrement(interp, &amount)?;
    }
    Ok(Value::string(cp_slice(&text, Some(lpos), Some(rpos + 1))))
}

/// `_strip_padding(s, amount)`.
pub(super) fn strip_padding(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&STRIP_PADDING, args)?;
    let s = b.take_or_none(0);
    let amount = b.take_or_none(1);
    strip_padding_value(interp, &s, &amount)
}

fn call_strip_padding(interp: &mut Interpreter, s: &Value, amount: &Value) -> Result<Value> {
    call_global(
        interp,
        "_strip_padding",
        "locale._strip_padding",
        &[s.clone(), amount.clone()],
        &[],
        |interp| strip_padding_value(interp, s, amount),
    )
}

// ---------------------------------------------------------------------------
// _format / _localize
// ---------------------------------------------------------------------------

/// Whether the last character of `percent` is one of `chars`
/// (`percent[-1] in chars`).
fn last_in(interp: &mut Interpreter, percent: &Value, chars: &str) -> Result<bool> {
    if let Some(text) = percent.as_str() {
        let last = cp_last(text)?;
        return Ok(chars.bytes().any(|c| u32::from(c) == last));
    }
    let last = getitem_value(interp, percent.clone(), Value::int(-1))?;
    let found = interp.eval_binary(last, BinaryOp::In, Value::string(chars))?;
    truthy(interp, &found)
}

/// `_format(percent, value, grouping=False, monetary=False, *additional)`.
fn format_value(
    interp: &mut Interpreter,
    percent: &Value,
    value: &Value,
    grouping: &Value,
    monetary: &Value,
    additional: &[Value],
) -> Result<Value> {
    let operand = if additional.is_empty() {
        value.clone()
    } else {
        let mut items = Vec::with_capacity(additional.len() + 1);
        items.push(value.clone());
        items.extend_from_slice(additional);
        Value::tuple(items)
    };
    let mut formatted = interp.eval_binary(percent.clone(), BinaryOp::Mod, operand)?;
    if last_in(interp, percent, "eEfFgGdiu")? {
        formatted = call_localize(interp, &formatted, grouping, monetary)?;
    }
    Ok(formatted)
}

/// `_format(percent, value, grouping=False, monetary=False, *additional)`.
pub(super) fn format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut head: Vec<ExpandedCallArg> = Vec::with_capacity(args.len());
    let mut additional = Vec::new();
    let mut seen = 0usize;
    for arg in args {
        if arg.name.is_none() {
            seen += 1;
            if seen > FORMAT.params.len() {
                additional.push(arg.value.clone());
                continue;
            }
        }
        head.push(arg.clone());
    }
    let mut b = bind_args(&FORMAT, &head)?;
    let percent = b.take_or_none(0);
    let value = b.take_or_none(1);
    let grouping = b.take_or(2, || Value::bool_(false));
    let monetary = b.take_or(3, || Value::bool_(false));
    format_value(interp, &percent, &value, &grouping, &monetary, &additional)
}

fn call_format(
    interp: &mut Interpreter,
    percent: &Value,
    value: &Value,
    grouping: &Value,
    monetary: &Value,
    additional: &[Value],
) -> Result<Value> {
    let mut pos = vec![
        percent.clone(),
        value.clone(),
        grouping.clone(),
        monetary.clone(),
    ];
    pos.extend_from_slice(additional);
    call_global(interp, "_format", "locale._format", &pos, &[], |interp| {
        format_value(interp, percent, value, grouping, monetary, additional)
    })
}

/// `_localize(formatted, grouping=False, monetary=False)`: transform
/// `formatted` as locale number according to the locale settings.
fn localize_value(
    interp: &mut Interpreter,
    formatted: &Value,
    grouping: &Value,
    monetary: &Value,
) -> Result<Value> {
    // floats and decimal ints need special action!
    let text = text_or(interp, formatted, |interp, v| {
        probe_contains(interp, v, ".")
    })?;
    let mut seps = Value::int(0);
    let mut formatted = formatted.clone();
    if text.contains('.') {
        let mut parts: Vec<Value> = text.split('.').map(Value::string).collect();
        if truthy(interp, grouping)? {
            let grouped = call_group(interp, &parts[0], monetary)?;
            let (part, count) = unpack2(interp, &grouped)?;
            parts[0] = part;
            seps = count;
        }
        let conv = call_localeconv(interp)?;
        let mon = truthy(interp, monetary)?;
        let decimal_point = conv_item(interp, &conv, mon, "mon_decimal_point", "decimal_point")?;
        formatted = join(interp, &decimal_point, &parts)?;
        if truthy(interp, &seps)? {
            formatted = call_strip_padding(interp, &formatted, &seps)?;
        }
    } else {
        if truthy(interp, grouping)? {
            let grouped = call_group(interp, &formatted, monetary)?;
            let (text, count) = unpack2(interp, &grouped)?;
            formatted = text;
            seps = count;
        }
        if truthy(interp, &seps)? {
            formatted = call_strip_padding(interp, &formatted, &seps)?;
        }
    }
    Ok(formatted)
}

/// `_localize(formatted, grouping=False, monetary=False)`.
pub(super) fn localize_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&LOCALIZE_IMPL, args)?;
    let formatted = b.take_or_none(0);
    let grouping = b.take_or(1, || Value::bool_(false));
    let monetary = b.take_or(2, || Value::bool_(false));
    localize_value(interp, &formatted, &grouping, &monetary)
}

fn call_localize(
    interp: &mut Interpreter,
    formatted: &Value,
    grouping: &Value,
    monetary: &Value,
) -> Result<Value> {
    call_global(
        interp,
        "_localize",
        "locale._localize",
        &[formatted.clone(), grouping.clone(), monetary.clone()],
        &[],
        |interp| localize_value(interp, formatted, grouping, monetary),
    )
}

// ---------------------------------------------------------------------------
// format_string
// ---------------------------------------------------------------------------

/// One `_percent_re` match: its byte span, the span of its `modifiers`
/// group and its conversion character.
struct Percent {
    start: usize,
    end: usize,
    modifiers: (usize, usize),
    conversion: u8,
}

const MODIFIER_CHARS: &[u8] = b"-#0123456789 +*.hlL";
const CONVERSION_CHARS: &[u8] = b"eEfFgGdiouxXcrs%";

/// `(?P<modifiers>[-#0-9 +*.hlL]*?)[eEfFgGdiouxXcrs%]` at `pos`: the
/// modifier span and the end of the match.  The classes are disjoint, so
/// the lazy repetition matches the whole run of modifier characters.
fn match_tail(bytes: &[u8], pos: usize) -> Option<((usize, usize), u8, usize)> {
    let mut end = pos;
    while end < bytes.len() && MODIFIER_CHARS.contains(&bytes[end]) {
        end += 1;
    }
    let conversion = *bytes.get(end)?;
    CONVERSION_CHARS
        .contains(&conversion)
        .then_some(((pos, end), conversion, end + 1))
}

/// `_percent_re.match(f, pos)` for `f[pos] == '%'`.
fn match_percent(bytes: &[u8], pos: usize) -> Option<Percent> {
    let after = pos + 1;
    if bytes.get(after) == Some(&b'(') {
        // `\((?P<key>.*?)\)`: the shortest key (no newline) whose remainder
        // matches; without the key group the `(` matches nothing.
        let mut close = after + 1;
        while close < bytes.len() && bytes[close] != b'\n' {
            if bytes[close] == b')'
                && let Some((modifiers, conversion, end)) = match_tail(bytes, close + 1)
            {
                return Some(Percent {
                    start: pos,
                    end,
                    modifiers,
                    conversion,
                });
            }
            close += 1;
        }
        return None;
    }
    match_tail(bytes, after).map(|(modifiers, conversion, end)| Percent {
        start: pos,
        end,
        modifiers,
        conversion,
    })
}

/// `list(_percent_re.finditer(f))`.  ASCII bytes never occur inside a
/// multi-byte code point, so scanning bytes is scanning code points.
fn find_percents(f: &str) -> Vec<Percent> {
    let bytes = f.as_bytes();
    let mut found = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'%'
            && let Some(percent) = match_percent(bytes, pos)
        {
            pos = percent.end;
            found.push(percent);
            continue;
        }
        pos += 1;
    }
    found
}

/// `isinstance(val, _collections_abc.Mapping)`.
fn is_mapping(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if val.as_dict().is_some() {
        return Ok(true);
    }
    if matches!(
        val.kind(),
        ValueKind::Tuple(_)
            | ValueKind::List(_)
            | ValueKind::Str(_)
            | ValueKind::Int(_)
            | ValueKind::Bool(_)
            | ValueKind::BigInt(_)
            | ValueKind::Float(_)
            | ValueKind::None
            | ValueKind::Bytes(_)
    ) {
        return Ok(false);
    }
    let abc = interp.load_module("_collections_abc")?;
    let mapping = interp.get_attr(&abc, "Mapping")?;
    let result = call_builtin(interp, "isinstance", &[val.clone(), mapping])?;
    truthy(interp, &result)
}

/// `isinstance(val, tuple)`.
fn is_tuple(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if val.as_tuple().is_some() {
        return Ok(true);
    }
    if !matches!(val.kind(), ValueKind::PyInstance(_)) {
        return Ok(false);
    }
    let tuple = builtin(interp, "tuple")?;
    let result = call_builtin(interp, "isinstance", &[val.clone(), tuple])?;
    truthy(interp, &result)
}

/// `val[i]` of a tuple.
fn tuple_item(interp: &mut Interpreter, val: &Value, index: usize) -> Result<Value> {
    if let Some(items) = val.as_tuple() {
        return items
            .get(index)
            .cloned()
            .ok_or_else(|| PyError::named("IndexError", "tuple index out of range"));
    }
    getitem_value(interp, val.clone(), Value::int(index as i64))
}

/// `val[start:stop]` of a tuple, as a list of its items.
fn tuple_slice(
    interp: &mut Interpreter,
    val: &Value,
    start: usize,
    stop: usize,
) -> Result<Vec<Value>> {
    if let Some(items) = val.as_tuple() {
        let stop = stop.min(items.len());
        return Ok(items
            .get(start..stop)
            .map(<[Value]>::to_vec)
            .unwrap_or_default());
    }
    let slice = crate::interpreter::make_slice_value(
        Some(Value::int(start as i64)),
        Some(Value::int(stop as i64)),
        None,
    );
    let part = getitem_value(interp, val.clone(), slice)?;
    super::support::collect(interp, &part)
}

/// `format_string(f, val, grouping=False, monetary=False)`.
fn format_string_value(
    interp: &mut Interpreter,
    f: &Value,
    val: &Value,
    grouping: &Value,
    monetary: &Value,
) -> Result<Value> {
    let Some(text) = str_text(f) else {
        if matches!(f.kind(), ValueKind::Bytes(_)) {
            return Err(type_error(
                "cannot use a string pattern on a bytes-like object",
            ));
        }
        return Err(type_error(format!(
            "expected string or bytes-like object, got '{}'",
            value_type_name_str(f)
        )));
    };
    let percents = find_percents(&text);
    let mut new_f = String::with_capacity(text.len());
    let mut last = 0;
    for percent in &percents {
        new_f.push_str(&text[last..percent.start]);
        new_f.push_str("%s");
        last = percent.end;
    }
    new_f.push_str(&text[last..]);

    let mut new_val = Vec::with_capacity(percents.len());
    if is_mapping(interp, val)? {
        for percent in &percents {
            if percent.conversion == b'%' {
                new_val.push(Value::string("%"));
            } else {
                let group = Value::string(&text[percent.start..percent.end]);
                new_val.push(call_format(interp, &group, val, grouping, monetary, &[])?);
            }
        }
    } else {
        let val = if is_tuple(interp, val)? {
            val.clone()
        } else {
            Value::tuple(vec![val.clone()])
        };
        let mut i = 0usize;
        for percent in &percents {
            if percent.conversion == b'%' {
                new_val.push(Value::string("%"));
                continue;
            }
            let (from, to) = percent.modifiers;
            let starcount = text.as_bytes()[from..to]
                .iter()
                .filter(|b| **b == b'*')
                .count();
            let group = Value::string(&text[percent.start..percent.end]);
            let item = tuple_item(interp, &val, i)?;
            let additional = tuple_slice(interp, &val, i + 1, i + 1 + starcount)?;
            new_val.push(call_format(
                interp,
                &group,
                &item,
                grouping,
                monetary,
                &additional,
            )?);
            i += 1 + starcount;
        }
    }
    interp.eval_binary(Value::string(new_f), BinaryOp::Mod, Value::tuple(new_val))
}

/// `format_string(f, val, grouping=False, monetary=False)`.
pub(super) fn format_string(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&FORMAT_STRING, args)?;
    let f = b.take_or_none(0);
    let val = b.take_or_none(1);
    let grouping = b.take_or(2, || Value::bool_(false));
    let monetary = b.take_or(3, || Value::bool_(false));
    format_string_value(interp, &f, &val, &grouping, &monetary)
}

// ---------------------------------------------------------------------------
// currency / str / delocalize / localize / atof / atoi
// ---------------------------------------------------------------------------

/// `currency(val, symbol=True, grouping=False, international=False)`.
pub(super) fn currency(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&CURRENCY, args)?;
    let val = b.take_or_none(0);
    let symbol = b.take_or(1, || Value::bool_(true));
    let grouping = b.take_or(2, || Value::bool_(false));
    let international = b.take_or(3, || Value::bool_(false));

    let conv = call_localeconv(interp)?;

    // check for illegal values
    let intl = truthy(interp, &international)?;
    let digits = conv_item(interp, &conv, intl, "int_frac_digits", "frac_digits")?;
    if equals_int(interp, &digits, 127)? {
        return Err(value_error(
            "Currency formatting is not possible using the 'C' locale.",
        ));
    }

    // f'{abs(val):.{digits}f}'
    let magnitude = call_builtin(interp, "abs", std::slice::from_ref(&val))?;
    let digits_text = call_builtin(interp, "format", &[digits, Value::string("")])?;
    let spec = add(interp, &Value::string("."), &digits_text)?;
    let spec = add(interp, &spec, &Value::string("f"))?;
    let formatted = call_builtin(interp, "format", &[magnitude, spec])?;
    let s = call_global(
        interp,
        "_localize",
        "locale._localize",
        &[formatted.clone(), grouping.clone()],
        &[("monetary", Value::bool_(true))],
        |interp| localize_value(interp, &formatted, &grouping, &Value::bool_(true)),
    )?;
    // '<' and '>' are markers if the sign must be inserted between symbol and value
    let s = add(interp, &Value::string("<"), &s)?;
    let mut s = add(interp, &s, &Value::string(">"))?;

    let zero = Value::int(0);
    if truthy(interp, &symbol)? {
        let smb = conv_item(interp, &conv, intl, "int_curr_symbol", "currency_symbol")?;
        let negative = less(interp, &val, &zero)?;
        let precedes = conv_item(interp, &conv, negative, "n_cs_precedes", "p_cs_precedes")?;
        let negative = less(interp, &val, &zero)?;
        let separated = conv_item(interp, &conv, negative, "n_sep_by_space", "p_sep_by_space")?;
        let space = Value::string(if truthy(interp, &separated)? { " " } else { "" });

        if truthy(interp, &precedes)? {
            let lead = add(interp, &smb, &space)?;
            s = add(interp, &lead, &s)?;
        } else {
            let mut smb = smb;
            if intl {
                let last = getitem_value(interp, smb.clone(), Value::int(-1))?;
                if equals(interp, &last, &Value::string(" "))? {
                    let slice =
                        crate::interpreter::make_slice_value(None, Some(Value::int(-1)), None);
                    smb = getitem_value(interp, smb, slice)?;
                }
            }
            let tail = add(interp, &s, &space)?;
            s = add(interp, &tail, &smb)?;
        }
    }

    let negative = less(interp, &val, &zero)?;
    let sign_pos = conv_item(interp, &conv, negative, "n_sign_posn", "p_sign_posn")?;
    let negative = less(interp, &val, &zero)?;
    let sign = conv_item(interp, &conv, negative, "negative_sign", "positive_sign")?;

    if equals_int(interp, &sign_pos, 0)? {
        let open = add(interp, &Value::string("("), &s)?;
        s = add(interp, &open, &Value::string(")"))?;
    } else if equals_int(interp, &sign_pos, 1)? {
        s = add(interp, &sign, &s)?;
    } else if equals_int(interp, &sign_pos, 2)? {
        s = add(interp, &s, &sign)?;
    } else if equals_int(interp, &sign_pos, 3)? {
        s = replace(interp, &s, &Value::string("<"), &sign)?;
    } else if equals_int(interp, &sign_pos, 4)? {
        s = replace(interp, &s, &Value::string(">"), &sign)?;
    } else {
        // the default if nothing specified;
        // this should be the most fitting sign position
        s = add(interp, &sign, &s)?;
    }

    let empty = Value::string("");
    let s = replace(interp, &s, &Value::string("<"), &empty)?;
    replace(interp, &s, &Value::string(">"), &empty)
}

/// `str(val)`: convert float to string, taking the locale into account.
pub(super) fn str_(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let val = bind_args(&STR, args)?.take_or_none(0);
    let percent = Value::string("%.12g");
    let no = Value::bool_(false);
    call_global(
        interp,
        "_format",
        "locale._format",
        &[percent.clone(), val.clone()],
        &[],
        |interp| format_value(interp, &percent, &val, &no, &no, &[]),
    )
}

/// `delocalize(string)`.
fn delocalize_value(interp: &mut Interpreter, string: &Value) -> Result<Value> {
    let conv = call_localeconv(interp)?;

    // First, get rid of the grouping
    let mut string = string.clone();
    let ts = getitem(interp, &conv, "thousands_sep")?;
    if truthy(interp, &ts)? {
        string = replace(interp, &string, &ts, &Value::string(""))?;
    }

    // next, replace the decimal point with a dot
    let dd = getitem(interp, &conv, "decimal_point")?;
    if truthy(interp, &dd)? {
        string = replace(interp, &string, &dd, &Value::string("."))?;
    }
    Ok(string)
}

/// `delocalize(string)`.
pub(super) fn delocalize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let string = bind_args(&DELOCALIZE, args)?.take_or_none(0);
    delocalize_value(interp, &string)
}

fn call_delocalize(interp: &mut Interpreter, string: &Value) -> Result<Value> {
    call_global(
        interp,
        "delocalize",
        "locale.delocalize",
        std::slice::from_ref(string),
        &[],
        |interp| delocalize_value(interp, string),
    )
}

/// `localize(string, grouping=False, monetary=False)`.
pub(super) fn localize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&LOCALIZE, args)?;
    let string = b.take_or_none(0);
    let grouping = b.take_or(1, || Value::bool_(false));
    let monetary = b.take_or(2, || Value::bool_(false));
    call_localize(interp, &string, &grouping, &monetary)
}

/// `atof(string, func=float)`.
pub(super) fn atof(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&ATOF, args)?;
    let string = b.take_or_none(0);
    let func = match b.take(1) {
        Some(func) => func,
        None => builtin(interp, "float")?,
    };
    let delocalized = call_delocalize(interp, &string)?;
    call(interp, func, &[delocalized])
}

/// `atoi(string)`.
pub(super) fn atoi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let string = bind_args(&ATOI, args)?.take_or_none(0);
    let delocalized = call_delocalize(interp, &string)?;
    call_builtin(interp, "int", &[delocalized])
}

// ---------------------------------------------------------------------------
// _strcoll / _strxfrm
// ---------------------------------------------------------------------------

/// `_strcoll(a, b)`: `(a > b) - (a < b)`.
pub(super) fn strcoll(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&STRCOLL, args)?;
    let a = b.take_or_none(0);
    let b = b.take_or_none(1);
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        let order = pyrust_core::cesu8_codepoints(x).cmp(pyrust_core::cesu8_codepoints(y));
        return Ok(Value::int(order as i64));
    }
    let gt = interp.eval_binary(a.clone(), BinaryOp::Gt, b.clone())?;
    let lt = interp.eval_binary(a, BinaryOp::Lt, b)?;
    interp.eval_binary(gt, BinaryOp::Sub, lt)
}

/// `_strxfrm(s)`: `s`.
pub(super) fn strxfrm(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind_args(&STRXFRM, args)?.take_or_none(0))
}
