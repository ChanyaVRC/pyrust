//! Native matchers for the fixed regular expressions of CPython 3.12.3's
//! `Lib/html/parser.py` and `Lib/_markupbase.py`.
//!
//! Each function reproduces what `re` returns for one pattern (the span of
//! the match and of its groups), including the backtracking the engine does
//! inside it, so positions agree with CPython character for character.  `\s`
//! is the Unicode `str` class (`str.isspace()`); every other class in these
//! patterns is ASCII.  Positions are code-point indices into a [`Text`];
//! callers clamp `pos` arguments with `text::match_pos` first.

use super::text::{Text, is_alnum, is_alpha, is_digit, is_hex, is_space};

/// `starttagopen.match(rawdata, i)`: `<[a-zA-Z]`.
pub(crate) fn starttagopen(t: &Text<'_>, i: usize) -> bool {
    t.is(i, b'<') && t.get(i + 1).is_some_and(is_alpha)
}

/// `incomplete.match(rawdata, i)`: `&[a-zA-Z#]`.
pub(crate) fn incomplete(t: &Text<'_>, i: usize) -> bool {
    t.is(i, b'&')
        && t.get(i + 1)
            .is_some_and(|c| is_alpha(c) || c == u32::from(b'#'))
}

/// `(?:\s|/(?!>))*` from `p`.
fn trailing(t: &Text<'_>, mut p: usize) -> usize {
    loop {
        match t.get(p) {
            Some(c) if is_space(c) => p += 1,
            Some(0x2F) if !t.is(p + 1, b'>') => p += 1,
            _ => return p,
        }
    }
}

/// A character ending a tag name: `[\t\n\r\f />\x00]`.
fn ends_tag_name(c: u32) -> bool {
    matches!(c, 0x09 | 0x0A | 0x0D | 0x0C | 0x20 | 0x2F | 0x3E | 0x00)
}

/// `tagfind_tolerant.match(rawdata, p)`:
/// `([a-zA-Z][^\t\n\r\f />\x00]*)(?:\s|/(?!>))*` — the end of group 1 and
/// of the match.
pub(crate) fn tagfind(t: &Text<'_>, p: usize) -> Option<(usize, usize)> {
    if !t.get(p).is_some_and(is_alpha) {
        return None;
    }
    let mut e = p + 1;
    while t.get(e).is_some_and(|c| !ends_tag_name(c)) {
        e += 1;
    }
    Some((e, trailing(t, e)))
}

/// The spans of one `attrfind_tolerant` match.
pub(crate) struct AttrMatch {
    /// Group 1, the attribute name.
    pub(crate) name: (usize, usize),
    /// Group 2 (`=` and the value) and group 3 (the value), when present.
    pub(crate) value: Option<((usize, usize), (usize, usize))>,
    /// The end of the whole match.
    pub(crate) end: usize,
}

/// One value alternative at `v`: `'[^']*'|"[^"]*"|(?!['"])[^>\s]*`.
fn value_at(t: &Text<'_>, v: usize) -> Option<usize> {
    match t.get(v) {
        Some(q @ (0x27 | 0x22)) => t.find_byte(q as u8, v + 1).map(|close| close + 1),
        _ => {
            let mut e = v;
            while t.get(e).is_some_and(|c| c != 0x3E && !is_space(c)) {
                e += 1;
            }
            Some(e)
        }
    }
}

/// The optional value group `\s*=+\s*(value)` at `p`, trying the
/// alternatives in the engine's backtracking order: the start of the value
/// and the end of the group.
fn value_group(t: &Text<'_>, p: usize) -> Option<(usize, usize)> {
    // `\s*` before `=`: giving whitespace back only lands on whitespace,
    // never on `=`, so just the greedy run can succeed.
    let q = t.skip_space(p);
    let mut eq = 0;
    while t.is(q + eq, b'=') {
        eq += 1;
    }
    for e in (1..=eq).rev() {
        let r = q + e;
        let ws = t.skip_space(r) - r;
        for w in (0..=ws).rev() {
            let v = r + w;
            if let Some(end) = value_at(t, v) {
                return Some((v, end));
            }
        }
    }
    None
}

/// `(?<=['"\s/])[^\s/>][^\s/=>]*` at `k`: the end of the attribute name.
fn attr_name(t: &Text<'_>, k: usize) -> Option<usize> {
    let prev = t.get(k.checked_sub(1)?)?;
    if !(prev == 0x27 || prev == 0x22 || prev == 0x2F || is_space(prev)) {
        return None;
    }
    let first = t.get(k)?;
    if is_space(first) || first == 0x2F || first == 0x3E {
        return None;
    }
    let mut e = k + 1;
    while t
        .get(e)
        .is_some_and(|c| !is_space(c) && !matches!(c, 0x2F | 0x3D | 0x3E))
    {
        e += 1;
    }
    Some(e)
}

/// `attrfind_tolerant.match(rawdata, k)`:
/// `((?<=['"\s/])[^\s/>][^\s/=>]*)(\s*=+\s*('[^']*'|"[^"]*"|(?![\'"])[^>\s]*))?(?:\s|/(?!>))*`.
pub(crate) fn attrfind(t: &Text<'_>, k: usize) -> Option<AttrMatch> {
    let name_end = attr_name(t, k)?;
    let value = value_group(t, name_end).map(|(v, end)| ((name_end, end), (v, end)));
    let after = value.map_or(name_end, |(rest, _)| rest.1);
    Some(AttrMatch {
        name: (k, name_end),
        value,
        end: trailing(t, after),
    })
}

/// `locatestarttagend_tolerant.match(rawdata, i)`: the end of the match.
///
/// ```text
/// <[a-zA-Z][^\t\n\r\f />\x00]*
/// (?:[\s/]* (?:(?<=['"\s/])[^\s/>][^\s/=>]* (?:\s*=+\s*(value)\s*)? (?:\s|/(?!>))* )* )?
/// \s*
/// ```
///
/// Everything after the attribute loop matches the empty string, so the
/// first path the engine finds takes every repetition greedily; the value
/// group behaves exactly as in `attrfind_tolerant`.
pub(crate) fn locate_starttag_end(t: &Text<'_>, i: usize) -> Option<usize> {
    if !starttagopen(t, i) {
        return None;
    }
    let mut p = i + 2;
    while t.get(p).is_some_and(|c| !ends_tag_name(c)) {
        p += 1;
    }
    while t.get(p).is_some_and(|c| is_space(c) || c == 0x2F) {
        p += 1;
    }
    while let Some(m) = attrfind(t, p) {
        p = m.end;
    }
    Some(t.skip_space(p))
}

/// `endtagfind.match(rawdata, i)`: `</\s*([a-zA-Z][-.a-zA-Z0-9:_]*)\s*>` —
/// the group 1 span and the end of the match.
pub(crate) fn endtagfind(t: &Text<'_>, i: usize) -> Option<((usize, usize), usize)> {
    if !t.starts_with(i, "</") {
        return None;
    }
    let a = t.skip_space(i + 2);
    if !t.get(a).is_some_and(is_alpha) {
        return None;
    }
    let mut b = a + 1;
    while t
        .get(b)
        .is_some_and(|c| is_alnum(c) || matches!(c, 0x2D | 0x2E | 0x3A | 0x5F))
    {
        b += 1;
    }
    let close = t.skip_space(b);
    t.is(close, b'>').then_some(((a, b), close + 1))
}

/// `charref.match(rawdata, i)`: `&#(?:[0-9]+|[xX][0-9a-fA-F]+)[^0-9a-fA-F]`
/// — the span of `match.group()[2:-1]` and the end of the match.
pub(crate) fn charref(t: &Text<'_>, i: usize) -> Option<((usize, usize), usize)> {
    if !t.starts_with(i, "&#") {
        return None;
    }
    let p = i + 2;
    let first = t.get(p)?;
    let digits_end = |from: usize, ok: fn(u32) -> bool| {
        let mut e = from;
        while t.get(e).is_some_and(ok) {
            e += 1;
        }
        e
    };
    // Shorter runs end before another (hex) digit, which the terminator
    // excludes, so backtracking never helps; the two alternatives start with
    // different characters.
    let e = if is_digit(first) {
        digits_end(p, is_digit)
    } else if first == 0x78 || first == 0x58 {
        let e = digits_end(p + 1, is_hex);
        if e == p + 1 {
            return None;
        }
        e
    } else {
        return None;
    };
    match t.get(e) {
        Some(c) if !is_hex(c) => Some(((p, e), e + 1)),
        _ => None,
    }
}

/// `entityref.match(rawdata, i)`: `&([a-zA-Z][-.a-zA-Z0-9]*)[^a-zA-Z0-9]` —
/// the group 1 span and the end of the match.
pub(crate) fn entityref(t: &Text<'_>, i: usize) -> Option<((usize, usize), usize)> {
    if !t.is(i, b'&') || !t.get(i + 1).is_some_and(is_alpha) {
        return None;
    }
    let start = i + 1;
    let mut e = start + 1;
    while t
        .get(e)
        .is_some_and(|c| is_alnum(c) || c == 0x2D || c == 0x2E)
    {
        e += 1;
    }
    if e < t.len() {
        // The character that stopped the run is outside the class, hence
        // not alphanumeric: it is the terminator.
        return Some(((start, e), e + 1));
    }
    // At the end of the buffer the engine gives characters back until the
    // terminator lands on a `-` or `.` inside the run.
    (start + 1..e)
        .rev()
        .find(|&r| t.is(r, b'-') || t.is(r, b'.'))
        .map(|r| ((start, r), r + 1))
}

/// `_commentclose.search(rawdata, from)` / `commentclose`: `--\s*>` — the
/// start and end of the match.
pub(crate) fn comment_close(t: &Text<'_>, from: usize) -> Option<(usize, usize)> {
    let mut p = from;
    loop {
        let q = t.find_str("--", p)?;
        let r = t.skip_space(q + 2);
        if t.is(r, b'>') {
            return Some((q, r + 1));
        }
        p = q + 1;
    }
}

/// `_markedsectionclose.search(rawdata, from)`: `]\s*]\s*>`.
pub(crate) fn marked_section_close(t: &Text<'_>, from: usize) -> Option<(usize, usize)> {
    let mut p = from;
    loop {
        let q = t.find_byte(b']', p)?;
        let r = t.skip_space(q + 1);
        if t.is(r, b']') {
            let s = t.skip_space(r + 1);
            if t.is(s, b'>') {
                return Some((q, s + 1));
            }
        }
        p = q + 1;
    }
}

/// `_msmarkedsectionclose.search(rawdata, from)`: `]\s*>`.
pub(crate) fn ms_marked_section_close(t: &Text<'_>, from: usize) -> Option<(usize, usize)> {
    let mut p = from;
    loop {
        let q = t.find_byte(b']', p)?;
        let r = t.skip_space(q + 1);
        if t.is(r, b'>') {
            return Some((q, r + 1));
        }
        p = q + 1;
    }
}

/// `_declname_match(rawdata, i)`: `[a-zA-Z][-_.a-zA-Z0-9]*\s*` — the end of
/// the name and of the match.
pub(crate) fn declname(t: &Text<'_>, i: usize) -> Option<(usize, usize)> {
    if !t.get(i).is_some_and(is_alpha) {
        return None;
    }
    let mut e = i + 1;
    while t
        .get(e)
        .is_some_and(|c| is_alnum(c) || matches!(c, 0x2D | 0x5F | 0x2E))
    {
        e += 1;
    }
    Some((e, t.skip_space(e)))
}

/// `_declstringlit_match(rawdata, j)`: `('[^']*'|"[^"]*")\s*` — the end of
/// the match.
pub(crate) fn declstringlit(t: &Text<'_>, j: usize) -> Option<usize> {
    let quote = t.get(j)?;
    if quote != 0x27 && quote != 0x22 {
        return None;
    }
    let close = t.find_byte(quote as u8, j + 1)?;
    Some(t.skip_space(close + 1))
}

/// `[\s;]` searched from `from`: whether any whitespace or `;` follows.
pub(crate) fn has_space_or_semicolon(t: &Text<'_>, from: usize) -> bool {
    (from..t.len()).any(|p| {
        let c = t.at(p);
        c == 0x3B || is_space(c)
    })
}

/// Whether the code point `c` matches the ASCII character `lo` (lowercase)
/// of a `re.IGNORECASE` `str` pattern: `sre` compares simple lowercase
/// mappings and adds the `_casefix` equivalences, which for ASCII letters
/// are `İ ı` (i), `K` (KELVIN SIGN, k) and `ſ` (LONG S, s).
fn ignorecase_eq(c: u32, lo: u8) -> bool {
    if c < 0x80 {
        return (c as u8).to_ascii_lowercase() == lo;
    }
    matches!(
        (lo, c),
        (b'i', 0x130 | 0x131) | (b'k', 0x212A) | (b's', 0x17F)
    )
}

/// Whether `elem` can be matched natively as the `%s` of
/// `re.compile(r'</\s*%s\s*>' % elem, re.I)`: every character is a regex
/// literal whose case-insensitive matches [`ignorecase_eq`] knows.
pub(crate) fn is_simple_cdata_elem(elem: &str) -> bool {
    !elem.is_empty()
        && elem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

/// `re.compile(r'</\s*%s\s*>' % elem, re.I).search(rawdata, from)` for a
/// [`is_simple_cdata_elem`] `elem`: the start of the match.
pub(crate) fn cdata_end(t: &Text<'_>, elem: &str, from: usize) -> Option<usize> {
    let lowered: Vec<u8> = elem.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let mut p = from;
    loop {
        let q = t.find_str("</", p)?;
        let mut r = t.skip_space(q + 2);
        let mut ok = true;
        for &lo in &lowered {
            match t.get(r) {
                Some(c) if ignorecase_eq(c, lo) => r += 1,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && t.is(t.skip_space(r), b'>') {
            return Some(q);
        }
        p = q + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Text<'_> {
        Text::fresh(s)
    }

    #[test]
    fn locate_handles_values_and_slashes() {
        let s = "<a href=x/>";
        assert_eq!(locate_starttag_end(&text(s), 0), Some(10));
        let s = "<br/>";
        assert_eq!(locate_starttag_end(&text(s), 0), Some(4));
        let s = "<a b='x>";
        assert_eq!(locate_starttag_end(&text(s), 0), Some(4));
        let s = "<a\x00b>";
        assert_eq!(locate_starttag_end(&text(s), 0), Some(2));
    }

    #[test]
    fn attr_value_backtracking() {
        // `a= 'x` (unclosed): the value backtracks to empty.
        let t = text("<p a= 'x>");
        let m = attrfind(&t, 3).expect("match");
        let ((rest_a, rest_b), (va, vb)) = m.value.expect("value");
        assert_eq!((rest_a, rest_b, va, vb), (4, 5, 5, 5));
        assert_eq!(m.end, 6);
        // `a=='x`: `=+` gives one `=` back and the bare value starts there.
        let t = text("<p a=='x>");
        let m = attrfind(&t, 3).expect("match");
        assert_eq!(m.value.map(|(_, v)| v), Some((5, 8)));
    }

    #[test]
    fn references() {
        assert_eq!(charref(&text("&#12x;"), 0), Some(((2, 4), 5)));
        assert_eq!(charref(&text("&#12a;"), 0), None);
        assert_eq!(charref(&text("&#x4g"), 0), Some(((2, 4), 5)));
        assert_eq!(entityref(&text("&a.b"), 0), Some(((1, 2), 3)));
        assert_eq!(entityref(&text("&amp;"), 0), Some(((1, 4), 5)));
        assert_eq!(entityref(&text("&amp"), 0), None);
    }

    #[test]
    fn closers() {
        assert_eq!(comment_close(&text("<!--->"), 4), None);
        assert_eq!(comment_close(&text("<!-- a --->"), 4), Some((8, 11)));
        assert_eq!(
            marked_section_close(&text("<![CDATA[x] ]>"), 3),
            Some((10, 14))
        );
        assert_eq!(cdata_end(&text("x</ſcript >"), "script", 0), Some(1));
        assert_eq!(cdata_end(&text("x</scripty>"), "script", 0), None);
    }
}
