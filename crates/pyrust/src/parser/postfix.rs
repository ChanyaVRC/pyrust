impl Parser {
    fn parse_postfix(&mut self) -> Result<Expr> {
        // Start col/line of the primary (callee / subscript object) for #2411 /
        // #2992 caret anchors on `callee(...)` and `obj[...]` forms.
        let primary_start = self.current_col();
        let mut call_start = primary_start;
        let mut call_lineno = self.current_lineno();
        let mut expr = self.parse_primary()?;
        loop {
            if self.is(&Token::LParen) {
                self.bump();
                let args = self.parse_call_args()?;
                self.expect(&Token::RParen)?;
                // The whole `callee(...)` span is underlined with `^` (full ==
                // prim); multi-line calls clamp to the call's start line via
                // `MULTILINE_FULL_END` (#2411 / #2992).
                let span = self.make_whole_span(call_start, call_lineno);
                expr = Expr::Call {
                    func: Box::new(expr),
                    args,
                    span,
                    lineno: call_lineno,
                };
                continue;
            }
            if self.is(&Token::LBracket) {
                let bracket_col = self.current_col();
                self.bump();
                expr = self.parse_subscript(expr, primary_start, bracket_col)?;
                continue;
            }
            if self.is(&Token::Dot) {
                self.bump();
                let attr_col = self.current_col();
                let attr_lineno = self.current_lineno();
                let name = match self.current().cloned() {
                    Some(Token::Ident(name)) => {
                        self.bump();
                        name
                    }
                    Some(Token::Eof) if self.unclosed_delimiter().is_some() => {
                        let delimiter = self.unclosed_delimiter().unwrap();
                        return Err(PyError::parse(format!("'{delimiter}' was never closed")));
                    }
                    _ => {
                        return Err(PyError::parse("invalid syntax".to_string()));
                    }
                };
                // Multi-line attribute access (`obj\n.method(...)`): CPython
                // anchors a subsequent call on `.method`'s line starting at the
                // attribute name rather than `obj`'s earlier line (#2992).
                if attr_lineno != 0 && call_lineno != 0 && attr_lineno != call_lineno {
                    call_start = attr_col;
                    call_lineno = attr_lineno;
                }
                // PEP 657 caret anchor (#2442): underline the whole `obj.attr`
                // span (full == prim) from the target's start column to the
                // just-consumed attribute name's end column.
                let span = match (primary_start, self.prev_end_col()) {
                    (Some(s), Some(e)) if s < e => Some((s, s, e, e)),
                    _ => None,
                };
                expr = Expr::Attr {
                    target: Box::new(expr),
                    name,
                    span,
                };
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_subscript(
        &mut self,
        target: Expr,
        // Start col of the subscript object and the `[` bracket, for the #2411
        // caret anchor: object underlined `~`, `[...]` underlined `^`.
        object_start: Option<u32>,
        bracket_col: Option<u32>,
    ) -> Result<Expr> {
        // Inside [ already consumed. Parse a comma-separated list of subscript
        // items; each item is a plain expression, a starred expression (PEP 646,
        // `m[*idx]`) or a slice `lo:hi:step` (#3316).  A lone slice with no
        // comma keeps the dedicated `Expr::Slice` node (GetSlice fast path); a
        // slice inside a tuple subscript (`a[1:2, 3]`) becomes a standalone
        // `Expr::SliceLit` element of the index tuple.
        let mut items: Vec<Expr> = Vec::new();
        let mut saw_comma = false;
        let mut saw_star = false;
        let mut lone_slice: Option<(Option<Expr>, Option<Expr>, Option<Expr>)> = None;
        loop {
            if self.is(&Token::Star) {
                self.bump();
                saw_star = true;
                items.push(Expr::Starred(Box::new(self.parse_or()?)));
            } else {
                let lower_is_paren = self.is(&Token::LParen);
                let lower = if self.is(&Token::Colon) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                if self.is(&Token::Colon) {
                    if !lower_is_paren && matches!(lower, Some(Expr::Named { .. })) {
                        return Err(PyError::parse("invalid syntax".to_string()));
                    }
                    let (lower, upper, step) = self.parse_slice_rest(lower)?;
                    items.push(Expr::SliceLit {
                        lower: lower.map(Box::new),
                        upper: upper.map(Box::new),
                        step: step.map(Box::new),
                    });
                } else {
                    items.push(lower.ok_or_else(|| PyError::parse("empty subscript".to_string()))?);
                }
            }
            if self.is(&Token::Comma) {
                saw_comma = true;
                self.bump();
                if self.is(&Token::RBracket) {
                    break;
                }
            } else {
                break;
            }
        }
        if !saw_comma
            && !saw_star
            && items.len() == 1
            && matches!(items[0], Expr::SliceLit { .. })
            && let Some(Expr::SliceLit { lower, upper, step }) = items.pop()
        {
            lone_slice = Some((lower.map(|b| *b), upper.map(|b| *b), step.map(|b| *b)));
        }
        self.expect(&Token::RBracket)?;
        if let Some((lower, upper, step)) = lone_slice {
            return Ok(Expr::Slice {
                target: Box::new(target),
                lower: lower.map(Box::new),
                upper: upper.map(Box::new),
                step: step.map(Box::new),
            });
        }
        // `a[b, c]` parses the same as `a[(b, c)]`; a trailing comma or a
        // leading `*` forces a tuple even with a single element.
        let index = if saw_comma || saw_star {
            Expr::Tuple(items)
        } else {
            items.pop().expect("subscript has at least one item")
        };
        // Anchor: object `[object_start, bracket_col)` underlined `~`, the
        // `[...]` part `[bracket_col, ]end)` underlined `^` (#2411).
        let span = match (object_start, bracket_col, self.prev_end_col()) {
            (Some(obj), Some(br), Some(end)) if obj <= br && br < end => Some((obj, br, end, end)),
            _ => None,
        };
        Ok(Expr::Index {
            target: Box::new(target),
            index: Box::new(index),
            span,
        })
    }

    /// Parse the remainder of a slice after its (optional) lower bound; the
    /// current token is the first `:`.  Stops before `,` / `]`.
    #[allow(clippy::type_complexity)]
    fn parse_slice_rest(
        &mut self,
        lower: Option<Expr>,
    ) -> Result<(Option<Expr>, Option<Expr>, Option<Expr>)> {
        self.bump(); // first `:`
        let ends = |p: &Self| p.is(&Token::RBracket) || p.is(&Token::Comma);
        let upper = if ends(self) || self.is(&Token::Colon) {
            None
        } else {
            Some(self.parse_expr_no_walrus()?)
        };
        let step = if self.is(&Token::Colon) {
            self.bump();
            if ends(self) {
                None
            } else {
                Some(self.parse_expr_no_walrus()?)
            }
        } else {
            None
        };
        Ok((lower, upper, step))
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>> {
        let mut args = Vec::new();
        // Token range of each keyword argument, parallel to the named entries
        // of `args`, to locate a repeated keyword (#3434).
        let mut keyword_ranges: Vec<(usize, usize)> = Vec::new();
        let mut seen_keyword = false;
        let mut seen_double_star = false;
        // `*a` after a keyword: CPython evaluates every positional/`*` argument
        // before any keyword/`**` one, so such calls are reordered below.
        let mut star_after_keyword = false;
        let positional_after_keyword = |double_star: bool| {
            PyError::parse(format!(
                "positional argument follows keyword argument{}",
                if double_star { " unpacking" } else { "" }
            ))
        };
        if self.is(&Token::RParen) {
            return Ok(args);
        }
        loop {
            let arg_start = self.pos;
            if self.is(&Token::StarStar) {
                self.bump();
                seen_keyword = true;
                seen_double_star = true;
                args.push(CallArg {
                    name: None,
                    value: self.parse_expr()?,
                    splat: false,
                    double_splat: true,
                });
            } else if self.is(&Token::Star) {
                self.bump();
                if seen_double_star {
                    return Err(PyError::parse(
                        "iterable argument unpacking follows keyword argument unpacking"
                            .to_string(),
                    ));
                }
                star_after_keyword |= seen_keyword;
                args.push(CallArg {
                    name: None,
                    value: self.parse_expr()?,
                    splat: true,
                    double_splat: false,
                });
            } else if let Some(Token::Ident(name)) = self.current().cloned() {
                if self.peek() == Some(&Token::Assign) {
                    self.bump();
                    self.bump();
                    seen_keyword = true;
                    args.push(CallArg {
                        name: Some(name),
                        value: self.parse_expr_no_walrus()?,
                        splat: false,
                        double_splat: false,
                    });
                    keyword_ranges.push((arg_start, self.pos));
                } else {
                    if seen_keyword {
                        return Err(positional_after_keyword(seen_double_star));
                    }
                    let elt_lineno = self.current_lineno();
                    let val = self.parse_expr()?;
                    // Generator expression as sole call argument: f(expr for x in it)
                    if (self.is(&Token::For) || self.is_async_for()) && args.is_empty() {
                        let clauses = self.parse_comp_clauses()?;
                        args.push(CallArg {
                            name: None,
                            value: Expr::GenExp {
                                elt: Box::new(val),
                                elt_lineno,
                                first_lineno: elt_lineno,
                                clauses,
                            },
                            splat: false,
                            double_splat: false,
                        });
                        break;
                    }
                    args.push(CallArg {
                        name: None,
                        value: val,
                        splat: false,
                        double_splat: false,
                    });
                }
            } else {
                if seen_keyword {
                    return Err(positional_after_keyword(seen_double_star));
                }
                let elt_lineno = self.current_lineno();
                let val = self.parse_expr()?;
                // Generator expression as sole call argument: f(expr for x in it)
                if (self.is(&Token::For) || self.is_async_for()) && args.is_empty() {
                    let clauses = self.parse_comp_clauses()?;
                    args.push(CallArg {
                        name: None,
                        value: Expr::GenExp {
                            elt: Box::new(val),
                            elt_lineno,
                            first_lineno: elt_lineno,
                            clauses,
                        },
                        splat: false,
                        double_splat: false,
                    });
                    break;
                }
                args.push(CallArg {
                    name: None,
                    value: val,
                    splat: false,
                    double_splat: false,
                });
            }
            if self.is(&Token::RParen) {
                break;
            }
            if !self.is(&Token::Comma) {
                self.check_fstring_missing_comma(arg_start, &Token::RParen)?;
            }
            self.expect(&Token::Comma)?;
            if self.is(&Token::RParen) {
                break;
            }
        }
        if star_after_keyword {
            args.sort_by_key(|a| a.name.is_some() || a.double_splat);
        }
        // CPython rejects a literal keyword repeated in a call (`f(x=1, x=2)`)
        // at compile time.  `**dict` splats are not checked here.
        let mut seen_kw: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for (a, &(start, end)) in args
            .iter()
            .filter(|a| a.name.is_some())
            .zip(&keyword_ranges)
        {
            if let Some(name) = &a.name
                && !seen_kw.insert(name.as_str())
            {
                let span = self.src_span_range(start, end);
                let msg = format!("keyword argument repeated: {name}");
                return Err(self.compile_stage_error_at(&msg, span, false));
            }
        }
        Ok(args)
    }
}
