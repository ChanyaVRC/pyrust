//! Unit tests for the interpreter-independent decimal core.

use super::arith;
use super::context::{self, Ctx, Rounding};
use super::format;
use super::number::{self, Dec, Kind};
use super::transcendental;

fn d(text: &str) -> Dec {
    number::parse(text).unwrap_or_else(|| panic!("bad literal {text}"))
}

fn s(value: &Dec) -> String {
    value.to_string(false, true)
}

fn ctx(prec: i64) -> Ctx {
    Ctx {
        prec,
        traps: 0,
        ..Ctx::default_context()
    }
}

#[test]
fn parses_the_numeric_string_grammar() {
    assert_eq!(s(&d("1.50")), "1.50");
    assert_eq!(s(&d("-.5e+3")), "-5E+2");
    assert_eq!(s(&d("0007")), "7");
    assert_eq!(s(&d("1.")), "1");
    assert_eq!(s(&d("-Infinity")), "-Infinity");
    assert_eq!(s(&d("inf")), "Infinity");
    assert_eq!(s(&d("sNaN0012")), "sNaN12");
    assert_eq!(d("-nan").kind, Kind::NaN);
    for bad in [
        "", ".", "e5", "1e", "1e+", "--1", "1 2", "NaNx", "infinit", "1.2.3",
    ] {
        assert!(number::parse(bad).is_none(), "{bad:?} should not parse");
    }
}

#[test]
fn string_forms_follow_the_specification() {
    assert_eq!(s(&d("123E+3")), "1.23E+5");
    assert_eq!(s(&d("0.000001")), "0.000001");
    assert_eq!(s(&d("0.0000001")), "1E-7");
    assert_eq!(s(&d("-0E+3")), "-0E+3");
    assert_eq!(d("1e7").to_string(true, true), "10E+6");
    assert_eq!(d("0e7").to_string(true, true), "0.00E+9");
    assert_eq!(d("1e-7").to_string(false, false), "1e-7");
}

#[test]
fn hash_matches_cpython_numeric_hash() {
    assert_eq!(d("0.5").numeric_hash(), 1 << 60);
    assert_eq!(d("100").numeric_hash(), 100);
    assert_eq!(d("1.00E+2").numeric_hash(), 100);
    assert_eq!(d("-1").numeric_hash(), -2);
    assert_eq!(d("0.1").numeric_hash(), 2_075_258_708_292_324_556);
    assert_eq!(d("1e100").numeric_hash(), 910_685_213_754_167_845);
    assert_eq!(d("Infinity").numeric_hash(), 314_159);
    assert_eq!(d("-Infinity").numeric_hash(), -314_159);
}

#[test]
fn float_conversion_is_exact() {
    assert_eq!(
        s(&Dec::from_f64(0.1)),
        "0.1000000000000000055511151231257827021181583404541015625"
    );
    assert_eq!(s(&Dec::from_f64(-0.0)), "-0");
    assert_eq!(s(&Dec::from_f64(2.5)), "2.5");
    assert_eq!(s(&Dec::from_f64(1e22)), "10000000000000000000000");
    assert_eq!(d("0.1").to_f64(), 0.1);
    assert_eq!(d("1e400").to_f64(), f64::INFINITY);
    let (n, den) = d("-1.25").as_integer_ratio();
    assert_eq!((n.to_string(), den.to_string()), ("-5".into(), "4".into()));
}

#[test]
fn basic_arithmetic_rounds_to_the_context() {
    let mut c = ctx(28);
    assert_eq!(s(&arith::add(&d("1.5"), &d("2.50"), &mut c)), "4.00");
    assert_eq!(
        s(&arith::div(&d("1"), &d("3"), &mut c)),
        "0.3333333333333333333333333333"
    );
    assert_ne!(c.status & context::INEXACT, 0);
    assert_eq!(s(&arith::mul(&d("1.20"), &d("3"), &mut c)), "3.60");
    assert_eq!(s(&arith::floor_div(&d("-7"), &d("2"), &mut c)), "-3");
    assert_eq!(s(&arith::rem(&d("-7"), &d("2"), &mut c)), "-1");
    assert_eq!(
        s(&arith::sqrt(&d("2"), &mut c)),
        "1.414213562373095048801688724"
    );
    assert_eq!(s(&arith::sqrt(&d("100"), &mut c)), "10");
}

#[test]
fn conditions_are_recorded_not_raised() {
    let mut c = ctx(9);
    assert_eq!(s(&arith::div(&d("1"), &d("0"), &mut c)), "Infinity");
    assert_eq!(c.status, context::DIVISION_BY_ZERO);
    let mut c = ctx(9);
    assert!(arith::div(&d("0"), &d("0"), &mut c).is_nan());
    assert_eq!(c.status, context::DIVISION_UNDEFINED);
    let mut c = ctx(9);
    let (q, r) = arith::divmod(&d("1"), &d("0"), &mut c);
    assert!(q.is_inf() && r.is_nan());
    assert_eq!(
        c.status,
        context::DIVISION_BY_ZERO | context::INVALID_OPERATION
    );
    assert_eq!(
        context::signal_names_in_bit_order(c.status),
        ["DivisionByZero", "InvalidOperation"]
    );
}

#[test]
fn every_rounding_mode_quantizes_as_specified() {
    let cases: [(Rounding, [&str; 4]); 8] = [
        (Rounding::Ceiling, ["3", "-2", "2", "-1"]),
        (Rounding::Down, ["2", "-2", "1", "-1"]),
        (Rounding::Floor, ["2", "-3", "1", "-2"]),
        (Rounding::HalfDown, ["2", "-2", "1", "-1"]),
        (Rounding::HalfEven, ["2", "-2", "2", "-2"]),
        (Rounding::HalfUp, ["3", "-3", "2", "-2"]),
        (Rounding::Up, ["3", "-3", "2", "-2"]),
        (Rounding::R05Up, ["2", "-2", "1", "-1"]),
    ];
    for (rounding, expected) in cases {
        for (input, want) in ["2.5", "-2.5", "1.5", "-1.5"].iter().zip(expected) {
            let mut c = ctx(28);
            let got = arith::quantize(&d(input), &d("1"), rounding, &mut c);
            assert_eq!(s(&got), want, "{input} {rounding:?}");
        }
    }
    let mut c = ctx(28);
    assert_eq!(
        s(&arith::quantize(
            &d("5.5"),
            &d("1"),
            Rounding::R05Up,
            &mut c
        )),
        "6"
    );
}

#[test]
fn transcendental_functions_are_correctly_rounded() {
    let mut c = ctx(50);
    assert_eq!(
        s(&transcendental::exp(&d("1"), &mut c)),
        "2.7182818284590452353602874713526624977572470937000"
    );
    assert_eq!(
        s(&transcendental::ln(&d("10"), &mut c)),
        "2.3025850929940456840179914546843642076011014886288"
    );
    assert_eq!(
        s(&transcendental::log10(&d("2"), &mut c)),
        "0.30102999566398119521373889472449302676818988146211"
    );
    let mut c = ctx(28);
    assert_eq!(s(&transcendental::power(&d("2"), &d("10"), &mut c)), "1024");
    assert_eq!(s(&transcendental::power(&d("2"), &d("-1"), &mut c)), "0.5");
    assert_eq!(
        s(&transcendental::power(&d("2"), &d("0.5"), &mut c)),
        "1.414213562373095048801688724"
    );
    assert_eq!(
        s(&transcendental::power_modulo(
            &d("2"),
            &d("10"),
            &d("7"),
            &mut c
        )),
        "2"
    );
}

#[test]
fn total_order_distinguishes_representations() {
    assert_eq!(arith::compare_total(&d("1"), &d("1.0")), 1);
    assert_eq!(arith::compare_total(&d("-1"), &d("-1.0")), -1);
    assert_eq!(arith::compare_total(&d("NaN"), &d("Infinity")), 1);
    assert_eq!(arith::compare_total(&d("sNaN"), &d("NaN")), -1);
    assert_eq!(arith::compare_total(&d("-NaN"), &d("-Infinity")), -1);
    assert_eq!(arith::compare_total(&d("NaN1"), &d("NaN2")), -1);
}

#[test]
fn format_specifiers() {
    let c = ctx(28);
    let fmt = |value: &str, spec: &str| -> Option<String> {
        let mut parsed = format::parse_spec(spec).ok()?;
        format::format_dec(&d(value), &mut parsed, &c)
    };
    assert_eq!(fmt("1234.5678", ",.2f").as_deref(), Some("1,234.57"));
    assert_eq!(
        fmt("12345.6789", "+015,.2f").as_deref(),
        Some("+000,012,345.68")
    );
    assert_eq!(fmt("0.000012345", ".3e").as_deref(), Some("1.234e-5"));
    assert_eq!(fmt("1.5", "%").as_deref(), Some("150%"));
    assert_eq!(fmt("-0.001", "z.1f").as_deref(), Some("0.0"));
    assert_eq!(fmt("1.5", "^9.2f").as_deref(), Some("  1.50   "));
    assert_eq!(fmt("NaN", ">10").as_deref(), Some("       NaN"));
    assert_eq!(fmt("1234.5", "#.0f").as_deref(), Some("1234."));
    assert!(fmt("1", "q").is_none());
    assert!(fmt("1", "<05").is_none());
    assert!(fmt("1", "_").is_none());
}

#[test]
fn context_repr_lists_flags_in_bit_order() {
    let mut c = Ctx::basic_context();
    assert_eq!(
        context::context_repr(&c),
        "Context(prec=9, rounding=ROUND_HALF_UP, Emin=-999999, Emax=999999, capitals=1, \
         clamp=0, flags=[], traps=[Clamped, InvalidOperation, DivisionByZero, Overflow, Underflow])"
    );
    c.status = context::INEXACT | context::ROUNDED | context::CLAMPED;
    c.traps = 0;
    assert!(context::context_repr(&c).ends_with("flags=[Clamped, Inexact, Rounded], traps=[])"));
}
