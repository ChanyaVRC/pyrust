//! `c2py` and its helpers.
//!
//! CPython 3.12.3 translates a GNU C plural expression in two steps:
//! `_tokenize` + `_parse` rewrite it as a *Python* expression string, and
//! `exec` compiles `def func(n): ... return int(<expression>)`.  The function
//! therefore has Python semantics, not C ones (`!n == 1` is `not (n == 1)`,
//! `n || 2` yields `n`, `/` and `%` floor), and a generated expression that is
//! not valid Python (`n + not n`) fails with the compiler's `SyntaxError`.
//!
//! The port keeps both steps: [`parse`] builds the source's exact expression
//! string, and [`compile`] parses that string with a small parser for the
//! subset of Python grammar the translator can emit, reproducing the PEG
//! parser's `SyntaxError`s, instead of executing any source.  The resulting
//! [`Expr`] is evaluated natively ([`evaluate`]) by the hidden `function`
//! class instances `c2py` returns.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::support::{
    bind_args, call, call_builtin, frame, function_class, is_int, len_of, raise_from_none,
    raise_new, raise_while_handling, sig, str_of, str_text, truthy, try_except, type_error,
    value_error, with_stack,
};
use crate::builtin_modules::json::args::Sig;

// ---------------------------------------------------------------------------
// `_tokenize`: the `_token_pattern` scanner
// ---------------------------------------------------------------------------

/// `\w` of a `str` regular expression, for a code point (a lone surrogate is
/// not a word character).
fn is_word(cp: u32) -> bool {
    cp == u32::from(b'_')
        || char::from_u32(cp).is_some_and(pyrust_builtins::string::is_python_alnum)
}

fn is_digit(cp: u32) -> bool {
    (u32::from(b'0')..=u32::from(b'9')).contains(&cp)
}

/// `re.finditer(_token_pattern, plural)` driven the way `_tokenize` drives it.
pub(super) struct Tokenizer {
    /// The code points of the expression (lone surrogates included).
    cps: Vec<u32>,
    pos: usize,
    /// The final `''` has been produced.
    ended: bool,
}

impl Tokenizer {
    fn new(text: &str) -> Self {
        Self {
            cps: pyrust_core::cesu8_codepoints(text).collect(),
            pos: 0,
            ended: false,
        }
    }

    /// The next token `_tokenize` yields: `Some("")` at the end of the
    /// input, `None` once that has been produced.
    fn next_token(&mut self) -> Result<Option<String>> {
        let cps = &self.cps;
        let len = cps.len();
        let is = |at: usize, c: u8| cps.get(at) == Some(&u32::from(c));
        // (?P<WHITESPACES>[ \t]+)
        while self.pos < len && (is(self.pos, b' ') || is(self.pos, b'\t')) {
            self.pos += 1;
        }
        if self.pos >= len {
            if self.ended {
                return Ok(None);
            }
            self.ended = true;
            return Ok(Some(String::new()));
        }
        let start = self.pos;
        let c = cps[start];
        let word_run = |from: usize| {
            let mut end = from;
            while end < len && is_word(cps[end]) {
                end += 1;
            }
            end
        };
        let (end, valid) = if is_digit(c) {
            // (?P<NUMBER>[0-9]+\b)
            let mut end = start;
            while end < len && is_digit(cps[end]) {
                end += 1;
            }
            if end < len && is_word(cps[end]) {
                (word_run(start), false)
            } else {
                (end, true)
            }
        } else if is(start, b'n') {
            // (?P<NAME>n\b)
            if cps.get(start + 1).copied().is_some_and(is_word) {
                (word_run(start), false)
            } else {
                (start + 1, true)
            }
        } else {
            let ascii = u8::try_from(c).ok().filter(u8::is_ascii);
            match ascii {
                // (?P<PARENTHESIS>[()]) | (?P<OPERATOR>[-*/%+?:]|[><!]=?|==|&&|\|\|)
                Some(b'(' | b')' | b'-' | b'*' | b'/' | b'%' | b'+' | b'?' | b':') => {
                    (start + 1, true)
                }
                Some(b'>' | b'<' | b'!') => (start + if is(start + 1, b'=') { 2 } else { 1 }, true),
                Some(b'=') if is(start + 1, b'=') => (start + 2, true),
                Some(b'&') if is(start + 1, b'&') => (start + 2, true),
                Some(b'|') if is(start + 1, b'|') => (start + 2, true),
                // (?P<INVALID>\w+|.)
                _ if is_word(c) => (word_run(start), false),
                _ => (start + 1, false),
            }
        };
        self.pos = end;
        let text: String = cps[start..end]
            .iter()
            .map(|&cp| pyrust_core::cesu8_encode_codepoint(cp))
            .collect();
        if !valid {
            // The generator is finished once it raised.
            self.pos = len;
            self.ended = true;
            return Err(value_error(format!("invalid token in plural form: {text}")));
        }
        Ok(Some(text))
    }
}

/// A token `_parse` consumes.
pub(super) struct Tok {
    /// The token's text when it is a `str`.
    text: Option<String>,
    /// The token object itself (`None`: a native token, the `str` `text`).
    value: Option<Value>,
}

impl Tok {
    fn native(text: String) -> Self {
        Self {
            text: Some(text),
            value: None,
        }
    }

    fn object(value: Value) -> Self {
        Self {
            text: str_text(&value),
            value: Some(value),
        }
    }

    fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    fn is(&self, s: &str) -> bool {
        self.text() == Some(s)
    }

    fn into_value(self) -> Value {
        match self.value {
            Some(value) => value,
            None => Value::string(self.text.unwrap_or_default()),
        }
    }

    /// `bool(tok)`.
    fn truthy(&self, interp: &mut Interpreter) -> Result<bool> {
        match &self.value {
            Some(value) => truthy(interp, value),
            None => Ok(self.text.as_ref().is_some_and(|t| !t.is_empty())),
        }
    }
}

/// The iterator `_parse` reads tokens from.
pub(super) enum Tokens {
    /// `_tokenize(<str>)`.
    Native(Tokenizer),
    /// `_tokenize(<not a str>)`: `re.finditer` raises at the first `next()`
    /// (`None` once it has).
    Invalid(Option<String>),
    /// Any other iterator (`_parse` called directly).
    Python(Value),
}

impl Tokens {
    /// The tokens of `_tokenize(plural)`.
    pub(super) fn tokenize(interp: &mut Interpreter, plural: &Value) -> Result<Self> {
        if let Some(text) = str_text(plural) {
            return Ok(Self::Native(Tokenizer::new(&text)));
        }
        let msg = if crate::interpreter::try_extract_buffer_bytes(interp, plural)?.is_some() {
            "cannot use a string pattern on a bytes-like object".to_string()
        } else {
            format!(
                "expected string or bytes-like object, got '{}'",
                crate::interpreter::value_type_name_str(plural)
            )
        };
        Ok(Self::Invalid(Some(msg)))
    }

    /// `next(tokens)`.
    fn next(&mut self, interp: &mut Interpreter) -> Result<Tok> {
        match self {
            Self::Native(tokenizer) => {
                // The `_tokenize` generator's frame.
                let _frame = frame(interp)?;
                match tokenizer.next_token()? {
                    Some(text) => Ok(Tok::native(text)),
                    None => Err(raise_new(interp, "StopIteration", &[])),
                }
            }
            Self::Invalid(msg) => match msg.take() {
                Some(msg) => {
                    let _frame = frame(interp)?;
                    Err(type_error(msg))
                }
                None => Err(raise_new(interp, "StopIteration", &[])),
            },
            Self::Python(iterator) => {
                let iterator = iterator.clone();
                let value = call_builtin(interp, "next", &[iterator])?;
                Ok(Tok::object(value))
            }
        }
    }
}

/// `_tokenize(plural)`: a lazy generator over the tokens.
pub(super) fn tokenize_generator(interp: &mut Interpreter, plural: &Value) -> Result<Value> {
    let tokens = Tokens::tokenize(interp, plural)?;
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(TokenizeState {
            tokens: Some(tokens),
        }),
        tokenize_advance,
        "generator",
        "generator",
        None,
    ))))
}

struct TokenizeState {
    /// `None` once the generator finished.
    tokens: Option<Tokens>,
}

type StateRc = Rc<RefCell<Box<dyn std::any::Any>>>;

fn tokenize_advance(_interp: &mut Interpreter, state: &StateRc) -> Result<Option<Value>> {
    let tokens = {
        let mut state = state.borrow_mut();
        let state = state
            .downcast_mut::<TokenizeState>()
            .ok_or_else(|| PyError::runtime("internal: gettext tokenizer state".to_string()))?;
        state.tokens.take()
    };
    let Some(mut tokens) = tokens else {
        return Ok(None);
    };
    let token = match &mut tokens {
        Tokens::Native(tokenizer) => tokenizer.next_token(),
        Tokens::Invalid(msg) => match msg.take() {
            Some(msg) => Err(type_error(msg)),
            None => Ok(None),
        },
        Tokens::Python(_) => Ok(None),
    };
    if let Ok(Some(_)) = token
        && let Some(state) = state.borrow_mut().downcast_mut::<TokenizeState>()
    {
        state.tokens = Some(tokens);
    }
    Ok(token?.map(Value::string))
}

// ---------------------------------------------------------------------------
// `_parse`: C expression -> Python expression string
// ---------------------------------------------------------------------------

/// `_binary_ops[tok]`.
fn binary_priority(tok: &Tok) -> Option<i64> {
    Some(match tok.text()? {
        "||" => 1,
        "&&" => 2,
        "==" | "!=" => 3,
        "<" | ">" | "<=" | ">=" => 4,
        "+" | "-" => 5,
        "*" | "/" | "%" => 6,
        _ => return None,
    })
}

/// `_c2py_ops.get(op, op)`.
fn python_op(op: &str) -> &str {
    match op {
        "||" => "or",
        "&&" => "and",
        "/" => "//",
        other => other,
    }
}

/// `_error(value)`: the `ValueError` for an unexpected token.
pub(super) fn token_error_message(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if !truthy(interp, value)? {
        return Ok("unexpected end of plural form".to_string());
    }
    if let Some(text) = value.as_str() {
        return Ok(format!("unexpected token in plural form: {text}"));
    }
    let formatted = interp.eval_binary(
        Value::string("unexpected token in plural form: %s"),
        BinaryOp::Mod,
        value.clone(),
    )?;
    str_of(interp, &formatted)
}

fn token_error(interp: &mut Interpreter, tok: Tok) -> PyError {
    let value = tok.into_value();
    match token_error_message(interp, &value) {
        Ok(msg) => value_error(msg),
        Err(err) => err,
    }
}

/// `'%d' % int(tok, 10)`, or `None` when `int()` raises `ValueError`.
fn int_literal(interp: &mut Interpreter, tok: &Tok) -> Result<Option<String>> {
    let Some(value) = &tok.value else {
        // A native token: only a `NUMBER` (`[0-9]+`, at most 1000 digits)
        // converts.
        let text = tok.text().unwrap_or_default();
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let digits = text.trim_start_matches('0');
        return Ok(Some(
            if digits.is_empty() { "0" } else { digits }.to_string(),
        ));
    };
    let value = value.clone();
    match try_except(interp, "ValueError", |interp| {
        call_builtin(interp, "int", &[value, Value::int(10)])
    })? {
        Ok(number) => Ok(Some(str_of(interp, &number)?)),
        Err(_) => Ok(None),
    }
}

/// `_parse(tokens, priority)`: the Python expression and the next token.
pub(super) fn parse(
    interp: &mut Interpreter,
    tokens: &mut Tokens,
    priority: i64,
) -> Result<(String, Tok)> {
    let _frame = frame(interp)?;
    with_stack(|| parse_body(interp, tokens, priority))
}

fn parse_body(
    interp: &mut Interpreter,
    tokens: &mut Tokens,
    priority: i64,
) -> Result<(String, Tok)> {
    let mut result = String::new();
    let mut nexttok = tokens.next(interp)?;
    while nexttok.is("!") {
        result.push_str("not ");
        nexttok = tokens.next(interp)?;
    }

    if nexttok.is("(") {
        let (sub, tok) = parse(interp, tokens, -1)?;
        result = format!("{result}({sub})");
        nexttok = tok;
        if !nexttok.is(")") {
            return Err(value_error("unbalanced parenthesis in plural form"));
        }
    } else if nexttok.is("n") {
        result.push('n');
    } else {
        match int_literal(interp, &nexttok)? {
            Some(digits) => result.push_str(&digits),
            None => return Err(token_error(interp, nexttok)),
        }
    }
    nexttok = tokens.next(interp)?;

    let mut j = 100;
    while let Some(i) = binary_priority(&nexttok) {
        if i < priority {
            break;
        }
        // Break chained comparisons
        if matches!(i, 3 | 4) && matches!(j, 3 | 4) {
            result = format!("({result})");
        }
        // Replace some C operators by their Python equivalents
        let op = python_op(nexttok.text().unwrap_or_default()).to_string();
        let (right, tok) = parse(interp, tokens, i + 1)?;
        result = format!("{result} {op} {right}");
        nexttok = tok;
        j = i;
    }
    if j == priority && priority == 4 {
        result = format!("({result})");
    }

    if nexttok.is("?") && priority <= 0 {
        let (if_true, tok) = parse(interp, tokens, 0)?;
        nexttok = tok;
        if !nexttok.is(":") {
            return Err(token_error(interp, nexttok));
        }
        let (if_false, tok) = parse(interp, tokens, -1)?;
        nexttok = tok;
        result = format!("{if_true} if {result} else {if_false}");
        if priority == 0 {
            result = format!("({result})");
        }
    }

    Ok((result, nexttok))
}

/// `_parse(tokens, priority=-1)` called from Python.
pub(super) fn parse_tokens(
    interp: &mut Interpreter,
    tokens: Value,
    priority: i64,
) -> Result<Value> {
    let mut tokens = Tokens::Python(tokens);
    let (result, nexttok) = parse(interp, &mut tokens, priority)?;
    Ok(Value::tuple(vec![
        Value::string(result),
        nexttok.into_value(),
    ]))
}

// ---------------------------------------------------------------------------
// The compiled function: a Python expression over `n`
// ---------------------------------------------------------------------------

/// The Python expression `exec` would compile, as a tree.
pub(super) enum Expr {
    N,
    Int(i64),
    /// A literal beyond `i64`.
    Big(Value),
    /// `not` applied `count` times.
    Not(usize, Box<Expr>),
    Or(Vec<Expr>),
    And(Vec<Expr>),
    /// `a op1 b op2 c ...` (chained comparisons).
    Compare(Box<Expr>, Vec<(BinaryOp, Expr)>),
    /// `a op1 b op2 c ...` of one left-associative arithmetic level.
    Arith(Box<Expr>, Vec<(BinaryOp, Expr)>),
    /// `body if test else orelse`.
    IfElse(Box<Expr>, Box<Expr>, Box<Expr>),
}

/// `int(n != 1)`, the germanic default `GNUTranslations._parse` installs.
pub(super) fn germanic() -> Expr {
    Expr::Compare(Box::new(Expr::N), vec![(BinaryOp::Ne, Expr::Int(1))])
}

fn floor_div(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        return None;
    }
    let q = a.checked_div(b)?;
    if a % b != 0 && ((a < 0) != (b < 0)) {
        q.checked_sub(1)
    } else {
        Some(q)
    }
}

fn floor_mod(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        return None;
    }
    let r = a.checked_rem(b)?;
    if r != 0 && ((r < 0) != (b < 0)) {
        r.checked_add(b)
    } else {
        Some(r)
    }
}

/// The expression for an exact `int` `n` in `i64` arithmetic (`bool`s are
/// 0 / 1, which is exact: no value of the expression depends on the
/// distinction); `None` on overflow, division by zero or a big literal,
/// where the generic evaluation takes over.
fn eval_i64(expr: &Expr, n: i64) -> Option<i64> {
    let mut expr = expr;
    loop {
        return match expr {
            Expr::N => Some(n),
            Expr::Int(v) => Some(*v),
            Expr::Big(_) => None,
            Expr::Not(count, inner) => {
                let v = eval_i64(inner, n)? != 0;
                Some(i64::from(if count % 2 == 1 { !v } else { v }))
            }
            Expr::Or(items) => {
                let mut last = 0;
                for item in items {
                    last = eval_i64(item, n)?;
                    if last != 0 {
                        break;
                    }
                }
                Some(last)
            }
            Expr::And(items) => {
                let mut last = 0;
                for item in items {
                    last = eval_i64(item, n)?;
                    if last == 0 {
                        break;
                    }
                }
                Some(last)
            }
            Expr::Compare(first, rest) => {
                let mut left = eval_i64(first, n)?;
                for (op, item) in rest {
                    let right = eval_i64(item, n)?;
                    let holds = match op {
                        BinaryOp::Eq => left == right,
                        BinaryOp::Ne => left != right,
                        BinaryOp::Lt => left < right,
                        BinaryOp::Le => left <= right,
                        BinaryOp::Gt => left > right,
                        _ => left >= right,
                    };
                    if !holds {
                        return Some(0);
                    }
                    left = right;
                }
                Some(1)
            }
            Expr::Arith(first, rest) => {
                let mut acc = eval_i64(first, n)?;
                for (op, item) in rest {
                    let right = eval_i64(item, n)?;
                    acc = match op {
                        BinaryOp::Add => acc.checked_add(right)?,
                        BinaryOp::Sub => acc.checked_sub(right)?,
                        BinaryOp::Mul => acc.checked_mul(right)?,
                        BinaryOp::FloorDiv => floor_div(acc, right)?,
                        _ => floor_mod(acc, right)?,
                    };
                }
                Some(acc)
            }
            Expr::IfElse(body, test, orelse) => {
                expr = if eval_i64(test, n)? != 0 {
                    body
                } else {
                    orelse
                };
                continue;
            }
        };
    }
}

/// The expression with Python semantics for any `n`.
fn eval_value(interp: &mut Interpreter, expr: &Expr, n: &Value) -> Result<Value> {
    let mut expr = expr;
    loop {
        return match expr {
            Expr::N => Ok(n.clone()),
            Expr::Int(v) => Ok(Value::int(*v)),
            Expr::Big(v) => Ok(v.clone()),
            Expr::Not(count, inner) => {
                let v = eval_value(interp, inner, n)?;
                let v = truthy(interp, &v)?;
                Ok(Value::bool_(if count % 2 == 1 { !v } else { v }))
            }
            Expr::Or(items) | Expr::And(items) => {
                let want = matches!(expr, Expr::Or(_));
                let mut last = Value::none();
                for item in items {
                    last = eval_value(interp, item, n)?;
                    if truthy(interp, &last)? == want {
                        break;
                    }
                }
                Ok(last)
            }
            Expr::Compare(first, rest) => {
                let mut left = eval_value(interp, first, n)?;
                let mut result = Value::bool_(true);
                for (k, (op, item)) in rest.iter().enumerate() {
                    let right = eval_value(interp, item, n)?;
                    result = interp.eval_binary(left, *op, right.clone())?;
                    if k + 1 < rest.len() && !truthy(interp, &result)? {
                        break;
                    }
                    left = right;
                }
                Ok(result)
            }
            Expr::Arith(first, rest) => {
                let mut acc = eval_value(interp, first, n)?;
                for (op, item) in rest {
                    let right = eval_value(interp, item, n)?;
                    acc = interp.eval_binary(acc, *op, right)?;
                }
                Ok(acc)
            }
            Expr::IfElse(body, test, orelse) => {
                let test = eval_value(interp, test, n)?;
                expr = if truthy(interp, &test)? { body } else { orelse };
                continue;
            }
        };
    }
}

/// `int(<expression>)` for `n`.
pub(super) fn evaluate(interp: &mut Interpreter, expr: &Expr, n: &Value) -> Result<Value> {
    let small = match n.kind() {
        ValueKind::Int(v) => Some(v),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    };
    if let Some(v) = small
        && let Some(result) = eval_i64(expr, v)
    {
        return Ok(Value::int(result));
    }
    let result = with_stack(|| eval_value(interp, expr, n))?;
    let exact = match result.kind() {
        ValueKind::Int(v) => Some(Value::int(v)),
        ValueKind::Bool(b) => Some(Value::int(i64::from(b))),
        ValueKind::BigInt(_) => Some(result.clone()),
        _ => None,
    };
    match exact {
        Some(value) => Ok(value),
        None => call_builtin(interp, "int", &[result]),
    }
}

// ---------------------------------------------------------------------------
// `exec`: parsing the generated Python expression
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    N,
    Num,
    Not,
    And,
    Or,
    If,
    Else,
    LParen,
    RParen,
    /// `+ - * // %`.
    Arith(BinaryOp),
    /// `== != < <= > >=`.
    Cmp(BinaryOp),
    End,
}

#[derive(Clone, Copy)]
struct PyTok {
    kind: Kind,
    /// Character span in the expression (which is ASCII).
    start: usize,
    end: usize,
}

/// Tokenize the generated expression (`None` for text the translator never
/// emits).
fn lex(src: &str) -> Option<Vec<PyTok>> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        let kind = match c {
            b' ' => {
                i += 1;
                continue;
            }
            b'(' => {
                i += 1;
                Kind::LParen
            }
            b')' => {
                i += 1;
                Kind::RParen
            }
            b'0'..=b'9' => {
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                Kind::Num
            }
            b'a'..=b'z' => {
                while i < bytes.len() && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
                match &src[start..i] {
                    "n" => Kind::N,
                    "not" => Kind::Not,
                    "and" => Kind::And,
                    "or" => Kind::Or,
                    "if" => Kind::If,
                    "else" => Kind::Else,
                    _ => return None,
                }
            }
            _ => {
                let two = src.get(i..i + 2);
                let (kind, width) = match two {
                    Some("==") => (Kind::Cmp(BinaryOp::Eq), 2),
                    Some("!=") => (Kind::Cmp(BinaryOp::Ne), 2),
                    Some("<=") => (Kind::Cmp(BinaryOp::Le), 2),
                    Some(">=") => (Kind::Cmp(BinaryOp::Ge), 2),
                    Some("//") => (Kind::Arith(BinaryOp::FloorDiv), 2),
                    _ => match c {
                        b'<' => (Kind::Cmp(BinaryOp::Lt), 1),
                        b'>' => (Kind::Cmp(BinaryOp::Gt), 1),
                        b'+' => (Kind::Arith(BinaryOp::Add), 1),
                        b'-' => (Kind::Arith(BinaryOp::Sub), 1),
                        b'*' => (Kind::Arith(BinaryOp::Mul), 1),
                        b'%' => (Kind::Arith(BinaryOp::Mod), 1),
                        _ => return None,
                    },
                };
                i += width;
                kind
            }
        };
        toks.push(PyTok {
            kind,
            start,
            end: i,
        });
    }
    toks.push(PyTok {
        kind: Kind::End,
        start: src.len(),
        end: src.len(),
    });
    Some(toks)
}

/// A `SyntaxError` the compiler reports for the generated function.
enum Syntax {
    /// `invalid syntax` at the token starting at this column.
    Invalid(usize, usize),
    /// `expected 'else' after 'if' expression` over this column range.
    ExpectedElse(usize, usize),
}

/// The columns of `return int(` in the source `c2py` executes.
const RETURN_PREFIX: &str = "                return int(";

fn syntax_error(interp: &mut Interpreter, expression: &str, error: Syntax) -> PyError {
    let text = format!("{RETURN_PREFIX}{expression})\n");
    let base = RETURN_PREFIX.len() + 1;
    let (msg, start, end) = match error {
        Syntax::Invalid(start, end) => ("invalid syntax", start, end),
        Syntax::ExpectedElse(start, end) => ("expected 'else' after 'if' expression", start, end),
    };
    let location = Value::tuple(vec![
        Value::string("<string>"),
        Value::int(5),
        Value::int((base + start) as i64),
        Value::string(text),
        Value::int(5),
        Value::int((base + end) as i64),
    ]);
    raise_new(interp, "SyntaxError", &[Value::string(msg), location])
}

/// Recursive-descent parser for the valid expressions.
struct Parser<'a> {
    src: &'a str,
    toks: &'a [PyTok],
    pos: usize,
}

impl Parser<'_> {
    fn kind(&self) -> Kind {
        self.toks[self.pos].kind
    }

    fn expression(&mut self) -> Option<Expr> {
        with_stack(|| {
            let body = self.disjunction()?;
            if self.kind() == Kind::If {
                let save = self.pos;
                self.pos += 1;
                if let Some(test) = self.disjunction()
                    && self.kind() == Kind::Else
                {
                    self.pos += 1;
                    if let Some(orelse) = self.expression() {
                        return Some(Expr::IfElse(
                            Box::new(body),
                            Box::new(test),
                            Box::new(orelse),
                        ));
                    }
                }
                self.pos = save;
            }
            Some(body)
        })
    }

    fn boolean(&mut self, op: Kind) -> Option<Expr> {
        let first = if op == Kind::Or {
            self.boolean(Kind::And)?
        } else {
            self.inversion()?
        };
        let mut items = vec![first];
        while self.kind() == op {
            self.pos += 1;
            items.push(if op == Kind::Or {
                self.boolean(Kind::And)?
            } else {
                self.inversion()?
            });
        }
        Some(if items.len() == 1 {
            items.pop()?
        } else if op == Kind::Or {
            Expr::Or(items)
        } else {
            Expr::And(items)
        })
    }

    fn disjunction(&mut self) -> Option<Expr> {
        self.boolean(Kind::Or)
    }

    fn inversion(&mut self) -> Option<Expr> {
        let mut count = 0;
        while self.kind() == Kind::Not {
            count += 1;
            self.pos += 1;
        }
        let inner = self.comparison()?;
        Some(if count == 0 {
            inner
        } else {
            Expr::Not(count, Box::new(inner))
        })
    }

    fn comparison(&mut self) -> Option<Expr> {
        let first = self.arith(true)?;
        let mut rest = Vec::new();
        while let Kind::Cmp(op) = self.kind() {
            self.pos += 1;
            rest.push((op, self.arith(true)?));
        }
        Some(if rest.is_empty() {
            first
        } else {
            Expr::Compare(Box::new(first), rest)
        })
    }

    /// `sum` (`additive`) or `term`.
    fn arith(&mut self, additive: bool) -> Option<Expr> {
        let operand = |p: &mut Self| if additive { p.arith(false) } else { p.atom() };
        let first = operand(self)?;
        let mut rest = Vec::new();
        while let Kind::Arith(op) = self.kind() {
            let is_additive = matches!(op, BinaryOp::Add | BinaryOp::Sub);
            if is_additive != additive {
                break;
            }
            self.pos += 1;
            rest.push((op, operand(self)?));
        }
        Some(if rest.is_empty() {
            first
        } else {
            Expr::Arith(Box::new(first), rest)
        })
    }

    fn atom(&mut self) -> Option<Expr> {
        let tok = self.toks[self.pos];
        match tok.kind {
            Kind::N => {
                self.pos += 1;
                Some(Expr::N)
            }
            Kind::Num => {
                self.pos += 1;
                let digits = &self.src[tok.start..tok.end];
                Some(match digits.parse::<i64>() {
                    Ok(v) => Expr::Int(v),
                    Err(_) => Expr::Big(Value::bigint(digits.parse().ok()?)),
                })
            }
            Kind::LParen => {
                self.pos += 1;
                let inner = self.expression()?;
                if self.kind() != Kind::RParen {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            _ => None,
        }
    }
}

/// The second, error-reporting pass of CPython's PEG parser over an invalid
/// expression: `invalid_expression`'s `a=disjunction 'if' b=disjunction
/// !('else'|':')` alternative is tried at every `expression` the parser
/// visits, in its visiting order (other `invalid_*` rules cannot match the
/// translator's output).
struct ErrorPass<'a> {
    toks: &'a [PyTok],
    expressions: HashMap<usize, Option<usize>>,
    disjunctions: HashMap<usize, Option<usize>>,
}

type Pass = std::result::Result<Option<usize>, Syntax>;

impl ErrorPass<'_> {
    fn kind(&self, pos: usize) -> Kind {
        self.toks[pos].kind
    }

    fn expression(&mut self, pos: usize) -> Pass {
        if let Some(memo) = self.expressions.get(&pos) {
            return Ok(*memo);
        }
        with_stack(|| {
            // invalid_expression
            if let Some(a) = self.disjunction(pos)?
                && self.kind(a) == Kind::If
                && let Some(b) = self.disjunction(a + 1)?
                && self.kind(b) != Kind::Else
            {
                return Err(Syntax::ExpectedElse(
                    self.toks[pos].start,
                    self.toks[b - 1].end,
                ));
            }
            // a=disjunction 'if' b=disjunction 'else' c=expression
            let mut end = None;
            if let Some(a) = self.disjunction(pos)?
                && self.kind(a) == Kind::If
                && let Some(b) = self.disjunction(a + 1)?
                && self.kind(b) == Kind::Else
            {
                end = self.expression(b + 1)?;
            }
            // | disjunction
            if end.is_none() {
                end = self.disjunction(pos)?;
            }
            self.expressions.insert(pos, end);
            Ok(end)
        })
    }

    fn disjunction(&mut self, pos: usize) -> Pass {
        if let Some(memo) = self.disjunctions.get(&pos) {
            return Ok(*memo);
        }
        let end = self.boolean(pos, Kind::Or)?;
        self.disjunctions.insert(pos, end);
        Ok(end)
    }

    fn boolean(&mut self, pos: usize, op: Kind) -> Pass {
        let operand = |p: &mut Self, at: usize| {
            if op == Kind::Or {
                p.boolean(at, Kind::And)
            } else {
                p.inversion(at)
            }
        };
        let Some(mut end) = operand(self, pos)? else {
            return Ok(None);
        };
        while self.kind(end) == op {
            match operand(self, end + 1)? {
                Some(next) => end = next,
                None => break,
            }
        }
        Ok(Some(end))
    }

    fn inversion(&mut self, pos: usize) -> Pass {
        if self.kind(pos) == Kind::Not {
            return self.inversion(pos + 1);
        }
        self.comparison(pos)
    }

    fn comparison(&mut self, pos: usize) -> Pass {
        let Some(mut end) = self.arith(pos, true)? else {
            return Ok(None);
        };
        while let Kind::Cmp(_) = self.kind(end) {
            match self.arith(end + 1, true)? {
                Some(next) => end = next,
                None => break,
            }
        }
        Ok(Some(end))
    }

    fn arith(&mut self, pos: usize, additive: bool) -> Pass {
        let operand = |p: &mut Self, at: usize| {
            if additive {
                p.arith(at, false)
            } else {
                p.atom(at)
            }
        };
        let Some(mut end) = operand(self, pos)? else {
            return Ok(None);
        };
        while let Kind::Arith(op) = self.kind(end) {
            if matches!(op, BinaryOp::Add | BinaryOp::Sub) != additive {
                break;
            }
            match operand(self, end + 1)? {
                Some(next) => end = next,
                None => break,
            }
        }
        Ok(Some(end))
    }

    fn atom(&mut self, pos: usize) -> Pass {
        match self.kind(pos) {
            Kind::N | Kind::Num => Ok(Some(pos + 1)),
            Kind::LParen => match self.expression(pos + 1)? {
                Some(end) if self.kind(end) == Kind::RParen => Ok(Some(end + 1)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }
}

/// `exec` of `def func(n): ... return int(<expression>)`: the expression's
/// tree, or the compiler's `SyntaxError`.
fn compile(interp: &mut Interpreter, expression: &str) -> Result<Expr> {
    let Some(toks) = lex(expression) else {
        return Err(PyError::runtime(format!(
            "gettext: untranslatable plural expression {expression:?}"
        )));
    };
    // The translator emits `not` right after an arithmetic or comparison
    // operator for `n + !n`: the only invalid Python it can produce.
    let invalid_not = toks.windows(2).find_map(|pair| {
        (pair[1].kind == Kind::Not && matches!(pair[0].kind, Kind::Arith(_) | Kind::Cmp(_)))
            .then_some(pair[1])
    });
    if let Some(not) = invalid_not {
        let mut pass = ErrorPass {
            toks: &toks,
            expressions: HashMap::new(),
            disjunctions: HashMap::new(),
        };
        let error = match pass.expression(0) {
            Err(error) => error,
            Ok(_) => Syntax::Invalid(not.start, not.end),
        };
        return Err(syntax_error(interp, expression, error));
    }
    let mut parser = Parser {
        src: expression,
        toks: &toks,
        pos: 0,
    };
    match parser.expression() {
        Some(expr) if parser.kind() == Kind::End => Ok(expr),
        _ => {
            let tok = toks[parser.pos.min(toks.len() - 1)];
            Err(syntax_error(
                interp,
                expression,
                Syntax::Invalid(tok.start, tok.end),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// `c2py` and `_as_int`
// ---------------------------------------------------------------------------

/// Native state of a function `c2py` (or `GNUTranslations._parse`) made.
pub(super) struct PluralFn {
    expr: Rc<Expr>,
    /// The `lambda n: int(n != 1)` default: no `_as_int` check.
    lambda: bool,
}

const FUNC_SIG: Sig = sig("func", &["n"], 0);
const LAMBDA_SIG: Sig = sig("GNUTranslations._parse.<locals>.<lambda>", &["n"], 0);

/// A `function` instance evaluating `expr`.
pub(super) fn make_function(expr: Expr, lambda: bool) -> Result<Value> {
    let (name, qualname) = if lambda {
        ("<lambda>", LAMBDA_SIG.qualname)
    } else {
        ("func", FUNC_SIG.qualname)
    };
    let mut attrs = InstanceAttrs::new();
    attrs.insert("__name__", Value::string(name));
    attrs.insert("__qualname__", Value::string(qualname));
    attrs.insert("__module__", Value::string("gettext"));
    let function = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: function_class()?,
        attrs,
    })));
    set_native_state(
        &function,
        PluralFn {
            expr: Rc::new(expr),
            lambda,
        },
    )?;
    Ok(function)
}

fn receiver<'a>(
    args: &'a [ExpandedCallArg],
    name: &str,
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    match args.split_first() {
        Some((this, rest)) if this.name.is_none() => Ok((&this.value, rest)),
        _ => Err(type_error(format!(
            "descriptor '{name}' of 'function' object needs an argument"
        ))),
    }
}

/// `func(n)`.
pub(super) fn function_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__call__")?;
    let (expr, lambda) = with_native_state(this, "function", |state: &PluralFn| {
        Ok((Rc::clone(&state.expr), state.lambda))
    })?;
    let mut bound = bind_args(if lambda { &LAMBDA_SIG } else { &FUNC_SIG }, rest)?;
    let mut n = bound.take_or_none(0);
    let _frame = frame(interp)?;
    if !lambda && !is_int(&n) {
        n = as_int(interp, &n)?;
    }
    evaluate(interp, &expr, &n)
}

/// `copy.copy(func)` / `copy.deepcopy(func)`: the function itself.
pub(super) fn function_self(args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(receiver(args, "__copy__")?.0.clone())
}

/// `repr(func)`.
pub(super) fn function_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "__repr__")?;
    let qualname = interp.get_attr(this, "__qualname__")?;
    let qualname = str_of(interp, &qualname)?;
    let id = this.object_id().as_int().unwrap_or(0);
    Ok(Value::string(format!("<function {qualname} at {id:#x}>")))
}

/// `_as_int(n)`.
pub(super) fn as_int(interp: &mut Interpreter, n: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    let type_name = crate::interpreter::value_type_name_str(n).into_owned();
    let msg = format!("Plural value must be an integer, got {type_name}");
    let probe = n.clone();
    if let Err(err) = try_except(interp, "TypeError", |interp| {
        call_builtin(interp, "round", &[probe])
    })? {
        return Err(raise_from_none(interp, "TypeError", &msg, err));
    }
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("gettext: missing DeprecationWarning".into()))?;
    call(interp, warn, &[Value::string(msg), category])?;
    Ok(n.clone())
}

/// The depth of the parentheses in the generated expression.
fn too_deep(expression: &str) -> bool {
    let mut depth = 0i64;
    for c in expression.bytes() {
        if c == b'(' {
            depth += 1;
            if depth > 20 {
                // Python compiler limit is about 90.
                // The most complex example has 2.
                return true;
            }
        } else if c == b')' {
            depth -= 1;
        }
    }
    false
}

/// The body of `c2py`'s `try:` block.
fn translate(interp: &mut Interpreter, plural: &Value) -> Result<Expr> {
    let mut tokens = Tokens::tokenize(interp, plural)?;
    let (result, nexttok) = parse(interp, &mut tokens, -1)?;
    if nexttok.truthy(interp)? {
        return Err(token_error(interp, nexttok));
    }
    if too_deep(&result) {
        return Err(value_error("plural form expression is too complex"));
    }
    compile(interp, &result)
}

/// `c2py(plural)`.
pub(super) fn c2py(interp: &mut Interpreter, plural: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    if len_of(interp, plural)? > 1000 {
        return Err(value_error("plural form expression is too long"));
    }
    match try_except(interp, "RecursionError", |interp| translate(interp, plural))? {
        Ok(expr) => make_function(expr, false),
        // Recursion error can be raised in _parse() or exec().
        Err(err) => Err(raise_while_handling(
            interp,
            "ValueError",
            "plural form expression is too complex",
            err,
        )),
    }
}
