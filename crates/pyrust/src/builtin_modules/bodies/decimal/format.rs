//! `Decimal.__format__`: the PEP 3101 format specification mini-language
//! for decimals (`[[fill]align][sign][z][#][0][width][,][.precision][type]`).

use super::arith::{rescale, round_places};
use super::context::Ctx;
use super::number::Dec;

/// `locale.CHAR_MAX`: terminates a locale grouping list.
pub(super) const CHAR_MAX: i64 = 127;

/// A parsed format specifier (`_parse_format_specifier`'s dict).
pub(super) struct Spec {
    pub(super) fill: char,
    pub(super) align: char,
    pub(super) sign: char,
    pub(super) no_neg_0: bool,
    pub(super) alt: bool,
    pub(super) zeropad: bool,
    pub(super) minimumwidth: usize,
    pub(super) thousands_sep: String,
    /// Group sizes from the right, in `locale.localeconv()['grouping']`
    /// form: a trailing `0` repeats the previous size, `CHAR_MAX` stops.
    pub(super) grouping: Vec<i64>,
    pub(super) decimal_point: String,
    pub(super) precision: Option<i64>,
    /// The presentation type (`None` when omitted; `n` is stored as `g`).
    pub(super) kind: Option<char>,
    /// The specifier used type `n`: separators come from the locale.
    pub(super) locale_aware: bool,
}

/// Why a format specifier was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpecError {
    /// CPython's `ValueError: invalid format string`.
    Invalid,
    /// A width or precision that does not fit `Py_ssize_t`.
    Overflow,
}

/// A width / precision digit run as a `Py_ssize_t`.
fn parse_size(digits: &str) -> Result<i64, SpecError> {
    digits.parse::<i64>().map_err(|_| SpecError::Overflow)
}

/// Parse a format specifier.
pub(super) fn parse_spec(text: &str) -> Result<Spec, SpecError> {
    parse_spec_inner(text)?.ok_or(SpecError::Invalid)
}

fn parse_spec_inner(text: &str) -> Result<Option<Spec>, SpecError> {
    let chars: Vec<char> = text.chars().collect();
    let is_align = |c: char| matches!(c, '<' | '>' | '=' | '^');
    let mut pos = 0;
    let mut fill = None;
    let mut align = None;
    if chars.len() >= 2 && is_align(chars[1]) {
        fill = Some(chars[0]);
        align = Some(chars[1]);
        pos = 2;
    } else if chars.first().copied().is_some_and(is_align) {
        align = Some(chars[0]);
        pos = 1;
    }
    let at = |pos: usize| chars.get(pos).copied();
    let mut sign = '-';
    if let Some(c @ ('-' | '+' | ' ')) = at(pos) {
        sign = c;
        pos += 1;
    }
    let no_neg_0 = at(pos) == Some('z');
    pos += usize::from(no_neg_0);
    let alt = at(pos) == Some('#');
    pos += usize::from(alt);
    let zeropad = at(pos) == Some('0');
    pos += usize::from(zeropad);
    let digits_from = |start: usize| -> usize {
        chars[start..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    // The minimum width cannot start with a zero (that is the zero-padding
    // flag).
    let mut minimumwidth = 0usize;
    let width_len = digits_from(pos);
    if width_len > 0 {
        if chars[pos] == '0' {
            return Ok(None);
        }
        let width: String = chars[pos..pos + width_len].iter().collect();
        minimumwidth = usize::try_from(parse_size(&width)?).map_err(|_| SpecError::Overflow)?;
        pos += width_len;
    }
    let comma = at(pos) == Some(',');
    pos += usize::from(comma);
    let mut precision = None;
    if at(pos) == Some('.') {
        let len = digits_from(pos + 1);
        if len == 0 || (len > 1 && chars[pos + 1] == '0') {
            return Ok(None);
        }
        let digits: String = chars[pos + 1..pos + 1 + len].iter().collect();
        precision = Some(parse_size(&digits)?);
        pos += 1 + len;
    }
    let mut kind = None;
    if let Some(c @ ('e' | 'E' | 'f' | 'F' | 'g' | 'G' | 'n' | 'N' | '%')) = at(pos) {
        kind = Some(c);
        pos += 1;
    }
    if pos != chars.len() {
        return Ok(None);
    }
    // zeropad conflicts with an explicit fill character or alignment
    if zeropad && (fill.is_some() || align.is_some()) {
        return Ok(None);
    }
    // if format type is 'g' or 'G' then a precision of 0 makes little
    // sense; convert it to 1.  Same if format type is unspecified.
    if precision == Some(0) && matches!(kind, None | Some('g' | 'G' | 'n' | 'N')) {
        precision = Some(1);
    }
    let mut locale_aware = false;
    if let Some(c @ ('n' | 'N')) = kind {
        // apart from separators, 'n' / 'N' behave just like 'g' / 'G'
        kind = Some(if c == 'n' { 'g' } else { 'G' });
        if comma {
            return Ok(None);
        }
        locale_aware = true;
    }
    Ok(Some(Spec {
        fill: fill.unwrap_or(' '),
        align: align.unwrap_or('>'),
        sign,
        no_neg_0,
        alt,
        zeropad,
        minimumwidth,
        thousands_sep: if comma {
            ",".to_string()
        } else {
            String::new()
        },
        grouping: vec![3, 0],
        decimal_point: ".".to_string(),
        precision,
        kind,
        locale_aware,
    }))
}

/// `_format_sign`.
fn format_sign(is_negative: bool, spec: &Spec) -> &'static str {
    if is_negative {
        "-"
    } else {
        match spec.sign {
            ' ' => " ",
            '+' => "+",
            _ => "",
        }
    }
}

/// `_format_align`: pad `sign + body` to the minimum width.
fn format_align(sign: &str, body: &str, spec: &Spec) -> String {
    let used = sign.chars().count() + body.chars().count();
    let pad = spec.minimumwidth.saturating_sub(used);
    let fill = |n: usize| -> String { std::iter::repeat_n(spec.fill, n).collect() };
    match spec.align {
        '<' => format!("{sign}{body}{}", fill(pad)),
        '=' => format!("{sign}{}{body}", fill(pad)),
        '^' => {
            let half = pad / 2;
            format!("{}{sign}{body}{}", fill(half), fill(pad - half))
        }
        _ => format!("{}{sign}{body}", fill(pad)),
    }
}

/// `_insert_thousands_sep`: insert separators into a digit string, zero
/// padding on the left to at least `min_width` characters.  `None` is an
/// unrecognised grouping.
fn insert_thousands_sep(digits: &str, spec: &Spec, min_width: i64) -> Option<String> {
    let sep_len = spec.thousands_sep.chars().count() as i64;
    let grouping = &spec.grouping;
    // `_group_lengths`: the group sizes as a (possibly endless) sequence.
    let (fixed, repeat): (&[i64], Option<i64>) = match grouping.last() {
        None => (&[], None),
        Some(0) if grouping.len() >= 2 => (
            &grouping[..grouping.len() - 1],
            Some(grouping[grouping.len() - 2]),
        ),
        Some(&CHAR_MAX) => (&grouping[..grouping.len() - 1], None),
        Some(_) => return None,
    };
    let mut remaining = digits;
    let mut min_width = min_width;
    let mut groups: Vec<String> = Vec::new();
    let take = |remaining: &mut &str, l: usize| -> String {
        let len = remaining.len();
        let mut group = "0".repeat(l.saturating_sub(len));
        let split = len.saturating_sub(l);
        group.push_str(&remaining[split..]);
        *remaining = &remaining[..split];
        group
    };
    let mut index = 0usize;
    let mut finished = false;
    loop {
        let size = match fixed.get(index) {
            Some(&size) => size,
            None => match repeat {
                Some(size) => size,
                None => break,
            },
        };
        index += 1;
        if size <= 0 {
            return None;
        }
        let l = (remaining.len() as i64).max(min_width).max(1).min(size);
        groups.push(take(&mut remaining, l as usize));
        min_width -= l;
        if remaining.is_empty() && min_width <= 0 {
            finished = true;
            break;
        }
        min_width -= sep_len;
    }
    if !finished {
        let l = (remaining.len() as i64).max(min_width).max(1);
        groups.push(take(&mut remaining, l as usize));
    }
    groups.reverse();
    Some(groups.join(&spec.thousands_sep))
}

/// `_format_number`: assemble sign, integer part, fraction and exponent.
fn format_number(
    is_negative: bool,
    intpart: &str,
    fracpart: &str,
    exp: i64,
    spec: &Spec,
) -> Option<String> {
    let sign = format_sign(is_negative, spec);
    let mut frac = String::new();
    if !fracpart.is_empty() || spec.alt {
        frac.push_str(&spec.decimal_point);
        frac.push_str(fracpart);
    }
    let kind = spec.kind.unwrap_or('g');
    if exp != 0 || matches!(kind, 'e' | 'E') {
        frac.push(if matches!(kind, 'E' | 'G') { 'E' } else { 'e' });
        if exp >= 0 {
            frac.push('+');
        }
        frac.push_str(&exp.to_string());
    }
    if kind == '%' {
        frac.push('%');
    }
    let min_width = if spec.zeropad {
        spec.minimumwidth as i64 - frac.chars().count() as i64 - sign.len() as i64
    } else {
        0
    };
    let intpart = insert_thousands_sep(intpart, spec, min_width)?;
    Some(format_align(sign, &format!("{intpart}{frac}"), spec))
}

/// `Decimal.__format__` for a parsed specifier.  `None` is an invalid
/// grouping.
pub(super) fn format_dec(value: &Dec, spec: &mut Spec, ctx: &Ctx) -> Option<String> {
    // special values don't care about the type or precision
    if value.is_special() {
        let sign = format_sign(value.sign, spec);
        let mut body = value.copy_abs().to_string(false, ctx.capitals);
        if spec.kind == Some('%') {
            body.push('%');
        }
        return Some(format_align(sign, &body, spec));
    }
    // a type of None defaults to 'g' or 'G', depending on context
    let kind = match spec.kind {
        Some(kind) => kind,
        None => {
            let kind = if ctx.capitals { 'G' } else { 'g' };
            spec.kind = Some(kind);
            kind
        }
    };
    let mut d = value.clone();
    // if type is '%', adjust exponent of self accordingly
    if kind == '%' {
        d.exp += 2;
    }
    // round if necessary, taking rounding mode from the context
    let rounding = ctx.rounding;
    if let Some(precision) = spec.precision {
        match kind {
            'e' | 'E' => d = round_places(&d, precision + 1, rounding),
            'f' | 'F' | '%' => d = rescale(&d, -precision, rounding),
            _ if d.len() > precision => d = round_places(&d, precision, rounding),
            _ => {}
        }
    }
    // special case: zeros with a positive exponent can't be represented in
    // fixed point; rescale them to 0e0.
    if !d.is_nonzero() && d.exp > 0 && matches!(kind, 'f' | 'F' | '%') {
        d = rescale(&d, 0, rounding);
    }
    let adjusted_sign = d.sign && !(!d.is_nonzero() && spec.no_neg_0);
    // figure out placement of the decimal point
    let leftdigits = d.exp + d.len();
    let dotplace = match kind {
        'e' | 'E' => match spec.precision {
            Some(precision) if !d.is_nonzero() => 1 - precision,
            _ => 1,
        },
        'f' | 'F' | '%' => leftdigits,
        _ => {
            if d.exp <= 0 && leftdigits > -6 {
                leftdigits
            } else {
                1
            }
        }
    };
    // find digits before and after decimal point, and get exponent
    let (intpart, fracpart);
    if dotplace < 0 {
        intpart = "0".to_string();
        fracpart = format!("{}{}", "0".repeat((-dotplace) as usize), d.int);
    } else if dotplace > d.len() {
        intpart = format!("{}{}", d.int, "0".repeat((dotplace - d.len()) as usize));
        fracpart = String::new();
    } else {
        let split = dotplace as usize;
        intpart = if split == 0 {
            "0".to_string()
        } else {
            d.int[..split].to_string()
        };
        fracpart = d.int[split..].to_string();
    }
    let exp = leftdigits - dotplace;
    // done with the decimal-specific stuff; hand over to the number
    // formatting
    format_number(adjusted_sign, &intpart, &fracpart, exp, spec)
}
