//! `random._test_generator` / `random._test`: the timing and moment report
//! that `python -m random` prints.

use crate::ast::BinaryOp;
use crate::builtin_modules::cli_support::print;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{binop, builtin, call, call_method};

/// `_test_generator(n, func, args)`.
pub(super) fn test_generator(
    interp: &mut Interpreter,
    n: &Value,
    func: &Value,
    args: &Value,
) -> Result<Value> {
    let statistics = interp.load_module("statistics")?;
    let time = interp.load_module("time")?;
    let count = super::support::index(interp, n)?;
    let call_args = interp.collect_iterable(args)?;

    let t0 = call_method(interp, &time, "perf_counter", &[])?;
    let mut data = Vec::new();
    for _ in 0..count.try_into().unwrap_or(0usize) {
        data.push(call(interp, func.clone(), &call_args)?);
    }
    let t1 = call_method(interp, &time, "perf_counter", &[])?;
    let data = Value::list(data);

    let xbar = call_method(interp, &statistics, "fmean", std::slice::from_ref(&data))?;
    let sigma = call_method(interp, &statistics, "stdev", &[data.clone(), xbar.clone()])?;
    let low = builtin(interp, "min", std::slice::from_ref(&data))?;
    let high = builtin(interp, "max", std::slice::from_ref(&data))?;

    let elapsed = binop(interp, &t1, BinaryOp::Sub, &t0)?;
    let elapsed = builtin(interp, "format", &[elapsed, Value::string(".3f")])?;
    let n_text = builtin(interp, "str", std::slice::from_ref(n))?;
    let name = interp.get_attr(func, "__name__")?;
    let args_repr = builtin(interp, "repr", std::slice::from_ref(args))?;
    let header = [elapsed, n_text, name, args_repr]
        .iter()
        .map(|v| interp.render_value_as_str(v))
        .collect::<Result<Vec<_>>>()?;
    print(
        interp,
        &[Value::string(format!(
            "{} sec, {} times {}{}",
            header[0], header[1], header[2], header[3]
        ))],
    )?;
    let moments = binop(
        interp,
        &Value::string("avg %g, stddev %g, min %g, max %g\n"),
        BinaryOp::Mod,
        &Value::tuple(vec![xbar, sigma, low, high]),
    )?;
    print(interp, &[moments])
}

/// `_test(N=10_000)`.
pub(super) fn test(interp: &mut Interpreter, n: Value) -> Result<Value> {
    let random = interp.load_module("random")?;
    let float = |x: f64| Value::float(x);
    let pair = |a: f64, b: f64| Value::tuple(vec![float(a), float(b)]);
    let gamma = |alpha: f64, beta: f64| ("gammavariate", pair(alpha, beta));
    let cases = [
        ("random", Value::tuple(vec![])),
        ("normalvariate", pair(0.0, 1.0)),
        ("lognormvariate", pair(0.0, 1.0)),
        ("vonmisesvariate", pair(0.0, 1.0)),
        (
            "binomialvariate",
            Value::tuple(vec![Value::int(15), float(0.60)]),
        ),
        (
            "binomialvariate",
            Value::tuple(vec![Value::int(100), float(0.75)]),
        ),
        gamma(0.01, 1.0),
        gamma(0.1, 1.0),
        gamma(0.1, 2.0),
        gamma(0.5, 1.0),
        gamma(0.9, 1.0),
        gamma(1.0, 1.0),
        gamma(2.0, 1.0),
        gamma(20.0, 1.0),
        gamma(200.0, 1.0),
        ("gauss", pair(0.0, 1.0)),
        ("betavariate", pair(3.0, 3.0)),
        (
            "triangular",
            Value::tuple(vec![float(0.0), float(1.0), float(1.0 / 3.0)]),
        ),
    ];
    for (name, args) in cases {
        let func = interp.get_attr(&random, name)?;
        test_generator(interp, &n, &func, &args)?;
    }
    Ok(Value::none())
}
