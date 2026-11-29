//! Native scanners for the fixed regular expressions of
//! `Lib/configparser.py`.
//!
//! The patterns are still compiled (they are class attributes users read and
//! override), but while `self.SECTCRE` / `self._optcre` / ... are the ones
//! the module compiled, the parser matches them with these scanners instead
//! of running pyrust's pure-Python `re`.  Each scanner returns exactly the
//! spans `re` would, backtracking included, over a `str`'s code points.

const NL: u32 = '\n' as u32;

use super::support::is_space;

/// First index at or after `from` that is not whitespace (or `v.len()`).
fn ws_end(v: &[u32], from: usize) -> usize {
    v[from..]
        .iter()
        .position(|&c| !is_space(c))
        .map_or(v.len(), |p| from + p)
}

/// First index at or after `from` holding a newline (or `v.len()`).
fn nl_from(v: &[u32], from: usize) -> usize {
    v[from..]
        .iter()
        .position(|&c| c == NL)
        .map_or(v.len(), |p| from + p)
}

/// `$` (no `MULTILINE`) at `p`: the end, or a final newline.
fn dollar(v: &[u32], p: usize) -> bool {
    p == v.len() || (p + 1 == v.len() && v[p] == NL)
}

/// `SECTCRE.match(value)`: `\[(?P<header>.+)\]` (VERBOSE) — the span of
/// `header`.
pub(super) fn match_section(v: &[u32]) -> Option<(usize, usize)> {
    if v.first() != Some(&u32::from(b'[')) {
        return None;
    }
    // `.+` runs to the first newline, then gives back characters until a
    // `]` follows; it keeps at least one.
    let end = nl_from(v, 1);
    (2..end)
        .rev()
        .find(|&k| v[k] == u32::from(b']'))
        .map(|k| (1, k))
}

/// The spans of an `OPTCRE` / `OPTCRE_NV` match.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct OptMatch {
    /// `option` (always starts at 0).
    pub(super) option_end: usize,
    /// `vi` and `value`, `None` for a valueless (`OPTCRE_NV`) match.
    pub(super) vi: Option<(usize, usize)>,
    pub(super) value: Option<(usize, usize)>,
}

/// `_optcre.match(value)` for the `_OPT_TMPL` (`nv == false`) or
/// `_OPT_NV_TMPL` pattern built from `delims` (the alternation's literal
/// alternatives, in order):
///
/// ```text
/// (?P<option>.*?)\s*(?P<vi>d1|d2|...)\s*(?P<value>.*)$
/// (?P<option>.*?)\s*(?:(?P<vi>d1|d2|...)\s*(?P<value>.*))?$
/// ```
pub(super) fn match_option(v: &[u32], delims: &[Vec<u32>], nv: bool) -> Option<OptMatch> {
    // The lazy `.*?` tries every end up to the first newline.
    let first_nl = nl_from(v, 0);
    for i in 0..=first_nl {
        let kmax = ws_end(v, i);
        for k in (i..=kmax).rev() {
            for d in delims {
                if !v[k..].starts_with(d) {
                    continue;
                }
                let after = k + d.len();
                let jmax = ws_end(v, after);
                for j in (after..=jmax).rev() {
                    // `.*` runs to the next newline; only its full extent
                    // can be followed by `$`.
                    let e = nl_from(v, j);
                    if dollar(v, e) {
                        return Some(OptMatch {
                            option_end: i,
                            vi: Some((k, after)),
                            value: Some((j, e)),
                        });
                    }
                }
            }
            if nv && dollar(v, k) {
                return Some(OptMatch {
                    option_end: i,
                    vi: None,
                    value: None,
                });
            }
        }
    }
    None
}

/// `NONSPACECRE.search(line)` (`\S`): the index of the first non-whitespace
/// character.
pub(super) fn search_nonspace(v: &[u32]) -> Option<usize> {
    v.iter().position(|&c| !is_space(c))
}

/// The two interpolation key patterns: `%\(([^)]+)\)s` and `\$\{([^}]+)\}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyPattern {
    Basic,
    Extended,
}

impl KeyPattern {
    fn parts(self) -> (u32, u32, u32, Option<u32>) {
        match self {
            KeyPattern::Basic => ('%' as u32, '(' as u32, ')' as u32, Some('s' as u32)),
            KeyPattern::Extended => ('$' as u32, '{' as u32, '}' as u32, None),
        }
    }

    /// `_KEYCRE.match(v)`: `(group(1) span, end)`.
    pub(super) fn match_at(self, v: &[u32]) -> Option<((usize, usize), usize)> {
        let (sigil, open, close, suffix) = self.parts();
        if v.len() < 2 || v[0] != sigil || v[1] != open {
            return None;
        }
        // `[^)]+` stops at the first closer; backtracking cannot help, as the
        // closer must follow it.
        let at = v[2..].iter().position(|&c| c == close)? + 2;
        if at == 2 {
            return None;
        }
        match suffix {
            Some(s) => (v.get(at + 1) == Some(&s)).then_some(((2, at), at + 2)),
            None => Some(((2, at), at + 1)),
        }
    }

    /// `_KEYCRE.sub('', v)`.
    pub(super) fn sub_empty(self, v: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(v.len());
        let mut p = 0;
        while p < v.len() {
            if let Some((_, end)) = self.match_at(&v[p..]) {
                p += end;
            } else {
                out.push(v[p]);
                p += 1;
            }
        }
        out
    }
}

/// `GETTERCRE.match(name)` (`^get(?P<name>.+)$`): the converter name.
pub(super) fn match_getter(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("get")?;
    let end = rest.find('\n').unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    // `$` matches at the end or before a final newline.
    (end == rest.len() || end + 1 == rest.len()).then(|| &rest[..end])
}

/// `re.escape(s)` for a `str` (CPython 3.7+ escapes only these).
pub(super) fn re_escape(s: &str) -> String {
    // Only ASCII characters are escaped, so slicing at them is always on a
    // character boundary (and never splits a CESU-8 surrogate).
    let mut out = String::with_capacity(s.len() * 2);
    let mut last = 0;
    for (i, b) in s.bytes().enumerate() {
        if b"()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(&b) {
            out.push_str(&s[last..i]);
            out.push('\\');
            last = i;
        }
    }
    out.push_str(&s[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cps(s: &str) -> Vec<u32> {
        s.chars().map(u32::from).collect()
    }

    fn delims(ds: &[&str]) -> Vec<Vec<u32>> {
        ds.iter().map(|d| cps(d)).collect()
    }

    #[test]
    fn section_header_takes_the_last_bracket_of_the_first_line() {
        assert_eq!(match_section(&cps("[a]")), Some((1, 2)));
        assert_eq!(match_section(&cps("[a]b]c")), Some((1, 4)));
        assert_eq!(match_section(&cps("[]]")), Some((1, 2)));
        assert_eq!(match_section(&cps("[]")), None);
        assert_eq!(match_section(&cps("[a")), None);
        assert_eq!(match_section(&cps("[a]\nb]")), Some((1, 2)));
        assert_eq!(match_section(&cps("x[a]")), None);
    }

    #[test]
    fn option_lines_split_at_the_first_delimiter() {
        let d = delims(&["=", ":"]);
        let m = match_option(&cps("key = value"), &d, false).unwrap();
        assert_eq!(m.option_end, 3);
        assert_eq!(m.vi, Some((4, 5)));
        assert_eq!(m.value, Some((6, 11)));
        let m = match_option(&cps("a:b=c"), &d, false).unwrap();
        assert_eq!(m.option_end, 1);
        assert_eq!(match_option(&cps("novalue"), &d, false), None);
        let m = match_option(&cps("novalue"), &d, true).unwrap();
        assert_eq!((m.option_end, m.vi, m.value), (7, None, None));
        let m = match_option(&cps("=x"), &d, false).unwrap();
        assert_eq!(m.option_end, 0);
        // `\s*` after the delimiter may swallow a newline.
        let m = match_option(&cps("a=\nb"), &d, false).unwrap();
        assert_eq!(m.value, Some((3, 4)));
        // The empty alternation (`delimiters=()`) matches everywhere.
        let m = match_option(&cps("abc"), &delims(&[""]), false).unwrap();
        assert_eq!(
            (m.option_end, m.vi, m.value),
            (0, Some((0, 0)), Some((0, 3)))
        );
    }

    #[test]
    fn key_patterns() {
        assert_eq!(KeyPattern::Basic.match_at(&cps("%(a)s")), Some(((2, 3), 5)));
        assert_eq!(KeyPattern::Basic.match_at(&cps("%()s")), None);
        assert_eq!(KeyPattern::Basic.match_at(&cps("%(a)x")), None);
        assert_eq!(
            KeyPattern::Extended.match_at(&cps("${a:b}c")),
            Some(((2, 5), 6))
        );
        assert_eq!(
            KeyPattern::Basic.sub_empty(&cps("x%(a)sy%(b)")),
            cps("xy%(b)")
        );
    }

    #[test]
    fn getter_names() {
        assert_eq!(match_getter("getint"), Some("int"));
        assert_eq!(match_getter("get"), None);
        assert_eq!(match_getter("getx\n"), Some("x"));
        assert_eq!(match_getter("getx\ny"), None);
        assert_eq!(match_getter("other"), None);
    }

    #[test]
    fn escape_matches_cpython() {
        assert_eq!(re_escape("a b#c=:"), "a\\ b\\#c=:");
        assert_eq!(re_escape("->"), "\\->");
    }
}
