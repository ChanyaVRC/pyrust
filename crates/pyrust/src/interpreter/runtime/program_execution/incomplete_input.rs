// Incomplete-input detection behind `compile(..., PyCF_ALLOW_INCOMPLETE_INPUT)`.
//
// CPython's pegen parser raises `SyntaxError("incomplete input")` instead of
// the ordinary diagnostic when parsing fails with the tokenizer sitting at the
// end of the input (`tok->done == E_EOF`), so the interactive loops (`codeop`,
// `code`, the REPL) know to ask for another line.  `PyCF_DONT_IMPLY_DEDENT`
// additionally stops `single` input without a trailing newline from implying
// the DEDENTs that would close its open blocks.
//
// pyrust lexes the whole source before it parses, so the same decision is made
// by a quiet probe: lex and parse the text once more (no warnings emitted) and
// see where the failure sits.

/// What a probe of a source text found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputState {
    /// The text compiles.
    Complete,
    /// The text ends where more input could still complete it.
    Incomplete,
    /// The text is a genuine syntax error.
    Invalid,
}

/// How many times an unterminated literal may be replaced and probed again.
const PROBE_MAX_DEPTH: u32 = 3;

/// Whether `compile(source, ..., mode, flags)` raises `incomplete input` when
/// `PyCF_ALLOW_INCOMPLETE_INPUT` is set (`dont_imply_dedent` mirrors
/// `PyCF_DONT_IMPLY_DEDENT`).
pub(crate) fn is_incomplete_input(source: &str, mode: &str, dont_imply_dedent: bool) -> bool {
    let mode = match mode {
        "exec" => SourceMode::Exec,
        "eval" => SourceMode::Eval,
        "single" => SourceMode::Single,
        _ => return false,
    };
    probe_input(source, mode, dont_imply_dedent, 0) == InputState::Incomplete
}

/// The `SyntaxError` `compile()` raises for incomplete input, located at the
/// end of `source`.
pub(crate) fn incomplete_input_error(source: &str, filename: &str) -> PyError {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let last = lines.last().copied().unwrap_or("");
    let width = last.trim_end_matches(['\n', '\r']).chars().count() as i64;
    let lineno = lines.len().max(1) as i64;
    PyError::new(pyrust_core::PyErrorKind::Syntax(Box::new(
        pyrust_core::SyntaxErrorInfo {
            class_name: "SyntaxError",
            msg: "incomplete input".to_string(),
            filename: Some(filename.to_string()),
            lineno: Some(lineno),
            offset: Some(width + 1),
            text: Some(last.to_string()),
            end_lineno: Some(lineno),
            end_offset: Some(width + 1),
            pending: None,
            symtable: false,
        },
    )))
}

/// A source text that lexed, with the outcome of parsing it.
struct Parsed {
    result: Result<()>,
    /// Position `(line, col)` of the ENDMARKER token.
    eof: (u32, u32),
    /// Position and kind of the last token that is not layout.
    last_token: Option<LastToken>,
    /// The tokens end in a DEDENT (closing a block the text left open).
    ends_in_dedent: bool,
    ends_with_newline: bool,
}

#[derive(Debug, Clone, Copy)]
struct LastToken {
    line: u32,
    col: u32,
    /// A string literal ends at its closing quote: the tokenizer does not look
    /// past it.
    is_string: bool,
}

/// Lex and parse `source` in `mode`, without emitting any warning.  A lexer
/// failure is returned as the `Err`.
fn lex_and_parse(source: &str, mode: SourceMode) -> std::result::Result<Parsed, PyError> {
    use crate::token::Token;

    let (tokens, line_nos, cols, cols_end) =
        crate::lexer::Lexer::new(source)?.into_tokens_with_pos();
    let eof = (
        line_nos.last().copied().unwrap_or(0),
        cols.last().copied().unwrap_or(0),
    );
    let ends_with_newline = source.ends_with('\n') || source.ends_with('\r');
    let last_token = tokens
        .iter()
        .rposition(|t| {
            !matches!(
                t,
                Token::Newline | Token::Indent | Token::Dedent | Token::Eof
            )
        })
        .map(|index| LastToken {
            line: line_nos[index],
            col: cols[index],
            is_string: matches!(
                tokens[index],
                Token::Str(_) | Token::Bytes(_) | Token::FString(_)
            ),
        });
    let ends_in_dedent = tokens
        .iter()
        .rev()
        .find(|t| !matches!(t, Token::Eof))
        .is_some_and(|t| matches!(t, Token::Dedent));
    // A closing bracket nothing opened (or of the wrong kind) is a tokenizer
    // error in CPython, whatever the parser makes of the text around it.
    if closes_unopened_bracket(&tokens) {
        return Ok(Parsed {
            result: Err(PyError::lex("unmatched bracket".to_string())),
            eof,
            last_token: None,
            ends_in_dedent: false,
            ends_with_newline,
        });
    }
    let mut parser = crate::parser::Parser::new_with_pos(tokens, line_nos, cols, cols_end);
    let result = match mode {
        SourceMode::Exec => parser.parse_program_with_linenos().map(|_| ()),
        SourceMode::Eval => match parser.parse_eval_with_linenos() {
            Ok(_) => trailing_indent_error(source).map_or(Ok(()), Err),
            Err(error) if is_empty_input_error(&error) => {
                Err(trailing_indent_error(source).unwrap_or(error))
            }
            Err(error) => Err(error),
        },
        SourceMode::Single => match parser.parse_single_with_linenos(ends_with_newline) {
            Ok(_) => Ok(()),
            Err(error) if is_empty_input_error(&error) => {
                Err(trailing_indent_error(source).unwrap_or(error))
            }
            Err(error) => Err(error),
        },
    };
    Ok(Parsed {
        result,
        eof,
        last_token,
        ends_in_dedent,
        ends_with_newline,
    })
}

/// Whether some closing bracket has no matching opening bracket.
fn closes_unopened_bracket(tokens: &[crate::token::Token]) -> bool {
    use crate::token::Token;

    let mut open: Vec<&Token> = Vec::new();
    for token in tokens {
        let expected_opener = match token {
            Token::LParen | Token::LBracket | Token::LBrace => {
                open.push(token);
                continue;
            }
            Token::RParen => Token::LParen,
            Token::RBracket => Token::LBracket,
            Token::RBrace => Token::LBrace,
            _ => continue,
        };
        if open.pop() != Some(&expected_opener) {
            return true;
        }
    }
    false
}

fn probe_input(source: &str, mode: SourceMode, dont_imply_dedent: bool, depth: u32) -> InputState {
    let parsed = match lex_and_parse(source, mode) {
        Ok(parsed) => parsed,
        Err(error) => return probe_lex_error(&error, source, mode, dont_imply_dedent, depth),
    };
    match &parsed.result {
        // `single` input that ends in an implied DEDENT is still an open
        // block when the dedent is not to be implied.
        Ok(())
            if mode == SourceMode::Single
                && dont_imply_dedent
                && !parsed.ends_with_newline
                && parsed.ends_in_dedent =>
        {
            InputState::Incomplete
        }
        Ok(()) => InputState::Complete,
        Err(error) => probe_parse_error(error, source, mode, &parsed),
    }
}

/// Classify a parser failure by where it sits.
fn probe_parse_error(
    error: &PyError,
    source: &str,
    mode: SourceMode,
    parsed: &Parsed,
) -> InputState {
    if is_empty_input_error(error) {
        // Nothing but blank lines and comments.
        return if mode == SourceMode::Exec {
            InputState::Invalid
        } else {
            InputState::Incomplete
        };
    }
    let pyrust_core::PyErrorKind::Syntax(info) = error.kind() else {
        return InputState::Invalid;
    };
    // A compiler-stage error (#3434) is never cut-off input.
    if info.pending == Some(pyrust_core::SyntaxErrorPending::Compile) {
        return InputState::Invalid;
    }
    if info.msg.ends_with("was never closed") {
        return InputState::Incomplete;
    }
    // The failure sits on the implicit NEWLINE that closes `eval` / `single`
    // input lacking a final newline: the tokenizer was at the end of it.
    if let Some(pyrust_core::SyntaxErrorPending::Text {
        newline_token: true,
        ..
    }) = info.pending
        && mode != SourceMode::Exec
    {
        let line = info
            .lineno
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| source.split_inclusive('\n').nth(i));
        if !line.is_some_and(|l| l.ends_with('\n')) {
            return InputState::Incomplete;
        }
    }
    // Without a final newline (and `exec` input is the only one that gets one
    // appended) the tokenizer has already run into the end of the input when
    // it hands over the last token, so a failure on that token counts too.
    if mode != SourceMode::Exec
        && !parsed.ends_with_newline
        && let Some(last) = parsed.last_token
        && !last.is_string
        && info.lineno == Some(i64::from(last.line))
        && info.offset == Some(i64::from(last.col) + 1)
    {
        return InputState::Incomplete;
    }
    // A last line of nothing but whitespace reads as an indent at the end.
    if mode != SourceMode::Exec
        && info.msg == "unexpected indent"
        && trailing_indent_error(source).is_some()
    {
        return InputState::Incomplete;
    }
    // The failure sits on the ENDMARKER (or the DEDENTs before it).
    if info.end_offset == Some(-1)
        && info.lineno == Some(i64::from(parsed.eof.0))
        && info.offset == Some(i64::from(parsed.eof.1))
    {
        return InputState::Incomplete;
    }
    InputState::Invalid
}

/// Whether `prefix` (the text before a dangling backslash continuation) is
/// still a valid start: it compiles, is incomplete, or fails only at its end.
fn prefix_may_continue(
    prefix: &str,
    mode: SourceMode,
    dont_imply_dedent: bool,
    depth: u32,
) -> bool {
    let parsed = match lex_and_parse(prefix, mode) {
        Ok(parsed) => parsed,
        Err(error) => {
            return probe_lex_error(&error, prefix, mode, dont_imply_dedent, depth)
                != InputState::Invalid;
        }
    };
    let Err(error) = &parsed.result else {
        return true;
    };
    if is_empty_input_error(error) {
        return true;
    }
    let pyrust_core::PyErrorKind::Syntax(info) = error.kind() else {
        return false;
    };
    let (Some(line), Some(offset)) = (info.lineno, info.offset) else {
        return false;
    };
    match parsed.last_token {
        None => true,
        Some(last) => (line, offset) >= (i64::from(last.line), i64::from(last.col) + 1),
    }
}

/// Classify a lexer failure.
fn probe_lex_error(
    error: &PyError,
    source: &str,
    mode: SourceMode,
    dont_imply_dedent: bool,
    depth: u32,
) -> InputState {
    let (msg, lineno, offset) = match error.kind() {
        pyrust_core::PyErrorKind::Syntax(info) => (info.msg.as_str(), info.lineno, info.offset),
        pyrust_core::PyErrorKind::Lex(msg) | pyrust_core::PyErrorKind::Parse(msg) => {
            (msg.as_str(), None, None)
        }
        _ => return InputState::Invalid,
    };
    if msg.ends_with("was never closed") {
        return InputState::Incomplete;
    }
    let ends_with_newline = source.ends_with('\n') || source.ends_with('\r');
    if msg == "unexpected EOF while parsing" {
        // A backslash continuation with nothing after it.  Only `exec` input
        // gets a newline appended; without one the backslash is followed by
        // the end of the input, which is a plain error.
        if (mode != SourceMode::Exec && !ends_with_newline) || depth >= PROBE_MAX_DEPTH {
            return InputState::Invalid;
        }
        // What precedes the backslash must still be able to take a token.
        let Some(backslash) = source.rfind('\\') else {
            return InputState::Invalid;
        };
        return if prefix_may_continue(&source[..backslash], mode, dont_imply_dedent, depth + 1) {
            InputState::Incomplete
        } else {
            InputState::Invalid
        };
    }
    let kind = if msg.starts_with("unterminated triple-quoted") {
        UnterminatedLiteral::Triple
    } else if msg.starts_with("unterminated string literal")
        || msg.starts_with("unterminated f-string literal")
    {
        UnterminatedLiteral::Single
    } else if msg == "unterminated f-string expression" {
        UnterminatedLiteral::FString
    } else {
        return InputState::Invalid;
    };
    let Some(start) = literal_start(source, lineno, offset) else {
        return InputState::Invalid;
    };
    if !literal_reaches_end(source, start, kind, mode) || depth >= PROBE_MAX_DEPTH {
        return InputState::Invalid;
    }
    // The literal swallows the rest of the input; what precedes it must be
    // something a string could still continue.
    let mut replaced = String::with_capacity(start + 2);
    replaced.push_str(&source[..start]);
    replaced.push_str("\"\"");
    match probe_input(&replaced, mode, dont_imply_dedent, depth + 1) {
        InputState::Invalid => InputState::Invalid,
        InputState::Complete | InputState::Incomplete => InputState::Incomplete,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnterminatedLiteral {
    Triple,
    Single,
    FString,
}

/// Byte index in `source` of the 1-based `(lineno, offset)` position.
fn literal_start(source: &str, lineno: Option<i64>, offset: Option<i64>) -> Option<usize> {
    let line_index = usize::try_from(lineno?.checked_sub(1)?).ok()?;
    let column = usize::try_from(offset?.checked_sub(1)?).ok()?;
    let mut line_start = 0usize;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        if index == line_index {
            let within = line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(i, _)| i);
            return Some(line_start + within);
        }
        line_start += line.len();
    }
    None
}

/// Whether the unterminated literal starting at `start` runs into the very end
/// of the input (so more input could still close it), rather than stopping at
/// a newline that ends the line it is on.
fn literal_reaches_end(
    source: &str,
    start: usize,
    kind: UnterminatedLiteral,
    mode: SourceMode,
) -> bool {
    // Only `exec` input gets a newline appended before tokenizing.
    let text: std::borrow::Cow<'_, str> = if mode == SourceMode::Exec && !source.ends_with('\n') {
        std::borrow::Cow::Owned(format!("{source}\n"))
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let rest = &text[start..];
    let mut chars = rest.chars().skip_while(|c| c.is_ascii_alphabetic());
    let Some(quote) = chars.next().filter(|c| matches!(c, '\'' | '"')) else {
        return false;
    };
    let mut chars = chars.peekable();
    let mut triple = false;
    if chars.peek() == Some(&quote) {
        let mut ahead = chars.clone();
        ahead.next();
        if ahead.peek() == Some(&quote) {
            triple = true;
            chars.next();
            chars.next();
        }
    }
    let newline_ends = kind == UnterminatedLiteral::Single && !triple;
    let mut quotes_in_a_row = 0;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                quotes_in_a_row = 0;
                if chars.next() == Some('\r') && chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' if newline_ends => return false,
            c if c == quote => {
                if !triple {
                    // Terminated after all.
                    return false;
                }
                quotes_in_a_row += 1;
                if quotes_in_a_row == 3 {
                    return false;
                }
            }
            _ => quotes_in_a_row = 0,
        }
    }
    true
}

/// Whether `single` input without a final newline compiles only because its
/// open blocks get closed by an implied DEDENT, which `PyCF_DONT_IMPLY_DEDENT`
/// switches off.
pub(crate) fn needs_implied_dedent(source: &str, mode: &str) -> bool {
    if mode != "single" || source.ends_with('\n') || source.ends_with('\r') {
        return false;
    }
    lex_and_parse(source, SourceMode::Single)
        .is_ok_and(|parsed| parsed.result.is_ok() && parsed.ends_in_dedent)
}

/// The plain `invalid syntax` error CPython reports at the end of `source`
/// when `PyCF_DONT_IMPLY_DEDENT` leaves a block unclosed.
pub(crate) fn unclosed_block_error(source: &str, filename: &str) -> PyError {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let lineno = lines.len().max(1) as i64;
    PyError::new(pyrust_core::PyErrorKind::Syntax(Box::new(
        pyrust_core::SyntaxErrorInfo {
            class_name: "SyntaxError",
            msg: "invalid syntax".to_string(),
            filename: Some(filename.to_string()),
            lineno: Some(lineno),
            offset: Some(0),
            text: Some(lines.last().copied().unwrap_or("").to_string()),
            end_lineno: Some(lineno),
            end_offset: Some(0),
            pending: None,
            symtable: false,
        },
    )))
}
