#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::Token;

    fn lex_one(src: &str) -> Token {
        let lexer = Lexer::new(src).expect("lex failed");
        let mut tokens = lexer.into_tokens();
        // tokens: [<the token>, Newline, Eof]
        tokens.remove(0)
    }

    /// Unrecognised escape sequences in bytes literals must produce two literal
    /// bytes: 0x5C (backslash) followed by the character itself.  This mirrors
    /// CPython 3.12, which emits a SyntaxWarning and keeps both bytes verbatim.
    #[test]
    fn bytes_unrecognised_escape_keeps_backslash_and_char() {
        // b'\z' -> [0x5C, 0x7A]
        assert_eq!(lex_one(r"b'\z'"), Token::Bytes(vec![0x5C, 0x7A]));

        // b'\q\j' -> [0x5C, 0x71, 0x5C, 0x6A]
        assert_eq!(
            lex_one(r"b'\q\j'"),
            Token::Bytes(vec![0x5C, 0x71, 0x5C, 0x6A])
        );

        // Mixed: recognised + unrecognised + recognised
        // b'\n\z\t' -> [0x0A, 0x5C, 0x7A, 0x09]
        assert_eq!(
            lex_one(r"b'\n\z\t'"),
            Token::Bytes(vec![0x0A, 0x5C, 0x7A, 0x09])
        );
    }

    /// Recognised bytes escape sequences must continue to work correctly.
    #[test]
    fn bytes_recognised_escapes_work() {
        assert_eq!(lex_one(r"b'\n'"), Token::Bytes(vec![0x0A]));
        assert_eq!(lex_one(r"b'\t'"), Token::Bytes(vec![0x09]));
        assert_eq!(lex_one(r"b'\r'"), Token::Bytes(vec![0x0D]));
        assert_eq!(lex_one(r"b'\\'"), Token::Bytes(vec![0x5C]));
        assert_eq!(lex_one(r"b'\x41'"), Token::Bytes(vec![0x41]));
        assert_eq!(lex_one(r"b'\101'"), Token::Bytes(vec![0x41])); // octal
    }

    /// Octal escapes > 0xFF in bytes literals must truncate to the low byte,
    /// matching CPython 3.12 (which emits SyntaxWarning + truncates).
    #[test]
    fn bytes_octal_escape_overflow_truncates() {
        // \400 = 256 decimal → low byte 0x00
        assert_eq!(lex_one("b'\\400'"), Token::Bytes(vec![0x00]));
        // \777 = 511 decimal → low byte 0xFF
        assert_eq!(lex_one("b'\\777'"), Token::Bytes(vec![0xFF]));
        // \377 = 255 decimal → 0xFF (no overflow, sanity check)
        assert_eq!(lex_one("b'\\377'"), Token::Bytes(vec![0xFF]));
    }

    /// PEP 701: `# ...` comments inside multi-line f-string `{...}` expressions
    /// must not let `}` inside the comment prematurely terminate the field.
    #[test]
    fn fstring_comment_with_brace_does_not_terminate_expr() {
        let tok = lex_one("f\"\"\"{1 # }\n}\"\"\"");
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 1);
                match &parts[0] {
                    crate::token::FStringPart::Expr {
                        src,
                        conversion,
                        format_spec,
                        debug_text,
                        ..
                    } => {
                        assert_eq!(src.trim(), "1");
                        assert_eq!(*conversion, None);
                        assert!(format_spec.is_none());
                        assert!(debug_text.is_none());
                    }
                    other => panic!("expected Expr part, got {other:?}"),
                }
            }
            other => panic!("expected FString token, got {other:?}"),
        }

        // Unterminated when comment swallows the only closing `}` with no newline.
        assert!(Lexer::new("f\"{1 # }\"").is_err());
    }

    /// PEP 701: nested format specifiers up to CPython's depth-2 limit
    /// (`f"{1:{2:{3}}}"`) lex recursively; depth 3 (`f"{1:{2:{3:{4}}}}"`) fails
    /// with CPython's exact message.
    #[test]
    fn fstring_nested_format_specs_and_depth_limit() {
        let tok = lex_one("f\"{1:{2:{3}}}\"");
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 1);
                let crate::token::FStringPart::Expr {
                    format_spec: Some(spec1),
                    ..
                } = &parts[0]
                else {
                    panic!("expected outer format spec");
                };
                assert_eq!(spec1.len(), 1);
                let crate::token::FStringPart::Expr {
                    format_spec: Some(spec2),
                    ..
                } = &spec1[0]
                else {
                    panic!("expected second-level format spec");
                };
                assert_eq!(spec2.len(), 1);
                assert!(matches!(
                    &spec2[0],
                    crate::token::FStringPart::Expr {
                        src,
                        format_spec: None,
                        ..
                    } if src.trim() == "3"
                ));
            }
            other => panic!("expected FString token, got {other:?}"),
        }

        // Depth 3 exceeds CPython's limit.
        let err = match Lexer::new("f\"{1:{2:{3:{4}}}}\"") {
            Err(e) => e,
            Ok(_) => panic!("expected depth-3 format spec to fail"),
        };
        // Top-level lexer errors carry their location (#3402).
        assert_eq!(
            err.to_string(),
            "SyntaxError: f-string: expressions nested too deeply"
        );
    }

    /// PEP 701: same-quote reuse in nested f-strings (`f"{f"{"a"}"}"`,
    /// `f"{f"{"}"}"}"`) must keep the entire inner f-string intact inside `src`.
    #[test]
    fn fstring_same_quote_nested_fstring_lexes_intact() {
        let tok = lex_one("f\"{f\"{\"}\"}\"}\"");
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 1);
                match &parts[0] {
                    crate::token::FStringPart::Expr { src, .. } => {
                        assert_eq!(src, "f\"{\"}\"}\"");
                    }
                    other => panic!("expected Expr part, got {other:?}"),
                }
            }
            other => panic!("expected FString token, got {other:?}"),
        }
    }

    #[test]
    fn tab_indentation_8_col_expansion_and_tab_error() {
        let tokens = Lexer::new("if True:\n\tx = 1\n\tif True:\n\t\ty = 2\n")
            .expect("pure tab indentation should succeed")
            .into_tokens();
        assert!(tokens.contains(&Token::Indent));
        assert!(tokens.contains(&Token::Dedent));

        let err = Lexer::new("if True:\n\tx = 1\n        y = 2\n")
            .err()
            .expect("mixed tab and 8 spaces must fail");
        assert!(
            err.to_string()
                .contains("inconsistent use of tabs and spaces in indentation"),
            "unexpected error: {err}"
        );

        let err2 = Lexer::new("if True:\n    x = 1\n\ty = 2\n")
            .err()
            .expect("4 spaces followed by tab must fail");
        assert!(
            err2.to_string()
                .contains("inconsistent use of tabs and spaces in indentation"),
            "unexpected error: {err2}"
        );
    }

    #[test]
    fn invalid_escape_records_syntax_warning_3_12_message() {
        let (_, _, _, _, warnings) = Lexer::new(r"x = '\d'; y = b'\w'; z = b'\400'; r = r'\d'")
            .expect("lex failed")
            .into_tokens_with_pos_and_warnings();
        assert_eq!(
            warnings,
            vec![
                (1, "invalid escape sequence '\\d'".to_string()),
                (1, "invalid escape sequence '\\w'".to_string()),
                (1, "invalid octal escape sequence '\\400'".to_string()),
            ]
        );
    }

    #[test]
    fn fstring_pep701_same_quote_backslash_and_multiline_expr() {
        // PEP 701 allows quote reuse and backslashes inside expression fields.
        let tok = lex_one(r#"f"{'\n'.join(["a", "b"])}""#);
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 1);
                match &parts[0] {
                    FStringPart::Expr { src, .. } => {
                        assert_eq!(src, r#"'\n'.join(["a", "b"])"#);
                    }
                    other => panic!("expected Expr part, got {other:?}"),
                }
            }
            other => panic!("expected FString token, got {other:?}"),
        }

        // Triple-quoted f-string with multi-line expression and embedded comment.
        let tok_ml =
            lex_one("f\"\"\"prefix {(\n    1 + # comment with } and \"\n    2\n)} suffix\"\"\"");
        match tok_ml {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 3);
                assert_eq!(parts[0], FStringPart::Literal("prefix ".to_string()));
                assert!(matches!(parts[1], FStringPart::Expr { .. }));
                assert_eq!(parts[2], FStringPart::Literal(" suffix".to_string()));
            }
            other => panic!("expected FString token, got {other:?}"),
        }
    }

    #[test]
    fn fstring_escaped_braces_backslash_before_brace_and_stray_rbrace() {
        let tok = lex_one(r#"f"{{literal}} \{x}""#);
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 2);
                assert_eq!(parts[0], FStringPart::Literal("{literal} \\".to_string()));
                assert!(matches!(
                    &parts[1],
                    FStringPart::Expr { src, .. } if src == "x"
                ));
            }
            other => panic!("expected FString token, got {other:?}"),
        }

        let err = Lexer::new(r#"f"oops }""#)
            .err()
            .expect("stray single '}' in f-string must fail");
        assert!(
            err.to_string().contains("single '}' is not allowed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn fstring_debug_specifier_conversions_and_raw_variants() {
        let tok = lex_one(r#"f"{x + 1 = !s:>8}""#);
        match tok {
            Token::FString(parts) => {
                assert_eq!(parts.len(), 1);
                match &parts[0] {
                    FStringPart::Expr {
                        src,
                        conversion,
                        format_spec,
                        debug_text,
                        post_expr_err,
                        ..
                    } => {
                        assert_eq!(src.trim(), "x + 1");
                        assert_eq!(*conversion, Some('s'));
                        assert_eq!(debug_text.as_deref(), Some("x + 1 = "));
                        assert_eq!(
                            format_spec.as_deref(),
                            Some(&[FStringPart::Literal(">8".to_string())][..])
                        );
                        assert!(post_expr_err.is_none());
                    }
                    other => panic!("expected Expr part, got {other:?}"),
                }
            }
            other => panic!("expected FString token, got {other:?}"),
        }

        // Raw f-string keeps backslashes literally in literal segments.
        for src in [r#"rf"\n{x}""#, r#"fr'\t{x}'"#, r#"RF"""\d{x}""""#] {
            let tok = lex_one(src);
            match tok {
                Token::FString(parts) => {
                    assert!(
                        matches!(&parts[0], FStringPart::Literal(s) if s.starts_with('\\')),
                        "expected raw backslash literal for {src}, got {parts:?}"
                    );
                }
                other => panic!("expected FString token for {src}, got {other:?}"),
            }
        }
    }

    #[test]
    fn fstring_invalid_conversion_defers_post_expr_error() {
        for (src, expected_substr) in [
            (r#"f"{x!z}""#, "invalid conversion character 'z'"),
            (r#"f"{x!sr}""#, "invalid conversion character 'sr'"),
            (r#"f"{x!}""#, "missing conversion character"),
            (r#"f"{x!5}""#, "invalid conversion character"),
        ] {
            let tok = lex_one(src);
            match tok {
                Token::FString(parts) => match &parts[0] {
                    FStringPart::Expr {
                        post_expr_err: Some(info),
                        ..
                    } => {
                        assert!(
                            info.msg.contains(expected_substr),
                            "for {src}: expected '{expected_substr}' in '{}'",
                            info.msg
                        );
                    }
                    other => panic!("for {src}: expected deferred post_expr_err, got {other:?}"),
                },
                other => panic!("for {src}: expected FString, got {other:?}"),
            }
        }
    }

    #[test]
    fn raw_strings_raw_bytes_and_unicode_prefix_literals() {
        assert_eq!(lex_one(r#"r"\n\t\\""#), Token::Str(r"\n\t\\".to_string()));
        assert_eq!(lex_one(r#"R'\''"#), Token::Str(r"\'".to_string()));
        assert_eq!(lex_one(r#"u"hello\n""#), Token::Str("hello\n".to_string()));
        assert_eq!(lex_one(r#"U'world'"#), Token::Str("world".to_string()));
        assert_eq!(lex_one(r#"rb"\n\x41""#), Token::Bytes(b"\\n\\x41".to_vec()));
        assert_eq!(lex_one(r#"BR'\t'"#), Token::Bytes(b"\\t".to_vec()));

        // A raw string cannot end with an odd number of backslashes before its closing quote.
        assert!(Lexer::new(r#"r"abc\""#).is_err());
        assert!(Lexer::new(r#"rb"abc\""#).is_err());
    }

    #[test]
    fn bytes_rejects_non_ascii_and_bad_hex_escapes() {
        for src in [
            "b'café'",
            "b\"\"\"café\"\"\"",
            "rb'π'",
            r"b'\é'",
            r"b'\x4'",
            r"b'\xZZ'",
            "b\"\"\"\\x4\"\"\"",
        ] {
            assert!(
                Lexer::new(src).is_err(),
                "expected bytes literal error for {src}"
            );
        }
    }

    #[test]
    fn string_hex_unicode_octal_and_named_escapes() {
        assert_eq!(lex_one(r"'\x41\x7a'"), Token::Str("Az".to_string()));
        assert_eq!(
            lex_one(r"'\u03B1\U0001F600'"),
            Token::Str("α😀".to_string())
        );
        assert_eq!(
            lex_one(r"'\N{LATIN CAPITAL LETTER A}'"),
            Token::Str("A".to_string())
        );
        // Octal escapes in str literals produce Unicode codepoints up to U+01FF.
        assert_eq!(
            lex_one(r"'\0\7\101\400'"),
            Token::Str("\0\x07A\u{0100}".to_string())
        );
        // Lone surrogates are accepted and preserved in CESU-8 form (issue #1893).
        assert!(Lexer::new(r"'\udc80'").is_ok());
        assert!(Lexer::new(r"'\U0000d800'").is_ok());
    }

    #[test]
    fn string_invalid_unicode_hex_and_named_escapes_rejected() {
        for src in [
            r"'\x4'",
            r"'\xGG'",
            r"'\u123'",
            r"'\u123G'",
            r"'\U0001234'",
            r"'\U00110000'",
            r"'\N'",
            r"'\N{}'",
            r"'\N{UNTERMINATED'",
            r"'\N{DEFINITELY NOT A REAL UNICODE NAME}'",
        ] {
            assert!(Lexer::new(src).is_err(), "expected escape error for {src}");
        }
    }

    #[test]
    fn numeric_literals_bases_underscores_and_bigint_overflow() {
        assert_eq!(lex_one("0"), Token::Int(0));
        assert_eq!(lex_one("00_0"), Token::Int(0));
        assert_eq!(lex_one("1_000_000"), Token::Int(1_000_000));
        assert_eq!(lex_one("0x_FF_00"), Token::Int(0xFF00));
        assert_eq!(lex_one("0Xdead_BEEF"), Token::Int(0xDEAD_BEEF));
        assert_eq!(lex_one("0o_7_5_5"), Token::Int(0o755));
        assert_eq!(lex_one("0b_1010_0101"), Token::Int(0b1010_0101));

        // Values exceeding i64::MAX promote to Token::BigInt.
        assert_eq!(
            lex_one("999999999999999999999999999999"),
            Token::BigInt("999999999999999999999999999999".to_string())
        );
        assert_eq!(
            lex_one("0x1_0000_0000_0000_0000"),
            Token::BigInt("18446744073709551616".to_string())
        );
        assert_eq!(
            lex_one("0o2000000000000000000000"),
            Token::BigInt("18446744073709551616".to_string())
        );
        assert_eq!(
            lex_one("0b10000000000000000000000000000000000000000000000000000000000000000"),
            Token::BigInt("18446744073709551616".to_string())
        );
    }

    #[test]
    fn numeric_literals_floats_scientific_and_imaginary() {
        assert_eq!(lex_one("1."), Token::Float(1.0));
        assert_eq!(lex_one(".5"), Token::Float(0.5));
        assert_eq!(lex_one(".5_0e-1_0"), Token::Float(0.5e-10));
        assert_eq!(lex_one("1_0.2_5E+2"), Token::Float(1025.0));
        assert_eq!(lex_one("1e5"), Token::Float(1e5));
        assert_eq!(lex_one("1_0e-1_0"), Token::Float(10e-10));
        assert_eq!(lex_one("3j"), Token::Imag(3.0));
        assert_eq!(lex_one("2.5J"), Token::Imag(2.5));
        assert_eq!(lex_one(".5j"), Token::Imag(0.5));
        assert_eq!(lex_one("1e3j"), Token::Imag(1000.0));
        // Leading zeros are allowed on imaginary literals in Python.
        assert_eq!(lex_one("01j"), Token::Imag(1.0));
        assert_eq!(lex_one("00.5"), Token::Float(0.5));

        // `1..` lexes as Float(1.0) followed by Dot.
        let toks = Lexer::new("1..").expect("lex failed").into_tokens();
        assert_eq!(toks[0], Token::Float(1.0));
        assert_eq!(toks[1], Token::Dot);
    }

    #[test]
    fn numeric_literals_invalid_forms_rejected() {
        for (src, expected_substr) in [
            ("0123", "leading zeros"),
            ("0_1", "leading zeros"),
            ("1__2", "invalid decimal literal"),
            ("1_", "invalid decimal literal"),
            ("1._5", "invalid decimal literal"),
            ("1_.5", "invalid decimal literal"),
            ("1.5_", "invalid decimal literal"),
            ("1.0_e5", "invalid decimal literal"),
            ("1e_5", "invalid decimal literal"),
            ("1e+_5", "invalid decimal literal"),
            (".5_", "invalid decimal literal"),
            ("0x", "invalid hexadecimal literal"),
            ("0x_", "invalid hexadecimal literal"),
            ("0xFF_", "invalid hexadecimal literal"),
            ("0x1__2", "invalid hexadecimal literal"),
            ("0o", "invalid octal literal"),
            ("0o_", "invalid octal literal"),
            ("0b", "invalid binary literal"),
            ("0b_", "invalid binary literal"),
        ] {
            let err = Lexer::new(src)
                .err()
                .unwrap_or_else(|| panic!("expected invalid numeric literal error for {src}"));
            assert!(
                err.to_string().contains(expected_substr),
                "for {src}: expected '{expected_substr}' in '{err}'"
            );
        }
    }

    #[test]
    fn unterminated_strings_bytes_and_fstrings_report_line() {
        for (src, expected_substr) in [
            ("'abc", "unterminated string literal (detected at line 1)"),
            ("'abc\n", "unterminated string literal (detected at line 1)"),
            (
                "x = 1\n\"abc",
                "unterminated string literal (detected at line 2)",
            ),
            (
                "\"\"\"line1\nline2",
                "unterminated triple-quoted string literal (detected at line 2)",
            ),
            (
                "r'''raw\nline2",
                "unterminated triple-quoted string literal (detected at line 2)",
            ),
            (
                "b\"\"\"bytes\nline2",
                "unterminated triple-quoted string literal (detected at line 2)",
            ),
            (
                "f\"hello {1}",
                "unterminated f-string literal (detected at line 1)",
            ),
            (
                "f\"\"\"hello\n{1}",
                "unterminated triple-quoted f-string literal (detected at line 2)",
            ),
            ("f\"{1", "'{' was never closed"),
        ] {
            let err = Lexer::new(src)
                .err()
                .unwrap_or_else(|| panic!("expected unterminated error for {src:?}"));
            assert!(
                err.to_string().contains(expected_substr),
                "for {src:?}: expected '{expected_substr}' in '{err}'"
            );
        }
    }

    #[test]
    fn triple_quoted_strings_and_bytes_normalize_crlf_and_continuations() {
        assert_eq!(
            lex_one("\"\"\"a\r\nb\rc\"\"\""),
            Token::Str("a\nb\nc".to_string())
        );
        assert_eq!(
            lex_one("b\"\"\"a\r\nb\rc\"\"\""),
            Token::Bytes(b"a\nb\nc".to_vec())
        );
        assert_eq!(lex_one("\"a\\\nb\\\r\nc\""), Token::Str("abc".to_string()));
        assert_eq!(lex_one("b\"a\\\nb\\\r\nc\""), Token::Bytes(b"abc".to_vec()));
        // Triple-quoted f-string also normalizes CRLF in literal chunks.
        assert_eq!(
            lex_one("f\"\"\"a\r\nb\"\"\""),
            Token::FString(vec![FStringPart::Literal("a\nb".to_string())])
        );
    }

    #[test]
    fn indentation_multi_level_dedent_blank_lines_and_mismatch() {
        let src = "\
if a:
    if b:
        x = 1

        # comment at odd column
   # another comment
y = 2
";
        let tokens = Lexer::new(src).expect("lex failed").into_tokens();
        let indents = tokens.iter().filter(|t| matches!(t, Token::Indent)).count();
        let dedents = tokens.iter().filter(|t| matches!(t, Token::Dedent)).count();
        assert_eq!(indents, 2);
        assert_eq!(dedents, 2);

        // Unindent to a column that never appeared on the indent stack fails cleanly.
        let err = Lexer::new("if a:\n    x = 1\n  y = 2\n")
            .err()
            .expect("mismatched dedent must fail");
        assert!(
            err.to_string()
                .contains("unindent does not match any outer indentation level"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn indentation_max_depth_boundary_99_ok_100_rejected() {
        // Base column 0 + 99 nested indents = 100 entries on stack -> accepted.
        let mut ok_src = String::new();
        for level in 0..99 {
            ok_src.push_str(&" ".repeat(level));
            ok_src.push_str("if True:\n");
        }
        ok_src.push_str(&" ".repeat(99));
        ok_src.push_str("pass\n");
        let tokens = Lexer::new(&ok_src)
            .expect("99 nested indents must succeed")
            .into_tokens();
        assert_eq!(
            tokens.iter().filter(|t| matches!(t, Token::Indent)).count(),
            99
        );
        assert_eq!(
            tokens.iter().filter(|t| matches!(t, Token::Dedent)).count(),
            99
        );

        // 100th nested indent hits MAX_INDENT_LEVELS (100) and fails cleanly.
        let mut fail_src = String::new();
        for level in 0..100 {
            fail_src.push_str(&" ".repeat(level));
            fail_src.push_str("if True:\n");
        }
        fail_src.push_str(&" ".repeat(100));
        fail_src.push_str("pass\n");
        let err = Lexer::new(&fail_src)
            .err()
            .expect("100 nested indents must fail");
        assert!(
            err.to_string().contains("too many levels of indentation"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn formfeed_resets_indent_column_and_counts_as_inline_whitespace() {
        // Formfeed inside indentation resets the column counter to 0.
        let toks = Lexer::new("x = 1\n  \x0cy = 2\n")
            .expect("formfeed indent reset should lex")
            .into_tokens();
        assert!(!toks.contains(&Token::Indent));

        // Formfeed inline between tokens is ignored whitespace.
        let toks2 = Lexer::new("1\x0c+\x0c2")
            .expect("inline formfeed")
            .into_tokens();
        assert_eq!(toks2[0], Token::Int(1));
        assert_eq!(toks2[1], Token::Plus);
        assert_eq!(toks2[2], Token::Int(2));
    }

    #[test]
    fn implicit_line_continuation_suppresses_newlines_and_tracks_lines() {
        let src = "x = (\n    1 +\n    2\n)\ny = 3\n";
        let (tokens, linenos) = Lexer::new(src)
            .expect("lex failed")
            .into_tokens_with_linenos();
        assert!(!tokens.contains(&Token::Indent));
        assert!(!tokens.contains(&Token::Dedent));

        let pos_one = tokens.iter().position(|t| *t == Token::Int(1)).unwrap();
        let pos_two = tokens.iter().position(|t| *t == Token::Int(2)).unwrap();
        let pos_three = tokens.iter().position(|t| *t == Token::Int(3)).unwrap();
        assert_eq!(linenos[pos_one], 2);
        assert_eq!(linenos[pos_two], 3);
        assert_eq!(linenos[pos_three], 5);
    }

    #[test]
    fn explicit_line_continuation_valid_and_invalid_cases() {
        let tokens = Lexer::new("1 + \\\n  2 + \\\r\n  3")
            .expect("valid backslash continuations")
            .into_tokens();
        assert_eq!(
            &tokens[..5],
            &[
                Token::Int(1),
                Token::Plus,
                Token::Int(2),
                Token::Plus,
                Token::Int(3)
            ]
        );

        let err_space = Lexer::new("1 + \\ \n2")
            .err()
            .expect("space after backslash must fail");
        assert!(
            err_space
                .to_string()
                .contains("unexpected character after line continuation character"),
            "unexpected error: {err_space}"
        );

        let err_eof = Lexer::new("1 + \\")
            .err()
            .expect("trailing backslash at EOF must fail");
        assert!(
            err_eof.to_string().contains("unexpected EOF while parsing"),
            "unexpected error: {err_eof}"
        );

        let err_eof_after_nl = Lexer::new("1 + \\\n")
            .err()
            .expect("backslash continuation with nothing on next line must fail");
        assert!(
            err_eof_after_nl
                .to_string()
                .contains("unexpected EOF while parsing"),
            "unexpected error: {err_eof_after_nl}"
        );
    }

    #[test]
    fn bom_null_byte_and_control_characters_do_not_panic() {
        // BOM, NUL, and control characters must return clean errors (never panic).
        for src in [
            "\u{FEFF}x = 1",
            "x = 1\0",
            "\0",
            "x = \x01",
            "x = \x07",
            "x = \x7f",
            "x ! y",
            "x $ y",
            "x ? y",
            "`x`",
        ] {
            let err = Lexer::new(src)
                .err()
                .unwrap_or_else(|| panic!("expected syntax error for {src:?}"));
            assert!(
                err.to_string().contains("invalid syntax"),
                "for {src:?}: unexpected error {err}"
            );
        }
    }

    #[test]
    fn comment_at_eof_without_newline_and_empty_input() {
        let toks = Lexer::new("x = 1 # trailing comment without newline")
            .expect("comment at EOF should succeed")
            .into_tokens();
        assert_eq!(toks.last(), Some(&Token::Eof));
        assert!(toks.contains(&Token::Int(1)));

        let comment_only = Lexer::new("# only a comment")
            .expect("comment-only input should succeed")
            .into_tokens();
        assert_eq!(comment_only.last(), Some(&Token::Eof));

        let empty = Lexer::new("")
            .expect("empty input should succeed")
            .into_tokens();
        assert_eq!(empty.last(), Some(&Token::Eof));
    }

    #[test]
    fn unicode_identifiers_and_compound_operators() {
        let toks = Lexer::new("αβγ := π -> ... **= //= <<= >>= @= != <= >=")
            .expect("unicode idents and operators")
            .into_tokens();
        assert_eq!(
            &toks[..13],
            &[
                Token::Ident(pyrust_core::Symbol::intern("αβγ")),
                Token::Walrus,
                Token::Ident(pyrust_core::Symbol::intern("π")),
                Token::Arrow,
                Token::Ellipsis,
                Token::StarStarAssign,
                Token::SlashSlashAssign,
                Token::LShiftAssign,
                Token::RShiftAssign,
                Token::AtAssign,
                Token::Ne,
                Token::Le,
                Token::Ge,
            ]
        );
    }

    #[test]
    fn long_ascii_and_non_ascii_identifiers_lex_cleanly() {
        // Exercise both the <=64-byte stack fast path and >64-byte heap fallback.
        let long_ascii = "a".repeat(128);
        assert_eq!(
            lex_one(&long_ascii),
            Token::Ident(pyrust_core::Symbol::intern(&long_ascii))
        );
        let unicode_mixed = "var_αβγ_123";
        assert_eq!(
            lex_one(unicode_mixed),
            Token::Ident(pyrust_core::Symbol::intern(unicode_mixed))
        );
    }

    #[test]
    fn column_positions_parallel_to_tokens_on_multiline_source() {
        let src = "x = 1\ny = 2 + 3\n";
        let (tokens, linenos, cols, cols_end) =
            Lexer::new(src).expect("lex failed").into_tokens_with_pos();
        assert_eq!(tokens.len(), linenos.len());
        assert_eq!(tokens.len(), cols.len());
        assert_eq!(tokens.len(), cols_end.len());

        let idx_two = tokens.iter().position(|t| *t == Token::Int(2)).unwrap();
        assert_eq!(linenos[idx_two], 2);
        assert_eq!(cols[idx_two], 4);
        assert_eq!(cols_end[idx_two], 5);
    }

    #[test]
    fn fstring_expr_sublexer_suppresses_newlines_and_anchors_offsets() {
        let (tokens, linenos, cols, _cols_end) = Lexer::new_fstring_expr_at("a +\n  b", 10, 5)
            .expect("fstring sublexer failed")
            .into_tokens_with_pos();
        assert!(!tokens.contains(&Token::Newline));
        assert!(!tokens.contains(&Token::Indent));
        assert_eq!(linenos[0], 10);
        assert_eq!(cols[0], 5);
        let idx_b = tokens
            .iter()
            .position(|t| *t == Token::Ident(pyrust_core::Symbol::intern("b")))
            .unwrap();
        assert_eq!(linenos[idx_b], 11);
        assert_eq!(cols[idx_b], 2);
    }

    /// Regression test for a `brace_depth -= 1` underflow panic uncovered by
    /// the seeded source mutator (#4266): an unclosed `(` / `[` followed by `}`
    /// inside a nested f-string replacement field previously panicked in debug
    /// builds and wrapped `brace_depth` to `usize::MAX` in release builds.
    #[test]
    fn fstring_nested_field_rbrace_inside_unclosed_paren_does_not_underflow() {
        for src in [
            "f\"{f'{([}'}\"",
            "si= f\"{\", \"f\"{'\\n'.jo n([\"a\", \"b\"}\"\n",
        ] {
            let _ = Lexer::new(src);
        }
    }
}
