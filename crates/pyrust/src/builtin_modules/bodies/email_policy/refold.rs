//! `email._header_value_parser._refold_parse_tree` and `_fold_as_ew` for the
//! parse tree of an unstructured header (a flat list of whitespace and
//! non-whitespace terminals), plus `email._encoded_words.encode`.
//!
//! CPython 3.12.3 encodes only the words of a header that need it, as
//! RFC 2047 encoded words whose content encoding is the shorter of `q` and
//! `b` (`q` is kept when it is up to four characters longer), merges adjacent
//! encoded words, and starts a new line when a word does not fit.  Lengths and
//! offsets are in code points, like Python's.

use std::collections::VecDeque;

use crate::builtin_modules::email_base64mime::b64_encode_bytes;

/// Python's `WSP`.
fn is_wsp(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

fn is_py_space(ch: char) -> bool {
    pyrust_builtins::string::is_python_space_cp(ch as u32)
}

/// `_QByteMap`: a byte of a `q` encoded word.
fn q_byte(byte: u8, out: &mut String) {
    match byte {
        b' ' => out.push('_'),
        b'-' | b'!' | b'*' | b'+' | b'/' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
            out.push(byte as char)
        }
        _ => out.push_str(&format!("={byte:02X}")),
    }
}

/// `email._encoded_words.encode(string, charset='utf-8')`.
pub(super) fn encode_word(text: &[char]) -> String {
    let string: String = text.iter().collect();
    let bytes = string.as_bytes();
    let mut q = String::new();
    for byte in bytes {
        q_byte(*byte, &mut q);
    }
    let b_len = bytes.len().div_ceil(3) * 4;
    // Bias toward q: it wins unless it is five or more characters longer.
    if q.len() < b_len + 5 {
        format!("=?utf-8?q?{q}?=")
    } else {
        format!("=?utf-8?b?{}?=", b64_encode_bytes(bytes))
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_q(encoded: &str) -> Vec<u8> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'_' => out.push(b' '),
            b'=' => {
                let pair = bytes
                    .get(i + 1)
                    .zip(bytes.get(i + 2))
                    .and_then(|(hi, lo)| Some(hex_value(*hi)? << 4 | hex_value(*lo)?));
                if let Some(value) = pair {
                    out.push(value);
                    i += 2;
                } else {
                    out.push(b'=');
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    out
}

fn decode_b(encoded: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for byte in encoded.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The text of the encoded word `=?utf-8?q|b?...?=` (the only words this
/// module produces), or `None` when `token` is anything else.
fn decode_word(token: &str) -> Option<String> {
    let inner = token.strip_prefix("=?")?.strip_suffix("?=")?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?;
    let encoding = parts.next()?;
    let encoded = parts.next()?;
    if !charset.eq_ignore_ascii_case("utf-8") {
        return None;
    }
    let bytes = match encoding {
        "q" | "Q" => decode_q(encoded),
        "b" | "B" => decode_b(encoded)?,
        _ => return None,
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `str(get_unstructured(text))`: the text with its encoded words decoded
/// and the whitespace between two encoded words dropped.
fn decode_unstructured(text: &str) -> String {
    struct Token {
        text: String,
        whitespace: bool,
        word: bool,
    }
    let mut tokens: Vec<Token> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let first = rest.chars().next().unwrap_or(' ');
        let (token, tail) = if is_wsp(first) {
            let end = rest
                .char_indices()
                .find(|(_, ch)| !is_py_space(*ch))
                .map_or(rest.len(), |(index, _)| index);
            rest.split_at(end)
        } else {
            let end = rest
                .char_indices()
                .find(|(_, ch)| is_wsp(*ch))
                .map_or(rest.len(), |(index, _)| index);
            rest.split_at(end)
        };
        rest = tail;
        if is_wsp(first) {
            tokens.push(Token {
                text: token.to_string(),
                whitespace: true,
                word: false,
            });
        } else if let Some(decoded) = decode_word(token) {
            let n = tokens.len();
            if n >= 2 && tokens[n - 1].whitespace && tokens[n - 2].word {
                tokens[n - 1].text.clear();
            }
            tokens.push(Token {
                text: decoded,
                whitespace: false,
                word: true,
            });
        } else {
            tokens.push(Token {
                text: token.to_string(),
                whitespace: false,
                word: false,
            });
        }
    }
    tokens.into_iter().map(|token| token.text).collect()
}

type Line = Vec<char>;

fn len_of(line: &Line) -> i64 {
    line.len() as i64
}

/// `_steal_trailing_WSP_if_exists(lines)`.
fn steal_trailing_wsp(lines: &mut [Line]) -> Line {
    if let Some(last) = lines.last_mut()
        && last.last().is_some_and(|ch| is_wsp(*ch))
    {
        return vec![last.pop().unwrap_or(' ')];
    }
    Vec::new()
}

/// `_fold_as_ew(to_encode, lines, maxlen, last_ew, True, charset)` for the
/// `utf-8` / `us-ascii` charsets (both encode as `utf-8`).
fn fold_as_ew(
    mut to_encode: Vec<char>,
    lines: &mut Vec<Line>,
    maxlen: i64,
    last_ew: Option<usize>,
) -> Result<Option<usize>, String> {
    if let Some(start) = last_ew {
        let mut tail: String = lines
            .last()
            .map(|line| line[start.min(line.len())..].iter().collect())
            .unwrap_or_default();
        tail.extend(to_encode.iter());
        to_encode = decode_unstructured(&tail).chars().collect();
        if let Some(line) = lines.last_mut() {
            line.truncate(start);
        }
    }
    if to_encode.first().is_some_and(|ch| is_wsp(*ch)) {
        // Joining this to non-encoded text: do not encode the leading blank.
        let leading = to_encode.remove(0);
        if lines.last().map_or(0, len_of) == maxlen {
            let stolen = steal_trailing_wsp(lines);
            lines.push(stolen);
        }
        if let Some(line) = lines.last_mut() {
            line.push(leading);
        }
    }
    let mut trailing_wsp = None;
    if to_encode.last().is_some_and(|ch| is_wsp(*ch)) {
        trailing_wsp = to_encode.pop();
    }
    let mut new_last_ew = last_ew.unwrap_or_else(|| lines.last().map_or(0, Vec::len));

    // The RFC 2047 chrome takes 7 characters plus the charset name.
    let chrome_len = "utf-8".len() as i64 + 7;
    if chrome_len + 1 >= maxlen {
        return Err("max_line_length is too small to fit an encoded word".to_string());
    }
    while !to_encode.is_empty() {
        let remaining_space = maxlen - lines.last().map_or(0, len_of);
        let text_space = remaining_space - chrome_len;
        if text_space <= 0 {
            lines.push(vec![' ']);
            continue;
        }
        let mut take =
            usize::try_from(text_space).map_or(to_encode.len(), |n| n.min(to_encode.len()));
        let mut encoded = encode_word(&to_encode[..take]);
        while encoded.chars().count() as i64 > remaining_space && take > 0 {
            take -= 1;
            encoded = encode_word(&to_encode[..take]);
        }
        if let Some(line) = lines.last_mut() {
            line.extend(encoded.chars());
        }
        to_encode.drain(..take);
        if !to_encode.is_empty() {
            lines.push(vec![' ']);
            new_last_ew = 1;
        }
    }
    if let (Some(wsp), Some(line)) = (trailing_wsp, lines.last_mut()) {
        line.push(wsp);
    }
    Ok(Some(new_last_ew))
}

/// The terminals of `get_unstructured(text)` for a text without encoded
/// words: runs of whitespace (`get_fws`) and runs of anything else.
fn terminals(text: &str) -> Vec<Vec<char>> {
    let mut out: Vec<Vec<char>> = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let end = if is_wsp(first) {
            rest.char_indices()
                .find(|(_, ch)| !is_py_space(*ch))
                .map_or(rest.len(), |(index, _)| index)
        } else {
            rest.char_indices()
                .find(|(_, ch)| is_wsp(*ch))
                .map_or(rest.len(), |(index, _)| index)
        };
        let (token, tail) = rest.split_at(end);
        out.push(token.chars().collect());
        rest = tail;
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Charset {
    Ascii,
    Utf8,
}

/// `_refold_parse_tree` of the header `name: text` (`text` is unstructured and
/// holds no encoded word) for a policy that does not allow UTF-8.  Fails with
/// the message of CPython's `HeaderParseError`.
pub(super) fn refold_unstructured(
    name: &str,
    text: &str,
    maxlen: i64,
    linesep: &str,
) -> Result<String, String> {
    let mut lines: Vec<Line> = vec![format!("{name}: ").chars().collect()];
    let mut last_ew: Option<usize> = None;
    let mut last_charset: Option<Charset> = None;
    let mut want_encoding = false;
    let mut parts: VecDeque<Vec<char>> = terminals(text).into();
    while let Some(part) = parts.pop_front() {
        let charset = if part.iter().all(char::is_ascii) {
            Charset::Ascii
        } else {
            want_encoding = true;
            Charset::Utf8
        };
        if want_encoding {
            if last_ew.is_some()
                && last_charset != Some(charset)
                && last_charset == Some(Charset::Utf8)
                && charset != Charset::Ascii
            {
                last_ew = None;
            }
            last_ew = fold_as_ew(part, &mut lines, maxlen, last_ew)?;
            last_charset = Some(charset);
            want_encoding = false;
            continue;
        }
        let part_len = len_of(&part);
        if part_len <= maxlen - lines.last().map_or(0, len_of) {
            if let Some(line) = lines.last_mut() {
                line.extend(part);
            }
            continue;
        }
        // Too long to fit: break at a syntactic break if the part then fits.
        if part_len < maxlen {
            let newline = steal_trailing_wsp(&mut lines);
            if !newline.is_empty() || is_wsp(part[0]) {
                let mut line = newline;
                line.extend(part);
                lines.push(line);
                last_ew = None;
                continue;
            }
        }
        // Not even that works: wrap it as an encoded word.
        parts.push_front(part);
        want_encoding = true;
    }
    let lines: Vec<String> = lines
        .into_iter()
        .map(|line| line.into_iter().collect())
        .collect();
    Ok(format!("{}{linesep}", lines.join(linesep)))
}
