/// Compute CPython 3.12's `(detected at line N)` line number for an
/// unterminated string / bytes / f-string literal that opened on `start_line`
/// (1-based) at `chars[start]` and failed at `chars[..end]`.
///
/// When `at_eof` is true, a single trailing line ending (`\r\n`, `\n`, or `\r`)
/// terminates the final line rather than starting an empty line after it.
#[cold]
fn unterminated_literal_line(
    chars: &[char],
    start: usize,
    end: usize,
    start_line: u32,
    at_eof: bool,
) -> u32 {
    let mut slice = &chars[start.min(chars.len())..end.min(chars.len())];
    if at_eof {
        if let Some(rest) = slice.strip_suffix(&['\r', '\n']) {
            slice = rest;
        } else if let Some(rest) = slice.strip_suffix(&['\n']) {
            slice = rest;
        } else if let Some(rest) = slice.strip_suffix(&['\r']) {
            slice = rest;
        }
    }
    let mut breaks = 0u32;
    let mut i = 0;
    while i < slice.len() {
        if slice[i] == '\r' {
            breaks += 1;
            if slice.get(i + 1) == Some(&'\n') {
                i += 2;
            } else {
                i += 1;
            }
        } else if slice[i] == '\n' {
            breaks += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    start_line + breaks
}

#[cold]
fn unterminated_string_error(
    chars: &[char],
    start: usize,
    end: usize,
    start_line: u32,
    triple: bool,
    at_eof: bool,
) -> PyError {
    let line = unterminated_literal_line(chars, start, end, start_line, at_eof);
    if triple {
        PyError::lex(format!(
            "unterminated triple-quoted string literal (detected at line {line})"
        ))
    } else {
        PyError::lex(format!(
            "unterminated string literal (detected at line {line})"
        ))
    }
}

fn lex_string(
    chars: &[char],
    start: usize,
    start_line: u32,
    raw: bool,
    first_invalid: &mut Option<String>,
) -> Result<(Token, usize)> {
    let quote = chars[start];

    // Triple-quoted strings
    if chars.get(start + 1) == Some(&quote) && chars.get(start + 2) == Some(&quote) {
        let content_start = start + 3;
        let mut pos = content_start;
        let mut out = String::new();
        loop {
            if pos + 2 < chars.len()
                && chars[pos] == quote
                && chars[pos + 1] == quote
                && chars[pos + 2] == quote
            {
                return Ok((Token::Str(out), pos + 3));
            }
            match chars.get(pos) {
                None => {
                    return Err(unterminated_string_error(
                        chars,
                        start,
                        chars.len(),
                        start_line,
                        true,
                        true,
                    ));
                }
                Some(&'\\') if raw => {
                    // In raw mode: backslash is kept literally.
                    // A backslash before the quote character prevents the quote from
                    // ending the string, but the backslash itself is included in the output.
                    // A backslash at end of input is a syntax error.
                    let next = chars.get(pos + 1).copied().ok_or_else(|| {
                        unterminated_string_error(chars, start, chars.len(), start_line, true, true)
                    })?;
                    out.push('\\');
                    if next == '\r' && chars.get(pos + 2) == Some(&'\n') {
                        out.push('\n');
                        pos += 3;
                    } else if next == '\r' {
                        out.push('\n');
                        pos += 2;
                    } else {
                        out.push(next);
                        pos += 2;
                    }
                }
                Some(&'\\') => {
                    pos += 1;
                    let escaped = chars.get(pos).copied().ok_or_else(|| {
                        unterminated_string_error(chars, start, chars.len(), start_line, true, true)
                    })?;
                    // \<newline> inside a triple-quoted string: skip both
                    // (line continuation within the string literal, same as CPython).
                    // Also handle CRLF (\r\n): \<CR><LF> drops all three characters.
                    if escaped == '\n' {
                        pos += 1;
                    } else if escaped == '\r' {
                        pos += 1;
                        // If \r is followed by \n (CRLF), skip the \n too.
                        if chars.get(pos) == Some(&'\n') {
                            pos += 1;
                        }
                    } else {
                        let (s, next_pos) = parse_escape(chars, pos, content_start, first_invalid)?;
                        out.push_str(&s);
                        pos = next_pos;
                    }
                }
                Some(&'\r') => {
                    // Normalize CR and CRLF to LF inside triple-quoted strings,
                    // matching CPython's universal-newline handling (tokenize.c).
                    pos += 1;
                    if chars.get(pos) == Some(&'\n') {
                        pos += 1;
                    }
                    out.push('\n');
                }
                Some(&c) => {
                    out.push(c);
                    pos += 1;
                }
            }
        }
    }

    let content_start = start + 1;
    let mut pos = content_start;
    let mut out = String::new();

    while let Some(c) = chars.get(pos).copied() {
        if c == quote {
            return Ok((Token::Str(out), pos + 1));
        }
        if c == '\n' || c == '\r' {
            return Err(unterminated_string_error(
                chars, start, pos, start_line, false, false,
            ));
        }
        if c == '\\' {
            if raw {
                // In raw mode: backslash is kept literally.
                // A backslash before the quote character prevents the quote from
                // ending the string, but the backslash itself is included in the output.
                // A backslash at end of input is a syntax error.
                let next = chars.get(pos + 1).copied().ok_or_else(|| {
                    unterminated_string_error(chars, start, chars.len(), start_line, false, true)
                })?;
                out.push('\\');
                if next == '\r' && chars.get(pos + 2) == Some(&'\n') {
                    out.push('\n');
                    pos += 3;
                } else if next == '\r' {
                    out.push('\n');
                    pos += 2;
                } else {
                    out.push(next);
                    pos += 2;
                }
                continue;
            }
            pos += 1;
            let escaped = chars.get(pos).copied().ok_or_else(|| {
                unterminated_string_error(chars, start, chars.len(), start_line, false, true)
            })?;
            // \<newline>: line continuation — consume backslash and newline, add nothing.
            // Also handle CRLF: \<CR><LF> drops all three characters.
            if escaped == '\n' {
                pos += 1;
            } else if escaped == '\r' {
                pos += 1;
                if chars.get(pos) == Some(&'\n') {
                    pos += 1;
                }
            } else {
                let (s, next_pos) = parse_escape(chars, pos, content_start, first_invalid)?;
                out.push_str(&s);
                pos = next_pos;
            }
            continue;
        }
        out.push(c);
        pos += 1;
    }

    Err(unterminated_string_error(
        chars,
        start,
        chars.len(),
        start_line,
        false,
        true,
    ))
}
