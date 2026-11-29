//! The parser's view of `self.rawdata`: a Python `str` indexed by code point.
//!
//! `Lib/html/parser.py` and `Lib/_markupbase.py` work with code-point indices
//! (`i`, `j`, `k`, `n = len(rawdata)`), which also leak into Python code
//! through `parse_starttag(i)`, `updatepos(i, j)`, the returned positions and
//! `getpos()`.  [`Text`] keeps those indices: for ASCII text they are byte
//! offsets, otherwise an offset table maps each code point to its byte
//! offset.  Every delimiter the scanners look for is ASCII, so the searches
//! run on bytes (ASCII bytes never occur inside a multi-byte sequence, lone
//! surrogates included).
//!
//! Building the table is linear, so [`RawScope`] keeps the index of the
//! `rawdata` a running `goahead` works on: the `parse_*` methods it calls
//! read `self.rawdata` again (as the source does) and find the same object.
//! The scope is popped when that `goahead` returns, so no user document
//! outlives the call that parses it.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_builtins::string::is_python_space_cp;
use pyrust_core::cesu8_next_codepoint;

use crate::value::Value;

/// Byte offset of every code point of a non-ASCII string, plus its length.
pub(crate) struct Index {
    offs: Option<Vec<usize>>,
}

impl Index {
    fn build(s: &str) -> Self {
        if s.is_ascii() {
            return Index { offs: None };
        }
        let mut offs = Vec::with_capacity(s.len() + 1);
        for (i, &b) in s.as_bytes().iter().enumerate() {
            if b & 0xC0 != 0x80 {
                offs.push(i);
            }
        }
        offs.push(s.len());
        Index { offs: Some(offs) }
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the code-point index of `rawdata` costs a pass over the string;
//     the `parse_*` / `updatepos` calls one `goahead` makes all read the same
//     `self.rawdata` object, so they share the index it built.
// (b) One entry per running `goahead` (re-entrant `feed()` calls from a
//     handler nest), popped by [`RawScope`]'s `Drop` when that call returns,
//     so the strong reference to the document never outlives the parse.
pyrust_core::gil_local! {
    static SCOPES: RefCell<Vec<(Value, Rc<Index>)>> = const { RefCell::new(Vec::new()) };
}

/// Shares the index of one `rawdata` object for the duration of a `goahead`.
pub(crate) struct RawScope;

impl RawScope {
    pub(crate) fn enter(raw: &Value, text: &Text<'_>) -> RawScope {
        SCOPES.with(|scopes| {
            scopes
                .borrow_mut()
                .push((raw.clone(), Rc::clone(&text.index)));
        });
        RawScope
    }
}

impl Drop for RawScope {
    fn drop(&mut self) {
        SCOPES.with(|scopes| {
            scopes.borrow_mut().pop();
        });
    }
}

fn index_for(raw: &Value, s: &str) -> Rc<Index> {
    let cached = SCOPES.with(|scopes| {
        scopes
            .borrow()
            .iter()
            .rev()
            .find(|(value, _)| value.is_identical_to(raw))
            .map(|(_, index)| Rc::clone(index))
    });
    cached.unwrap_or_else(|| Rc::new(Index::build(s)))
}

#[inline]
pub(crate) fn is_space(cp: u32) -> bool {
    is_python_space_cp(cp)
}

#[inline]
pub(crate) fn is_alpha(cp: u32) -> bool {
    matches!(cp, 0x41..=0x5A | 0x61..=0x7A)
}

#[inline]
pub(crate) fn is_digit(cp: u32) -> bool {
    matches!(cp, 0x30..=0x39)
}

#[inline]
pub(crate) fn is_hex(cp: u32) -> bool {
    matches!(cp, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66)
}

#[inline]
pub(crate) fn is_alnum(cp: u32) -> bool {
    is_alpha(cp) || is_digit(cp)
}

/// A Python `str` addressed by code point.
pub(crate) struct Text<'a> {
    s: &'a str,
    index: Rc<Index>,
}

impl<'a> Text<'a> {
    /// The text of `raw` (whose content is `s`), reusing the index of a
    /// running `goahead` that works on the same object.
    pub(crate) fn of(raw: &Value, s: &'a str) -> Self {
        Text {
            s,
            index: index_for(raw, s),
        }
    }

    /// A text no `goahead` shares (a slice, a fresh string).
    pub(crate) fn fresh(s: &'a str) -> Self {
        Text {
            s,
            index: Rc::new(Index::build(s)),
        }
    }

    /// `len(rawdata)`.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match &self.index.offs {
            None => self.s.len(),
            Some(offs) => offs.len() - 1,
        }
    }

    /// `len(rawdata)` as a Python int.
    #[inline]
    pub(crate) fn n(&self) -> i64 {
        self.len() as i64
    }

    #[inline]
    fn byte(&self, i: usize) -> usize {
        match &self.index.offs {
            None => i,
            Some(offs) => offs[i],
        }
    }

    #[inline]
    fn char_of_byte(&self, b: usize) -> usize {
        match &self.index.offs {
            None => b,
            Some(offs) => offs.binary_search(&b).unwrap_or_else(|x| x),
        }
    }

    /// The code point at index `i` (`i < len`).
    #[inline]
    pub(crate) fn at(&self, i: usize) -> u32 {
        match &self.index.offs {
            None => u32::from(self.s.as_bytes()[i]),
            Some(offs) => cesu8_next_codepoint(self.s, offs[i]).map_or(0xFFFD, |(cp, _)| cp),
        }
    }

    /// The code point at index `i`, `None` past the end.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<u32> {
        (i < self.len()).then(|| self.at(i))
    }

    /// Whether the code point at `i` is `c` (an ASCII character).
    #[inline]
    pub(crate) fn is(&self, i: usize, c: u8) -> bool {
        i < self.len() && self.s.as_bytes()[self.byte(i)] == c
    }

    /// Whether the code point at `i` is `\s` (`str.isspace()`).
    #[inline]
    pub(crate) fn is_space_at(&self, i: usize) -> bool {
        self.get(i).is_some_and(is_space)
    }

    /// `rawdata[a:b]` for `a <= b <= len`.
    #[inline]
    pub(crate) fn slice(&self, a: usize, b: usize) -> &'a str {
        if a >= b {
            return "";
        }
        &self.s[self.byte(a)..self.byte(b)]
    }

    /// Whether `rawdata[i:]` starts with the ASCII `prefix` (`i <= len`).
    #[inline]
    pub(crate) fn starts_with(&self, i: usize, prefix: &str) -> bool {
        i <= self.len() && self.s.as_bytes()[self.byte(i)..].starts_with(prefix.as_bytes())
    }

    /// Index of the first ASCII `c` at or after `from` (`from <= len`).
    pub(crate) fn find_byte(&self, c: u8, from: usize) -> Option<usize> {
        if from > self.len() {
            return None;
        }
        let start = self.byte(from);
        self.s.as_bytes()[start..]
            .iter()
            .position(|&b| b == c)
            .map(|off| self.char_of_byte(start + off))
    }

    /// Index of the first of the ASCII `a` or `b` at or after `from`.
    pub(crate) fn find_either(&self, a: u8, b: u8, from: usize) -> Option<usize> {
        if from > self.len() {
            return None;
        }
        let start = self.byte(from);
        self.s.as_bytes()[start..]
            .iter()
            .position(|&x| x == a || x == b)
            .map(|off| self.char_of_byte(start + off))
    }

    /// Index of the last ASCII `c` in `[from, to)`.
    pub(crate) fn rfind_byte(&self, c: u8, from: usize, to: usize) -> Option<usize> {
        if from >= to {
            return None;
        }
        let (a, b) = (self.byte(from), self.byte(to));
        self.s.as_bytes()[a..b]
            .iter()
            .rposition(|&x| x == c)
            .map(|off| self.char_of_byte(a + off))
    }

    /// Index of the first ASCII `needle` at or after `from`.
    pub(crate) fn find_str(&self, needle: &str, from: usize) -> Option<usize> {
        if from > self.len() {
            return None;
        }
        let start = self.byte(from);
        self.s[start..]
            .find(needle)
            .map(|off| self.char_of_byte(start + off))
    }

    /// Number of ASCII `c` in `[from, to)`.
    pub(crate) fn count_byte(&self, c: u8, from: usize, to: usize) -> usize {
        if from >= to {
            return 0;
        }
        self.s.as_bytes()[self.byte(from)..self.byte(to)]
            .iter()
            .filter(|&&x| x == c)
            .count()
    }

    /// End of the run of `\s` starting at `i`.
    #[inline]
    pub(crate) fn skip_space(&self, mut i: usize) -> usize {
        while self.is_space_at(i) {
            i += 1;
        }
        i
    }
}

// ---------------------------------------------------------------------------
// Python index semantics
// ---------------------------------------------------------------------------

/// The `start` of `s[start:...]` / `s.find(x, start)` / `s.startswith(x,
/// start)`: negative values count from the end; `None` when it lies past
/// the end.
pub(crate) fn start_index(start: i64, n: usize) -> Option<usize> {
    let n = n as i64;
    let start = if start < 0 { (start + n).max(0) } else { start };
    (start <= n).then_some(start as usize)
}

/// `s[start:stop]` bounds, clamped like a slice (an empty range when
/// `stop <= start`).
pub(crate) fn slice_bounds(start: i64, stop: i64, n: usize) -> (usize, usize) {
    let len = n as i64;
    let norm = |x: i64| {
        if x < 0 {
            (x + len).max(0) as usize
        } else {
            x.min(len) as usize
        }
    };
    let (a, b) = (norm(start), norm(stop));
    (a, b.max(a))
}

/// The `pos` of `pattern.match(s, pos)` / `pattern.search(s, pos)`: clamped
/// to `[0, len]`.
pub(crate) fn match_pos(pos: i64, n: usize) -> usize {
    pos.clamp(0, n as i64) as usize
}

/// `s.strip()` (whitespace per `str.isspace()`).
pub(crate) fn strip(s: &str) -> &str {
    let text = Text::fresh(s);
    let n = text.len();
    let mut a = 0;
    while a < n && is_space(text.at(a)) {
        a += 1;
    }
    let mut b = n;
    while b > a && is_space(text.at(b - 1)) {
        b -= 1;
    }
    text.slice(a, b)
}

#[cfg(test)]
mod tests {
    use super::{Text, slice_bounds, start_index, strip};

    #[test]
    fn non_ascii_indices_are_code_points() {
        let text = Text::fresh("é<a>\u{3000}x");
        assert_eq!(text.len(), 6);
        assert_eq!(text.find_byte(b'<', 0), Some(1));
        assert_eq!(text.find_byte(b'>', 2), Some(3));
        assert!(text.is_space_at(4));
        assert_eq!(text.slice(1, 4), "<a>");
        assert!(text.starts_with(1, "<a"));
        assert_eq!(text.rfind_byte(b'<', 0, 6), Some(1));
    }

    #[test]
    fn python_index_semantics() {
        assert_eq!(start_index(-2, 5), Some(3));
        assert_eq!(start_index(-9, 5), Some(0));
        assert_eq!(start_index(6, 5), None);
        assert_eq!(slice_bounds(-1, 0, 5), (4, 4));
        assert_eq!(slice_bounds(2, 99, 5), (2, 5));
        assert_eq!(strip("\u{85} a \u{a0}"), "a");
    }
}
