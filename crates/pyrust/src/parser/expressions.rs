impl Parser {
    // ── Expressions (precedence: low → high) ───────────────────────────────
    //
    // parse_expr      (ternary: X if C else Y, lambda)
    // parse_or
    // parse_and
    // parse_not
    // parse_comparison  (==, !=, <, <=, >, >=, in, not in, is, is not)
    // parse_bitor     (|)
    // parse_bitxor    (^)
    // parse_bitand    (&)
    // parse_shift     (<<, >>)
    // parse_term      (+, -)
    // parse_factor    (*, /, //, %)
    // parse_unary     (-, +, ~)
    // parse_power     (**  right-assoc)
    // parse_postfix   (call, index, attr)
    // parse_primary

    /// Parse one expression.  If followed by a comma (and we are not at a
    /// statement boundary), collect additional comma-separated expressions and
    /// wrap the whole list in `Expr::Tuple`.  A trailing comma is allowed and
    /// also produces a tuple (single-element when only one item precedes it).
    /// This matches CPython's grammar for `return` and `yield` value positions.
    fn parse_expr_or_tuple(&mut self) -> Result<Expr> {
        let first = self.parse_seq_item_no_walrus()?;
        if !self.is(&Token::Comma) {
            return Ok(first);
        }
        // At least one comma seen — collect items into a tuple.
        let mut items = vec![first];
        while self.is(&Token::Comma) {
            self.bump(); // consume comma
            if self.at_stmt_end() {
                break; // trailing comma — stop here, still produce a tuple
            }
            items.push(self.parse_seq_item_no_walrus()?);
        }
        Ok(Expr::Tuple(items))
    }

    /// Parse a `for` / `async for` iterable (`star_expressions` in Python 3.12):
    /// one or more comma-separated expressions or `*expr` items terminated by `:`.
    /// Trailing commas produce a tuple (e.g. `for x in a,:` -> `(a,)`).
    /// Unparenthesized walrus (`a := ...`) is not permitted in `star_expressions`,
    /// and a bare `*expr` without a comma is rejected with CPython's error.
    fn parse_for_iter(&mut self) -> Result<Expr> {
        let start = self.pos;
        let first = self.parse_seq_item_no_walrus()?;
        if !self.is(&Token::Comma) {
            if matches!(first, Expr::Starred(_)) {
                return Err(self.compile_stage_error(
                    "can't use starred expression here",
                    start,
                    false,
                ));
            }
            return Ok(first);
        }
        let mut items = vec![first];
        while self.is(&Token::Comma) {
            self.bump(); // consume comma
            if self.is(&Token::Colon) {
                break; // trailing comma before `:` — still produce a tuple
            }
            items.push(self.parse_seq_item_no_walrus()?);
        }
        Ok(Expr::Tuple(items))
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_expr_with_walrus(true)
    }

    /// Parse an expression position that CPython's grammar fills with
    /// `expression` rather than `star_expressions`/`yield_expr` (a `lambda`
    /// body or parameter default): an unparenthesised `yield` / `yield from`
    /// there is `SyntaxError: invalid syntax`, while `(yield)` is accepted
    /// through the parenthesised-group path.
    fn parse_expr_rejecting_yield(&mut self) -> Result<Expr> {
        if self.is(&Token::Yield) {
            return Err(PyError::parse("invalid syntax".to_string()));
        }
        self.parse_expr_no_walrus()
    }

    fn parse_expr_no_walrus(&mut self) -> Result<Expr> {
        self.parse_expr_with_walrus(false)
    }

    fn parse_expr_with_walrus(&mut self, allow_walrus: bool) -> Result<Expr> {
        // Depth guard (#2009): every bracketed construct re-enters `parse_expr`
        // for its contents, so bounding the entry depth bounds the total
        // recursive-descent nesting.  Exceeding the limit raises a catchable
        // `SyntaxError` rather than overflowing the native Rust stack (SIGABRT),
        // matching CPython's behaviour for deeply nested literals/expressions.
        self.expr_depth += 1;
        if self.expr_depth > MAX_EXPR_DEPTH {
            self.expr_depth -= 1;
            return Err(PyError::parse("too many nested parentheses".to_string()));
        }
        let result = self.parse_expr_inner(allow_walrus);
        self.expr_depth -= 1;
        result
    }

    /// Parse a `yield` / `yield from` expression starting at the `yield` keyword.
    ///
    /// `in_parens` is set when the expression is the sole content of a
    /// parenthesised group (`(yield)`), where a bare `yield` is terminated by the
    /// closing `)` rather than by a statement boundary (CPython's `group` rule,
    /// `'(' (yield_expr | named_expression) ')'`).  Everywhere else a bare
    /// `yield` still ends only at a statement boundary, so `f(yield)` and
    /// `[yield]` stay `SyntaxError`s as in CPython.
    fn parse_yield_expr(&mut self, in_parens: bool) -> Result<Expr> {
        let kw_col = self.current_col();
        let kw_lineno = self.current_lineno();
        self.bump(); // consume `yield`
        if self.is(&Token::From) {
            self.bump(); // consume `from`
            let iter = self.parse_expr_no_walrus()?;
            let span = self.make_whole_span(kw_col, kw_lineno);
            return Ok(Expr::YieldFrom {
                expr: Box::new(iter),
                span,
                lineno: kw_lineno,
            });
        }
        // bare `yield` or `yield expr`
        if self.at_stmt_end() || (in_parens && self.is(&Token::RParen)) {
            let span = self.make_whole_span(kw_col, kw_lineno);
            return Ok(Expr::Yield {
                value: None,
                span,
                lineno: kw_lineno,
            });
        }
        let val_start = self.pos;
        let val = self.parse_expr_or_tuple()?;
        if matches!(val, Expr::Starred(_)) {
            return Err(self.compile_stage_error(
                "can't use starred expression here",
                val_start,
                false,
            ));
        }
        let span = self.make_whole_span(kw_col, kw_lineno);
        Ok(Expr::Yield {
            value: Some(Box::new(val)),
            span,
            lineno: kw_lineno,
        })
    }

    fn parse_expr_inner(&mut self, allow_walrus: bool) -> Result<Expr> {
        // Yield / yield from
        if self.is(&Token::Yield) {
            return self.parse_yield_expr(false);
        }
        // Lambda
        if self.is(&Token::Lambda) {
            return self.parse_lambda();
        }
        let expr_start = self.pos;
        let expr = self.parse_or()?;
        // Walrus operator: NAME := expr
        if allow_walrus && self.is(&Token::Walrus) {
            let is_parenthesized = matches!(self.tokens.get(expr_start), Some(Token::LParen));
            if let Expr::Var(name, _) = expr
                && !is_parenthesized
            {
                if name == "__debug__" {
                    return Err(PyError::parse("cannot assign to __debug__".to_string()));
                }
                self.bump(); // consume :=
                let value = self.parse_expr()?;
                return Ok(Expr::Named {
                    target: name,
                    value: Box::new(value),
                });
            }
            let target_kind = match &expr {
                Expr::Var(_, _) => "name",
                Expr::Bool(true) => "True",
                Expr::Bool(false) => "False",
                Expr::None => "None",
                Expr::Int(_)
                | Expr::BigInt(_)
                | Expr::Float(_)
                | Expr::Complex(_, _)
                | Expr::Str(_)
                | Expr::Bytes(_)
                | Expr::Ellipsis => "literal",
                Expr::FString(_) => "f-string expression",
                Expr::Attr { .. } => "attribute",
                Expr::Index { .. } | Expr::Slice { .. } => "subscript",
                Expr::Tuple(_) => "tuple",
                Expr::List(_) => "list",
                Expr::Set(_) => "set display",
                Expr::Dict(_) => "dict display",
                Expr::Call { .. } => "function call",
                _ => "expression",
            };
            let (err_start, err_end) = self.strip_grouping_parens(expr_start, self.pos);
            let err = PyError::parse(format!(
                "cannot use assignment expressions with {target_kind}"
            ));
            if let Some((_, delim_line, _)) = self.fstring_delim {
                return Err(
                    self.locate_error_at_tokenizer_line(err, err_start, err_end, delim_line)
                );
            }
            return Err(self.locate_error_at(err, err_start, err_end));
        }
        // Ternary: expr if cond else other
        if self.is(&Token::If) {
            self.bump();
            let cond = self.parse_or()?;
            if !self.is(&Token::Else) {
                if self.is(&Token::Eof)
                    && let Some(delimiter) = self.unclosed_delimiter()
                {
                    return Err(PyError::parse(format!("'{delimiter}' was never closed")));
                }
                let err = PyError::parse("expected 'else' after 'if' expression".to_string());
                if let Some((_, delim_line, _)) = self.fstring_delim {
                    return Err(
                        self.locate_error_at_tokenizer_line(err, expr_start, self.pos, delim_line)
                    );
                }
                return Err(self.locate_error_at(err, expr_start, self.pos));
            }
            self.bump();
            let else_ = self.parse_expr_with_walrus(allow_walrus)?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then: Box::new(expr),
                else_: Box::new(else_),
            });
        }
        Ok(expr)
    }

    /// Parse lambda parameter list, terminated by `:` instead of `)`.
    /// Lambda params cannot have type annotations (CPython 3.12).
    fn parse_lambda_params(&mut self) -> Result<Vec<FunctionParam>> {
        let mut params: Vec<FunctionParam> = Vec::new();
        // Token index of each parameter name, to locate a duplicate (#3434).
        let mut name_pos: Vec<usize> = Vec::new();
        let mut seen_default = false;
        let mut seen_star = false;
        let mut seen_kwargs = false;
        let mut seen_slash = false;
        // Set when a bare `*` separator is consumed; cleared when the first
        // keyword-only parameter is added.  If still set when `:` is reached,
        // CPython raises SyntaxError: named arguments must follow bare *.
        let mut bare_star_needs_kwonly = false;

        loop {
            if seen_kwargs {
                return Err(PyError::parse(
                    "arguments cannot follow var-keyword argument".to_string(),
                ));
            }

            if self.is(&Token::Slash) {
                // Positional-only marker (PEP 570).  Messages follow CPython 3.12.
                if seen_star {
                    return Err(PyError::parse("/ must be ahead of *".to_string()));
                }
                if seen_slash {
                    return Err(PyError::parse("/ may appear only once".to_string()));
                }
                if params.is_empty() {
                    return Err(PyError::parse("invalid syntax".to_string()));
                }
                // Mark all prior params as positional-only.
                for p in &mut params {
                    p.is_positional_only = true;
                }
                seen_slash = true;
                self.bump();
            } else if self.is(&Token::StarStar) {
                if bare_star_needs_kwonly {
                    return Err(PyError::parse(
                        "named arguments must follow bare *".to_string(),
                    ));
                }
                self.bump();
                name_pos.push(self.pos);
                let name = self.expect_ident("kwargs parameter name")?;
                params.push(FunctionParam {
                    name,
                    default: None,
                    annotation: None,
                    is_args: false,
                    is_kwargs: true,
                    is_keyword_only: false,
                    is_positional_only: false,
                });
                seen_kwargs = true;
            } else if self.is(&Token::Star) {
                if seen_star {
                    let msg = if matches!(self.peek(), Some(Token::Comma | Token::Colon)) {
                        "invalid syntax"
                    } else {
                        "* argument may appear only once"
                    };
                    return Err(PyError::parse(msg.to_string()));
                }
                self.bump();
                seen_star = true;
                if self.is(&Token::Comma) || self.is(&Token::Colon) || self.at_fstring_colon() {
                    // bare * separator: keyword-only params must follow
                    bare_star_needs_kwonly = true;
                } else {
                    name_pos.push(self.pos);
                    let name = self.expect_ident("args parameter name")?;
                    params.push(FunctionParam {
                        name,
                        default: None,
                        annotation: None,
                        is_args: true,
                        is_kwargs: false,
                        is_keyword_only: false,
                        is_positional_only: false,
                    });
                }
            } else {
                match self.current().cloned() {
                    Some(Token::Ident(name)) => {
                        let param_start = self.pos;
                        name_pos.push(param_start);
                        self.bump();
                        let default = if self.is(&Token::Assign) {
                            self.bump();
                            seen_default = true;
                            Some(self.parse_expr_rejecting_yield()?)
                        } else {
                            if seen_default && !seen_star {
                                // CPython reports it on the parameter (#3402).
                                return Err(self.locate_error_at(
                                    PyError::parse(
                                        "parameter without a default follows parameter with \
                                         a default"
                                            .to_string(),
                                    ),
                                    param_start,
                                    self.pos,
                                ));
                            }
                            None
                        };
                        if seen_star {
                            bare_star_needs_kwonly = false;
                        }
                        params.push(FunctionParam {
                            name,
                            default,
                            annotation: None,
                            is_args: false,
                            is_kwargs: false,
                            is_keyword_only: seen_star,
                            is_positional_only: false,
                        });
                    }
                    Some(Token::Eof) if self.unclosed_delimiter().is_some() => {
                        let delimiter = self.unclosed_delimiter().unwrap();
                        return Err(PyError::parse(format!("'{delimiter}' was never closed")));
                    }
                    _ => {
                        return Err(PyError::parse("invalid syntax".to_string()));
                    }
                }
            }

            if self.is(&Token::Colon) || self.at_fstring_colon() {
                if bare_star_needs_kwonly {
                    return Err(self.bare_star_fstring_error());
                }
                break;
            }
            self.expect(&Token::Comma)?;
            if self.is(&Token::Colon) || self.at_fstring_colon() {
                if bare_star_needs_kwonly {
                    return Err(self.bare_star_fstring_error());
                }
                break;
            }
        }

        self.check_duplicate_params(&params, &name_pos)?;
        Ok(params)
    }

    /// True when the sub-parser is at `Eof` because a top-level `:` in an
    /// f-string field was consumed as the format-spec separator (#3435).
    fn at_fstring_colon(&self) -> bool {
        self.is(&Token::Eof) && matches!(self.fstring_delim, Some((':', _, _)))
    }

    #[cold]
    fn bare_star_fstring_error(&self) -> PyError {
        let err = PyError::parse("named arguments must follow bare *".to_string());
        if let Some((':', delim_line, delim_col)) = self.fstring_delim
            && self.is(&Token::Eof)
            && delim_line != 0
        {
            return located_parse_error(
                err,
                (delim_line, delim_col),
                (delim_line, delim_col + 1),
                delim_line,
            );
        }
        err
    }

    #[cold]
    fn fstring_lambda_without_parens_error(&self, lambda_start: usize) -> PyError {
        let err = PyError::parse(
            "f-string: lambda expressions are not allowed without parentheses".to_string(),
        );
        if let Some((':', delim_line, delim_col)) = self.fstring_delim
            && let (Some(&start_line), Some(&start_col)) =
                (self.line_nos.get(lambda_start), self.cols.get(lambda_start))
            && start_line != 0
            && delim_line != 0
        {
            return located_parse_error(
                err,
                (start_line, start_col),
                (delim_line, delim_col + 1),
                delim_line,
            );
        }
        err
    }

    fn parse_lambda(&mut self) -> Result<Expr> {
        let lambda_start = self.pos;
        self.expect(&Token::Lambda)?;
        if self.at_fstring_colon() {
            return Err(self.fstring_lambda_without_parens_error(lambda_start));
        }
        let params = if self.is(&Token::Colon) {
            Vec::new()
        } else {
            self.parse_lambda_params()?
        };
        if self.at_fstring_colon() {
            return Err(self.fstring_lambda_without_parens_error(lambda_start));
        }
        self.expect(&Token::Colon)?;
        let body = self.parse_expr_rejecting_yield()?;
        Ok(Expr::Lambda {
            params,
            body: Box::new(body),
        })
    }

    /// Build the PEP 657 caret anchor for a binary expression `left OP right`
    /// (issue #2411): operands underlined with `~`, the operator with `^`.
    ///
    /// `left_start` is the start col of the whole left operand (captured before
    /// it was parsed); `left_lineno` is its 1-based source line; `op_col` /
    /// `op_end` bracket the operator token; the right operand's end col is read
    /// from the just-consumed token (`prev_end_col`).  Returns `None` (caret
    /// suppressed) if any piece is missing or the columns are inconsistent —
    /// never a wrong caret.
    ///
    /// ## Multi-line operands (issue #2571)
    ///
    /// When the expression spans more than one physical line (the left operand
    /// and the right operand's end token sit on different lines), the per-line
    /// columns of `op` / `full_end` belong to a *later* line than the displayed
    /// source line (which is the left operand's line).  Mixing them with the
    /// left's column produces a nonsensical single-line span, which the
    /// formatter then drops (no caret).  CPython 3.12 instead underlines from
    /// the expression start to the end of the *first* displayed line, all `^`.
    /// We signal that case with the `MULTILINE_FULL_END` sentinel so the
    /// formatter clamps to the displayed line and draws solid carets.
    fn make_binary_span(
        &self,
        left_start: Option<u32>,
        left_lineno: u32,
        op_col: Option<u32>,
        op_end: Option<u32>,
    ) -> Option<crate::ast::CaretSpan> {
        let full_start = left_start?;
        let prim_start = op_col?;
        let prim_end = op_end?;
        let full_end = self.prev_end_col()?;
        // Multi-line: the displayed line is the left operand's line, but the
        // operator / right-operand columns are measured on a later line, so the
        // single-line span is meaningless.  Emit the clamp sentinel (#2571).
        let end_lineno = self.prev_lineno();
        if left_lineno != 0 && end_lineno != 0 && left_lineno != end_lineno {
            return Some((
                full_start,
                full_start,
                crate::ast::MULTILINE_FULL_END,
                crate::ast::MULTILINE_FULL_END,
            ));
        }
        if full_start <= prim_start && prim_start < prim_end && prim_end <= full_end {
            Some((full_start, prim_start, prim_end, full_end))
        } else {
            None
        }
    }

    /// Build a whole-`^` (`full == prim`) PEP 657 caret span from
    /// `(start_col, start_lineno)` through the just-consumed token, emitting
    /// `MULTILINE_FULL_END` when the expression straddles physical lines
    /// (issue #2992).
    fn make_whole_span(
        &self,
        start_col: Option<u32>,
        start_lineno: u32,
    ) -> Option<crate::ast::CaretSpan> {
        let s = start_col?;
        let end_lineno = self.prev_lineno();
        if start_lineno != 0 && end_lineno != 0 && start_lineno != end_lineno {
            return Some((
                s,
                s,
                crate::ast::MULTILINE_FULL_END,
                crate::ast::MULTILINE_FULL_END,
            ));
        }
        let e = self.prev_end_col()?;
        (s < e).then_some((s, s, e, e))
    }
}
