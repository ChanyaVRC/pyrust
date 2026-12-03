// `decimal` module — 100% native-Rust Python 3.12 implementation (issues
// #2806, #3697); there is no Python-source injection.
//
// CPython 3.12's `decimal` is the C extension `_decimal` (libmpdec), with
// `Lib/_pydecimal.py` as a fallback.  This port keeps the *surface* of the C
// module — its namespace (no `__all__`, no private helpers), its `getargs`
// argument errors, `SignalDict` flag / trap views, and exceptions whose
// argument is the list of trapped conditions — and implements the arithmetic
// with the algorithms of `_pydecimal`, which produce the same correctly
// rounded results and the same flags as libmpdec:
//
//   * `decimal/number.rs` — the value model (sign, coefficient digits,
//     exponent), parsing, `str()`, exact `float` / `int` conversion, hashing.
//   * `decimal/context.rs` — precision, rounding, exponent limits and the
//     libmpdec status / trap bit sets.
//   * `decimal/arith.rs` — rounding (`fix`), `+ - * /`, division with
//     remainder, `quantize`, comparisons, `sqrt` and the remaining General
//     Decimal Arithmetic operations.
//   * `decimal/transcendental.rs` — correctly rounded `exp` / `ln` /
//     `log10`, and `power` evaluated the way libmpdec does it (binary
//     exponentiation for integer exponents, `exp(y * ln(x))` otherwise).
//   * `decimal/format.rs` — `__format__`.
//   * `decimal/state.rs`, `api.rs`, `context_api.rs`, `args.rs` — the
//     interpreter glue.
//
// Operations run on a private copy of the context and merge the recorded
// conditions afterwards, so one exception reports every trapped condition
// of the operation, as in C.  The current context is a
// `contextvars.ContextVar`, so threads, `contextvars.copy_context()` and
// asyncio tasks are isolated exactly like in CPython.
//
// Reference: <https://docs.python.org/3.12/library/decimal.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, PySet, Value, ValueKind};

#[path = "decimal/api.rs"]
mod api;
#[path = "decimal/args.rs"]
mod args;
#[path = "decimal/arith.rs"]
mod arith;
#[path = "decimal/bigint.rs"]
mod bigint;
#[path = "decimal/context.rs"]
mod context;
#[path = "decimal/context_api.rs"]
mod context_api;
#[path = "decimal/docs.rs"]
mod docs;
#[path = "decimal/format.rs"]
mod format;
#[path = "decimal/number.rs"]
mod number;
#[path = "decimal/state.rs"]
mod state;
#[cfg(test)]
#[path = "decimal/tests.rs"]
mod tests;
#[path = "decimal/transcendental.rs"]
mod transcendental;

use api::CmpOp;
use context::{Ctx, Rounding};
use context_api::Setting;
use number::Dec;
use state::{new_decimal, run};

/// CPython's module namespace order for the names this module binds.
const MODULE_ORDER: &[&str] = &[
    "getcontext",
    "setcontext",
    "localcontext",
    "Decimal",
    "Context",
    "DecimalTuple",
    "DecimalException",
    "Clamped",
    "Rounded",
    "Inexact",
    "Subnormal",
    "Underflow",
    "Overflow",
    "DivisionByZero",
    "FloatOperation",
    "InvalidOperation",
    "ConversionSyntax",
    "DivisionImpossible",
    "DivisionUndefined",
    "InvalidContext",
    "DefaultContext",
    "HAVE_CONTEXTVAR",
    "HAVE_THREADS",
    "BasicContext",
    "ExtendedContext",
    "MAX_PREC",
    "MAX_EMAX",
    "MIN_EMIN",
    "MIN_ETINY",
    "ROUND_UP",
    "ROUND_DOWN",
    "ROUND_CEILING",
    "ROUND_FLOOR",
    "ROUND_HALF_UP",
    "ROUND_HALF_DOWN",
    "ROUND_HALF_EVEN",
    "ROUND_05UP",
    "__version__",
    "__libmpdec_version__",
];

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    match module.borrow().attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("decimal: missing class {name}"))),
    }
}

/// `pow(v, w, z)` through `Decimal`'s ternary `nb_power` slot (the builtin
/// `pow` calls this once a modulus is given); see [`api::ternary_pow`].
pub(crate) fn ternary_pow(
    interp: &mut Interpreter,
    v: &Value,
    w: &Value,
    z: &Value,
) -> Option<Result<Value>> {
    api::ternary_pow(interp, v, w, z)
}

/// Post-import hook: give the classes their C type identity, build
/// `DecimalTuple`, the template contexts and the context variable, register
/// `Decimal` as a `numbers.Number` and restore CPython's namespace order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let decimal = module_class(module, "Decimal")?;
    let context = module_class(module, "Context")?;
    let signal_dict = module_class(module, "SignalDict")?;
    let signal_dict_mixin = module_class(module, "SignalDictMixin")?;
    let manager = module_class(module, "ContextManager")?;
    for (class, tp_name) in [
        (&decimal, "decimal.Decimal"),
        (&context, "decimal.Context"),
        (&manager, "decimal.ContextManager"),
    ] {
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        // The C types have no instance `__dict__` (Python subclasses do).
        class.slots = Some(Default::default());
        if tp_name == "decimal.ContextManager" {
            class.non_subclassable_name = Some(tp_name);
        }
        class.bump_mutation_version();
    }
    {
        let mut class = decimal.borrow_mut();
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::DECIMAL_DOC));
    }
    {
        let mut class = context.borrow_mut();
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::CONTEXT_DOC));
    }

    // `SignalDict` is a `collections.abc.MutableMapping` (CPython builds it
    // as `type('SignalDict', (SignalDictMixin, MutableMapping), {})`).
    let collections_abc = interp.load_module("collections.abc")?;
    let mutable_mapping = interp.get_attr(&collections_abc, "MutableMapping")?;
    let abc = interp.load_module("abc")?;
    let abc_meta = interp.get_attr(&abc, "ABCMeta")?;
    if let (ValueKind::PyClass(mutable_mapping), ValueKind::PyClass(abc_meta)) =
        (mutable_mapping.kind(), abc_meta.kind())
    {
        {
            let mut mixin = signal_dict_mixin.borrow_mut();
            mixin.attrs.insert("__hash__".to_string(), Value::none());
            mixin.slots = Some(Default::default());
            mixin.bump_mutation_version();
        }
        link_class_bases(
            &signal_dict,
            vec![Rc::clone(&signal_dict_mixin), Rc::clone(mutable_mapping)],
        );
        let mut class = signal_dict.borrow_mut();
        class.metatype = Some(Rc::clone(abc_meta));
        // The C module calls `type('SignalDict', bases, {})`, so the class
        // picks up the `__module__` of the frame that imported `_decimal`.
        class
            .attrs
            .insert("__module__".to_string(), Value::string("abc"));
        class.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        class.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        class.attrs.insert("__hash__".to_string(), Value::none());
        class.bump_mutation_version();
    }

    // DecimalTuple = namedtuple('DecimalTuple', 'sign digits exponent',
    //                           module='decimal')
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let decimal_tuple = interp.call_function_expanded(
        namedtuple,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string("DecimalTuple"),
            },
            ExpandedCallArg {
                name: None,
                value: Value::string("sign digits exponent"),
            },
            ExpandedCallArg {
                name: Some("module".to_string()),
                value: Value::string("decimal"),
            },
        ],
    )?;

    // The current context is a context variable.
    let contextvars = interp.load_module("contextvars")?;
    let context_var_class = interp.get_attr(&contextvars, "ContextVar")?;
    let context_var = state::call(
        interp,
        context_var_class,
        &[Value::string("decimal_context")],
    )?;

    let exception = |name: &str| -> Result<Value> {
        module
            .borrow()
            .attrs
            .get(name)
            .cloned()
            .ok_or_else(|| PyError::runtime(format!("decimal: missing {name}")))
    };
    let signals = context::SIGNALS
        .iter()
        .map(|(name, _)| exception(name))
        .collect::<Result<Vec<_>>>()?;
    let conditions = context::CONDITIONS
        .iter()
        .map(|(name, _)| exception(name))
        .collect::<Result<Vec<_>>>()?;

    let default_context = state::new_context_in(&context, Ctx::default_context())?;
    let basic_context = state::new_context_in(&context, Ctx::basic_context())?;
    let extended_context = state::new_context_in(&context, Ctx::extended_context())?;
    state::install_registry(state::Registry {
        decimal: Rc::clone(&decimal),
        context,
        signal_dict,
        manager,
        decimal_tuple: decimal_tuple.clone(),
        signals,
        conditions,
        default_context: default_context.clone(),
        basic_context: basic_context.clone(),
        extended_context: extended_context.clone(),
        context_var,
    });

    // numbers.Number.register(Decimal)
    let numbers = interp.load_module("numbers")?;
    let number = interp.get_attr(&numbers, "Number")?;
    let register = interp.get_attr(&number, "register")?;
    state::call(interp, register, &[Value::py_class(decimal)])?;

    let mut module = module.borrow_mut();
    // The helper types are not part of the C module's namespace.
    module.attrs.shift_remove("SignalDict");
    module.attrs.shift_remove("SignalDictMixin");
    module.attrs.shift_remove("ContextManager");
    for (name, value) in [
        ("DecimalTuple", decimal_tuple),
        ("DefaultContext", default_context),
        ("BasicContext", basic_context),
        ("ExtendedContext", extended_context),
    ] {
        module.attrs.insert(name.to_string(), value);
    }
    for name in MODULE_ORDER {
        if let Some(value) = module.attrs.shift_remove(*name) {
            module.attrs.insert((*name).to_string(), value);
        }
    }
    Ok(())
}

// ── Small adapters used by the method table ──────────────────────────────────

fn decimal_bool(
    name: &str,
    args: &[ExpandedCallArg],
    test: impl FnOnce(&Dec) -> bool,
) -> Result<Value> {
    let dec = api::no_arg_receiver(name, args)?;
    Ok(Value::bool_(test(&dec)))
}

fn context_bool(
    qualname: &str,
    args: &[ExpandedCallArg],
    test: impl FnOnce(&Dec, &Ctx) -> bool,
) -> Result<Value> {
    let (cell, a) = context_api::operand1(qualname, args)?;
    Ok(Value::bool_(test(&a, &cell.get())))
}

/// `-1`, `0` or `1` as a `Decimal`.
fn ordering_decimal(c: i32) -> Result<Value> {
    new_decimal(Dec::from_i64(i64::from(c)))
}

/// Assigning to a read-only `Decimal` getset.
fn readonly_attribute(name: &str) -> PyError {
    PyError::attribute_error(
        format!("attribute '{name}' of 'decimal.Decimal' objects is not writable"),
        None,
        None,
    )
}

fn rounding_names() -> [(&'static str, Value); 8] {
    Rounding::ALL.map(|r| (r.name(), Value::string(r.name())))
}

fn context_getter(args: &[ExpandedCallArg], setting: Setting) -> Result<Value> {
    let (receiver, _) = args::receiver(args)?;
    context_api::get_setting(receiver, setting)
}

fn context_setter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    setting: Setting,
) -> Result<Value> {
    let [receiver, value] = args else {
        return Err(args::type_error("context attributes cannot be deleted"));
    };
    let cell = context_api::ctx_receiver(&receiver.value)?;
    context_api::set_setting(interp, &cell, setting, &value.value, false)?;
    Ok(Value::none())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "HAVE_CONTEXTVAR" => Value::bool_(true),
        "HAVE_THREADS" => Value::bool_(true),
        "MAX_PREC" => Value::int(context::MAX_PREC),
        "MAX_EMAX" => Value::int(context::MAX_EMAX),
        "MIN_EMIN" => Value::int(context::MIN_EMIN),
        "MIN_ETINY" => Value::int(context::MIN_ETINY),
        "ROUND_UP" => rounding_names()[6].1.clone(),
        "ROUND_DOWN" => rounding_names()[1].1.clone(),
        "ROUND_CEILING" => rounding_names()[0].1.clone(),
        "ROUND_FLOOR" => rounding_names()[2].1.clone(),
        "ROUND_HALF_UP" => rounding_names()[5].1.clone(),
        "ROUND_HALF_DOWN" => rounding_names()[3].1.clone(),
        "ROUND_HALF_EVEN" => rounding_names()[4].1.clone(),
        "ROUND_05UP" => rounding_names()[7].1.clone(),
        "__version__" => Value::string("1.70"),
        "__libmpdec_version__" => Value::string("2.5.1"),
    }

    exception DecimalException(ArithmeticError);
    exception Clamped(DecimalException);
    exception Rounded(DecimalException);
    exception Inexact(DecimalException);
    exception Subnormal(DecimalException);
    exception Underflow(Inexact, Rounded, Subnormal);
    exception Overflow(Inexact, Rounded);
    exception DivisionByZero(DecimalException, ZeroDivisionError);
    exception FloatOperation(DecimalException, TypeError);
    exception InvalidOperation(DecimalException);
    exception ConversionSyntax(InvalidOperation);
    exception DivisionImpossible(InvalidOperation);
    exception DivisionUndefined(InvalidOperation, ZeroDivisionError);
    exception InvalidContext(InvalidOperation);

    /// Get the current default context.
    fn getcontext(args) -> Result<Value> {
        let _ = _interp;
        context_api::getcontext(args)
    }

    /// Set a new default context.
    fn setcontext(args) -> Result<Value> {
        let _ = _interp;
        context_api::setcontext(args)
    }

    /// Return a context manager that will set the default context to a copy
    /// of ctx on entry to the with-statement and restore the previous
    /// default context when exiting the with-statement.
    fn localcontext(args) -> Result<Value> {
        context_api::localcontext(_interp, args)
    }

    class Decimal {
        fn __new__(args) -> Result<Value> {
            api::decimal_new(_interp, args)
        }

        #[classmethod]
        fn from_float(args) -> Result<Value> {
            api::decimal_from_float(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("__repr__", args)?;
            Ok(Value::string(format!("Decimal('{}')", api::to_str(&dec)?)))
        }

        fn __str__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("__str__", args)?;
            Ok(Value::string(api::to_str(&dec)?))
        }

        fn __hash__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("__hash__", rest)?;
            api::hash(_interp, receiver)
        }

        fn __lt__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Le)
        }

        fn __eq__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Ne)
        }

        fn __gt__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            api::richcmp(_interp, args, CmpOp::Ge)
        }

        fn __add__(args) -> Result<Value> {
            api::binop(_interp, args, "__add__", arith::add, false)
        }

        fn __radd__(args) -> Result<Value> {
            api::binop(_interp, args, "__radd__", arith::add, true)
        }

        fn __sub__(args) -> Result<Value> {
            api::binop(_interp, args, "__sub__", arith::sub, false)
        }

        fn __rsub__(args) -> Result<Value> {
            api::binop(_interp, args, "__rsub__", arith::sub, true)
        }

        fn __mul__(args) -> Result<Value> {
            api::binop(_interp, args, "__mul__", arith::mul, false)
        }

        fn __rmul__(args) -> Result<Value> {
            api::binop(_interp, args, "__rmul__", arith::mul, true)
        }

        fn __mod__(args) -> Result<Value> {
            api::binop(_interp, args, "__mod__", arith::rem, false)
        }

        fn __rmod__(args) -> Result<Value> {
            api::binop(_interp, args, "__rmod__", arith::rem, true)
        }

        fn __divmod__(args) -> Result<Value> {
            api::divmod_op(_interp, args, false)
        }

        fn __rdivmod__(args) -> Result<Value> {
            api::divmod_op(_interp, args, true)
        }

        fn __pow__(args) -> Result<Value> {
            api::pow_op(_interp, args, false)
        }

        fn __rpow__(args) -> Result<Value> {
            api::pow_op(_interp, args, true)
        }

        fn __neg__(args) -> Result<Value> {
            api::unary_op(_interp, args, "__neg__", arith::minus)
        }

        fn __pos__(args) -> Result<Value> {
            api::unary_op(_interp, args, "__pos__", arith::plus)
        }

        fn __abs__(args) -> Result<Value> {
            api::unary_op(_interp, args, "__abs__", arith::abs)
        }

        fn __bool__(args) -> Result<Value> {
            decimal_bool("__bool__", args, |d| !d.is_zero())
        }

        fn __int__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("__int__", args)?;
            api::to_integer(&dec, Rounding::Down)
        }

        fn __float__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("__float__", args)?;
            Ok(Value::float(api::to_float(&dec)?))
        }

        fn __floordiv__(args) -> Result<Value> {
            api::binop(_interp, args, "__floordiv__", arith::floor_div, false)
        }

        fn __rfloordiv__(args) -> Result<Value> {
            api::binop(_interp, args, "__rfloordiv__", arith::floor_div, true)
        }

        fn __truediv__(args) -> Result<Value> {
            api::binop(_interp, args, "__truediv__", arith::div, false)
        }

        fn __rtruediv__(args) -> Result<Value> {
            api::binop(_interp, args, "__rtruediv__", arith::div, true)
        }

        fn exp(args) -> Result<Value> {
            api::method_unary(_interp, args, transcendental::exp)
        }

        fn ln(args) -> Result<Value> {
            api::method_unary(_interp, args, transcendental::ln)
        }

        fn log10(args) -> Result<Value> {
            api::method_unary(_interp, args, transcendental::log10)
        }

        fn next_minus(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::next_minus)
        }

        fn next_plus(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::next_plus)
        }

        fn normalize(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::normalize)
        }

        fn to_integral(args) -> Result<Value> {
            api::method_to_integral(_interp, args, false)
        }

        fn to_integral_exact(args) -> Result<Value> {
            api::method_to_integral(_interp, args, true)
        }

        fn to_integral_value(args) -> Result<Value> {
            api::method_to_integral(_interp, args, false)
        }

        fn sqrt(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::sqrt)
        }

        fn compare(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::compare)
        }

        fn compare_signal(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::compare_signal)
        }

        fn max(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::max)
        }

        fn max_mag(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::max_mag)
        }

        fn min(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::min)
        }

        fn min_mag(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::min_mag)
        }

        fn next_toward(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::next_toward)
        }

        fn quantize(args) -> Result<Value> {
            api::method_quantize(_interp, args)
        }

        fn remainder_near(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::remainder_near)
        }

        fn fma(args) -> Result<Value> {
            api::method_fma(_interp, args)
        }

        fn is_canonical(args) -> Result<Value> {
            decimal_bool("Decimal.is_canonical", args, |_| true)
        }

        fn is_finite(args) -> Result<Value> {
            decimal_bool("Decimal.is_finite", args, Dec::is_finite)
        }

        fn is_infinite(args) -> Result<Value> {
            decimal_bool("Decimal.is_infinite", args, Dec::is_inf)
        }

        fn is_nan(args) -> Result<Value> {
            decimal_bool("Decimal.is_nan", args, Dec::is_nan)
        }

        fn is_qnan(args) -> Result<Value> {
            decimal_bool("Decimal.is_qnan", args, Dec::is_qnan)
        }

        fn is_snan(args) -> Result<Value> {
            decimal_bool("Decimal.is_snan", args, Dec::is_snan)
        }

        fn is_signed(args) -> Result<Value> {
            decimal_bool("Decimal.is_signed", args, |d| d.sign)
        }

        fn is_zero(args) -> Result<Value> {
            decimal_bool("Decimal.is_zero", args, Dec::is_zero)
        }

        fn is_normal(args) -> Result<Value> {
            let (dec, cell) = api::unary_operands(args)?;
            Ok(Value::bool_(arith::is_normal(&dec, &cell.get())))
        }

        fn is_subnormal(args) -> Result<Value> {
            let (dec, cell) = api::unary_operands(args)?;
            Ok(Value::bool_(arith::is_subnormal(&dec, &cell.get())))
        }

        fn adjusted(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.adjusted", args)?;
            Ok(Value::int(dec.adjusted()))
        }

        fn canonical(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Decimal.canonical", rest)?;
            api::this(receiver)?;
            Ok(receiver.clone())
        }

        fn conjugate(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Decimal.conjugate", rest)?;
            api::this(receiver)?;
            Ok(receiver.clone())
        }

        fn radix(args) -> Result<Value> {
            api::no_arg_receiver("Decimal.radix", args)?;
            new_decimal(Dec::from_i64(10))
        }

        fn copy_abs(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.copy_abs", args)?;
            new_decimal(dec.copy_abs())
        }

        fn copy_negate(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.copy_negate", args)?;
            new_decimal(dec.copy_negate())
        }

        fn logb(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::logb)
        }

        fn logical_invert(args) -> Result<Value> {
            api::method_unary(_interp, args, arith::logical_invert)
        }

        fn number_class(args) -> Result<Value> {
            let (dec, cell) = api::unary_operands(args)?;
            Ok(Value::string(arith::number_class(&dec, &cell.get())))
        }

        fn to_eng_string(args) -> Result<Value> {
            let (dec, cell) = api::unary_operands(args)?;
            Ok(Value::string(dec.to_string(true, cell.get().capitals)))
        }

        fn compare_total(args) -> Result<Value> {
            let (a, b, _) = api::binary_operands(args)?;
            ordering_decimal(arith::compare_total(&a, &b))
        }

        fn compare_total_mag(args) -> Result<Value> {
            let (a, b, _) = api::binary_operands(args)?;
            ordering_decimal(arith::compare_total_mag(&a, &b))
        }

        fn copy_sign(args) -> Result<Value> {
            let (a, b, _) = api::binary_operands(args)?;
            new_decimal(a.with_sign(b.sign))
        }

        fn same_quantum(args) -> Result<Value> {
            let (a, b, _) = api::binary_operands(args)?;
            Ok(Value::bool_(arith::same_quantum(&a, &b)))
        }

        fn logical_and(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::logical_and)
        }

        fn logical_or(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::logical_or)
        }

        fn logical_xor(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::logical_xor)
        }

        fn rotate(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::rotate)
        }

        fn scaleb(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::scaleb)
        }

        fn shift(args) -> Result<Value> {
            api::method_binary(_interp, args, arith::shift)
        }

        fn as_tuple(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.as_tuple", args)?;
            api::as_tuple(_interp, &dec)
        }

        fn as_integer_ratio(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.as_integer_ratio", args)?;
            api::as_integer_ratio(&dec)
        }

        fn __copy__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Decimal.__copy__", rest)?;
            api::this(receiver)?;
            Ok(receiver.clone())
        }

        fn __deepcopy__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::one_arg("Decimal.__deepcopy__", rest)?;
            api::this(receiver)?;
            Ok(receiver.clone())
        }

        fn __format__(args) -> Result<Value> {
            api::format(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Decimal.__reduce__", rest)?;
            let dec = api::this(receiver)?;
            let class = _interp.get_attr(receiver, "__class__")?;
            Ok(Value::tuple(vec![
                class,
                Value::tuple(vec![Value::string(api::to_str(&dec)?)]),
            ]))
        }

        fn __round__(args) -> Result<Value> {
            api::round(_interp, args)
        }

        fn __ceil__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.__ceil__", args)?;
            api::to_integer(&dec, Rounding::Ceiling)
        }

        fn __floor__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.__floor__", args)?;
            api::to_integer(&dec, Rounding::Floor)
        }

        fn __trunc__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.__trunc__", args)?;
            api::to_integer(&dec, Rounding::Down)
        }

        fn __complex__(args) -> Result<Value> {
            let dec = api::no_arg_receiver("Decimal.__complex__", args)?;
            Ok(Value::complex(api::to_float(&dec)?, 0.0))
        }

        #[getter]
        fn real(args) -> Result<Value> {
            let (receiver, _) = args::receiver(args)?;
            api::this(receiver)?;
            Ok(receiver.clone())
        }

        #[setter("real")]
        fn set_real(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(readonly_attribute("real"))
        }

        #[getter]
        fn imag(args) -> Result<Value> {
            let (receiver, _) = args::receiver(args)?;
            api::this(receiver)?;
            new_decimal(Dec::zero())
        }

        #[setter("imag")]
        fn set_imag(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(readonly_attribute("imag"))
        }
    }

    class Context {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            context_api::context_new(args)
        }

        fn __init__(args) -> Result<Value> {
            context_api::context_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            let (receiver, _) = args::receiver(args)?;
            context_api::repr(receiver)
        }

        fn abs(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.abs", arith::abs)
        }

        fn exp(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.exp", transcendental::exp)
        }

        fn ln(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.ln", transcendental::ln)
        }

        fn log10(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.log10", transcendental::log10)
        }

        fn minus(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.minus", arith::minus)
        }

        fn next_minus(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.next_minus", arith::next_minus)
        }

        fn next_plus(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.next_plus", arith::next_plus)
        }

        fn normalize(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.normalize", arith::normalize)
        }

        fn plus(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.plus", arith::plus)
        }

        fn to_integral(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.to_integral", |a, ctx| {
                arith::to_integral_value(a, ctx.rounding, ctx)
            })
        }

        fn to_integral_exact(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.to_integral_exact", |a, ctx| {
                arith::to_integral_exact(a, ctx.rounding, ctx)
            })
        }

        fn to_integral_value(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.to_integral_value", |a, ctx| {
                arith::to_integral_value(a, ctx.rounding, ctx)
            })
        }

        fn sqrt(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.sqrt", arith::sqrt)
        }

        fn add(args) -> Result<Value> {
            context_api::binary(_interp, args, "add", arith::add)
        }

        fn compare(args) -> Result<Value> {
            context_api::binary(_interp, args, "compare", arith::compare)
        }

        fn compare_signal(args) -> Result<Value> {
            context_api::binary(_interp, args, "compare_signal", arith::compare_signal)
        }

        fn divide(args) -> Result<Value> {
            context_api::binary(_interp, args, "divide", arith::div)
        }

        fn divide_int(args) -> Result<Value> {
            context_api::binary(_interp, args, "divide_int", arith::floor_div)
        }

        fn divmod(args) -> Result<Value> {
            let (cell, a, b) = context_api::operand2("divmod", args)?;
            let (q, r) = run(_interp, &cell, |ctx| arith::divmod(&a, &b, ctx))?;
            Ok(Value::tuple(vec![new_decimal(q)?, new_decimal(r)?]))
        }

        fn max(args) -> Result<Value> {
            context_api::binary(_interp, args, "max", arith::max)
        }

        fn max_mag(args) -> Result<Value> {
            context_api::binary(_interp, args, "max_mag", arith::max_mag)
        }

        fn min(args) -> Result<Value> {
            context_api::binary(_interp, args, "min", arith::min)
        }

        fn min_mag(args) -> Result<Value> {
            context_api::binary(_interp, args, "min_mag", arith::min_mag)
        }

        fn multiply(args) -> Result<Value> {
            context_api::binary(_interp, args, "multiply", arith::mul)
        }

        fn next_toward(args) -> Result<Value> {
            context_api::binary(_interp, args, "next_toward", arith::next_toward)
        }

        fn quantize(args) -> Result<Value> {
            context_api::binary(_interp, args, "quantize", |a, b, ctx| {
                arith::quantize(a, b, ctx.rounding, ctx)
            })
        }

        fn remainder(args) -> Result<Value> {
            context_api::binary(_interp, args, "remainder", arith::rem)
        }

        fn remainder_near(args) -> Result<Value> {
            context_api::binary(_interp, args, "remainder_near", arith::remainder_near)
        }

        fn subtract(args) -> Result<Value> {
            context_api::binary(_interp, args, "subtract", arith::sub)
        }

        fn power(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            let cell = context_api::ctx_receiver(receiver)?;
            let [a, b, modulo] = args::parse(["a", "b", "modulo"], 2, rest)?;
            let a = state::convert_operand_raise(a.unwrap_or(receiver))?;
            let b = state::convert_operand_raise(b.unwrap_or(receiver))?;
            let modulo = match modulo.filter(|m| !m.is_none()) {
                Some(m) => Some(state::convert_operand_raise(m)?),
                None => None,
            };
            let result = run(_interp, &cell, |ctx| match &modulo {
                Some(m) => transcendental::power_modulo(&a, &b, m, ctx),
                None => transcendental::power(&a, &b, ctx),
            })?;
            new_decimal(result)
        }

        fn fma(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            let cell = context_api::ctx_receiver(receiver)?;
            let [a, b, c] = args::exact("fma", rest)?;
            let a = state::convert_operand_raise(a)?;
            let b = state::convert_operand_raise(b)?;
            let c = state::convert_operand_raise(c)?;
            let result = run(_interp, &cell, |ctx| arith::fma(&a, &b, &c, ctx))?;
            new_decimal(result)
        }

        fn Etiny(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.Etiny", rest)?;
            Ok(Value::int(context_api::ctx_receiver(receiver)?.get().etiny()))
        }

        fn Etop(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.Etop", rest)?;
            Ok(Value::int(context_api::ctx_receiver(receiver)?.get().etop()))
        }

        fn radix(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.radix", rest)?;
            context_api::ctx_receiver(receiver)?;
            new_decimal(Dec::from_i64(10))
        }

        fn is_canonical(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            context_api::ctx_receiver(receiver)?;
            let value = args::one_arg("Context.is_canonical", rest)?;
            if state::dec_of(value).is_none() {
                return Err(args::type_error("argument must be a Decimal"));
            }
            Ok(Value::bool_(true))
        }

        fn is_finite(args) -> Result<Value> {
            context_bool("Context.is_finite", args, |d, _| d.is_finite())
        }

        fn is_infinite(args) -> Result<Value> {
            context_bool("Context.is_infinite", args, |d, _| d.is_inf())
        }

        fn is_nan(args) -> Result<Value> {
            context_bool("Context.is_nan", args, |d, _| d.is_nan())
        }

        fn is_normal(args) -> Result<Value> {
            context_bool("Context.is_normal", args, arith::is_normal)
        }

        fn is_qnan(args) -> Result<Value> {
            context_bool("Context.is_qnan", args, |d, _| d.is_qnan())
        }

        fn is_signed(args) -> Result<Value> {
            context_bool("Context.is_signed", args, |d, _| d.sign)
        }

        fn is_snan(args) -> Result<Value> {
            context_bool("Context.is_snan", args, |d, _| d.is_snan())
        }

        fn is_subnormal(args) -> Result<Value> {
            context_bool("Context.is_subnormal", args, arith::is_subnormal)
        }

        fn is_zero(args) -> Result<Value> {
            context_bool("Context.is_zero", args, |d, _| d.is_zero())
        }

        fn _apply(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context._apply", arith::fix)
        }

        fn canonical(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            context_api::ctx_receiver(receiver)?;
            let value = args::one_arg("Context.canonical", rest)?;
            if state::dec_of(value).is_none() {
                return Err(args::type_error("argument must be a Decimal"));
            }
            Ok(value.clone())
        }

        fn copy_abs(args) -> Result<Value> {
            let (_, a) = context_api::operand1("Context.copy_abs", args)?;
            new_decimal(a.copy_abs())
        }

        fn copy_decimal(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            context_api::ctx_receiver(receiver)?;
            let value = args::one_arg("Context.copy_decimal", rest)?;
            // `CONVERT_OP_RAISE`: a `Decimal` (or subclass) is returned
            // as it is, an `int` is converted.
            if state::dec_of(value).is_some() {
                return Ok(value.clone());
            }
            let a = state::convert_operand_raise(value)?;
            new_decimal((*a).clone())
        }

        fn copy_negate(args) -> Result<Value> {
            let (_, a) = context_api::operand1("Context.copy_negate", args)?;
            new_decimal(a.copy_negate())
        }

        fn logb(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.logb", arith::logb)
        }

        fn logical_invert(args) -> Result<Value> {
            context_api::unary(_interp, args, "Context.logical_invert", arith::logical_invert)
        }

        fn number_class(args) -> Result<Value> {
            let (cell, a) = context_api::operand1("Context.number_class", args)?;
            Ok(Value::string(arith::number_class(&a, &cell.get())))
        }

        fn to_sci_string(args) -> Result<Value> {
            let (cell, a) = context_api::operand1("Context.to_sci_string", args)?;
            Ok(Value::string(a.to_string(false, cell.get().capitals)))
        }

        fn to_eng_string(args) -> Result<Value> {
            let (cell, a) = context_api::operand1("Context.to_eng_string", args)?;
            Ok(Value::string(a.to_string(true, cell.get().capitals)))
        }

        fn compare_total(args) -> Result<Value> {
            let (_, a, b) = context_api::operand2("compare_total", args)?;
            ordering_decimal(arith::compare_total(&a, &b))
        }

        fn compare_total_mag(args) -> Result<Value> {
            let (_, a, b) = context_api::operand2("compare_total_mag", args)?;
            ordering_decimal(arith::compare_total_mag(&a, &b))
        }

        fn copy_sign(args) -> Result<Value> {
            let (_, a, b) = context_api::operand2("copy_sign", args)?;
            new_decimal(a.with_sign(b.sign))
        }

        fn logical_and(args) -> Result<Value> {
            context_api::binary(_interp, args, "logical_and", arith::logical_and)
        }

        fn logical_or(args) -> Result<Value> {
            context_api::binary(_interp, args, "logical_or", arith::logical_or)
        }

        fn logical_xor(args) -> Result<Value> {
            context_api::binary(_interp, args, "logical_xor", arith::logical_xor)
        }

        fn rotate(args) -> Result<Value> {
            context_api::binary(_interp, args, "rotate", arith::rotate)
        }

        fn same_quantum(args) -> Result<Value> {
            let (_, a, b) = context_api::operand2("same_quantum", args)?;
            Ok(Value::bool_(arith::same_quantum(&a, &b)))
        }

        fn scaleb(args) -> Result<Value> {
            context_api::binary(_interp, args, "scaleb", arith::scaleb)
        }

        fn shift(args) -> Result<Value> {
            context_api::binary(_interp, args, "shift", arith::shift)
        }

        fn clear_flags(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.clear_flags", rest)?;
            let cell = context_api::ctx_receiver(receiver)?;
            let mut ctx = cell.get();
            ctx.status = 0;
            cell.set(ctx);
            Ok(Value::none())
        }

        fn clear_traps(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.clear_traps", rest)?;
            let cell = context_api::ctx_receiver(receiver)?;
            let mut ctx = cell.get();
            ctx.traps = 0;
            cell.set(ctx);
            Ok(Value::none())
        }

        // `context_setattro`: no attribute of a context can be deleted.
        fn __delattr__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(PyError::attribute_error(
                "context attributes cannot be deleted",
                None,
                None,
            ))
        }

        fn __copy__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.__copy__", rest)?;
            context_api::context_copy(receiver)
        }

        fn __reduce__(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.__reduce__", rest)?;
            context_api::reduce(_interp, receiver)
        }

        fn copy(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            args::no_args("Context.copy", rest)?;
            context_api::context_copy(receiver)
        }

        fn create_decimal(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            let cell = context_api::ctx_receiver(receiver)?;
            if rest.iter().any(|a| a.name.is_some()) {
                return Err(args::type_error(
                    "create_decimal() takes no keyword arguments",
                ));
            }
            match rest {
                [] => new_decimal(Dec::zero()),
                [value] => new_decimal(api::from_object(_interp, &value.value, &cell)?),
                _ => Err(args::type_error(format!(
                    "function takes at most 1 argument ({} given)",
                    rest.len()
                ))),
            }
        }

        fn create_decimal_from_float(args) -> Result<Value> {
            let (receiver, rest) = args::receiver(args)?;
            let cell = context_api::ctx_receiver(receiver)?;
            let value = args::one_arg("Context.create_decimal_from_float", rest)?;
            let dec = api::float_exact(value)?;
            new_decimal(run(_interp, &cell, |ctx| arith::fix(&dec, ctx))?)
        }

        #[getter]
        fn prec(args) -> Result<Value> {
            context_getter(args, Setting::Prec)
        }

        #[setter("prec")]
        fn set_prec(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Prec)
        }

        #[getter]
        fn Emax(args) -> Result<Value> {
            context_getter(args, Setting::Emax)
        }

        #[setter("Emax")]
        fn set_emax(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Emax)
        }

        #[getter]
        fn Emin(args) -> Result<Value> {
            context_getter(args, Setting::Emin)
        }

        #[setter("Emin")]
        fn set_emin(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Emin)
        }

        #[getter]
        fn rounding(args) -> Result<Value> {
            context_getter(args, Setting::Rounding)
        }

        #[setter("rounding")]
        fn set_rounding(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Rounding)
        }

        #[getter]
        fn capitals(args) -> Result<Value> {
            context_getter(args, Setting::Capitals)
        }

        #[setter("capitals")]
        fn set_capitals(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Capitals)
        }

        #[getter]
        fn clamp(args) -> Result<Value> {
            context_getter(args, Setting::Clamp)
        }

        #[setter("clamp")]
        fn set_clamp(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Clamp)
        }

        #[getter]
        fn flags(args) -> Result<Value> {
            context_getter(args, Setting::Flags)
        }

        #[setter("flags")]
        fn set_flags(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Flags)
        }

        #[getter]
        fn traps(args) -> Result<Value> {
            context_getter(args, Setting::Traps)
        }

        #[setter("traps")]
        fn set_traps(args) -> Result<Value> {
            context_setter(_interp, args, Setting::Traps)
        }
    }

    // `Context.flags` / `Context.traps`: a mutable mapping from the nine
    // signal classes to booleans, backed by the context's bit sets.
    // `type('SignalDict', (SignalDictMixin, MutableMapping), {})`: the type
    // has no `__getstate__` support for its C state, so copying or pickling
    // an instance fails.
    class SignalDict {
        fn __reduce_ex__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(args::type_error("cannot pickle 'SignalDict' object"))
        }
    }

    class SignalDictMixin {
        fn __getitem__(args) -> Result<Value> {
            let _ = _interp;
            context_api::signal_dict_getitem(args)
        }

        fn __setitem__(args) -> Result<Value> {
            context_api::signal_dict_setitem(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            let _ = _interp;
            context_api::signal_dict_delitem(args)
        }

        fn __len__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::int(context::SIGNALS.len() as i64))
        }

        fn __iter__(args) -> Result<Value> {
            context_api::signal_dict_iter(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            context_api::signal_dict_repr(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            context_api::signal_dict_richcmp(_interp, args, false)
        }

        fn __ne__(args) -> Result<Value> {
            context_api::signal_dict_richcmp(_interp, args, true)
        }

        fn copy(args) -> Result<Value> {
            context_api::signal_dict_copy(_interp, args)
        }
    }

    // The object `localcontext()` returns.
    class ContextManager {
        fn __new__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(args::type_error(
                "cannot create 'decimal.ContextManager' instances",
            ))
        }

        fn __enter__(args) -> Result<Value> {
            let _ = _interp;
            context_api::manager_enter(args)
        }

        fn __exit__(args) -> Result<Value> {
            let _ = _interp;
            context_api::manager_exit(args)
        }
    }
}
