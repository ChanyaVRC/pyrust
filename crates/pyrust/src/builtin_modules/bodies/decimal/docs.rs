//! Docstrings of the `decimal` module and its two public classes, verbatim
//! from CPython 3.12.3's `_decimal`.

pub(super) const MODULE_DOC: &str = "C decimal arithmetic module";

pub(super) const DECIMAL_DOC: &str =
    "Construct a new Decimal object. 'value' can be an integer, string, tuple,
or another Decimal object. If no value is given, return Decimal('0'). The
context does not affect the conversion and is only passed to determine if
the InvalidOperation trap is active.
\n";

pub(super) const CONTEXT_DOC: &str =
    "The context affects almost all operations and controls rounding,
Over/Underflow, raising of exceptions and much more.  A new context
can be constructed as follows:

    >>> c = Context(prec=28, Emin=-425000000, Emax=425000000,
    ...             rounding=ROUND_HALF_EVEN, capitals=1, clamp=1,
    ...             traps=[InvalidOperation, DivisionByZero, Overflow],
    ...             flags=[])
    >>>

\n";
