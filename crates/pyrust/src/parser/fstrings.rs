impl Parser {
    /// Convert lexer-level `FStringPart`s into AST-level `FStringPart`s by
    /// running a sub-parser on each raw expression source string.
    /// `token_line` is the source line where the f-string fragment begins
    /// (the line of the `f"..."` token).  Each field's `line_offset` (counted
    /// by the lexer from the fragment start) is added to it to recover the
    /// field's absolute source line for tracebacks and `SyntaxError` locations
    /// (#2587, #3435).  `0` means no line info is available.
    fn parse_fstring_parts(
        &self,
        lex_parts: Vec<LexFStringPart>,
        token_line: u32,
    ) -> Result<Vec<FStringPart>> {
        let mut ast_parts = Vec::new();
        for lp in lex_parts {
            match lp {
                LexFStringPart::Literal(s) => {
                    ast_parts.push(FStringPart::Literal(s));
                }
                LexFStringPart::Expr {
                    src,
                    conversion,
                    format_spec,
                    debug_text,
                    field_cols,
                    line_offset,
                    expr_col,
                    delim,
                    delim_line_offset,
                    delim_col,
                    post_expr_err,
                } => {
                    let line = if token_line == 0 {
                        0
                    } else {
                        token_line + line_offset
                    };
                    let delim_line = if token_line == 0 {
                        0
                    } else {
                        token_line + delim_line_offset
                    };
                    // Parse the field expression with `(line, expr_col)` as its
                    // absolute base so both inner errors and nested f-strings
                    // report exact source coordinates (#2587, #3435).
                    let expr =
                        parse_fstring_expr_str(&src, line, expr_col, delim, delim_line, delim_col)?;
                    // Recursively parse any nested expressions inside the
                    // format spec — they need to be visible to every AST
                    // recursor (scope-pass, closure-capture analyser, etc.).
                    // Spec fields' `line_offset` is measured from the f-string
                    // fragment start (same as a top-level field), so they share
                    // `token_line`, not this field's `line`.
                    let format_spec = match format_spec {
                        None => None,
                        Some(parts) => Some(self.parse_fstring_parts(parts, token_line)?),
                    };
                    if let Some(err_info) = post_expr_err {
                        return Err(PyError::syntax(*err_info));
                    }
                    // PEP 657 (#2582): the whole `{...}` field is underlined
                    // with `^` (full == prim), matching CPython's FORMAT_VALUE
                    // anchor.
                    let span = field_cols.and_then(|(open, close)| {
                        if open < close {
                            Some((open, open, close, close))
                        } else {
                            None
                        }
                    });
                    ast_parts.push(FStringPart::Expr {
                        expr: Box::new(expr),
                        conversion,
                        format_spec,
                        debug_text,
                        span,
                        line,
                    });
                }
            }
        }
        Ok(ast_parts)
    }

    /// Detect two adjacent items missing a comma inside `(...)`, `[...]`,
    /// `{...}`, or `f(...)` (e.g. `(1 2)`, `[1, 2 3]`, `{1 2}`, `f(a b)`) and
    /// report CPython 3.12's `'invalid syntax. Perhaps you forgot a comma?'`
    /// spanning both items (#3435, #4046).
    fn check_fstring_missing_comma(
        &mut self,
        item_start: usize,
        expected_close: &Token,
    ) -> Result<()> {
        if self.is(expected_close)
            || self.is(&Token::Eof)
            || matches!(
                self.current(),
                Some(Token::Plus | Token::Minus | Token::Lambda | Token::Yield)
            )
        {
            return Ok(());
        }
        let saved_pos = self.pos;
        if self.parse_expr().is_ok() && self.pos > saved_pos {
            let end = self.pos;
            if self.fstring_delim.is_none() && !self.has_matching_close_before_eof(expected_close) {
                self.pos = saved_pos;
                if let Some(delimiter) = self.unclosed_delimiter() {
                    return Err(PyError::parse(format!("'{delimiter}' was never closed")));
                }
                return Ok(());
            }
            let err = PyError::parse("invalid syntax. Perhaps you forgot a comma?".to_string());
            if let Some((_, delim_line, _)) = self.fstring_delim {
                return Err(self.locate_error_at_tokenizer_line(err, item_start, end, delim_line));
            }
            return Err(self.locate_error_at(err, item_start, end));
        }
        self.pos = saved_pos;
        Ok(())
    }

    /// Return `true` if `expected_close` appears at nesting depth 0 before
    /// `Token::Eof`, starting from `self.pos`.
    fn has_matching_close_before_eof(&self, expected_close: &Token) -> bool {
        let mut depth = 0usize;
        for tok in &self.tokens[self.pos..] {
            if depth == 0 && tok == expected_close {
                return true;
            }
            match tok {
                Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
                Token::RParen | Token::RBracket | Token::RBrace => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                Token::Eof => return false,
                _ => {}
            }
        }
        false
    }
}

/// Parse a single expression from an f-string replacement field's raw source
/// string, anchored at absolute `(base_line, base_col)` (#2587, #3435).
fn parse_fstring_expr_str(
    src: &str,
    base_line: u32,
    base_col: u32,
    delim: char,
    delim_line: u32,
    delim_col: u32,
) -> Result<Expr> {
    let lexer = match crate::lexer::Lexer::new_fstring_expr_at(src, base_line, base_col) {
        Ok(lexer) => lexer,
        Err(err) => {
            if let Some(mapped) =
                map_fstring_invalid_char_error(src, base_line, base_col, delim_line, &err)
            {
                return Err(mapped);
            }
            return Err(err);
        }
    };
    let mut p = if base_line == 0 {
        Parser::new(lexer.into_tokens())
    } else {
        let (tokens, line_nos, cols, cols_end) = lexer.into_tokens_with_pos();
        Parser::new_with_pos(tokens, line_nos, cols, cols_end)
    };
    p.fstring_delim = Some((delim, delim_line, delim_col));
    if p.is(&Token::Eof) {
        let err = PyError::parse(format!(
            "f-string: valid expression required before '{delim}'"
        ));
        if delim_line != 0 {
            return Err(located_parse_error(
                err,
                (delim_line, delim_col),
                (delim_line, delim_col + 1),
                delim_line,
            ));
        }
        return Err(err);
    }
    match p.parse_expr_or_tuple() {
        Ok(expr) => {
            if matches!(expr, Expr::Starred(_)) {
                let err = PyError::parse("can't use starred expression here".to_string());
                if delim_line != 0 {
                    return Err(p.locate_error_at_tokenizer_line(err, 0, p.pos, delim_line));
                }
                return Err(err);
            }
            if !p.is(&Token::Eof) {
                return Err(diagnose_fstring_expr_error(&p, delim_line));
            }
            Ok(expr)
        }
        Err(err) => {
            // Preserve errors that already carry an exact inner location
            // (nested f-strings, unparenthesised `lambda`, ternary missing
            // `else`, inner missing comma, nested lexer errors).
            if matches!(err.kind(), crate::error::PyErrorKind::Syntax(_)) {
                return Err(err);
            }
            if let Some(msg) = err.syntax_message() {
                if is_compile_stage_message(msg) || msg == "too many nested parentheses" {
                    return Err(err);
                }
                if msg.starts_with("positional argument follows keyword argument") {
                    let end = (p.pos + 1).min(p.tokens.len());
                    return Err(p.locate_error_at_tokenizer_line(err, p.pos, end, delim_line));
                }
            }
            Err(diagnose_fstring_expr_error(&p, delim_line))
        }
    }
}

/// Map a lexer invalid-character error (`SyntaxError("invalid syntax")` on an
/// unknown character like `$` or `?`) inside an f-string field to CPython's
/// `invalid_replacement_field` diagnostic (`expecting a valid expression after
/// '{'` or `expecting '=', or '!', or ':', or '}'`) (#3435).
#[cold]
fn map_fstring_invalid_char_error(
    src: &str,
    base_line: u32,
    base_col: u32,
    delim_line: u32,
    err: &PyError,
) -> Option<PyError> {
    let crate::error::PyErrorKind::Syntax(info) = err.kind() else {
        return None;
    };
    if info.msg != "invalid syntax" || base_line == 0 {
        return None;
    }
    let err_line = u32::try_from(info.lineno?).ok()?;
    let err_col = u32::try_from(info.offset?.checked_sub(1)?).ok()?;
    let rel_line = err_line.checked_sub(base_line)?;
    let rel_col = if rel_line == 0 {
        err_col.checked_sub(base_col)?
    } else {
        err_col
    };
    // Slice `src` strictly before `(rel_line, rel_col)`.
    let mut cur_line = 0u32;
    let mut cur_col = 0u32;
    let mut split_byte = src.len();
    for (byte_idx, ch) in src.char_indices() {
        if cur_line == rel_line && cur_col == rel_col {
            split_byte = byte_idx;
            break;
        }
        if ch == '\n' {
            cur_line += 1;
            cur_col = 0;
        } else {
            cur_col += 1;
        }
    }
    let prefix = &src[..split_byte];
    let prefix_lexer =
        crate::lexer::Lexer::new_fstring_expr_at(prefix, base_line, base_col).ok()?;
    let (tokens, line_nos, cols, cols_end) = prefix_lexer.into_tokens_with_pos();
    let n = tokens
        .len()
        .saturating_sub(usize::from(matches!(tokens.last(), Some(Token::Eof))));
    if n == 0 {
        let mut mapped = (**info).clone();
        mapped.msg = "f-string: expecting a valid expression after '{'".to_string();
        return Some(PyError::syntax(mapped));
    }
    let p = Parser::new_with_pos(tokens, line_nos, cols, cols_end);
    let best_k = longest_valid_fstring_prefix(&p.tokens[..n], n);
    match best_k {
        None => Some(p.locate_error_at_tokenizer_line(
            PyError::parse("f-string: expecting a valid expression after '{'".to_string()),
            0,
            1,
            delim_line,
        )),
        Some((k, _, _, _)) if k == n => {
            let mut mapped = (**info).clone();
            mapped.msg = "f-string: expecting '=', or '!', or ':', or '}'".to_string();
            Some(PyError::syntax(mapped))
        }
        Some((k, _, _, _)) => Some(p.locate_error_at_tokenizer_line(
            PyError::parse("f-string: expecting '=', or '!', or ':', or '}'".to_string()),
            k,
            k + 1,
            delim_line,
        )),
    }
}

/// Find the longest valid `star_expressions` prefix `tokens[..k]` (with
/// `1 <= k <= max_k` and balanced bracket depth 0), returning
/// `(k, last_item_start, comma_count, is_ternary)`.
#[cold]
fn longest_valid_fstring_prefix(
    tokens: &[Token],
    max_k: usize,
) -> Option<(usize, usize, usize, bool)> {
    let n = tokens.len();
    let mut depth_after = vec![0usize; n + 1];
    let mut valid_depth = vec![true; n + 1];
    let mut depth = 0usize;
    for i in 0..n {
        match tokens[i] {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => {
                if let Some(d) = depth.checked_sub(1) {
                    depth = d;
                } else {
                    valid_depth[i + 1] = false;
                }
            }
            _ => {}
        }
        depth_after[i + 1] = depth;
        if !valid_depth[i] {
            valid_depth[i + 1] = false;
        }
    }

    for k in (1..=max_k.min(n)).rev() {
        if !valid_depth[k] || depth_after[k] != 0 {
            continue;
        }
        if let Some((last_item_start, comma_count, is_ternary)) =
            try_parse_fstring_prefix(&tokens[..k])
        {
            return Some((k, last_item_start, comma_count, is_ternary));
        }
    }
    None
}

/// Try to parse all tokens of `slice` as a valid `star_expressions` prefix.
/// Returns `Some((last_item_start, comma_count, is_ternary))` when every token
/// in `slice` is consumed cleanly (without a bare top-level starred item).
#[cold]
fn try_parse_fstring_prefix(slice: &[Token]) -> Option<(usize, usize, bool)> {
    let mut sub_tokens = Vec::with_capacity(slice.len() + 1);
    sub_tokens.extend_from_slice(slice);
    sub_tokens.push(Token::Eof);
    let mut sub = Parser::new(sub_tokens);
    let mut last_item_start = 0usize;
    let first = sub.parse_seq_item().ok()?;
    let mut comma_count = 0usize;
    let mut last_expr = first;
    if sub.is(&Token::Comma) {
        while sub.is(&Token::Comma) {
            comma_count += 1;
            sub.bump();
            if sub.is(&Token::Eof) {
                break;
            }
            last_item_start = sub.pos;
            last_expr = sub.parse_seq_item().ok()?;
        }
    } else if matches!(last_expr, Expr::Starred(_)) {
        return None;
    }
    if sub.pos == slice.len() {
        let is_ternary = matches!(last_expr, Expr::Ternary { .. });
        Some((last_item_start, comma_count, is_ternary))
    } else {
        None
    }
}

/// Check whether `slice` starts with a valid expression (returning its token
/// length), used to distinguish missing-comma errors (`f'{a b}'`, `f'{a b +}'`)
/// from missing-delimiter errors (`f'{1 +}'`, `f'{f(1 +)}'`).
#[cold]
fn try_parse_following_expr(slice: &[Token]) -> Option<usize> {
    if slice.is_empty() || matches!(slice[0], Token::Lambda | Token::Yield) {
        return None;
    }
    let mut sub_tokens = Vec::with_capacity(slice.len() + 1);
    sub_tokens.extend_from_slice(slice);
    sub_tokens.push(Token::Eof);
    let mut sub = Parser::new(sub_tokens);
    if sub.parse_expr().is_ok() && sub.pos > 0 {
        return Some(sub.pos);
    }
    // Fallback for cases like `f'{a b +}'` where `b +` fails as a whole but
    // `b` is a valid leading expression.
    let mut depth = 0usize;
    let mut depth_after = vec![0usize; slice.len() + 1];
    for (i, tok) in slice.iter().enumerate() {
        match tok {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        depth_after[i + 1] = depth;
    }
    for m in (1..slice.len()).rev() {
        if depth_after[m] != 0 {
            continue;
        }
        let mut prefix = Vec::with_capacity(m + 1);
        prefix.extend_from_slice(&slice[..m]);
        prefix.push(Token::Eof);
        let mut sub = Parser::new(prefix);
        if sub.parse_expr().is_ok() && sub.pos == m {
            return Some(m);
        }
    }
    None
}

/// Produce CPython 3.12's `invalid_replacement_field` diagnostic and exact
/// inner span for a failed f-string expression parse (#3435).
#[cold]
fn diagnose_fstring_expr_error(p: &Parser, delim_line: u32) -> PyError {
    let n = p
        .tokens
        .len()
        .saturating_sub(usize::from(matches!(p.tokens.last(), Some(Token::Eof))));
    if n == 0 {
        return PyError::parse("invalid syntax".to_string());
    }
    let max_k = p.pos.min(n);
    let Some((k, last_item_start, comma_count, is_ternary)) =
        longest_valid_fstring_prefix(&p.tokens[..n], max_k)
    else {
        return p.locate_error_at_tokenizer_line(
            PyError::parse("f-string: expecting a valid expression after '{'".to_string()),
            0,
            1,
            delim_line,
        );
    };

    if k < n
        && comma_count <= 1
        && !is_ternary
        && !matches!(p.tokens[k], Token::Plus | Token::Minus)
        && let Some(expr2_len) = try_parse_following_expr(&p.tokens[k..n])
    {
        let (start, _) = p.strip_grouping_parens(last_item_start, k);
        return p.locate_error_at_tokenizer_line(
            PyError::parse("invalid syntax. Perhaps you forgot a comma?".to_string()),
            start,
            k + expr2_len,
            delim_line,
        );
    }

    let err_tok = k.min(n - 1);
    p.locate_error_at_tokenizer_line(
        PyError::parse("f-string: expecting '=', or '!', or ':', or '}'".to_string()),
        err_tok,
        err_tok + 1,
        delim_line,
    )
}
