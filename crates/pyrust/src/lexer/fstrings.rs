/// Count the physical newlines in `chars[from..to]`.  Used to compute an
/// f-string field's line offset relative to the f-string's start (#2587).
fn count_newlines(chars: &[char], from: usize, to: usize) -> u32 {
    chars[from..to.min(chars.len())]
        .iter()
        .filter(|&&c| c == '\n')
        .count() as u32
}

/// Shared coordinate and delimiter context for lexing an f-string and its
/// replacement fields / nested format specs (#3435).
#[derive(Clone, Copy)]
struct FStringLexCtx {
    /// 1-based line number of line 1 of `chars` in the enclosing source
    /// (`1` for top-level source; the outer field's line for a nested sub-lexer;
    /// `0` when no outer line info is available).
    base_line: u32,
    /// 0-based column offset of line 1 of `chars` in the enclosing source.
    first_line_col_offset: u32,
    /// `chars` index where the f-string's content starts (after opening quotes).
    content_start: usize,
    /// Opening quote character (`'` or `"`).
    quote: char,
    /// Whether the enclosing f-string is triple-quoted.
    triple: bool,
}

impl FStringLexCtx {
    /// 0-based absolute column of `idx` on its physical line.
    fn col_at(self, chars: &[char], idx: usize) -> u32 {
        match chars[..idx.min(chars.len())]
            .iter()
            .rposition(|&c| c == '\n')
        {
            Some(nl) => (idx - (nl + 1)) as u32,
            None => idx as u32 + self.first_line_col_offset,
        }
    }

    /// Absolute `(1-based line, 0-based col)` of `idx` in the enclosing source.
    fn line_and_col(self, chars: &[char], idx: usize) -> (u32, u32) {
        let prefix = &chars[..idx.min(chars.len())];
        let nl_count = prefix.iter().filter(|&&c| c == '\n').count() as u32;
        let line = if self.base_line == 0 {
            0
        } else {
            self.base_line + nl_count
        };
        let col = match prefix.iter().rposition(|&c| c == '\n') {
            Some(nl) => (idx - (nl + 1)) as u32,
            None => idx as u32 + self.first_line_col_offset,
        };
        (line, col)
    }

    /// Build a `SyntaxErrorInfo` for a tokenizer-level error at `idx`
    /// (`offset == end_offset`, `TokenizerLine` rule).
    #[cold]
    fn tokenizer_error_info(
        self,
        chars: &[char],
        idx: usize,
        msg: impl Into<String>,
    ) -> crate::error::SyntaxErrorInfo {
        let (line, col) = self.line_and_col(chars, idx);
        let offset = i64::from(col) + 1;
        crate::error::SyntaxErrorInfo::at_lines(
            msg,
            (line, offset),
            (line, offset),
            crate::error::SyntaxTextRule::TokenizerLine,
            false,
        )
    }

    #[cold]
    fn tokenizer_error(self, chars: &[char], idx: usize, msg: impl Into<String>) -> PyError {
        let msg = msg.into();
        if self.base_line == 0 {
            return PyError::lex(msg);
        }
        PyError::syntax(self.tokenizer_error_info(chars, idx, msg))
    }

    /// Build an unclosed-delimiter `SyntaxError` (`'<open>' was never closed`)
    /// anchored at `open_idx` with `end_offset == 0` and `tokenizer_lineno == 0`.
    #[cold]
    fn unclosed_error(self, chars: &[char], open_idx: usize, open_ch: char) -> PyError {
        let msg = format!("'{open_ch}' was never closed");
        if self.base_line == 0 {
            return PyError::lex(msg);
        }
        let (line, col) = self.line_and_col(chars, open_idx);
        PyError::syntax(crate::error::SyntaxErrorInfo::at_lines(
            msg,
            (line, i64::from(col) + 1),
            (line, 0),
            crate::error::SyntaxTextRule::ParserLine {
                tokenizer_lineno: 0,
            },
            false,
        ))
    }

    /// Build a parser-level `SyntaxErrorInfo` spanning `chars[start..end]`.
    #[cold]
    fn parser_span_info(
        self,
        chars: &[char],
        start: usize,
        end: usize,
        msg: impl Into<String>,
    ) -> crate::error::SyntaxErrorInfo {
        let (line, col) = self.line_and_col(chars, start);
        let end = end.max(start + 1).min(chars.len());
        let (end_line, end_col) = if end > start && !chars[start..end].contains(&'\n') {
            (line, col + (end - start) as u32)
        } else {
            self.line_and_col(chars, end)
        };
        crate::error::SyntaxErrorInfo::at_lines(
            msg,
            (line, i64::from(col) + 1),
            (end_line, i64::from(end_col) + 1),
            crate::error::SyntaxTextRule::ParserLine {
                tokenizer_lineno: end_line,
            },
            false,
        )
    }

    /// Whether `chars[pos..]` begins with this f-string's closing quote delimiter.
    fn matches_outer_quote(self, chars: &[char], pos: usize) -> bool {
        if chars.get(pos) != Some(&self.quote) {
            return false;
        }
        if self.triple {
            chars.get(pos + 1) == Some(&self.quote) && chars.get(pos + 2) == Some(&self.quote)
        } else {
            true
        }
    }
}

/// Lex an f-string starting just after the opening quote character(s).
///
/// `start` points to the first content character (i.e. just after the `f"` /
/// `rf"` / `fr"` prefix and the opening quote). If the next two characters are
/// also `quote`, this is a triple-quoted f-string; `start` is advanced past
/// them automatically.
///
/// `quote` is the delimiter (`"` or `'`). When `raw` is true, backslash
/// sequences pass through literally while `{{` / `}}` escaping remains active.
///
/// Returns `(Token::FString(parts), next_pos)`.
#[allow(clippy::too_many_arguments)]
fn lex_fstring(
    chars: &[char],
    start: usize,
    quote: char,
    raw: bool,
    line_start_pos: usize,
    base_line: u32,
    first_line_col_offset: u32,
    first_invalid: &mut Option<String>,
) -> Result<(Token, usize)> {
    let mut parts: Vec<FStringPart> = Vec::new();
    let mut literal = String::new();
    let mut first_escape_err: Option<String> = None;

    // Detect triple-quoted f-string.
    let (triple, content_start, mut pos) =
        if chars.get(start) == Some(&quote) && chars.get(start + 1) == Some(&quote) {
            (true, start + 2, start + 2)
        } else {
            (false, start, start)
        };
    let mut middle_start = content_start;

    let ctx = FStringLexCtx {
        base_line,
        first_line_col_offset,
        content_start,
        quote,
        triple,
    };

    let fstring_start_line = ctx.line_and_col(chars, content_start).0.max(1);
    let unterminated_fstring = |end: usize, at_eof: bool| -> PyError {
        let line = unterminated_literal_line(chars, content_start, end, fstring_start_line, at_eof);
        if triple {
            PyError::lex(format!(
                "unterminated triple-quoted f-string literal (detected at line {line})"
            ))
        } else {
            PyError::lex(format!(
                "unterminated f-string literal (detected at line {line})"
            ))
        }
    };

    loop {
        let c = match chars.get(pos).copied() {
            Some(c) => c,
            None => {
                return Err(unterminated_fstring(chars.len(), true));
            }
        };

        // Check for closing delimiter.
        if c == quote {
            if triple {
                if chars.get(pos + 1) == Some(&quote) && chars.get(pos + 2) == Some(&quote) {
                    if let Some(msg) = first_escape_err {
                        if ctx.base_line == 0 {
                            return Err(PyError::lex(msg));
                        }
                        return Err(PyError::syntax(ctx.parser_span_info(
                            chars,
                            pos,
                            pos + 3,
                            msg,
                        )));
                    }
                    if !literal.is_empty() {
                        parts.push(FStringPart::Literal(literal));
                    }
                    return Ok((Token::FString(parts), pos + 3));
                }
                // A lone quote inside a triple-quoted f-string is literal.
                literal.push(c);
                pos += 1;
                continue;
            } else {
                // Single-quoted: end of f-string.
                if let Some(msg) = first_escape_err {
                    if ctx.base_line == 0 {
                        return Err(PyError::lex(msg));
                    }
                    return Err(PyError::syntax(ctx.parser_span_info(
                        chars,
                        pos,
                        pos + 1,
                        msg,
                    )));
                }
                if !literal.is_empty() {
                    parts.push(FStringPart::Literal(literal));
                }
                return Ok((Token::FString(parts), pos + 1));
            }
        }

        if c == '{' {
            // Check for escaped {{ → literal {
            if chars.get(pos + 1) == Some(&'{') {
                literal.push('{');
                pos += 2;
                continue;
            }
            // Start of an expression.
            if !literal.is_empty() {
                parts.push(FStringPart::Literal(std::mem::take(&mut literal)));
            }
            let open_idx = pos;
            // Number of physical newlines from the f-string content start up
            // to this field's `{` — the field's line offset (issue #2587).
            let line_offset = count_newlines(chars, content_start, pos);
            let expr_col = ctx.col_at(chars, open_idx + 1);
            pos += 1; // skip '{'
            let field = lex_fstring_expr(chars, pos, open_idx, ctx, 0, first_invalid)?;
            // PEP 657 (#2582): record the `{...}` field columns relative to the
            // f-string's source line.  `next_pos - 1` is the closing `}`.  Skip
            // when the field crosses a physical line (multi-line f-string) —
            // the line-relative columns would be meaningless.
            let close_idx = field.next_pos.saturating_sub(1);
            let field_cols = if open_idx >= line_start_pos
                && field.post_expr_err.is_none()
                && !chars[line_start_pos..=close_idx.min(chars.len().saturating_sub(1))]
                    .contains(&'\n')
            {
                let open_col = (open_idx - line_start_pos) as u32;
                let close_col = (close_idx + 1 - line_start_pos) as u32;
                Some((open_col, close_col))
            } else {
                None
            };
            pos = field.next_pos;
            middle_start = pos;
            parts.push(FStringPart::Expr {
                src: field.src,
                conversion: field.conversion,
                format_spec: field.format_spec,
                debug_text: field.debug_text,
                field_cols,
                line_offset,
                expr_col,
                delim: field.delim,
                delim_line_offset: field.delim_line_offset,
                delim_col: field.delim_col,
                post_expr_err: field.post_expr_err,
            });
            continue;
        }

        if c == '}' {
            // Check for escaped }} → literal }
            if chars.get(pos + 1) == Some(&'}') {
                literal.push('}');
                pos += 2;
                continue;
            }
            return Err(ctx.tokenizer_error(chars, pos, "f-string: single '}' is not allowed"));
        }

        if c == '\\' {
            pos += 1;
            let next_ch = chars
                .get(pos)
                .copied()
                .ok_or_else(|| unterminated_fstring(chars.len(), true))?;
            if next_ch == '{' || next_ch == '}' {
                // `\` before a brace never escapes it (#3374): the backslash is
                // a literal character and the brace keeps its f-string meaning
                // (field start, or half of `{{` / `}}`).  In a non-raw f-string
                // `\{` is just an invalid escape sequence, kept as `\`.
                literal.push('\\');
            } else if raw {
                // Raw mode: pass backslash and the following character verbatim
                // (a CR / CRLF line ending is still normalized to `\n`).
                literal.push('\\');
                if next_ch == '\r' {
                    literal.push('\n');
                    pos += 1;
                    if chars.get(pos) == Some(&'\n') {
                        pos += 1;
                    }
                } else {
                    literal.push(next_ch);
                    pos += 1;
                }
            } else {
                // \<newline>: line continuation — consume backslash and newline, add nothing.
                // Also handle CRLF: \<CR><LF> drops all three characters.
                // At this point `pos` points at next_ch (the char after the backslash).
                if next_ch == '\n' {
                    pos += 1; // skip the newline
                } else if next_ch == '\r' {
                    pos += 1; // skip \r
                    if chars.get(pos) == Some(&'\n') {
                        pos += 1; // skip \n of CRLF
                    }
                } else {
                    match parse_escape(chars, pos, middle_start, first_invalid) {
                        Ok((s, next_pos)) => {
                            literal.push_str(&s);
                            pos = next_pos;
                        }
                        Err(err) => {
                            if first_escape_err.is_none() {
                                first_escape_err = Some(
                                    err.syntax_message()
                                        .map(str::to_string)
                                        .unwrap_or_else(|| err.to_string()),
                                );
                            }
                            if next_ch == 'N' && chars.get(pos + 1) == Some(&'{') {
                                let mut scan = pos + 2;
                                while let Some(&sc) = chars.get(scan) {
                                    if sc == '}' {
                                        scan += 1;
                                        break;
                                    }
                                    if (!triple && (sc == '\n' || sc == '\r'))
                                        || ctx.matches_outer_quote(chars, scan)
                                    {
                                        break;
                                    }
                                    scan += 1;
                                }
                                pos = scan;
                            } else {
                                pos += 1;
                            }
                        }
                    }
                }
            }
            continue;
        }

        if !triple && (c == '\n' || c == '\r') {
            return Err(unterminated_fstring(pos, false));
        }

        if c == '\r' {
            // CPython's tokenizer translates `\r\n` / lone `\r` to `\n` in
            // source text, so a multi-line f-string checked out with CRLF
            // endings must still yield `\n` in its literal pieces.
            literal.push('\n');
            pos += 1;
            if chars.get(pos) == Some(&'\n') {
                pos += 1;
            }
            continue;
        }

        literal.push(c);
        pos += 1;
    }
}

/// Parsed contents of an f-string replacement field.
struct FStringExpr {
    src: String,
    conversion: Option<char>,
    format_spec: Option<Vec<FStringPart>>,
    debug_text: Option<String>,
    next_pos: usize,
    delim: char,
    delim_line_offset: u32,
    delim_col: u32,
    post_expr_err: Option<Box<crate::error::SyntaxErrorInfo>>,
}

/// Lex the conversion segment after `!` in an f-string replacement field the way
/// CPython does: if `chars[pos]` is a NAME-start char (`is_alphabetic()` covers
/// ASCII + Unicode XID_Start, plus `_`), consume the whole NAME (name-start char
/// followed by name-continue chars) and return it; otherwise return an empty
/// string (the next char isn't a valid conversion at all, e.g. `5`/`.`).
fn lex_conversion_segment(chars: &[char], pos: usize) -> String {
    match chars.get(pos).copied() {
        Some(c) if c.is_alphabetic() || c == '_' => {
            let mut segment = String::new();
            segment.push(c);
            let mut i = pos + 1;
            while let Some(&c) = chars.get(i) {
                if c.is_alphabetic() || c.is_ascii_digit() || c == '_' {
                    segment.push(c);
                    i += 1;
                } else {
                    break;
                }
            }
            segment
        }
        _ => String::new(),
    }
}

/// Build the `SyntaxErrorInfo` CPython 3.12 raises for a bad conversion
/// segment after `!` in an f-string replacement field.  CPython's PEG parser
/// distinguishes three cases:
///   * `!` is followed by a field terminator (`}`, `:`) or whitespace → there is
///     no conversion char at all: `f-string: missing conversion character`
///   * the next char isn't a NAME-start char (so the NAME-lex captured nothing,
///     e.g. `5`/`.`) → `f-string: invalid conversion character` (no quoted char)
///   * a non-empty NAME segment that isn't `s`/`r`/`a` (e.g. `z`, `sr`, `ra`) →
///     `f-string: invalid conversion character '<segment>': expected 's', 'r', or 'a'`
fn fstring_conversion_error_info(
    chars: &[char],
    pos: usize,
    segment: &str,
    ctx: FStringLexCtx,
) -> crate::error::SyntaxErrorInfo {
    let msg = if segment.is_empty() {
        match chars.get(pos).copied() {
            Some('}') | Some(':') | None => "f-string: missing conversion character".to_string(),
            Some(c) if c.is_whitespace() => "f-string: missing conversion character".to_string(),
            _ => "f-string: invalid conversion character".to_string(),
        }
    } else {
        format!("f-string: invalid conversion character '{segment}': expected 's', 'r', or 'a'")
    };
    let width = segment.chars().count().max(1);
    ctx.parser_span_info(chars, pos, pos + width, msg)
}

/// Return the index one past the single token starting at `start`, used to size
/// an unexpected trailing token after `=` or `!r` in an f-string field (#3435).
#[cold]
fn stray_token_end(chars: &[char], start: usize) -> usize {
    let Some(&c) = chars.get(start) else {
        return start;
    };
    if c.is_alphabetic() || c == '_' {
        let mut i = start + 1;
        while chars.get(i).is_some_and(|&ch| is_ident_continue_char(ch)) {
            i += 1;
        }
        return i;
    }
    if c.is_ascii_digit() {
        let mut i = start + 1;
        while chars
            .get(i)
            .is_some_and(|&ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
        {
            i += 1;
        }
        return i;
    }
    if c == '\'' || c == '"' {
        let mut i = start;
        let mut dummy = String::new();
        if consume_string_literal_checked(chars, &mut i, &mut dummy, c) {
            return i;
        }
        return start + 1;
    }
    if let Some(&c2) = chars.get(start + 1) {
        if let Some(&c3) = chars.get(start + 2)
            && matches!(
                (c, c2, c3),
                ('/', '/', '=')
                    | ('*', '*', '=')
                    | ('<', '<', '=')
                    | ('>', '>', '=')
                    | ('.', '.', '.')
            )
        {
            return start + 3;
        }
        if matches!(
            (c, c2),
            ('=', '=')
                | ('!', '=')
                | ('<', '=')
                | ('>', '=')
                | ('/', '/')
                | ('*', '*')
                | ('<', '<')
                | ('>', '>')
                | (':', '=')
                | ('-', '>')
                | ('+', '=')
                | ('-', '=')
                | ('*', '=')
                | ('/', '=')
                | ('%', '=')
                | ('@', '=')
                | ('&', '=')
                | ('|', '=')
                | ('^', '=')
        ) {
            return start + 2;
        }
    }
    start + 1
}

/// After hitting an unexpected token following `=` or `!` in an f-string field,
/// scan forward to the closing `}` (leaving `*pos` just past `}`), or stop at
/// the outer f-string closing quote (returning a tokenizer `expecting '}'`
/// error info with `*pos` pointing at the quote) or EOF (raising unclosed `{`).
#[cold]
fn scan_past_post_expr_error(
    chars: &[char],
    pos: &mut usize,
    open_idx: usize,
    ctx: FStringLexCtx,
    default_err: crate::error::SyntaxErrorInfo,
) -> Result<Box<crate::error::SyntaxErrorInfo>> {
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    while let Some(&c) = chars.get(*pos) {
        if brace_depth == 0 && paren_depth == 0 && c == '}' {
            *pos += 1;
            return Ok(Box::new(default_err));
        }
        match c {
            '{' => {
                brace_depth += 1;
                *pos += 1;
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                *pos += 1;
            }
            '(' | '[' => {
                paren_depth += 1;
                *pos += 1;
            }
            ')' | ']' => {
                paren_depth = paren_depth.saturating_sub(1);
                *pos += 1;
            }
            '#' => {
                while let Some(&cc) = chars.get(*pos) {
                    if cc == '\n' {
                        break;
                    }
                    *pos += 1;
                }
            }
            q @ ('\'' | '"') => {
                let quote_start = *pos;
                let mut dummy = String::new();
                let is_triple = chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q);
                if !consume_string_literal_checked(chars, pos, &mut dummy, q) {
                    if q == ctx.quote && (!ctx.triple || is_triple) {
                        *pos = quote_start;
                        return Ok(Box::new(ctx.tokenizer_error_info(
                            chars,
                            quote_start,
                            "f-string: expecting '}'",
                        )));
                    }
                    return Err(ctx.unclosed_error(chars, open_idx, '{'));
                }
            }
            _ => *pos += 1,
        }
    }
    Err(ctx.unclosed_error(chars, open_idx, '{'))
}

/// Whether `chars[pos..]` begins with the standalone keyword `lambda` (not
/// preceded by an ident-continue char or `.`, and not followed by an
/// ident-continue char).
fn starts_with_lambda_keyword(chars: &[char], field_start: usize, pos: usize) -> bool {
    const KW: [char; 6] = ['l', 'a', 'm', 'b', 'd', 'a'];
    if pos + KW.len() > chars.len() || chars[pos..pos + KW.len()] != KW {
        return false;
    }
    if pos > field_start && (is_ident_continue_char(chars[pos - 1]) || chars[pos - 1] == '.') {
        return false;
    }
    if chars
        .get(pos + KW.len())
        .is_some_and(|&c| is_ident_continue_char(c))
    {
        return false;
    }
    true
}

/// Maximum nesting depth of replacement fields inside format specifiers of a
/// single f-string, matching CPython 3.12 (`f"{1:{2:{3}}}"` has depth 2 and is
/// valid; `f"{1:{2:{3:{4}}}}"` exceeds the limit and raises `SyntaxError`).
const MAX_FORMAT_SPEC_NESTING: usize = 2;

/// Maximum recursive scan depth when copying nested f-strings verbatim inside
/// an outer f-string expression, preventing native stack overflow on
/// pathological input.
const MAX_FSTRING_SCAN_DEPTH: usize = 200;

/// Skip horizontal/vertical whitespace and `# ...` comments up to the next
/// non-whitespace token inside an f-string replacement field (e.g. between
/// `!r` and `:` or `}`).
fn skip_ws_and_comments(chars: &[char], pos: &mut usize) {
    loop {
        match chars.get(*pos).copied() {
            Some(' ' | '\t' | '\n' | '\r') => {
                *pos += 1;
            }
            Some('#') => {
                while let Some(&c) = chars.get(*pos) {
                    if c == '\n' {
                        break;
                    }
                    *pos += 1;
                }
            }
            _ => break,
        }
    }
}

/// Parse the conversion (optional, after `!`), format spec (optional, after `:`),
/// and closing `}` of an f-string replacement field after `=` or `!`.
#[allow(clippy::too_many_arguments)]
fn lex_fstring_field_tail(
    chars: &[char],
    mut pos: usize,
    open_idx: usize,
    ctx: FStringLexCtx,
    spec_depth: usize,
    first_invalid: &mut Option<String>,
    src: String,
    debug_text: Option<String>,
    delim: char,
    delim_line_offset: u32,
    delim_col: u32,
    already_saw_bang: bool,
) -> Result<FStringExpr> {
    let mut conversion: Option<char> = None;
    let mut saw_conv = already_saw_bang;

    if already_saw_bang || chars.get(pos) == Some(&'!') {
        if !already_saw_bang {
            pos += 1; // skip '!'
            saw_conv = true;
        }
        if chars.get(pos).is_none() {
            return Err(ctx.unclosed_error(chars, open_idx, '{'));
        }
        if ctx.matches_outer_quote(chars, pos) {
            return Ok(FStringExpr {
                src,
                conversion: None,
                format_spec: None,
                debug_text,
                next_pos: pos,
                delim,
                delim_line_offset,
                delim_col,
                post_expr_err: Some(Box::new(ctx.tokenizer_error_info(
                    chars,
                    pos,
                    "f-string: expecting '}'",
                ))),
            });
        }
        let segment = lex_conversion_segment(chars, pos);
        match segment.as_str() {
            "s" | "r" | "a" => {
                conversion = segment.chars().next();
                pos += 1;
                skip_ws_and_comments(chars, &mut pos);
            }
            _ => {
                let conv_err = fstring_conversion_error_info(chars, pos, &segment, ctx);
                pos += segment.chars().count();
                let post_err = scan_past_post_expr_error(chars, &mut pos, open_idx, ctx, conv_err)?;
                return Ok(FStringExpr {
                    src,
                    conversion: None,
                    format_spec: None,
                    debug_text,
                    next_pos: pos,
                    delim,
                    delim_line_offset,
                    delim_col,
                    post_expr_err: Some(post_err),
                });
            }
        }
    }

    if chars.get(pos) == Some(&':') {
        pos += 1;
        let (spec, spec_err) =
            lex_format_spec(chars, &mut pos, open_idx, ctx, spec_depth, first_invalid)?;
        if let Some(err) = spec_err {
            return Ok(FStringExpr {
                src,
                conversion,
                format_spec: Some(spec),
                debug_text,
                next_pos: pos,
                delim,
                delim_line_offset,
                delim_col,
                post_expr_err: Some(err),
            });
        }
        return Ok(FStringExpr {
            src,
            conversion,
            format_spec: Some(spec),
            debug_text,
            next_pos: pos + 1,
            delim,
            delim_line_offset,
            delim_col,
            post_expr_err: None,
        });
    }

    if chars.get(pos) == Some(&'}') {
        return Ok(FStringExpr {
            src,
            conversion,
            format_spec: None,
            debug_text,
            next_pos: pos + 1,
            delim,
            delim_line_offset,
            delim_col,
            post_expr_err: None,
        });
    }

    if chars.get(pos).is_none() {
        return Err(ctx.unclosed_error(chars, open_idx, '{'));
    }

    if ctx.matches_outer_quote(chars, pos) {
        return Ok(FStringExpr {
            src,
            conversion,
            format_spec: None,
            debug_text,
            next_pos: pos,
            delim,
            delim_line_offset,
            delim_col,
            post_expr_err: Some(Box::new(ctx.tokenizer_error_info(
                chars,
                pos,
                "f-string: expecting '}'",
            ))),
        });
    }

    let tok_end = stray_token_end(chars, pos);
    let msg = if saw_conv {
        "f-string: expecting ':' or '}'"
    } else {
        "f-string: expecting '!', or ':', or '}'"
    };
    let stray_err = ctx.parser_span_info(chars, pos, tok_end, msg);
    let post_err = scan_past_post_expr_error(chars, &mut pos, open_idx, ctx, stray_err)?;
    Ok(FStringExpr {
        src,
        conversion,
        format_spec: None,
        debug_text,
        next_pos: pos,
        delim,
        delim_line_offset,
        delim_col,
        post_expr_err: Some(post_err),
    })
}

/// Parse the expression inside `{...}` of an f-string.
/// `start` points to the first character after the opening `{`.
/// `open_idx` points to the opening `{` itself.
/// `spec_depth` is `0` for a top-level replacement field and increments by 1
/// for each enclosing format specifier.
fn lex_fstring_expr(
    chars: &[char],
    start: usize,
    open_idx: usize,
    ctx: FStringLexCtx,
    spec_depth: usize,
    first_invalid: &mut Option<String>,
) -> Result<FStringExpr> {
    let mut pos = start;
    // Nested delimiter stack `(open_char, char_pos)` for `(`, `[`, `{` inside
    // the expression (the enclosing f-string `{` is implicit at depth 0).
    let mut delim_stack: Vec<(char, usize)> = Vec::new();
    let mut src = String::new();
    // Set when a top-level `lambda` keyword is seen so default-arg `=` inside
    // `lambda x=1: ...` is not mistaken for the debug `=` specifier.
    let mut in_top_level_lambda = false;

    loop {
        match chars.get(pos).copied() {
            None => {
                let (unclosed_ch, unclosed_pos) =
                    delim_stack.last().copied().unwrap_or(('{', open_idx));
                return Err(ctx.unclosed_error(chars, unclosed_pos, unclosed_ch));
            }
            Some('}') if delim_stack.is_empty() => {
                let delim_line_offset = count_newlines(chars, ctx.content_start, pos);
                let delim_col = ctx.col_at(chars, pos);
                return Ok(FStringExpr {
                    src,
                    conversion: None,
                    format_spec: None,
                    debug_text: None,
                    next_pos: pos + 1,
                    delim: '}',
                    delim_line_offset,
                    delim_col,
                    post_expr_err: None,
                });
            }
            Some(open @ ('(' | '[' | '{')) => {
                delim_stack.push((open, pos));
                src.push(open);
                pos += 1;
            }
            Some(close @ (')' | ']' | '}')) => match delim_stack.last().copied() {
                None => {
                    return Err(ctx.tokenizer_error(
                        chars,
                        pos,
                        format!("f-string: unmatched '{close}'"),
                    ));
                }
                Some((open, _))
                    if matches!((open, close), ('(', ')') | ('[', ']') | ('{', '}')) =>
                {
                    delim_stack.pop();
                    src.push(close);
                    pos += 1;
                }
                Some((open, _)) => {
                    return Err(ctx.tokenizer_error(
                        chars,
                        pos,
                        format!(
                            "closing parenthesis '{close}' does not match opening parenthesis '{open}'"
                        ),
                    ));
                }
            },
            // PEP 701: `# ...` comments inside multi-line f-string `{...}`
            // expressions run to the next physical newline.  Stop right before
            // `\n` so the newline itself is still appended to `src` on the next
            // iteration (preserving line offsets for tracebacks and matching
            // CPython's comment-stripped `f"{x # c\n=}"` debug text).
            Some('#') => {
                while let Some(&c) = chars.get(pos) {
                    if c == '\n' {
                        break;
                    }
                    pos += 1;
                }
            }
            // Normalise CR / CRLF to LF in `src` (outside string literals) so
            // debug text and line tracking are consistent on Windows CRLF.
            Some('\r') => {
                pos += 1;
                if chars.get(pos) == Some(&'\n') {
                    pos += 1;
                }
                src.push('\n');
            }
            // Python 3.8 debug form: `=` at top level (not `==`, `!=`, `<=`,
            // `>=`, `:=`, augmented-assign `+=` / `-=` / …, or a default arg
            // inside an unparenthesised `lambda`).
            Some('=')
                if delim_stack.is_empty()
                    && !in_top_level_lambda
                    && chars.get(pos + 1) != Some(&'=')
                    && !(pos > start
                        && matches!(
                            chars[pos - 1],
                            '!' | '<'
                                | '>'
                                | '='
                                | '+'
                                | '-'
                                | '*'
                                | '/'
                                | '%'
                                | '@'
                                | '&'
                                | '|'
                                | '^'
                                | ':'
                        )) =>
            {
                let delim_line_offset = count_newlines(chars, ctx.content_start, pos);
                let delim_col = ctx.col_at(chars, pos);
                let mut debug_text = src.clone();
                debug_text.push('=');
                pos += 1; // skip '='
                while let Some(&c) = chars.get(pos) {
                    if c == ' ' || c == '\t' || c == '\n' {
                        debug_text.push(c);
                        pos += 1;
                    } else if c == '\r' {
                        pos += 1;
                        if chars.get(pos) == Some(&'\n') {
                            pos += 1;
                        }
                        debug_text.push('\n');
                    } else if c == '#' {
                        while let Some(&cc) = chars.get(pos) {
                            if cc == '\n' {
                                break;
                            }
                            pos += 1;
                        }
                    } else {
                        break;
                    }
                }
                return lex_fstring_field_tail(
                    chars,
                    pos,
                    open_idx,
                    ctx,
                    spec_depth,
                    first_invalid,
                    src,
                    Some(debug_text),
                    '=',
                    delim_line_offset,
                    delim_col,
                    false,
                );
            }
            // Conversion flag: !r, !s, !a — only at top level
            Some('!') if delim_stack.is_empty() && chars.get(pos + 1) != Some(&'=') => {
                let delim_line_offset = count_newlines(chars, ctx.content_start, pos);
                let delim_col = ctx.col_at(chars, pos);
                pos += 1; // skip '!'
                return lex_fstring_field_tail(
                    chars,
                    pos,
                    open_idx,
                    ctx,
                    spec_depth,
                    first_invalid,
                    src,
                    None,
                    '!',
                    delim_line_offset,
                    delim_col,
                    true,
                );
            }
            // Format spec: : — only at top level
            Some(':') if delim_stack.is_empty() => {
                let delim_line_offset = count_newlines(chars, ctx.content_start, pos);
                let delim_col = ctx.col_at(chars, pos);
                pos += 1; // skip ':'
                let (spec, spec_err) =
                    lex_format_spec(chars, &mut pos, open_idx, ctx, spec_depth, first_invalid)?;
                let next_pos = if spec_err.is_some() { pos } else { pos + 1 };
                return Ok(FStringExpr {
                    src,
                    conversion: None,
                    format_spec: Some(spec),
                    debug_text: None,
                    next_pos,
                    delim: ':',
                    delim_line_offset,
                    delim_col,
                    post_expr_err: spec_err,
                });
            }
            // Quoted strings (including nested PEP 701 f-strings) inside the
            // expression so we don't mis-interpret their contents.
            Some(q @ ('"' | '\'')) => {
                let quote_start = pos;
                let is_triple = chars.get(pos + 1) == Some(&q) && chars.get(pos + 2) == Some(&q);
                if is_fstring_prefix(chars, start, pos) {
                    if !consume_fstring_literal(chars, &mut pos, &mut src, q, 0)? {
                        let (line, _) = ctx.line_and_col(chars, quote_start);
                        let msg = if is_triple {
                            format!(
                                "unterminated triple-quoted string literal (detected at line {line})"
                            )
                        } else {
                            format!("unterminated string literal (detected at line {line})")
                        };
                        return Err(ctx.tokenizer_error(chars, quote_start, msg));
                    }
                } else if !consume_string_literal_checked(chars, &mut pos, &mut src, q) {
                    if q == ctx.quote && (!ctx.triple || is_triple) {
                        return Err(ctx.tokenizer_error(
                            chars,
                            quote_start,
                            "f-string: expecting '}'",
                        ));
                    }
                    let (line, _) = ctx.line_and_col(chars, quote_start);
                    let msg = if is_triple {
                        format!(
                            "unterminated triple-quoted string literal (detected at line {line})"
                        )
                    } else {
                        format!("unterminated string literal (detected at line {line})")
                    };
                    return Err(ctx.tokenizer_error(chars, quote_start, msg));
                }
            }
            Some(other) => {
                if delim_stack.is_empty()
                    && other == 'l'
                    && starts_with_lambda_keyword(chars, start, pos)
                {
                    in_top_level_lambda = true;
                }
                src.push(other);
                pos += 1;
            }
        }
    }
}

/// Collect a format spec until we hit `}` (at depth 0), splitting it into a
/// list of f-string parts so that nested `{expr}` interpolations inside the
/// spec (e.g. `f"{x:>{width}}"`, `f"{1:{2:{3}}}"`) are exposed as real
/// sub-expressions instead of being baked into an opaque string.  On normal
/// return (`err.is_none()`), `*pos` points to the closing `}` of the outer
/// replacement field; when `err.is_some()`, `*pos` points to the outer closing
/// quote that terminated the f-string prematurely.
///
/// Matches CPython 3.12's nesting rule: nested replacement fields inside format
/// specifiers may themselves carry conversion flags, debug `=`, comments, and
/// nested format specifiers up to [`MAX_FORMAT_SPEC_NESTING`] (depth 2, so
/// `f"{1:{2:{3}}}"` and `f"{1:{2:{3:5}}}"` succeed while `f"{1:{2:{3:{4}}}}"`
/// raises `SyntaxError: f-string: expressions nested too deeply`).
fn lex_format_spec(
    chars: &[char],
    pos: &mut usize,
    open_idx: usize,
    ctx: FStringLexCtx,
    spec_depth: usize,
    first_invalid: &mut Option<String>,
) -> Result<(Vec<FStringPart>, Option<Box<crate::error::SyntaxErrorInfo>>)> {
    let mut parts: Vec<FStringPart> = Vec::new();
    let mut literal = String::new();
    let mut saw_newline = false;
    loop {
        match chars.get(*pos).copied() {
            None => {
                return Err(ctx.unclosed_error(chars, open_idx, '{'));
            }
            Some('}') => {
                // closing } of the outer expression — leave pos pointing at it
                if !literal.is_empty() {
                    parts.push(FStringPart::Literal(std::mem::take(&mut literal)));
                }
                return Ok((parts, None));
            }
            Some(c) if !ctx.triple && c == ctx.quote => {
                if !literal.is_empty() {
                    parts.push(FStringPart::Literal(std::mem::take(&mut literal)));
                }
                let err = if saw_newline {
                    ctx.tokenizer_error_info(chars, *pos, "f-string: expecting '}'")
                } else {
                    ctx.parser_span_info(
                        chars,
                        *pos,
                        *pos + 1,
                        "f-string: expecting '}', or format specs",
                    )
                };
                return Ok((parts, Some(Box::new(err))));
            }
            Some('\n') => {
                saw_newline = true;
                literal.push('\n');
                *pos += 1;
            }
            Some('\r') => {
                saw_newline = true;
                *pos += 1;
                if chars.get(*pos) == Some(&'\n') {
                    *pos += 1;
                }
                literal.push('\n');
            }
            Some('{') => {
                if spec_depth >= MAX_FORMAT_SPEC_NESTING {
                    if ctx.base_line == 0 {
                        return Err(PyError::lex(
                            "f-string: expressions nested too deeply".to_string(),
                        ));
                    }
                    let (line, col) = ctx.line_and_col(chars, *pos);
                    let offset = i64::from(col);
                    return Err(PyError::syntax(crate::error::SyntaxErrorInfo::at_lines(
                        "f-string: expressions nested too deeply",
                        (line, offset),
                        (line, offset),
                        crate::error::SyntaxTextRule::TokenizerLine,
                        false,
                    )));
                }
                // Start of a nested interpolation inside the spec.
                if !literal.is_empty() {
                    parts.push(FStringPart::Literal(std::mem::take(&mut literal)));
                }
                let nested_open = *pos;
                // Line offset of this nested field's `{` (issue #2587).
                let line_offset = count_newlines(chars, ctx.content_start, nested_open);
                let expr_col = ctx.col_at(chars, nested_open + 1);
                *pos += 1; // skip '{'
                let field =
                    lex_fstring_expr(chars, *pos, nested_open, ctx, spec_depth + 1, first_invalid)?;
                *pos = field.next_pos;
                parts.push(FStringPart::Expr {
                    src: field.src,
                    conversion: field.conversion,
                    format_spec: field.format_spec,
                    debug_text: field.debug_text,
                    // Nested fields inside a format spec don't get their own
                    // caret anchor (#2582).
                    field_cols: None,
                    line_offset,
                    expr_col,
                    delim: field.delim,
                    delim_line_offset: field.delim_line_offset,
                    delim_col: field.delim_col,
                    post_expr_err: field.post_expr_err,
                });
            }
            Some('\\') => {
                *pos += 1;
                match chars.get(*pos).copied() {
                    None => {
                        return Err(PyError::lex(
                            "unterminated escape in f-string format spec".to_string(),
                        ));
                    }
                    // `\` before `{` or `}` never escapes the brace delimiter.
                    Some('{' | '}') => {
                        literal.push('\\');
                    }
                    // CPython 3.12 decodes escapes in a format spec even for a
                    // raw f-string (`rf"{x:\n}"` has a real newline in its
                    // spec), so `raw` is deliberately ignored here.
                    Some('\n') => {
                        *pos += 1;
                    }
                    Some('\r') => {
                        *pos += 1;
                        if chars.get(*pos) == Some(&'\n') {
                            *pos += 1;
                        }
                    }
                    Some(_) => {
                        let (s, next_pos) =
                            parse_escape(chars, *pos, ctx.content_start, first_invalid)?;
                        literal.push_str(&s);
                        *pos = next_pos;
                    }
                }
            }
            Some(c) => {
                literal.push(c);
                *pos += 1;
            }
        }
    }
}

/// Return `true` if `c` can continue a Python identifier.
fn is_ident_continue_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Return `true` if the quote at `chars[quote_pos]` is immediately preceded
/// (within `chars[field_start..quote_pos]`) by an f-string prefix
/// (`f`, `F`, `rf`, `rF`, `Rf`, `RF`, `fr`, `fR`, `Fr`, `FR`).
fn is_fstring_prefix(chars: &[char], field_start: usize, quote_pos: usize) -> bool {
    if quote_pos <= field_start {
        return false;
    }
    let prev1 = chars[quote_pos - 1];
    if matches!(prev1, 'f' | 'F') {
        if quote_pos == field_start + 1 {
            return true;
        }
        let prev2 = chars[quote_pos - 2];
        if !is_ident_continue_char(prev2) {
            return true;
        }
        if matches!(prev2, 'r' | 'R') {
            return quote_pos == field_start + 2 || !is_ident_continue_char(chars[quote_pos - 3]);
        }
        return false;
    }
    if matches!(prev1, 'r' | 'R') && quote_pos >= field_start + 2 {
        let prev2 = chars[quote_pos - 2];
        if matches!(prev2, 'f' | 'F') {
            return quote_pos == field_start + 2 || !is_ident_continue_char(chars[quote_pos - 3]);
        }
    }
    false
}

/// Consume a nested f-string literal (single- or triple-quoted) that appears
/// inside an outer f-string replacement field, appending it verbatim to `src`.
/// Returns `Ok(true)` when the closing quote delimiter was found, or `Ok(false)`
/// if input ended before closing.
///
/// Unlike `consume_string_literal_checked`, this understands nested `{...}`
/// replacement fields (including PEP 701 same-quote reuse such as
/// `f"{f"{"a"}"}"`, comments inside multi-line fields, and nested format specs)
/// so a quote or brace inside an inner replacement field does not prematurely
/// terminate the nested f-string.
fn consume_fstring_literal(
    chars: &[char],
    pos: &mut usize,
    src: &mut String,
    q: char,
    nesting: usize,
) -> Result<bool> {
    if nesting >= MAX_FSTRING_SCAN_DEPTH {
        return Err(PyError::lex(
            "f-string: expressions nested too deeply".to_string(),
        ));
    }
    let triple = chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q);
    if triple {
        src.push(q);
        src.push(q);
        src.push(q);
        *pos += 3;
    } else {
        src.push(q);
        *pos += 1;
    }

    while let Some(&sc) = chars.get(*pos) {
        if sc == q {
            if triple {
                if chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q) {
                    src.push(q);
                    src.push(q);
                    src.push(q);
                    *pos += 3;
                    return Ok(true);
                }
                src.push(sc);
                *pos += 1;
                continue;
            } else {
                src.push(sc);
                *pos += 1;
                return Ok(true);
            }
        }
        if sc == '\\' {
            src.push('\\');
            *pos += 1;
            // Don't swallow `{` or `}` after `\` (e.g. `f"\{1}"` has a literal
            // backslash followed by a real replacement field `{1}`).
            if let Some(&esc) = chars.get(*pos)
                && esc != '{'
                && esc != '}'
            {
                src.push(esc);
                *pos += 1;
            }
            continue;
        }
        if sc == '{' {
            if chars.get(*pos + 1) == Some(&'{') {
                src.push('{');
                src.push('{');
                *pos += 2;
                continue;
            }
            src.push('{');
            *pos += 1;
            consume_fstring_field_verbatim(chars, pos, src, q, triple, nesting + 1)?;
            continue;
        }
        if sc == '}' && chars.get(*pos + 1) == Some(&'}') {
            src.push('}');
            src.push('}');
            *pos += 2;
            continue;
        }
        src.push(sc);
        *pos += 1;
    }
    Ok(false)
}

/// Consume the body of a `{...}` replacement field (including optional format
/// spec and its own nested `{...}` fields) inside a nested f-string, copying it
/// verbatim into `src` up to and including the matching closing `}`.
fn consume_fstring_field_verbatim(
    chars: &[char],
    pos: &mut usize,
    src: &mut String,
    outer_q: char,
    outer_triple: bool,
    nesting: usize,
) -> Result<()> {
    if nesting >= MAX_FSTRING_SCAN_DEPTH {
        return Err(PyError::lex(
            "f-string: expressions nested too deeply".to_string(),
        ));
    }
    let field_start = *pos;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    while let Some(&sc) = chars.get(*pos) {
        match sc {
            '}' if brace_depth == 0 && paren_depth == 0 => {
                src.push('}');
                *pos += 1;
                return Ok(());
            }
            '{' => {
                brace_depth += 1;
                src.push('{');
                *pos += 1;
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                src.push('}');
                *pos += 1;
            }
            '(' | '[' => {
                paren_depth += 1;
                src.push(sc);
                *pos += 1;
            }
            ')' | ']' => {
                paren_depth = paren_depth.saturating_sub(1);
                src.push(sc);
                *pos += 1;
            }
            '#' => {
                // Copy comment verbatim up to newline so quotes/braces inside
                // the comment don't confuse scanning; the sub-lexer will strip
                // it when parsing the nested f-string.
                while let Some(&cc) = chars.get(*pos) {
                    src.push(cc);
                    *pos += 1;
                    if cc == '\n' {
                        break;
                    }
                }
            }
            q @ ('"' | '\'') => {
                if is_fstring_prefix(chars, field_start, *pos) {
                    let _ = consume_fstring_literal(chars, pos, src, q, nesting)?;
                } else {
                    let saved_pos = *pos;
                    let saved_len = src.len();
                    let is_triple =
                        chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q);
                    if !consume_string_literal_checked(chars, pos, src, q)
                        && q == outer_q
                        && (!outer_triple || is_triple)
                    {
                        // Rewind so the enclosing `consume_fstring_literal`
                        // sees its closing quote and hands the malformed inner
                        // f-string (e.g. `f'{f"{"}'`) to the sub-lexer (#3435).
                        *pos = saved_pos;
                        src.truncate(saved_len);
                        return Ok(());
                    }
                }
            }
            ':' if brace_depth == 0 && paren_depth == 0 => {
                // Enter format spec: copy verbatim until matching `}`, recursing
                // into any nested `{...}` fields inside the spec.
                src.push(':');
                *pos += 1;
                while let Some(&fc) = chars.get(*pos) {
                    match fc {
                        '}' => {
                            src.push('}');
                            *pos += 1;
                            return Ok(());
                        }
                        '{' => {
                            src.push('{');
                            *pos += 1;
                            consume_fstring_field_verbatim(
                                chars,
                                pos,
                                src,
                                outer_q,
                                outer_triple,
                                nesting + 1,
                            )?;
                        }
                        '\\' => {
                            src.push('\\');
                            *pos += 1;
                            if let Some(&esc) = chars.get(*pos)
                                && esc != '{'
                                && esc != '}'
                            {
                                src.push(esc);
                                *pos += 1;
                            }
                        }
                        _ => {
                            src.push(fc);
                            *pos += 1;
                        }
                    }
                }
                return Ok(());
            }
            _ => {
                src.push(sc);
                *pos += 1;
            }
        }
    }
    Ok(())
}

/// Consume a quoted string literal (single- or triple-quoted) that appears
/// inside an f-string replacement field, appending it verbatim to `src`.
///
/// Returns `true` if the matching closing quote was consumed, or `false` if an
/// unescaped newline (for single-quoted literals) or EOF was reached before
/// closing.
fn consume_string_literal_checked(
    chars: &[char],
    pos: &mut usize,
    src: &mut String,
    q: char,
) -> bool {
    // Triple-quoted? (e.g. `'''...'''` inside the field.)
    let triple = chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q);
    if triple {
        src.push(q);
        src.push(q);
        src.push(q);
        *pos += 3;
        while let Some(&sc) = chars.get(*pos) {
            if sc == q && chars.get(*pos + 1) == Some(&q) && chars.get(*pos + 2) == Some(&q) {
                src.push(q);
                src.push(q);
                src.push(q);
                *pos += 3;
                return true;
            }
            if sc == '\\' {
                src.push('\\');
                *pos += 1;
                if let Some(&esc) = chars.get(*pos) {
                    src.push(esc);
                    *pos += 1;
                }
            } else {
                src.push(sc);
                *pos += 1;
            }
        }
        return false;
    }
    src.push(q);
    *pos += 1;
    while let Some(&sc) = chars.get(*pos) {
        if sc == '\n' {
            return false;
        }
        *pos += 1;
        if sc == q {
            src.push(sc);
            return true;
        }
        if sc == '\\' {
            src.push('\\');
            if let Some(&esc) = chars.get(*pos) {
                src.push(esc);
                *pos += 1;
                if esc == '\r' && chars.get(*pos) == Some(&'\n') {
                    src.push('\n');
                    *pos += 1;
                }
            }
        } else {
            src.push(sc);
        }
    }
    false
}
