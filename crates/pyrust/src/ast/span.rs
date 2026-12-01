/// A PEP 657 fine-grained caret anchor for a multi-token expression form
/// (issue #2411): `(full_start, prim_start, prim_end, full_end)`, all 0-based
/// char columns within the expression's (single) source line, end-exclusive.
///
/// The formatter underlines `[full_start, full_end)`, drawing `^` under the
/// "primary" sub-range `[prim_start, prim_end)` and `~` under the rest:
///
/// * **Call / attribute / bare name** — `full == prim`, so the whole span is
///   `^` (and, per CPython, omitted when it covers the entire stripped line).
/// * **Binary op** — `prim` is the operator token, the operands get `~`
///   (`(10 + 2) * 3 / 0` → `~~~~~~~~~~~~~^~~`).
/// * **Subscript** — `prim` is the `[...]` part, the object gets `~`
///   (`d['a']` → `~^^^^^`).
///
/// ## Multi-line sentinel (issue #2571)
///
/// A binary expression whose operands straddle physical lines can't be
/// expressed as a single-line column span (the operator / right-operand columns
/// live on a later line than the displayed source line).  In that case the
/// parser records `prim_end == full_end == [`MULTILINE_FULL_END`]` and the
/// formatter clamps the underline to the end of the displayed line, drawing
/// solid `^` from `full_start` — matching CPython 3.12.
pub type CaretSpan = (u32, u32, u32, u32);

/// Sentinel `full_end` (and `prim_end`) marking a multi-line binary-op caret
/// span (issue #2571): the formatter clamps the underline to the end of the
/// displayed source line and draws solid `^` from `full_start`.  `u32::MAX` is
/// safe — no real source line is this long.
pub const MULTILINE_FULL_END: u32 = u32::MAX;

/// The source range of a statement or expression that CPython's compiler or
/// symtable pass may reject with a located `SyntaxError` (#3434): 1-based
/// `lineno` / `end_lineno` and 0-based, end-exclusive char columns.
///
/// `lineno == 0` means the node was built without position information (a
/// synthesised node or a parse without a line table); the error then stays
/// location-less.  `end_lineno == 0` means only the start is known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SrcSpan {
    pub lineno: u32,
    pub col: u32,
    pub end_lineno: u32,
    pub end_col: u32,
}

impl SrcSpan {
    /// A span without position information.
    pub const UNKNOWN: Self = Self {
        lineno: 0,
        col: 0,
        end_lineno: 0,
        end_col: 0,
    };

    /// The span of a single-line PEP 657 caret anchor on line `lineno`
    /// (`full_start..full_end`); only the start is kept for a multi-line
    /// anchor ([`MULTILINE_FULL_END`]).
    pub fn from_caret(span: Option<CaretSpan>, lineno: u32) -> Self {
        match span {
            Some((start, _, _, end)) if lineno != 0 => Self {
                lineno,
                col: start,
                end_lineno: if end == MULTILINE_FULL_END { 0 } else { lineno },
                end_col: if end == MULTILINE_FULL_END { 0 } else { end },
            },
            _ => Self::UNKNOWN,
        }
    }

    /// The span of a comprehension with PEP 657 anchor `span` whose first
    /// `for` is on line `for_lineno`.  A single-line anchor lies on that line;
    /// a multi-line one stays unknown, its first line not being recorded.
    pub fn from_comprehension(span: Option<CaretSpan>, for_lineno: u32) -> Self {
        match span {
            Some((_, _, _, end)) if end != MULTILINE_FULL_END => Self::from_caret(span, for_lineno),
            _ => Self::UNKNOWN,
        }
    }

    /// The located `SyntaxError` CPython's compiler (`symtable == false`) or
    /// symtable pass (`symtable == true`) raises on this node, or `None` when
    /// the span is unknown (#3434).
    pub fn compile_stage_error(
        self,
        msg: impl Into<String>,
        filename: Option<String>,
        symtable: bool,
    ) -> Option<pyrust_core::SyntaxErrorInfo> {
        if self.lineno == 0 {
            return None;
        }
        let end = (self.end_lineno != 0).then_some((self.end_lineno, self.end_col + 1));
        Some(pyrust_core::SyntaxErrorInfo::compile_stage(
            msg,
            filename,
            (self.lineno, self.col + 1),
            end,
            symtable,
        ))
    }
}
