//! The arithmetic context of the `decimal` module, independent of the
//! interpreter: precision, rounding mode, exponent limits and the status /
//! trap bit sets.
//!
//! The status bits use libmpdec's values (`mpdecimal.h`), because CPython's
//! `repr(Context)` lists flags in bit order and distinguishes the
//! `InvalidOperation` sub-conditions (`ConversionSyntax`, `DivisionImpossible`,
//! `DivisionUndefined`, `InvalidContext`) in the exception argument.

pub(super) const CLAMPED: u32 = 0x0001;
pub(super) const CONVERSION_SYNTAX: u32 = 0x0002;
pub(super) const DIVISION_BY_ZERO: u32 = 0x0004;
pub(super) const DIVISION_IMPOSSIBLE: u32 = 0x0008;
pub(super) const DIVISION_UNDEFINED: u32 = 0x0010;
pub(super) const FPU_ERROR: u32 = 0x0020;
pub(super) const INEXACT: u32 = 0x0040;
pub(super) const INVALID_CONTEXT: u32 = 0x0080;
pub(super) const INVALID_OPERATION: u32 = 0x0100;
pub(super) const MALLOC_ERROR: u32 = 0x0200;
pub(super) const FLOAT_OPERATION: u32 = 0x0400;
pub(super) const OVERFLOW: u32 = 0x0800;
pub(super) const ROUNDED: u32 = 0x1000;
pub(super) const SUBNORMAL: u32 = 0x2000;
pub(super) const UNDERFLOW: u32 = 0x4000;

/// Every condition the `InvalidOperation` signal stands for
/// (`MPD_IEEE_Invalid_operation`).
pub(super) const IEEE_INVALID_OPERATION: u32 = CONVERSION_SYNTAX
    | DIVISION_IMPOSSIBLE
    | DIVISION_UNDEFINED
    | FPU_ERROR
    | INVALID_CONTEXT
    | INVALID_OPERATION
    | MALLOC_ERROR;

pub(super) const MAX_PREC: i64 = 999_999_999_999_999_999;
pub(super) const MAX_EMAX: i64 = 999_999_999_999_999_999;
pub(super) const MIN_EMIN: i64 = -999_999_999_999_999_999;
pub(super) const MIN_ETINY: i64 = MIN_EMIN - (MAX_PREC - 1);

/// Coefficients longer than this are refused with `MemoryError` (the
/// `MALLOC_ERROR` status) instead of being allocated: a context precision
/// near `MAX_PREC` would otherwise ask for exabytes.
pub(super) const ALLOC_LIMIT: i64 = 1 << 31;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Rounding {
    Ceiling,
    Down,
    Floor,
    HalfDown,
    HalfEven,
    HalfUp,
    Up,
    R05Up,
}

impl Rounding {
    pub(super) const ALL: [Rounding; 8] = [
        Rounding::Ceiling,
        Rounding::Down,
        Rounding::Floor,
        Rounding::HalfDown,
        Rounding::HalfEven,
        Rounding::HalfUp,
        Rounding::Up,
        Rounding::R05Up,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Rounding::Ceiling => "ROUND_CEILING",
            Rounding::Down => "ROUND_DOWN",
            Rounding::Floor => "ROUND_FLOOR",
            Rounding::HalfDown => "ROUND_HALF_DOWN",
            Rounding::HalfEven => "ROUND_HALF_EVEN",
            Rounding::HalfUp => "ROUND_HALF_UP",
            Rounding::Up => "ROUND_UP",
            Rounding::R05Up => "ROUND_05UP",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Rounding> {
        Rounding::ALL.into_iter().find(|r| r.name() == name)
    }
}

/// One arithmetic context.  Operations run on a private copy whose `status`
/// starts at zero and merge it into the Python-visible context afterwards,
/// which is how CPython's C implementation reports every condition of an
/// operation at once.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ctx {
    pub(super) prec: i64,
    pub(super) rounding: Rounding,
    pub(super) emin: i64,
    pub(super) emax: i64,
    pub(super) capitals: bool,
    pub(super) clamp: bool,
    pub(super) status: u32,
    pub(super) traps: u32,
}

impl Ctx {
    /// `DefaultContext` as the module creates it.
    pub(super) fn default_context() -> Ctx {
        Ctx {
            prec: 28,
            rounding: Rounding::HalfEven,
            emin: -999_999,
            emax: 999_999,
            capitals: true,
            clamp: false,
            status: 0,
            traps: IEEE_INVALID_OPERATION | DIVISION_BY_ZERO | OVERFLOW,
        }
    }

    /// `BasicContext`.
    pub(super) fn basic_context() -> Ctx {
        Ctx {
            prec: 9,
            rounding: Rounding::HalfUp,
            traps: IEEE_INVALID_OPERATION | DIVISION_BY_ZERO | OVERFLOW | UNDERFLOW | CLAMPED,
            ..Ctx::default_context()
        }
    }

    /// `ExtendedContext`.
    pub(super) fn extended_context() -> Ctx {
        Ctx {
            prec: 9,
            traps: 0,
            ..Ctx::default_context()
        }
    }

    /// libmpdec's `mpd_maxcontext`: the context exact conversions are checked
    /// against.
    pub(super) fn max_context() -> Ctx {
        Ctx {
            prec: MAX_PREC,
            rounding: Rounding::HalfEven,
            emin: MIN_EMIN,
            emax: MAX_EMAX,
            capitals: true,
            clamp: false,
            status: 0,
            traps: 0,
        }
    }

    pub(super) fn etiny(&self) -> i64 {
        self.emin - self.prec + 1
    }

    pub(super) fn etop(&self) -> i64 {
        self.emax - self.prec + 1
    }

    /// Record a condition.
    pub(super) fn raise(&mut self, flags: u32) {
        self.status |= flags;
    }

    /// A copy for an internal sub-computation whose conditions are reported
    /// selectively (or not at all).
    pub(super) fn scratch(&self) -> Ctx {
        Ctx { status: 0, ..*self }
    }

    /// Whether an operation that materialises about `prec` digits must be
    /// refused; records `MALLOC_ERROR` when so.
    pub(super) fn too_big(&mut self) -> bool {
        if self.prec > ALLOC_LIMIT {
            self.status |= MALLOC_ERROR;
            return true;
        }
        false
    }
}

/// The nine signals in CPython's `signal_map` order (the iteration order of
/// `Context.flags`), with the status bits each one covers.
pub(super) const SIGNALS: [(&str, u32); 9] = [
    ("InvalidOperation", IEEE_INVALID_OPERATION),
    ("FloatOperation", FLOAT_OPERATION),
    ("DivisionByZero", DIVISION_BY_ZERO),
    ("Overflow", OVERFLOW),
    ("Underflow", UNDERFLOW),
    ("Subnormal", SUBNORMAL),
    ("Inexact", INEXACT),
    ("Rounded", ROUNDED),
    ("Clamped", CLAMPED),
];

/// CPython's `cond_map`: the `InvalidOperation` conditions an exception's
/// argument list names individually.
pub(super) const CONDITIONS: [(&str, u32); 5] = [
    ("InvalidOperation", INVALID_OPERATION),
    ("ConversionSyntax", CONVERSION_SYNTAX),
    ("DivisionImpossible", DIVISION_IMPOSSIBLE),
    ("DivisionUndefined", DIVISION_UNDEFINED),
    ("InvalidContext", INVALID_CONTEXT),
];

/// `mpd_lsnprint_signals`: the signal names of `flags` in bit order, with
/// `InvalidOperation` listed once, at its first set condition bit.
pub(super) fn signal_names_in_bit_order(flags: u32) -> Vec<&'static str> {
    const BIT_NAMES: [&str; 15] = [
        "Clamped",
        "InvalidOperation",
        "DivisionByZero",
        "InvalidOperation",
        "InvalidOperation",
        "InvalidOperation",
        "Inexact",
        "InvalidOperation",
        "InvalidOperation",
        "InvalidOperation",
        "FloatOperation",
        "Overflow",
        "Rounded",
        "Subnormal",
        "Underflow",
    ];
    let mut names = Vec::new();
    let mut invalid_seen = false;
    for (bit, name) in BIT_NAMES.iter().enumerate() {
        let flag = 1u32 << bit;
        if flags & flag == 0 {
            continue;
        }
        if flag & IEEE_INVALID_OPERATION != 0 {
            if invalid_seen {
                continue;
            }
            invalid_seen = true;
        }
        names.push(*name);
    }
    names
}

/// `repr(Context)`.
pub(super) fn context_repr(ctx: &Ctx) -> String {
    format!(
        "Context(prec={}, rounding={}, Emin={}, Emax={}, capitals={}, clamp={}, flags=[{}], traps=[{}])",
        ctx.prec,
        ctx.rounding.name(),
        ctx.emin,
        ctx.emax,
        u8::from(ctx.capitals),
        u8::from(ctx.clamp),
        signal_names_in_bit_order(ctx.status).join(", "),
        signal_names_in_bit_order(ctx.traps).join(", "),
    )
}
