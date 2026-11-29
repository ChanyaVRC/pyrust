//! `TracebackException` construction (`__init__`, `from_exception`,
//! `_load_lines`, `__eq__`, `__str__`) and the "Did you mean" suggestions of
//! `NameError` / `AttributeError` / `ImportError`
//! (`_compute_suggestion_error`, `_levenshtein_distance`,
//! `_substitution_cost`).

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{
    COMPUTE_SUGGESTION_ERROR, LEVENSHTEIN_DISTANCE, SUBSTITUTION_COST, TE_EQ, TE_FROM_EXCEPTION,
    TE_INIT, TE_LOAD_LINES, TE_STR, bind,
};
use super::stack_summary::{extract_from_walk, walk_tb_full};
use super::support::{
    PyIter, SafeFunc, binop, call_builtin, call_kw, call_method, compare, format_field,
    getattr_opt, getitem, global, global_attr, hasattr, id_of, isinstance_builtin,
    issubclass_builtin, len, safe_str, safe_string, set_attr, text_of, truthy, try_except, type_of,
};

/// `_MAX_CANDIDATE_ITEMS`.
pub(super) const MAX_CANDIDATE_ITEMS: i64 = 750;
/// `_MAX_STRING_SIZE`.
pub(super) const MAX_STRING_SIZE: i64 = 40;
/// `_MOVE_COST`.
pub(super) const MOVE_COST: i64 = 2;
/// `_CASE_COST`.
pub(super) const CASE_COST: i64 = 1;

/// The keyword arguments the source passes to nested `TracebackException`s.
struct Options {
    limit: Value,
    lookup_lines: Value,
    capture_locals: Value,
    max_group_width: Value,
    max_group_depth: Value,
    seen: Value,
}

impl Options {
    /// `TracebackException(type(e), e, e.__traceback__, limit=..., ...,
    /// _seen=_seen)` through the `TracebackException` global.
    fn nested(&self, interp: &mut Interpreter, exc: &Value) -> Result<Value> {
        let class = global("TracebackException")?;
        let tb = interp.get_attr(exc, "__traceback__")?;
        call_kw(
            interp,
            class,
            &[type_of(exc), exc.clone(), tb],
            &[
                ("limit", self.limit.clone()),
                ("lookup_lines", self.lookup_lines.clone()),
                ("capture_locals", self.capture_locals.clone()),
                ("max_group_width", self.max_group_width.clone()),
                ("max_group_depth", self.max_group_depth.clone()),
                ("_seen", self.seen.clone()),
            ],
        )
    }
}

/// `id(value) not in _seen`.
fn unseen(interp: &mut Interpreter, seen: &Value, value: &Value) -> Result<bool> {
    let id = id_of(interp, value)?;
    compare(interp, &id, BinaryOp::NotIn, seen)
}

/// `TracebackException.__init__(self, exc_type, exc_value, exc_traceback, *,
/// limit=None, lookup_lines=True, capture_locals=False, compact=False,
/// max_group_width=15, max_group_depth=10, _seen=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_INIT, args)?;
    let this = bound.or_none(0);
    let exc_type = bound.or_none(1);
    let exc_value = bound.or_none(2);
    let exc_traceback = bound.or_none(3);
    let limit = bound.or_none(4);
    let lookup_lines = bound.or_true(5);
    let capture_locals = bound.or_false(6);
    let compact = bound.or_false(7);
    let max_group_width = bound.or(8, || Value::int(15));
    let max_group_depth = bound.or(9, || Value::int(10));
    let seen = bound.or_none(10);

    // Handle loops in __cause__ or __context__.
    let is_recursive_call = !seen.is_none();
    let seen = if seen.is_none() {
        call_builtin(interp, "set", &[])?
    } else {
        seen
    };
    let id = id_of(interp, &exc_value)?;
    call_method(interp, &seen, "add", &[id])?;

    set_attr(interp, &this, "max_group_width", max_group_width.clone())?;
    set_attr(interp, &this, "max_group_depth", max_group_depth.clone())?;

    let frames = walk_tb_full(exc_traceback.clone());
    let stack = extract_from_walk(
        interp,
        frames,
        limit.clone(),
        lookup_lines.clone(),
        capture_locals.clone(),
    )?;
    set_attr(interp, &this, "stack", stack)?;
    set_attr(interp, &this, "exc_type", exc_type.clone())?;
    // Capture now to permit freeing resources: only complication is in the
    // unofficial API _format_final_exc_line
    let text = safe_str(interp, &exc_value, "exception")?;
    set_attr(interp, &this, "_str", text)?;
    let notes = match try_except(interp, "Exception", |interp| {
        Ok(getattr_opt(interp, &exc_value, "__notes__")?.unwrap_or_else(Value::none))
    })? {
        Ok(notes) => notes,
        Err(err) => {
            let err = interp.materialize_pyerror(err)?;
            let shown = safe_string(interp, &err, &Value::string("__notes__"), &SafeFunc::Repr)?;
            let shown = format_field(interp, &shown)?;
            Value::list(vec![Value::string(format!(
                "Ignored error getting __notes__: {shown}"
            ))])
        }
    };
    set_attr(interp, &this, "__notes__", notes)?;

    let exc_type_set = truthy(interp, &exc_type)?;
    if exc_type_set && issubclass_builtin(interp, &exc_type, "SyntaxError")? {
        // Handle SyntaxError's specially
        let filename = interp.get_attr(&exc_value, "filename")?;
        set_attr(interp, &this, "filename", filename)?;
        let lno = interp.get_attr(&exc_value, "lineno")?;
        let lineno = if lno.is_none() {
            lno
        } else {
            call_builtin(interp, "str", &[lno])?
        };
        set_attr(interp, &this, "lineno", lineno)?;
        let end_lno = interp.get_attr(&exc_value, "end_lineno")?;
        let end_lineno = if end_lno.is_none() {
            end_lno
        } else {
            call_builtin(interp, "str", &[end_lno])?
        };
        set_attr(interp, &this, "end_lineno", end_lineno)?;
        for field in ["text", "offset", "end_offset", "msg"] {
            let value = interp.get_attr(&exc_value, field)?;
            set_attr(interp, &this, field, value)?;
        }
    } else if exc_type_set
        && issubclass_builtin(interp, &exc_type, "ImportError")?
        && !getattr_opt(interp, &exc_value, "name_from")?
            .unwrap_or_else(Value::none)
            .is_none()
    {
        let wrong_name = getattr_opt(interp, &exc_value, "name_from")?.unwrap_or_else(Value::none);
        let suggestion = suggestion_error(interp, &exc_value, &exc_traceback, &wrong_name)?;
        if truthy(interp, &suggestion)? {
            append_str(interp, &this, &suggestion, ". Did you mean: '", "'?")?;
        }
    } else if exc_type_set
        && is_name_or_attribute_error(interp, &exc_type)?
        && !getattr_opt(interp, &exc_value, "name")?
            .unwrap_or_else(Value::none)
            .is_none()
    {
        let wrong_name = getattr_opt(interp, &exc_value, "name")?.unwrap_or_else(Value::none);
        let suggestion = suggestion_error(interp, &exc_value, &exc_traceback, &wrong_name)?;
        let suggested = truthy(interp, &suggestion)?;
        if suggested {
            append_str(interp, &this, &suggestion, ". Did you mean: '", "'?")?;
        }
        if issubclass_builtin(interp, &exc_type, "NameError")? {
            let wrong_name = getattr_opt(interp, &exc_value, "name")?.unwrap_or_else(Value::none);
            if !wrong_name.is_none() {
                let stdlib = global_attr(interp, "sys", "stdlib_module_names")?;
                if compare(interp, &wrong_name, BinaryOp::In, &stdlib)? {
                    if suggested {
                        append_str(
                            interp,
                            &this,
                            &wrong_name,
                            " Or did you forget to import '",
                            "'",
                        )?;
                    } else {
                        append_str(
                            interp,
                            &this,
                            &wrong_name,
                            ". Did you forget to import '",
                            "'",
                        )?;
                    }
                }
            }
        }
    }
    if truthy(interp, &lookup_lines)? {
        call_method(interp, &this, "_load_lines", &[])?;
    }
    let suppress = if exc_value.is_none() {
        Value::bool_(false)
    } else {
        interp.get_attr(&exc_value, "__suppress_context__")?
    };
    set_attr(interp, &this, "__suppress_context__", suppress)?;

    // Convert __cause__ and __context__ to `TracebackExceptions`s, use a
    // queue to avoid recursion (only the top-level call gets _seen == None)
    if !is_recursive_call {
        let options = Options {
            limit,
            lookup_lines,
            capture_locals,
            max_group_width,
            max_group_depth,
            seen,
        };
        convert_chain(interp, &options, &this, &exc_value, &compact)?;
    }
    Ok(Value::none())
}

/// `issubclass(exc_type, (NameError, AttributeError))`.
fn is_name_or_attribute_error(interp: &mut Interpreter, exc_type: &Value) -> Result<bool> {
    let name_error = super::support::builtin(interp, "NameError")?;
    let attribute_error = super::support::builtin(interp, "AttributeError")?;
    let classes = Value::tuple(vec![name_error, attribute_error]);
    let result = call_builtin(interp, "issubclass", &[exc_type.clone(), classes])?;
    truthy(interp, &result)
}

/// `self._str += f"{head}{value}{tail}"`.
fn append_str(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
    head: &str,
    tail: &str,
) -> Result<()> {
    let shown = format_field(interp, value)?;
    let current = interp.get_attr(this, "_str")?;
    let extended = binop(
        interp,
        &current,
        BinaryOp::Add,
        &Value::string(format!("{head}{shown}{tail}")),
    )?;
    set_attr(interp, this, "_str", extended)
}

/// The queue loop of `__init__` building `__cause__`, `__context__` and
/// `exceptions`.
fn convert_chain(
    interp: &mut Interpreter,
    options: &Options,
    this: &Value,
    exc_value: &Value,
    compact: &Value,
) -> Result<()> {
    let compact = truthy(interp, compact)?;
    let mut queue: Vec<(Value, Value)> = vec![(this.clone(), exc_value.clone())];
    while let Some((te, e)) = queue.pop() {
        let e_set = truthy(interp, &e)?;
        let mut cause = Value::none();
        if e_set {
            let e_cause = interp.get_attr(&e, "__cause__")?;
            if !e_cause.is_none() {
                let e_cause = interp.get_attr(&e, "__cause__")?;
                if unseen(interp, &options.seen, &e_cause)? {
                    let e_cause = interp.get_attr(&e, "__cause__")?;
                    cause = options.nested(interp, &e_cause)?;
                }
            }
        }

        let need_context = if compact {
            cause.is_none() && !e.is_none() && {
                let suppress = interp.get_attr(&e, "__suppress_context__")?;
                !truthy(interp, &suppress)?
            }
        } else {
            true
        };
        let mut context = Value::none();
        if e_set {
            let e_context = interp.get_attr(&e, "__context__")?;
            if !e_context.is_none() && need_context {
                let e_context = interp.get_attr(&e, "__context__")?;
                if unseen(interp, &options.seen, &e_context)? {
                    let e_context = interp.get_attr(&e, "__context__")?;
                    context = options.nested(interp, &e_context)?;
                }
            }
        }

        let mut exceptions = Value::none();
        if e_set && isinstance_builtin(interp, &e, "BaseExceptionGroup")? {
            let mut converted = Vec::new();
            let excs = interp.get_attr(&e, "exceptions")?;
            let iter = PyIter::new(interp, &excs)?;
            while let Some(exc) = iter.next(interp)? {
                converted.push(options.nested(interp, &exc)?);
            }
            exceptions = Value::list(converted);
        }

        set_attr(interp, &te, "__cause__", cause.clone())?;
        set_attr(interp, &te, "__context__", context.clone())?;
        set_attr(interp, &te, "exceptions", exceptions.clone())?;
        if truthy(interp, &cause)? {
            let te_cause = interp.get_attr(&te, "__cause__")?;
            let e_cause = interp.get_attr(&e, "__cause__")?;
            queue.push((te_cause, e_cause));
        }
        if truthy(interp, &context)? {
            let te_context = interp.get_attr(&te, "__context__")?;
            let e_context = interp.get_attr(&e, "__context__")?;
            queue.push((te_context, e_context));
        }
        if truthy(interp, &exceptions)? {
            // queue.extend(zip(te.exceptions, e.exceptions))
            let te_excs = interp.get_attr(&te, "exceptions")?;
            let e_excs = interp.get_attr(&e, "exceptions")?;
            let left = PyIter::new(interp, &te_excs)?;
            let right = PyIter::new(interp, &e_excs)?;
            while let Some(a) = left.next(interp)? {
                let Some(b) = right.next(interp)? else {
                    break;
                };
                queue.push((a, b));
            }
        }
    }
    Ok(())
}

/// `TracebackException.from_exception(cls, exc, *args, **kwargs)`.
pub(super) fn from_exception(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_FROM_EXCEPTION, args)?;
    let cls = bound.or_none(0);
    let exc = bound.or_none(1);
    let tb = interp.get_attr(&exc, "__traceback__")?;
    let mut call_args: Vec<ExpandedCallArg> = [type_of(&exc), exc, tb]
        .into_iter()
        .chain(std::mem::take(&mut bound.var_pos))
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    call_args.extend(
        std::mem::take(&mut bound.var_kw)
            .into_iter()
            .map(|(name, value)| ExpandedCallArg {
                name: Some(name),
                value,
            }),
    );
    interp.call_function_expanded(cls, &call_args)
}

/// `TracebackException._load_lines(self)`: force all lines in the stack to be
/// loaded.
pub(super) fn load_lines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_LOAD_LINES, args)?;
    let this = bound.or_none(0);
    let stack = interp.get_attr(&this, "stack")?;
    let frames = PyIter::new(interp, &stack)?;
    while let Some(frame) = frames.next(interp)? {
        interp.get_attr(&frame, "line")?;
    }
    Ok(Value::none())
}

/// `TracebackException.__eq__(self, other)`: `self.__dict__ ==
/// other.__dict__`.
pub(super) fn eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_EQ, args)?;
    let this = bound.or_none(0);
    let other = bound.or_none(1);
    let class = global("TracebackException")?;
    if !super::support::isinstance(interp, &other, &class)? {
        return Ok(Value::not_implemented());
    }
    let mine = instance_dict(interp, &this)?;
    let theirs = instance_dict(interp, &other)?;
    binop(interp, &mine, BinaryOp::Eq, &theirs)
}

/// A snapshot of `obj.__dict__` as a real `dict`.
fn instance_dict(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    let dict = interp.get_attr(obj, "__dict__")?;
    call_method(interp, &dict, "copy", &[])
}

/// `TracebackException.__str__(self)`.
pub(super) fn str_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_STR, args)?;
    let this = bound.or_none(0);
    interp.get_attr(&this, "_str")
}

// ---------------------------------------------------------------------------
// Suggestions
// ---------------------------------------------------------------------------

/// `_substitution_cost(ch_a, ch_b)`.
fn substitution_cost_chars(a: char, b: char) -> i64 {
    if a == b {
        return 0;
    }
    if a.to_lowercase().eq(b.to_lowercase()) {
        return CASE_COST;
    }
    MOVE_COST
}

pub(super) fn substitution_cost(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&SUBSTITUTION_COST, args)?;
    let a = bound.or_none(0);
    let b = bound.or_none(1);
    Ok(Value::int(substitution_cost_values(interp, &a, &b)?))
}

/// `_levenshtein_distance(a, b, max_cost)`: a Python implementation of
/// `Python/suggestions.c:levenshtein_distance`, over items compared with
/// `eq` and substituted at `subst`'s cost.
fn levenshtein<T>(
    a: &[T],
    b: &[T],
    max_cost: i64,
    eq: &mut dyn FnMut(&T, &T) -> Result<bool>,
    subst: &mut dyn FnMut(&T, &T) -> Result<i64>,
) -> Result<i64> {
    // Both strings are the same
    if a.len() == b.len() {
        let mut same = true;
        for (x, y) in a.iter().zip(b) {
            if !eq(x, y)? {
                same = false;
                break;
            }
        }
        if same {
            return Ok(0);
        }
    }
    // Trim away common affixes
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && eq(&a[pre], &b[pre])? {
        pre += 1;
    }
    let (a, b) = (&a[pre..], &b[pre..]);
    let mut post = 0;
    while post < a.len() && post < b.len() && eq(&a[a.len() - 1 - post], &b[b.len() - 1 - post])? {
        post += 1;
    }
    let (mut a, mut b) = (&a[..a.len() - post], &b[..b.len() - post]);
    let as_i64 = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    if a.is_empty() || b.is_empty() {
        return Ok(MOVE_COST * (as_i64(a.len()) + as_i64(b.len())));
    }
    if as_i64(a.len()) > MAX_STRING_SIZE || as_i64(b.len()) > MAX_STRING_SIZE {
        return Ok(max_cost + 1);
    }
    // Prefer shorter buffer
    if b.len() < a.len() {
        std::mem::swap(&mut a, &mut b);
    }
    // Quick fail when a match is impossible
    if (as_i64(b.len()) - as_i64(a.len())) * MOVE_COST > max_cost {
        return Ok(max_cost + 1);
    }
    // Instead of producing the whole traditional len(a)-by-len(b) matrix, we
    // can update just one row in place.  Initialize the buffer row
    let mut row: Vec<i64> = (1..=as_i64(a.len())).map(|i| i * MOVE_COST).collect();
    let mut result = 0;
    for (bindex, bchar) in b.iter().enumerate() {
        let mut distance = as_i64(bindex) * MOVE_COST;
        result = distance;
        let mut minimum = i64::MAX;
        for (index, achar) in a.iter().enumerate() {
            // 1) Previous distance in this row is cost(b[:b_index], a[:index])
            let substitute = distance + subst(bchar, achar)?;
            // 2) cost(b[:b_index], a[:index+1]) from previous row
            distance = row[index];
            // 3) existing result is cost(b[:b_index+1], a[index])
            let insert_delete = result.min(distance) + MOVE_COST;
            result = insert_delete.min(substitute);
            // cost(b[:b_index+1], a[:index+1])
            row[index] = result;
            if result < minimum {
                minimum = result;
            }
        }
        if minimum > max_cost {
            // Everything in this row is too big, so bail early.
            return Ok(max_cost + 1);
        }
    }
    Ok(result)
}

/// `_levenshtein_distance` of two strings.
pub(super) fn levenshtein_chars(a: &[char], b: &[char], max_cost: i64) -> i64 {
    levenshtein(a, b, max_cost, &mut |x, y| Ok(x == y), &mut |x, y| {
        Ok(substitution_cost_chars(*x, *y))
    })
    .unwrap_or(max_cost + 1)
}

/// The characters of an exact `str` without lone surrogates.
fn chars_of(value: &Value) -> Option<Vec<char>> {
    value
        .as_str()
        .and_then(super::support::plain)
        .map(|s| s.chars().collect())
}

/// `_substitution_cost(ch_a, ch_b)` on Python objects.
fn substitution_cost_values(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<i64> {
    if compare(interp, a, BinaryOp::Eq, b)? {
        return Ok(0);
    }
    let lower_a = call_method(interp, a, "lower", &[])?;
    let lower_b = call_method(interp, b, "lower", &[])?;
    if compare(interp, &lower_a, BinaryOp::Eq, &lower_b)? {
        return Ok(CASE_COST);
    }
    Ok(MOVE_COST)
}

/// `_levenshtein_distance(a, b, max_cost)` on any values.
fn levenshtein_values(
    interp: &mut Interpreter,
    a: &Value,
    b: &Value,
    max_cost: &Value,
) -> Result<i64> {
    if let (Some(a), Some(b), Some(max_cost)) = (
        chars_of(a),
        chars_of(b),
        super::support::small_int(max_cost),
    ) {
        return Ok(levenshtein_chars(&a, &b, max_cost));
    }
    let max_cost = super::support::small_int(max_cost).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                super::support::type_name(max_cost)
            ),
        )
    })?;
    let a = interp.collect_iterable(a)?;
    let b = interp.collect_iterable(b)?;
    let cell = std::cell::RefCell::new(interp);
    levenshtein(
        &a,
        &b,
        max_cost,
        &mut |x, y| compare(&mut cell.borrow_mut(), x, BinaryOp::Eq, y),
        &mut |x, y| substitution_cost_values(&mut cell.borrow_mut(), x, y),
    )
}

pub(super) fn levenshtein_distance(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&LEVENSHTEIN_DISTANCE, args)?;
    let a = bound.or_none(0);
    let b = bound.or_none(1);
    let max_cost = bound.or_none(2);
    Ok(Value::int(levenshtein_values(interp, &a, &b, &max_cost)?))
}

/// `_compute_suggestion_error(exc_value, tb, wrong_name)`.
fn suggestion_error(
    interp: &mut Interpreter,
    exc_value: &Value,
    tb: &Value,
    wrong_name: &Value,
) -> Result<Value> {
    if wrong_name.is_none() || !isinstance_builtin(interp, wrong_name, "str")? {
        return Ok(Value::none());
    }
    let d = if isinstance_builtin(interp, exc_value, "AttributeError")? {
        let obj = interp.get_attr(exc_value, "obj")?;
        match try_except(interp, "Exception", |interp| {
            call_builtin(interp, "dir", std::slice::from_ref(&obj))
        })? {
            Ok(d) => d,
            Err(_) => return Ok(Value::none()),
        }
    } else if isinstance_builtin(interp, exc_value, "ImportError")? {
        let attempt = try_except(interp, "Exception", |interp| {
            let name = interp.get_attr(exc_value, "name")?;
            let module = call_builtin(interp, "__import__", &[name])?;
            call_builtin(interp, "dir", &[module])
        })?;
        match attempt {
            Ok(d) => d,
            Err(_) => return Ok(Value::none()),
        }
    } else {
        if !isinstance_builtin(interp, exc_value, "NameError")? {
            return Err(PyError::named("AssertionError", ""));
        }
        // find most recent frame
        if tb.is_none() {
            return Ok(Value::none());
        }
        let mut tb = tb.clone();
        loop {
            let next = interp.get_attr(&tb, "tb_next")?;
            if next.is_none() {
                break;
            }
            tb = interp.get_attr(&tb, "tb_next")?;
        }
        let frame = interp.get_attr(&tb, "tb_frame")?;
        let mut names = Vec::new();
        for scope in ["f_locals", "f_globals", "f_builtins"] {
            let mapping = interp.get_attr(&frame, scope)?;
            let keys = PyIter::new(interp, &mapping)?;
            while let Some(key) = keys.next(interp)? {
                names.push(key);
            }
        }
        // Check first if we are in a method and the instance has the wrong
        // name as attribute
        let f_locals = interp.get_attr(&frame, "f_locals")?;
        let self_name = Value::string("self");
        if compare(interp, &self_name, BinaryOp::In, &f_locals)? {
            let f_locals = interp.get_attr(&frame, "f_locals")?;
            let this = getitem(interp, &f_locals, self_name)?;
            if let Some(name) = text_of(wrong_name)
                && hasattr(interp, &this, &name)?
            {
                return Ok(Value::string(format!("self.{name}")));
            }
        }
        Value::list(names)
    };

    // Compute closest match
    if len(interp, &d)? > MAX_CANDIDATE_ITEMS {
        return Ok(Value::none());
    }
    let wrong_name_len = len(interp, wrong_name)?;
    if wrong_name_len > MAX_STRING_SIZE {
        return Ok(Value::none());
    }
    let wrong_chars = chars_of(wrong_name);
    let mut best_distance = wrong_name_len;
    let mut suggestion = Value::none();
    let candidates = PyIter::new(interp, &d)?;
    while let Some(possible_name) = candidates.next(interp)? {
        if compare(interp, &possible_name, BinaryOp::Eq, wrong_name)? {
            // A missing attribute is "found". Don't suggest it (see GH-88821).
            continue;
        }
        // No more than 1/3 of the involved characters should need changed.
        let possible_len = len(interp, &possible_name)?;
        let max_distance = ((possible_len + wrong_name_len + 3) * MOVE_COST).div_euclid(6);
        // Don't take matches we've already beaten.
        let max_distance = max_distance.min(best_distance - 1);
        let current_distance = match (&wrong_chars, chars_of(&possible_name)) {
            (Some(wrong), Some(possible)) => levenshtein_chars(wrong, &possible, max_distance),
            _ => levenshtein_values(
                interp,
                wrong_name,
                &possible_name,
                &Value::int(max_distance),
            )?,
        };
        if current_distance > max_distance {
            continue;
        }
        if !truthy(interp, &suggestion)? || current_distance < best_distance {
            suggestion = possible_name;
            best_distance = current_distance;
        }
    }
    Ok(suggestion)
}

pub(super) fn compute_suggestion_error(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&COMPUTE_SUGGESTION_ERROR, args)?;
    let exc_value = bound.or_none(0);
    let tb = bound.or_none(1);
    let wrong_name = bound.or_none(2);
    suggestion_error(interp, &exc_value, &tb, &wrong_name)
}

/// `[l + '\n' for l in note.split('\n')]`.
pub(super) fn note_lines(interp: &mut Interpreter, note: &Value) -> Result<Vec<Value>> {
    if let Some(text) = note.as_str() {
        return Ok(text
            .split('\n')
            .map(|line| Value::string(format!("{line}\n")))
            .collect());
    }
    let parts = call_method(interp, note, "split", &[Value::string("\n")])?;
    let iter = PyIter::new(interp, &parts)?;
    let mut lines = Vec::new();
    while let Some(part) = iter.next(interp)? {
        lines.push(binop(interp, &part, BinaryOp::Add, &Value::string("\n"))?);
    }
    Ok(lines)
}
