//! The Python-facing behaviour of `Decimal`: construction from Python
//! objects, the numeric protocol (operators, comparisons, hashing,
//! conversions) and the plumbing shared by its methods.

use std::cell::Cell;
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::ToPrimitive;

use super::args::{self, type_error, value_error};
use super::arith;
use super::context::{
    CONVERSION_SYNTAX, Ctx, FLOAT_OPERATION, INVALID_OPERATION, MAX_EMAX, MAX_PREC, MIN_ETINY,
    Rounding,
};
use super::format;
use super::number::{self, Dec, Kind};
use super::state::{
    ClassRc, add_status, call, context_or_current, convert_operand, convert_operand_raise,
    current_cell, dec_of, float_of, int_of, is_decimal_class, is_decimal_subclass,
    is_exact_decimal, new_decimal, new_decimal_in, registry, run, str_of, type_name,
};
use super::transcendental;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, coerce_subclass_backing, effective_builtin_receiver,
    lookup_class_attr_owner,
};
use crate::value::{PyDict, Value, ValueKind};

pub(super) const ROUNDING_ERROR: &str = "valid values for rounding are:\n  [ROUND_CEILING, ROUND_FLOOR, ROUND_UP, ROUND_DOWN,\n   ROUND_HALF_UP, ROUND_HALF_DOWN, ROUND_HALF_EVEN,\n   ROUND_05UP]";

pub(super) type Unary = fn(&Dec, &mut Ctx) -> Dec;
pub(super) type Binary = fn(&Dec, &Dec, &mut Ctx) -> Dec;

pub(super) fn int_value(n: BigInt) -> Value {
    pyrust_core::value_from_bigint(n)
}

/// A slot wrapper (`__add__`, `__str__`, ...) called on a non-`Decimal`.
fn slot_receiver_error(name: &str, value: &Value) -> PyError {
    type_error(format!(
        "descriptor '{name}' requires a 'decimal.Decimal' object but received a '{}'",
        type_name(value)
    ))
}

/// The receiver of the slot wrapper or method `name` (`"__str__"` or
/// `"Decimal.adjusted"`), with CPython's descriptor error otherwise.
fn this_named(name: &str, value: &Value) -> Result<Rc<Dec>> {
    dec_of(value).ok_or_else(|| match name.strip_prefix("Decimal.") {
        Some(method) => type_error(format!(
            "descriptor '{method}' for 'decimal.Decimal' objects doesn't apply to a '{}' object",
            type_name(value)
        )),
        None => slot_receiver_error(name, value),
    })
}

/// The receiver of a `Decimal` method.
pub(super) fn this(value: &Value) -> Result<Rc<Dec>> {
    dec_of(value).ok_or_else(|| {
        type_error(format!(
            "descriptor requires a 'decimal.Decimal' object but received a '{}'",
            type_name(value)
        ))
    })
}

/// A `rounding=` argument: one of the eight `ROUND_*` strings.
pub(super) fn rounding_of(value: &Value) -> Result<Rounding> {
    value
        .as_str()
        .and_then(Rounding::from_name)
        .ok_or_else(|| type_error(ROUNDING_ERROR))
}

// ── Exact conversion (the `Decimal` constructor) ─────────────────────────────

/// `numeric_as_ascii`: map a numeric string to ASCII.  Unicode decimal
/// digits become ASCII digits, Unicode whitespace becomes a space; leading
/// and trailing whitespace is dropped when `strip_ws` and underscores are
/// dropped when `ignore_underscores`.  `None` is a character no numeric
/// string can contain.
fn numeric_as_ascii(text: &str, strip_ws: bool, ignore_underscores: bool) -> Option<String> {
    let is_space = |c: char| {
        if c.is_ascii() {
            matches!(
                c,
                ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f'
            )
        } else {
            pyrust_builtins::string::is_python_space_cp(c as u32)
        }
    };
    let text = if strip_ws {
        text.trim_matches(is_space)
    } else {
        text
    };
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            if ignore_underscores && c == '_' {
                continue;
            }
            if c == '\0' {
                return None;
            }
            out.push(c);
        } else if is_space(c) {
            out.push(' ');
        } else {
            let digit = crate::builtin_modules::unicodedata::decimal_value(c as u32)?;
            out.push(char::from(b'0' + digit as u8));
        }
    }
    Some(out)
}

/// Whether a value converts under libmpdec's maximum context without being
/// rounded or clamped.
fn exact_under_max_context(d: &Dec) -> bool {
    if d.is_special() {
        return true;
    }
    d.len() <= MAX_PREC && d.exp >= MIN_ETINY && d.adjusted() <= MAX_EMAX
}

/// The elements of `value` when it is a `list` or `tuple` (or a subclass
/// instance).
fn sequence_items(value: &Value) -> Option<Vec<Value>> {
    let direct = |v: &Value| match v.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::List(items) => Some(items.clone()),
        _ => None,
    };
    if let Some(items) = direct(value) {
        return Some(items);
    }
    if !matches!(value.kind(), ValueKind::PyInstance(_)) || dec_of(value).is_some() {
        return None;
    }
    direct(&coerce_subclass_backing(value, &[])?)
}

/// `dectuple_as_str`: a `(sign, digits, exponent)` sequence.
fn from_sequence(items: &[Value]) -> Result<Dec> {
    let [sign, digits, exponent] = items else {
        return Err(value_error("argument must be a sequence of length 3"));
    };
    // sign
    let sign = match int_of(sign).and_then(|n| n.to_i64()) {
        Some(0) => false,
        Some(1) => true,
        _ => {
            return Err(value_error("sign must be an integer with the value 0 or 1"));
        }
    };
    // exponent or encoding for a special number
    let mut kind = Kind::Finite;
    let mut exp = 0i64;
    if let Some(text) = str_of(exponent) {
        kind = match text.as_str() {
            "F" => Kind::Inf,
            "n" => Kind::NaN,
            "N" => Kind::SNaN,
            _ => {
                return Err(value_error(
                    "string argument in the third position must be 'F', 'n' or 'N'",
                ));
            }
        };
    } else {
        let Some(n) = int_of(exponent) else {
            return Err(value_error("exponent must be an integer"));
        };
        exp = n.to_i64().ok_or_else(|| {
            PyError::named(
                "OverflowError",
                "Python int too large to convert to C ssize_t",
            )
        })?;
    }
    // coefficient
    let bad_coefficient = || value_error("coefficient must be a tuple of digits");
    let digits = sequence_items(digits).ok_or_else(bad_coefficient)?;
    let mut int = String::with_capacity(digits.len());
    for digit in &digits {
        match int_of(digit).and_then(|n| n.to_u8()) {
            Some(d @ 0..=9) => int.push(char::from(b'0' + d)),
            _ => return Err(bad_coefficient()),
        }
    }
    Ok(match kind {
        // accept but ignore any well-formed coefficient
        Kind::Inf => Dec::inf(sign),
        Kind::NaN | Kind::SNaN => Dec {
            sign,
            int: int.trim_start_matches('0').to_string(),
            exp: 0,
            kind,
        },
        Kind::Finite => {
            let trimmed = int.trim_start_matches('0');
            let int = if trimmed.is_empty() { "0" } else { trimmed };
            Dec::finite(
                sign,
                int,
                exp.clamp(-4_000_000_000_000_000_000, 4_000_000_000_000_000_000),
            )
        }
    })
}

/// `PyDecType_FromObjectExact`: convert a Python object without rounding.
/// The context only receives the conditions (`ConversionSyntax`,
/// `InvalidOperation`, `FloatOperation`).
pub(super) fn from_object_exact(
    interp: &mut Interpreter,
    value: &Value,
    cell: &Rc<Cell<Ctx>>,
) -> Result<Rc<Dec>> {
    if let Some(dec) = dec_of(value) {
        return Ok(dec);
    }
    let checked = |interp: &mut Interpreter, parsed: Dec| -> Result<Rc<Dec>> {
        if exact_under_max_context(&parsed) {
            return Ok(Rc::new(parsed));
        }
        add_status(interp, cell, INVALID_OPERATION)?;
        Ok(Rc::new(Dec::nan()))
    };
    if let Some(text) = str_of(value) {
        let parsed = numeric_as_ascii(&text, true, true).and_then(|ascii| number::parse(&ascii));
        return match parsed {
            Some(parsed) => checked(interp, parsed),
            None => {
                add_status(interp, cell, CONVERSION_SYNTAX)?;
                Ok(Rc::new(Dec::nan()))
            }
        };
    }
    if let Some(n) = int_of(value) {
        return Ok(Rc::new(Dec::from_bigint(&n)));
    }
    if let Some(items) = sequence_items(value) {
        let parsed = from_sequence(&items)?;
        return checked(interp, parsed);
    }
    if let Some(f) = float_of(value) {
        add_status(interp, cell, FLOAT_OPERATION)?;
        return Ok(Rc::new(Dec::from_f64(f)));
    }
    Err(type_error(format!(
        "conversion from {} to Decimal is not supported",
        type_name(value)
    )))
}

/// `PyDec_FromObject`: convert a Python object and round it to the context
/// (`Context.create_decimal`).
pub(super) fn from_object(
    interp: &mut Interpreter,
    value: &Value,
    cell: &Rc<Cell<Ctx>>,
) -> Result<Dec> {
    let ctx = cell.get();
    let too_long = |d: &Dec| d.is_nan() && d.len() > ctx.prec - i64::from(ctx.clamp);
    if let Some(dec) = dec_of(value) {
        if too_long(&dec) {
            // Special case: too many NaN payload digits
            add_status(interp, cell, CONVERSION_SYNTAX)?;
            return Ok(Dec::nan());
        }
        return run(interp, cell, |c| arith::fix(&dec, c));
    }
    if let Some(text) = str_of(value) {
        let parsed = numeric_as_ascii(&text, false, false).and_then(|ascii| number::parse(&ascii));
        return match parsed {
            Some(parsed) if !too_long(&parsed) => run(interp, cell, |c| arith::fix(&parsed, c)),
            _ => {
                add_status(interp, cell, CONVERSION_SYNTAX)?;
                Ok(Dec::nan())
            }
        };
    }
    if let Some(n) = int_of(value) {
        let dec = Dec::from_bigint(&n);
        return run(interp, cell, |c| arith::fix(&dec, c));
    }
    if let Some(items) = sequence_items(value) {
        let parsed = from_sequence(&items)?;
        if too_long(&parsed) {
            add_status(interp, cell, CONVERSION_SYNTAX)?;
            return Ok(Dec::nan());
        }
        return run(interp, cell, |c| arith::fix(&parsed, c));
    }
    if let Some(f) = float_of(value) {
        add_status(interp, cell, FLOAT_OPERATION)?;
        let dec = Dec::from_f64(f);
        return run(interp, cell, |c| arith::fix(&dec, c));
    }
    Err(type_error(format!(
        "conversion from {} to Decimal is not supported",
        type_name(value)
    )))
}

/// The class argument of `Decimal.__new__` / `Decimal.from_float`.
fn decimal_subtype(cls: &Value) -> Result<ClassRc> {
    match cls.kind() {
        ValueKind::PyClass(class) if is_decimal_subclass(class) => Ok(Rc::clone(class)),
        ValueKind::PyClass(class) => {
            let name = class.borrow().name.clone();
            Err(type_error(format!(
                "decimal.Decimal.__new__({name}): {name} is not a subtype of decimal.Decimal"
            )))
        }
        _ => Err(type_error(format!(
            "decimal.Decimal.__new__(X): X is not a type object ({})",
            type_name(cls)
        ))),
    }
}

/// `Decimal.__new__(cls, value="0", context=None)`.
pub(super) fn decimal_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, rest) = args::receiver(args)
        .map_err(|_| type_error("decimal.Decimal.__new__(): not enough arguments"))?;
    let class = decimal_subtype(cls)?;
    let [value, context] = args::parse(["value", "context"], 0, rest)?;
    let cell = context_or_current(context)?;
    let Some(value) = value else {
        return new_decimal_in(&class, Rc::new(Dec::zero()));
    };
    if is_decimal_class(&class) && is_exact_decimal(value) {
        return Ok(value.clone());
    }
    let dec = from_object_exact(interp, value, &cell)?;
    new_decimal_in(&class, dec)
}

/// `Decimal.from_float(f)`: exact conversion of a float (or int).
pub(super) fn decimal_from_float(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = args::receiver(args)?;
    let value = args::one_arg("Decimal.from_float", rest)?;
    let dec = float_exact(value)?;
    let result = new_decimal(dec)?;
    match cls.kind() {
        ValueKind::PyClass(class) if is_decimal_class(class) => Ok(result),
        _ => call(interp, cls.clone(), &[result]),
    }
}

/// `PyDecType_FromFloatExact`: an `int` or `float`, exactly.
pub(super) fn float_exact(value: &Value) -> Result<Dec> {
    if let Some(n) = int_of(value) {
        return Ok(Dec::from_bigint(&n));
    }
    match float_of(value) {
        Some(f) => Ok(Dec::from_f64(f)),
        None => Err(type_error("argument must be int or float")),
    }
}

// ── Operators ────────────────────────────────────────────────────────────────

/// A binary arithmetic slot (`__add__`, `__rsub__`, ...).
pub(super) fn binop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    op: Binary,
    reflected: bool,
) -> Result<Value> {
    let (left, right) = args::operands(name, args)?;
    if dec_of(left).is_none() {
        return Err(slot_receiver_error(name, left));
    }
    let (Some(a), Some(b)) = (convert_operand(left), convert_operand(right)) else {
        return Ok(Value::not_implemented());
    };
    let (a, b) = if reflected { (b, a) } else { (a, b) };
    let cell = current_cell()?;
    let result = run(interp, &cell, |ctx| op(&a, &b, ctx))?;
    new_decimal(result)
}

/// `__divmod__` / `__rdivmod__`.
pub(super) fn divmod_op(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    reflected: bool,
) -> Result<Value> {
    let (left, right) = args::operands("__divmod__", args)?;
    let (Some(a), Some(b)) = (convert_operand(left), convert_operand(right)) else {
        return Ok(Value::not_implemented());
    };
    let (a, b) = if reflected { (b, a) } else { (a, b) };
    let cell = current_cell()?;
    let (q, r) = run(interp, &cell, |ctx| arith::divmod(&a, &b, ctx))?;
    Ok(Value::tuple(vec![new_decimal(q)?, new_decimal(r)?]))
}

/// `__pow__` / `__rpow__` with the optional modulus.
pub(super) fn pow_op(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    reflected: bool,
) -> Result<Value> {
    let positional: Vec<&Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    // `wrap_ternaryfunc`: `PyArg_UnpackTuple(args, "", 1, 2, ...)`.
    if positional.len() != args.len() {
        let name = if reflected { "__rpow__" } else { "__pow__" };
        return Err(type_error(format!(
            "wrapper {name}() takes no keyword arguments"
        )));
    }
    match positional.len() {
        0 | 1 => {
            return Err(type_error(" expected at least 1 argument, got 0"));
        }
        2 | 3 => {}
        n => {
            return Err(type_error(format!(
                " expected at most 2 arguments, got {}",
                n - 1
            )));
        }
    }
    let (Some(a), Some(b)) = (
        convert_operand(positional[0]),
        convert_operand(positional[1]),
    ) else {
        return Ok(Value::not_implemented());
    };
    let (a, b) = if reflected { (b, a) } else { (a, b) };
    let modulo = match positional.get(2) {
        Some(m) if !m.is_none() => match convert_operand(m) {
            Some(m) => Some(m),
            None => return Ok(Value::not_implemented()),
        },
        _ => None,
    };
    let cell = current_cell()?;
    let result = run(interp, &cell, |ctx| match &modulo {
        Some(m) => transcendental::power_modulo(&a, &b, m, ctx),
        None => transcendental::power(&a, &b, ctx),
    })?;
    new_decimal(result)
}

/// The `ternary_op` slot walk of `pow(v, w, z)` (`z` not `None`) for the
/// operand types that reach `Decimal`'s C `nb_power`: the slots of `v`, `w`
/// and `z` are tried in that order and the first result other than
/// `NotImplemented` wins.
///
/// * `Decimal` (or a subclass not overriding `__pow__` / `__rpow__`) takes
///   the call only when all three operands are `Decimal` or `int`, and
///   computes `power_modulo`.
/// * `float` raises its "3rd argument not allowed" `TypeError`.
/// * Everything else (`int`, Python classes, whose `slot_nb_power` only
///   calls the first operand's `__pow__`) answers `NotImplemented`.
///
/// Returns `None` when no operand carries the `Decimal` slot, leaving the
/// ordinary integer / user-class handling to the caller.
pub(super) fn ternary_pow(
    interp: &mut Interpreter,
    v: &Value,
    w: &Value,
    z: &Value,
) -> Option<Result<Value>> {
    #[derive(PartialEq)]
    enum Slot {
        Decimal,
        Float,
        Other,
    }
    let slot_of = |value: &Value| match value.kind() {
        ValueKind::Float(_) => Slot::Float,
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            let overridden = ["__pow__", "__rpow__"].iter().any(|name| {
                lookup_class_attr_owner(&class, name).is_some_and(|owner| !is_decimal_class(&owner))
            });
            if overridden {
                Slot::Other
            } else if dec_of(value).is_some() {
                Slot::Decimal
            } else if matches!(
                effective_builtin_receiver(value, &[])
                    .map(|b| matches!(b.kind(), ValueKind::Float(_))),
                Some(true)
            ) {
                Slot::Float
            } else {
                Slot::Other
            }
        }
        _ => Slot::Other,
    };
    let operands = [v, w, z];
    let slots = operands.map(slot_of);
    if !slots.contains(&Slot::Decimal) {
        return None;
    }
    for slot in &slots {
        match slot {
            Slot::Float => {
                return Some(Err(type_error(
                    "pow() 3rd argument not allowed unless all arguments are integers",
                )));
            }
            Slot::Decimal => {
                if let (Some(a), Some(b), Some(m)) =
                    (convert_operand(v), convert_operand(w), convert_operand(z))
                {
                    let result = current_cell().and_then(|cell| {
                        run(interp, &cell, |ctx| {
                            transcendental::power_modulo(&a, &b, &m, ctx)
                        })
                    });
                    return Some(result.and_then(new_decimal));
                }
            }
            Slot::Other => {}
        }
    }
    Some(Err(type_error(format!(
        "unsupported operand type(s) for ** or pow(): '{}', '{}', '{}'",
        type_name(v),
        type_name(w),
        type_name(z),
    ))))
}

/// A unary slot (`__neg__`, `__pos__`, `__abs__`).
pub(super) fn unary_op(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    op: Unary,
) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    args::no_args(name, rest)?;
    let a = this(receiver)?;
    let cell = current_cell()?;
    let result = run(interp, &cell, |ctx| op(&a, ctx))?;
    new_decimal(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CmpOp {
    Lt,
    Le,
    Eq,
    Ne,
    Gt,
    Ge,
}

impl CmpOp {
    fn is_equality(self) -> bool {
        matches!(self, CmpOp::Eq | CmpOp::Ne)
    }

    fn holds(self, c: i32) -> bool {
        match self {
            CmpOp::Lt => c < 0,
            CmpOp::Le => c <= 0,
            CmpOp::Eq => c == 0,
            CmpOp::Ne => c != 0,
            CmpOp::Gt => c > 0,
            CmpOp::Ge => c >= 0,
        }
    }
}

/// `isinstance(value, numbers.Rational)` through the ABC machinery.
fn is_rational(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let numbers = interp.load_module("numbers")?;
    let rational = interp.get_attr(&numbers, "Rational")?;
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), rational],
    )?;
    interp.truthy_value(&result)
}

/// The exact value of a float operand of a comparison, recording
/// `FloatOperation` (which only an ordering comparison can trap).
fn float_for_comparison(
    interp: &mut Interpreter,
    f: f64,
    op: CmpOp,
    cell: &Rc<Cell<Ctx>>,
) -> Result<Dec> {
    if op.is_equality() {
        let mut ctx = cell.get();
        ctx.status |= FLOAT_OPERATION;
        cell.set(ctx);
    } else {
        add_status(interp, cell, FLOAT_OPERATION)?;
    }
    Ok(Dec::from_f64(f))
}

/// `convert_op_cmp`: bring the operands of a comparison to two decimals
/// that compare like the original values; `None` means `NotImplemented`.
fn convert_for_comparison(
    interp: &mut Interpreter,
    a: &Rc<Dec>,
    other: &Value,
    op: CmpOp,
    cell: &Rc<Cell<Ctx>>,
) -> Result<Option<(Rc<Dec>, Rc<Dec>)>> {
    if let Some(b) = convert_operand(other) {
        return Ok(Some((Rc::clone(a), b)));
    }
    if let Some(f) = float_of(other) {
        let b = float_for_comparison(interp, f, op, cell)?;
        return Ok(Some((Rc::clone(a), Rc::new(b))));
    }
    let complex_parts = |value: &Value| match value.kind() {
        ValueKind::Complex(re, im) => Some((re, im)),
        _ => None,
    };
    let complex = match other.kind() {
        ValueKind::PyInstance(_) => {
            coerce_subclass_backing(other, &[]).and_then(|backing| complex_parts(&backing))
        }
        _ => complex_parts(other),
    };
    if let Some((re, im)) = complex {
        if op.is_equality() && im == 0.0 {
            let b = float_for_comparison(interp, re, op, cell)?;
            return Ok(Some((Rc::clone(a), Rc::new(b))));
        }
        return Ok(None);
    }
    if !matches!(other.kind(), ValueKind::PyInstance(_)) || !is_rational(interp, other)? {
        return Ok(None);
    }
    // Compare a * denominator with the numerator, both exactly.
    let numerator = interp.get_attr(other, "numerator")?;
    let denominator = interp.get_attr(other, "denominator")?;
    let (Some(numerator), Some(denominator)) = (int_of(&numerator), int_of(&denominator)) else {
        return Err(type_error(
            "numerator and denominator of a Rational must be integers",
        ));
    };
    let scaled = if a.is_special() {
        Rc::clone(a)
    } else {
        Rc::new(Dec::finite(
            a.sign,
            (a.coeff() * denominator).to_string(),
            a.exp,
        ))
    };
    Ok(Some((scaled, Rc::new(Dec::from_bigint(&numerator)))))
}

/// `dec_richcompare`.
pub(super) fn richcmp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: CmpOp,
) -> Result<Value> {
    let (left, right) = args::operands("comparison", args)?;
    let Some(a) = dec_of(left) else {
        return Ok(Value::not_implemented());
    };
    let cell = current_cell()?;
    let Some((a, b)) = convert_for_comparison(interp, &a, right, op, &cell)? else {
        return Ok(Value::not_implemented());
    };
    if a.is_nan() || b.is_nan() {
        // sNaNs or op={le,lt,ge,gt} always signal.
        if a.is_snan() || b.is_snan() || !op.is_equality() {
            add_status(interp, &cell, INVALID_OPERATION)?;
        }
        // NaN comparison is unordered.
        return Ok(Value::bool_(op == CmpOp::Ne));
    }
    Ok(Value::bool_(op.holds(a.cmp(&b))))
}

/// `Decimal.__hash__`.
pub(super) fn hash(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    let dec = this(value)?;
    if dec.is_snan() {
        return Err(type_error("Cannot hash a signaling NaN value"));
    }
    if dec.is_nan() {
        return call(
            interp,
            Value::builtin_function("object.__hash__"),
            std::slice::from_ref(value),
        );
    }
    Ok(Value::int(dec.numeric_hash()))
}

// ── Conversions to other Python types ────────────────────────────────────────

fn integer_error(dec: &Dec) -> Option<PyError> {
    if dec.is_nan() {
        return Some(value_error("cannot convert NaN to integer"));
    }
    if dec.is_inf() {
        return Some(PyError::named(
            "OverflowError",
            "cannot convert Infinity to integer",
        ));
    }
    None
}

/// The integer nearest to `dec` under `rounding` (`__int__`, `__floor__`,
/// `__ceil__`, `__round__`).
pub(super) fn to_integer(dec: &Dec, rounding: Rounding) -> Result<Value> {
    if let Some(err) = integer_error(dec) {
        return Err(err);
    }
    if dec.exp > super::context::ALLOC_LIMIT {
        return Err(PyError::named("MemoryError", ""));
    }
    let rounded = if dec.exp >= 0 {
        dec.clone()
    } else {
        arith::rescale(dec, 0, rounding)
    };
    Ok(int_value(rounded.to_bigint()))
}

/// `Decimal.__float__`.
pub(super) fn to_float(dec: &Dec) -> Result<f64> {
    if dec.is_snan() {
        return Err(value_error("cannot convert signaling NaN to float"));
    }
    Ok(dec.to_f64())
}

/// `Decimal.__round__(ndigits=None)`.
pub(super) fn round(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let dec = this(receiver)?;
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error("__round__() takes no keyword arguments"));
    }
    match rest {
        [] => to_integer(&dec, Rounding::HalfEven),
        [ndigits] => {
            let Some(n) = int_of(&ndigits.value) else {
                return Err(type_error("optional arg must be an integer"));
            };
            let n = n.to_i64().ok_or_else(|| {
                PyError::named(
                    "OverflowError",
                    "Python int too large to convert to C ssize_t",
                )
            })?;
            let quantum = Dec::finite(false, "1", n.checked_neg().unwrap_or(i64::MAX));
            let cell = current_cell()?;
            let result = run(interp, &cell, |ctx| {
                arith::quantize(&dec, &quantum, ctx.rounding, ctx)
            })?;
            new_decimal(result)
        }
        _ => Err(type_error(format!(
            "function takes at most 1 argument ({} given)",
            rest.len()
        ))),
    }
}

/// `Decimal.as_tuple()`.
pub(super) fn as_tuple(interp: &mut Interpreter, dec: &Dec) -> Result<Value> {
    let digits: Vec<Value> = match dec.kind {
        Kind::Inf => vec![Value::int(0)],
        _ => dec
            .int
            .bytes()
            .map(|b| Value::int(i64::from(b - b'0')))
            .collect(),
    };
    let exponent = match dec.kind {
        Kind::Finite => Value::int(dec.exp),
        Kind::Inf => Value::string("F"),
        Kind::NaN => Value::string("n"),
        Kind::SNaN => Value::string("N"),
    };
    let tuple_class = registry()?.decimal_tuple.clone();
    call(
        interp,
        tuple_class,
        &[
            Value::int(i64::from(dec.sign)),
            Value::tuple(digits),
            exponent,
        ],
    )
}

/// `Decimal.as_integer_ratio()`.
pub(super) fn as_integer_ratio(dec: &Dec) -> Result<Value> {
    if dec.is_nan() {
        return Err(value_error("cannot convert NaN to integer ratio"));
    }
    if dec.is_inf() {
        return Err(PyError::named(
            "OverflowError",
            "cannot convert Infinity to integer ratio",
        ));
    }
    let (n, d) = dec.as_integer_ratio();
    Ok(Value::tuple(vec![int_value(n), int_value(d)]))
}

/// `str(dec)` under the current context's `capitals`.
pub(super) fn to_str(dec: &Dec) -> Result<String> {
    Ok(dec.to_string(false, current_cell()?.get().capitals))
}

// ── Formatting ───────────────────────────────────────────────────────────────

/// The largest width / precision `__format__` tries to honour.
const FORMAT_SIZE_LIMIT: u64 = 1 << 31;

fn invalid_format() -> PyError {
    value_error("invalid format string")
}

/// Read one `str` entry of a `localeconv()`-style mapping.
fn mapping_text(interp: &mut Interpreter, mapping: &Value, key: &str) -> Result<Option<String>> {
    let getter = interp.get_attr(mapping, "get")?;
    let value = call(interp, getter, &[Value::string(key)])?;
    if value.is_none() {
        return Ok(None);
    }
    match value.as_str() {
        Some(text) => Ok(Some(text.to_string())),
        // `PyUnicode_AsUTF8String` on a non-str.
        None => Err(type_error("bad argument type for built-in operation")),
    }
}

/// The group sizes of a C-style grouping string (`"\x03\x03"`), in
/// `localeconv()` list form.
fn grouping_from_chars(text: &str) -> Vec<i64> {
    let mut grouping: Vec<i64> = text.chars().map(|c| i64::from(c as u32)).collect();
    if grouping.is_empty() {
        return grouping;
    }
    if grouping.last() != Some(&format::CHAR_MAX) {
        // The last group size repeats.
        grouping.push(0);
    }
    grouping
}

/// `Decimal.__format__(format_spec, override=None)`.
pub(super) fn format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let dec = this(receiver)?;
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error("__format__() takes no keyword arguments"));
    }
    let (spec_value, overrides) = match rest {
        [spec] => (&spec.value, None),
        [spec, overrides] => (&spec.value, Some(&overrides.value)),
        [] => {
            return Err(type_error("function takes at least 1 argument (0 given)"));
        }
        _ => {
            return Err(type_error(format!(
                "function takes at most 2 arguments ({} given)",
                rest.len()
            )));
        }
    };
    let Some(spec_text) = str_of(spec_value) else {
        return Err(type_error("format arg must be str"));
    };
    let ctx = current_cell()?.get();
    let mut spec = match format::parse_spec(&spec_text) {
        Ok(spec) => spec,
        Err(format::SpecError::Invalid) => return Err(invalid_format()),
        Err(format::SpecError::Overflow) => {
            return Err(PyError::named(
                "OverflowError",
                "cannot fit 'int' into an index-sized integer",
            ));
        }
    };
    // A result this long cannot be allocated (libmpdec reports a malloc
    // error for it).
    if spec.minimumwidth as u64 > FORMAT_SIZE_LIMIT
        || spec.precision.is_some_and(|p| p as u64 > FORMAT_SIZE_LIMIT)
    {
        return Err(PyError::named("MemoryError", ""));
    }
    if spec.locale_aware {
        // The 'n' type takes its separators from the current locale.
        let locale = interp.load_module("locale")?;
        let localeconv = interp.get_attr(&locale, "localeconv")?;
        let conv = call(interp, localeconv, &[])?;
        if let Some(sep) = mapping_text(interp, &conv, "thousands_sep")? {
            spec.thousands_sep = sep;
        }
        if let Some(point) = mapping_text(interp, &conv, "decimal_point")? {
            spec.decimal_point = point;
        }
        let grouping = crate::builtin_modules::operator::getitem_value(
            interp,
            conv,
            Value::string("grouping"),
        )?;
        let sizes = match grouping.kind() {
            ValueKind::List(items) => items.clone(),
            ValueKind::Tuple(items) => items.to_vec(),
            _ => Vec::new(),
        };
        spec.grouping = sizes
            .iter()
            .filter_map(|v| int_of(v).and_then(|n| n.to_i64()))
            .collect();
    }
    // libmpdec only carries separators for `,` and `n` specifiers.
    let has_separators = spec.locale_aware || !spec.thousands_sep.is_empty();
    if let Some(overrides) = overrides {
        // Values for decimal_point, thousands_sep and grouping can be
        // explicitly specified in the override dict.  The feature is not
        // documented and is only used in CPython's test_decimal.
        if !matches!(overrides.kind(), ValueKind::Dict(_)) {
            return Err(type_error("optional argument must be a dict"));
        }
        let point = mapping_text(interp, overrides, "decimal_point")?;
        // `mpd_validate_lconv`: a 1..=4 byte decimal point and a separator
        // of at most 4 bytes.
        let point_len = match &point {
            Some(point) => point.len(),
            None if has_separators => spec.decimal_point.len(),
            None => 0,
        };
        if let Some(point) = point {
            spec.decimal_point = point;
        }
        if let Some(sep) = mapping_text(interp, overrides, "thousands_sep")? {
            spec.thousands_sep = sep;
        }
        if !(1..=4).contains(&point_len) || spec.thousands_sep.len() > 4 {
            return Err(value_error("invalid override dict"));
        }
        if let Some(grouping) = mapping_text(interp, overrides, "grouping")? {
            spec.grouping = grouping_from_chars(&grouping);
        }
    }
    format::format_dec(&dec, &mut spec, &ctx)
        .map(Value::string)
        .ok_or_else(invalid_format)
}

// ── Method plumbing ──────────────────────────────────────────────────────────

/// A method `m(self, context=None)` returning a decimal.
pub(super) fn method_unary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: Unary,
) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [context] = args::parse(["context"], 0, rest)?;
    let cell = context_or_current(context)?;
    let result = run(interp, &cell, |ctx| op(&a, ctx))?;
    new_decimal(result)
}

/// A method `m(self, other, context=None)` returning a decimal.
pub(super) fn method_binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: Binary,
) -> Result<Value> {
    let (a, b, cell) = binary_operands(args)?;
    let result = run(interp, &cell, |ctx| op(&a, &b, ctx))?;
    new_decimal(result)
}

/// The operands and context of a method `m(self, other, context=None)`.
pub(super) fn binary_operands(
    args: &[ExpandedCallArg],
) -> Result<(Rc<Dec>, Rc<Dec>, super::state::CtxCell)> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [other, context] = args::parse(["other", "context"], 1, rest)?;
    let cell = context_or_current(context)?;
    let b = convert_operand_raise(other.unwrap_or(receiver))?;
    Ok((a, b, cell))
}

/// The receiver and context of a method `m(self, context=None)`.
pub(super) fn unary_operands(args: &[ExpandedCallArg]) -> Result<(Rc<Dec>, Rc<Cell<Ctx>>)> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [context] = args::parse(["context"], 0, rest)?;
    Ok((a, context_or_current(context)?))
}

/// The receiver of a method without arguments.
pub(super) fn no_arg_receiver(name: &str, args: &[ExpandedCallArg]) -> Result<Rc<Dec>> {
    let (receiver, rest) = args::receiver(args)?;
    let dec = this_named(name, receiver)?;
    args::no_args(name, rest)?;
    Ok(dec)
}

/// `to_integral*(rounding=None, context=None)`.
pub(super) fn method_to_integral(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    exact: bool,
) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [rounding, context] = args::parse(["rounding", "context"], 0, rest)?;
    let cell = context_or_current(context)?;
    let rounding = match rounding.filter(|r| !r.is_none()) {
        Some(value) => rounding_of(value)?,
        None => cell.get().rounding,
    };
    let result = run(interp, &cell, |ctx| {
        if exact {
            arith::to_integral_exact(&a, rounding, ctx)
        } else {
            arith::to_integral_value(&a, rounding, ctx)
        }
    })?;
    new_decimal(result)
}

/// `quantize(exp, rounding=None, context=None)`.
pub(super) fn method_quantize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [exp, rounding, context] = args::parse(["exp", "rounding", "context"], 1, rest)?;
    let cell = context_or_current(context)?;
    let rounding = match rounding.filter(|r| !r.is_none()) {
        Some(value) => rounding_of(value)?,
        None => cell.get().rounding,
    };
    let b = convert_operand_raise(exp.unwrap_or(receiver))?;
    let result = run(interp, &cell, |ctx| arith::quantize(&a, &b, rounding, ctx))?;
    new_decimal(result)
}

/// `fma(other, third, context=None)`.
pub(super) fn method_fma(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let a = this(receiver)?;
    let [other, third, context] = args::parse(["other", "third", "context"], 2, rest)?;
    let cell = context_or_current(context)?;
    let b = convert_operand_raise(other.unwrap_or(receiver))?;
    let c = convert_operand_raise(third.unwrap_or(receiver))?;
    let result = run(interp, &cell, |ctx| arith::fma(&a, &b, &c, ctx))?;
    new_decimal(result)
}

/// A fresh real `dict` with the given items.
pub(super) fn make_dict(interp: &mut Interpreter, items: Vec<(Value, Value)>) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    let setter = interp.get_attr(&dict, "__setitem__")?;
    for (key, value) in items {
        call(interp, setter.clone(), &[key, value])?;
    }
    Ok(dict)
}
