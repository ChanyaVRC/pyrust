//! Regular-expression parser: a port of CPython 3.12.3's `Lib/re/_parser.py`.
//!
//! The pattern is parsed into the same intermediate form `_parser.py` builds
//! (`SubPattern` lists of `(opcode, argument)` pairs, here [`Seq`] / [`Node`]),
//! with the same error messages and positions, the same branch-prefix and
//! character-set rewrites, and the same width computation the compiler uses
//! for look-behind assertions.

use std::cell::Cell;

use indexmap::IndexMap;

pub(super) const SRE_FLAG_TEMPLATE: u32 = 1;
pub(super) const SRE_FLAG_IGNORECASE: u32 = 2;
pub(super) const SRE_FLAG_LOCALE: u32 = 4;
pub(super) const SRE_FLAG_MULTILINE: u32 = 8;
pub(super) const SRE_FLAG_DOTALL: u32 = 16;
pub(super) const SRE_FLAG_UNICODE: u32 = 32;
pub(super) const SRE_FLAG_VERBOSE: u32 = 64;
pub(super) const SRE_FLAG_DEBUG: u32 = 128;
pub(super) const SRE_FLAG_ASCII: u32 = 256;

pub(super) const TYPE_FLAGS: u32 = SRE_FLAG_ASCII | SRE_FLAG_LOCALE | SRE_FLAG_UNICODE;
const GLOBAL_FLAGS: u32 = SRE_FLAG_DEBUG | SRE_FLAG_TEMPLATE;

/// `_sre.MAXREPEAT`.
pub(super) const MAXREPEAT: u32 = u32::MAX;
/// `_sre.MAXGROUPS`.
pub(super) const MAXGROUPS: u64 = 1_073_741_823;
/// `MAXWIDTH`: the largest value `SubPattern.getwidth()` returns.
pub(super) const MAXWIDTH: u128 = 1 << 64;

/// `(min, max)` width of a subpattern.
pub(crate) type Width = (u128, u128);

/// `CATEGORY_*` codes the parser emits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Cat {
    Digit,
    NotDigit,
    Space,
    NotSpace,
    Word,
    NotWord,
}

/// `AT_*` codes the parser emits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum At {
    Beginning,
    BeginningString,
    Boundary,
    NonBoundary,
    End,
    EndString,
}

/// One member of an `IN` set.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum SetItem {
    Negate,
    Literal(u32),
    Range(u32, u32),
    Category(Cat),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RepeatKind {
    Max,
    Min,
    Possessive,
}

impl RepeatKind {
    /// The opcode name, as `%r` of the `_NamedIntConstant` prints it.
    pub(super) fn op_name(self) -> &'static str {
        match self {
            RepeatKind::Max => "MAX_REPEAT",
            RepeatKind::Min => "MIN_REPEAT",
            RepeatKind::Possessive => "POSSESSIVE_REPEAT",
        }
    }
}

/// A `SubPattern`: a sequence of nodes with its cached width.
#[derive(Debug, Default)]
pub(crate) struct Seq {
    pub(crate) items: Vec<Node>,
    width: Cell<Option<Width>>,
}

impl Seq {
    pub(crate) fn new(items: Vec<Node>) -> Self {
        Seq {
            items,
            width: Cell::new(None),
        }
    }

    /// `SubPattern.getwidth()`.
    pub(super) fn width(&self, groupwidths: &[Option<Width>]) -> Width {
        if let Some(width) = self.width.get() {
            return width;
        }
        deep(|| self.compute_width(groupwidths))
    }

    fn compute_width(&self, groupwidths: &[Option<Width>]) -> Width {
        let mut lo: u128 = 0;
        let mut hi: u128 = 0;
        for node in &self.items {
            match node {
                Node::Branch(items) => {
                    let mut i = MAXWIDTH;
                    let mut j = 0;
                    for item in items {
                        let (l, h) = item.width(groupwidths);
                        i = i.min(l);
                        j = j.max(h);
                    }
                    lo += i;
                    hi += j;
                }
                Node::Atomic(p) | Node::Subpattern { p, .. } => {
                    let (i, j) = p.width(groupwidths);
                    lo += i;
                    hi += j;
                }
                Node::Repeat { min, max, body, .. } => {
                    let (i, j) = body.width(groupwidths);
                    lo += i * u128::from(*min);
                    if *max == MAXREPEAT && j != 0 {
                        hi = MAXWIDTH;
                    } else {
                        hi += j * u128::from(*max);
                    }
                }
                Node::Any | Node::In(_) | Node::Literal(_) | Node::NotLiteral(_) => {
                    lo += 1;
                    hi += 1;
                }
                Node::GroupRef(group) => {
                    let (i, j) = groupwidths
                        .get(*group as usize)
                        .copied()
                        .flatten()
                        .unwrap_or((0, 0));
                    lo += i;
                    hi += j;
                }
                Node::GroupRefExists { yes, no, .. } => {
                    let (mut i, mut j) = yes.width(groupwidths);
                    match no {
                        Some(no) => {
                            let (l, h) = no.width(groupwidths);
                            i = i.min(l);
                            j = j.max(h);
                        }
                        None => i = 0,
                    }
                    lo += i;
                    hi += j;
                }
                Node::At(_) | Node::Assert { .. } => {}
            }
            lo = lo.min(MAXWIDTH);
            hi = hi.min(MAXWIDTH);
        }
        let width = (lo.min(MAXWIDTH), hi.min(MAXWIDTH));
        self.width.set(Some(width));
        width
    }
}

/// One `(opcode, argument)` pair of the intermediate form.
#[derive(Debug)]
pub(crate) enum Node {
    Literal(u32),
    NotLiteral(u32),
    Any,
    In(Vec<SetItem>),
    At(At),
    Branch(Vec<Seq>),
    Subpattern {
        group: Option<u32>,
        add_flags: u32,
        del_flags: u32,
        p: Seq,
    },
    Atomic(Seq),
    Repeat {
        kind: RepeatKind,
        min: u32,
        max: u32,
        body: Seq,
    },
    GroupRef(u32),
    GroupRefExists {
        group: u32,
        yes: Seq,
        no: Option<Seq>,
    },
    Assert {
        /// `-1` for a look-behind assertion.
        behind: bool,
        negate: bool,
        p: Seq,
    },
}

impl Node {
    /// `item[0] == prefix` for the branch-prefix rewrite: tuples holding a
    /// `SubPattern` compare by identity in CPython, so only the leaf opcodes
    /// can ever be equal.
    fn same_prefix(&self, other: &Node) -> bool {
        match (self, other) {
            (Node::Literal(a), Node::Literal(b)) | (Node::NotLiteral(a), Node::NotLiteral(b)) => {
                a == b
            }
            (Node::Any, Node::Any) => true,
            (Node::In(a), Node::In(b)) => a == b,
            (Node::At(a), Node::At(b)) => a == b,
            (Node::GroupRef(a), Node::GroupRef(b)) => a == b,
            _ => false,
        }
    }
}

/// Run one level of a recursion over the pattern's nesting, growing the
/// native stack when it runs low: the nesting depth is bounded by the
/// interpreter's recursion limit, not by the stack of the calling thread.
pub(super) fn deep<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, f)
}

/// What the parser raises.
#[derive(Debug)]
pub(super) enum ParseError {
    /// `re.error(msg, pattern, pos)`.
    Re { msg: String, pos: Option<usize> },
    /// `OverflowError(msg)`.
    Overflow(String),
    /// `ValueError(msg)`.
    Value(String),
    /// The pattern nests deeper than the interpreter's recursion limit allows.
    Recursion,
}

type PResult<T> = Result<T, ParseError>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum WarningKind {
    Future,
}

/// Services the parser needs from the interpreter.
pub(super) trait Host {
    /// `unicodedata.lookup(name)`.
    fn lookup_name(&mut self, name: &str) -> Option<u32>;
    /// `repr(text)`.
    fn repr(&mut self, text: &str) -> String;
}

/// `State`: what a parse accumulates besides the tree.
#[derive(Debug, Default)]
pub(super) struct State {
    pub(super) flags: u32,
    pub(super) groupdict: IndexMap<String, u32>,
    /// Index 0 is the whole match; `None` while a group is still open.
    pub(super) groupwidths: Vec<Option<Width>>,
    lookbehindgroups: Option<u32>,
    grouprefpos: IndexMap<u64, usize>,
    pub(super) warnings: Vec<(WarningKind, String)>,
}

impl State {
    pub(super) fn new(flags: u32) -> Self {
        State {
            flags,
            groupwidths: vec![None],
            ..State::default()
        }
    }

    /// `State.groups`.
    pub(super) fn groups(&self) -> u32 {
        self.groupwidths.len() as u32
    }

    /// `State.opengroup(name)`; `Err` carries the `error` message.
    pub(super) fn opengroup(&mut self, name: Option<(&str, String)>) -> Result<u32, String> {
        let gid = self.groups();
        self.groupwidths.push(None);
        if u64::from(self.groups()) > MAXGROUPS {
            return Err("too many groups".to_string());
        }
        if let Some((name, repr)) = name {
            if let Some(ogid) = self.groupdict.get(name) {
                return Err(format!(
                    "redefinition of group name {repr} as group {gid}; was group {ogid}"
                ));
            }
            self.groupdict.insert(name.to_string(), gid);
        }
        Ok(gid)
    }

    /// `State.closegroup(gid, p)`.
    pub(super) fn closegroup(&mut self, gid: u32, p: &Seq) {
        let width = p.width(&self.groupwidths);
        self.groupwidths[gid as usize] = Some(width);
    }

    fn checkgroup(&self, gid: u64) -> bool {
        gid < u64::from(self.groups()) && self.groupwidths[gid as usize].is_some()
    }
}

/// A one- or two-character token: a plain character or `\` plus a character.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tok {
    esc: bool,
    ch: u32,
}

impl Tok {
    fn len(self) -> usize {
        if self.esc { 2 } else { 1 }
    }

    fn is(self, ch: char) -> bool {
        !self.esc && self.ch == ch as u32
    }

    /// The single character of an unescaped token.
    fn plain(self) -> Option<u32> {
        (!self.esc).then_some(self.ch)
    }

    fn text(self) -> String {
        let mut out = String::new();
        if self.esc {
            out.push('\\');
        }
        push_cp(&mut out, self.ch);
        out
    }
}

/// Append one code point; lone surrogates use pyrust's CESU-8 form.
pub(super) fn push_cp(out: &mut String, cp: u32) {
    match char::from_u32(cp) {
        Some(c) => out.push(c),
        None => out.push_str(&pyrust_core::cesu8_encode_codepoint(cp)),
    }
}

pub(super) fn cps_to_string(cps: &[u32]) -> String {
    let mut out = String::with_capacity(cps.len());
    for &cp in cps {
        push_cp(&mut out, cp);
    }
    out
}

fn opt_is(tok: Option<Tok>, ch: char) -> bool {
    tok.is_some_and(|t| t.is(ch))
}

fn is_digit(ch: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&ch)
}

fn is_octdigit(ch: u32) -> bool {
    (b'0' as u32..=b'7' as u32).contains(&ch)
}

fn is_hexdigit(ch: u32) -> bool {
    ch < 128 && (ch as u8).is_ascii_hexdigit()
}

fn is_ascii_letter(ch: u32) -> bool {
    ch < 128 && (ch as u8).is_ascii_alphabetic()
}

/// `WHITESPACE = frozenset(" \t\n\r\v\f")`.
fn is_whitespace(ch: u32) -> bool {
    matches!(ch, 0x20 | 0x09 | 0x0A | 0x0D | 0x0B | 0x0C)
}

/// `str.isalpha()` of a one-character string.
fn is_alpha(ch: u32) -> bool {
    char::from_u32(ch).is_some_and(pyrust_builtins::string::is_python_alpha)
}

fn tok_is_digit(tok: Option<Tok>) -> bool {
    tok.and_then(Tok::plain).is_some_and(is_digit)
}

fn tok_is_octdigit(tok: Option<Tok>) -> bool {
    tok.and_then(Tok::plain).is_some_and(is_octdigit)
}

/// `msg.encode('ascii', 'backslashreplace').decode('ascii')`.
fn backslashreplace(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    for cp in pyrust_core::cesu8_codepoints(msg) {
        if cp < 128 {
            out.push(cp as u8 as char);
        } else if cp < 0x100 {
            out.push_str(&format!("\\x{cp:02x}"));
        } else if cp < 0x10000 {
            out.push_str(&format!("\\u{cp:04x}"));
        } else {
            out.push_str(&format!("\\U{cp:08x}"));
        }
    }
    out
}

/// `Tokenizer`.
struct Tokenizer<'a> {
    istext: bool,
    string: &'a [u32],
    index: usize,
    next: Option<Tok>,
}

impl<'a> Tokenizer<'a> {
    fn new(string: &'a [u32], istext: bool) -> PResult<Self> {
        let mut tokenizer = Tokenizer {
            istext,
            string,
            index: 0,
            next: None,
        };
        tokenizer.advance()?;
        Ok(tokenizer)
    }

    /// `Tokenizer.__next`.
    fn advance(&mut self) -> PResult<()> {
        let mut index = self.index;
        let Some(&ch) = self.string.get(index) else {
            self.next = None;
            return Ok(());
        };
        let tok = if ch == b'\\' as u32 {
            index += 1;
            match self.string.get(index) {
                Some(&escaped) => Tok {
                    esc: true,
                    ch: escaped,
                },
                None => {
                    return Err(ParseError::Re {
                        msg: "bad escape (end of pattern)".to_string(),
                        pos: Some(self.string.len() - 1),
                    });
                }
            }
        } else {
            Tok { esc: false, ch }
        };
        self.index = index + 1;
        self.next = Some(tok);
        Ok(())
    }

    /// `Tokenizer.match(char)`.
    fn eat(&mut self, ch: char) -> PResult<bool> {
        if opt_is(self.next, ch) {
            self.advance()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn get(&mut self) -> PResult<Option<Tok>> {
        let this = self.next;
        self.advance()?;
        Ok(this)
    }

    fn getwhile(&mut self, n: usize, charset: fn(u32) -> bool) -> PResult<Vec<u32>> {
        let mut result = Vec::new();
        for _ in 0..n {
            match self.next.and_then(Tok::plain) {
                Some(ch) if charset(ch) => result.push(ch),
                _ => break,
            }
            self.advance()?;
        }
        Ok(result)
    }

    fn getuntil(&mut self, terminator: char, name: &str) -> PResult<Vec<u32>> {
        let mut result = Vec::new();
        loop {
            let c = self.next;
            self.advance()?;
            let Some(c) = c else {
                if result.is_empty() {
                    return Err(self.error(format!("missing {name}"), 0));
                }
                return Err(self.error(
                    format!("missing {terminator}, unterminated name"),
                    result.len(),
                ));
            };
            if c.is(terminator) {
                if result.is_empty() {
                    return Err(self.error(format!("missing {name}"), 1));
                }
                break;
            }
            if c.esc {
                result.push(b'\\' as u32);
            }
            result.push(c.ch);
        }
        Ok(result)
    }

    fn tell(&self) -> usize {
        self.index - self.next.map_or(0, Tok::len)
    }

    fn seek(&mut self, index: usize) -> PResult<()> {
        self.index = index;
        self.advance()
    }

    fn error(&self, msg: impl Into<String>, offset: usize) -> ParseError {
        let mut msg = msg.into();
        if !self.istext {
            msg = backslashreplace(&msg);
        }
        ParseError::Re {
            msg,
            pos: Some(self.tell().wrapping_sub(offset)),
        }
    }

    fn checkgroupname(&self, host: &mut dyn Host, name: &[u32], offset: usize) -> PResult<()> {
        let text = cps_to_string(name);
        if !(self.istext || name.iter().all(|&c| c < 128)) {
            // `%a`: the repr with non-ASCII characters escaped.
            let msg = format!(
                "bad character in group name {}",
                backslashreplace(&host.repr(&text))
            );
            return Err(self.error(msg, name.len() + offset));
        }
        if !pyrust_builtins::string::is_python_identifier(&text) {
            let msg = format!("bad character in group name {}", host.repr(&text));
            return Err(self.error(msg, name.len() + offset));
        }
        Ok(())
    }
}

/// `ESCAPES`.
fn simple_escape(ch: u32) -> Option<u32> {
    Some(match u8::try_from(ch).ok()? {
        b'a' => 0x07,
        b'b' => 0x08,
        b'f' => 0x0C,
        b'n' => 0x0A,
        b'r' => 0x0D,
        b't' => 0x09,
        b'v' => 0x0B,
        b'\\' => b'\\' as u32,
        _ => return None,
    })
}

fn category_escape(ch: u32) -> Option<Cat> {
    Some(match u8::try_from(ch).ok()? {
        b'd' => Cat::Digit,
        b'D' => Cat::NotDigit,
        b's' => Cat::Space,
        b'S' => Cat::NotSpace,
        b'w' => Cat::Word,
        b'W' => Cat::NotWord,
        _ => return None,
    })
}

fn at_escape(ch: u32) -> Option<At> {
    Some(match u8::try_from(ch).ok()? {
        b'A' => At::BeginningString,
        b'b' => At::Boundary,
        b'B' => At::NonBoundary,
        b'Z' => At::EndString,
        _ => return None,
    })
}

/// A parsed number that may exceed any machine integer.
fn parse_decimal(digits: &[u32]) -> u64 {
    let mut value: u64 = 0;
    for &d in digits {
        value = value
            .saturating_mul(10)
            .saturating_add(u64::from(d - b'0' as u32));
    }
    value
}

fn parse_radix(digits: &[u32], radix: u32) -> u32 {
    let mut value: u32 = 0;
    for &d in digits {
        let digit = (d as u8 as char).to_digit(radix).unwrap_or(0);
        value = value.wrapping_mul(radix).wrapping_add(digit);
    }
    value
}

/// A character-class member as `_class_escape` returns it.
enum ClassCode {
    Literal(u32),
    Category(Cat),
}

struct Parser<'a, 'h> {
    source: Tokenizer<'a>,
    state: State,
    host: &'h mut dyn Host,
    max_nesting: usize,
}

/// The escapes `_escape` and `_class_escape` share: `\x`, `\u`, `\U`, `\N`.
enum SharedEscape {
    Literal(u32),
    /// Not one of the shared forms.
    Other,
    /// `ValueError` inside the `try`: reported as a bad escape.
    Bad,
}

impl Parser<'_, '_> {
    fn shared_escape(&mut self, c: u32, escape: &mut String) -> PResult<SharedEscape> {
        let fixed = |ch: char| -> Option<usize> {
            match ch {
                'x' => Some(2),
                'u' => Some(4),
                'U' => Some(8),
                _ => None,
            }
        };
        let Some(ch) = char::from_u32(c) else {
            return Ok(SharedEscape::Other);
        };
        if ch == 'x' || ((ch == 'u' || ch == 'U') && self.source.istext) {
            let want = fixed(ch).unwrap_or(2);
            let digits = self.source.getwhile(want, is_hexdigit)?;
            escape.push_str(&cps_to_string(&digits));
            if digits.len() != want {
                return Err(self.source.error(
                    format!("incomplete escape {escape}"),
                    escape.chars().count(),
                ));
            }
            let value = parse_radix(&digits, 16);
            if ch == 'U' && value > 0x10FFFF {
                // `chr(c)` raises ValueError.
                return Ok(SharedEscape::Bad);
            }
            return Ok(SharedEscape::Literal(value));
        }
        if ch == 'N' && self.source.istext {
            if !self.source.eat('{')? {
                return Err(self.source.error("missing {", 0));
            }
            let charname = self.source.getuntil('}', "character name")?;
            let name = cps_to_string(&charname);
            return match self.host.lookup_name(&name) {
                Some(cp) => Ok(SharedEscape::Literal(cp)),
                None => {
                    let msg = format!("undefined character name {}", self.host.repr(&name));
                    Err(self.source.error(msg, charname.len() + "\\N{}".len()))
                }
            };
        }
        Ok(SharedEscape::Other)
    }

    fn bad_escape(&self, escape: &str) -> ParseError {
        self.source
            .error(format!("bad escape {escape}"), escape.chars().count())
    }

    /// `_class_escape(source, escape)`.
    fn class_escape(&mut self, tok: Tok) -> PResult<ClassCode> {
        if let Some(code) = simple_escape(tok.ch) {
            return Ok(ClassCode::Literal(code));
        }
        if let Some(cat) = category_escape(tok.ch) {
            return Ok(ClassCode::Category(cat));
        }
        let mut escape = tok.text();
        let c = tok.ch;
        match self.shared_escape(c, &mut escape)? {
            SharedEscape::Literal(value) => return Ok(ClassCode::Literal(value)),
            SharedEscape::Bad => return Err(self.bad_escape(&escape)),
            SharedEscape::Other => {}
        }
        if is_octdigit(c) {
            let digits = self.source.getwhile(2, is_octdigit)?;
            escape.push_str(&cps_to_string(&digits));
            let mut all = vec![c];
            all.extend(digits);
            let value = parse_radix(&all, 8);
            if value > 0o377 {
                return Err(self.source.error(
                    format!("octal escape value {escape} outside of range 0-0o377"),
                    escape.chars().count(),
                ));
            }
            return Ok(ClassCode::Literal(value));
        }
        if is_digit(c) || is_ascii_letter(c) {
            return Err(self.bad_escape(&escape));
        }
        Ok(ClassCode::Literal(c))
    }

    /// `_escape(source, escape, state)`.
    fn escape(&mut self, tok: Tok) -> PResult<Node> {
        if let Some(cat) = category_escape(tok.ch) {
            return Ok(Node::In(vec![SetItem::Category(cat)]));
        }
        if let Some(at) = at_escape(tok.ch) {
            return Ok(Node::At(at));
        }
        if let Some(code) = simple_escape(tok.ch) {
            return Ok(Node::Literal(code));
        }
        let mut escape = tok.text();
        let c = tok.ch;
        match self.shared_escape(c, &mut escape)? {
            SharedEscape::Literal(value) => return Ok(Node::Literal(value)),
            SharedEscape::Bad => return Err(self.bad_escape(&escape)),
            SharedEscape::Other => {}
        }
        if c == b'0' as u32 {
            let digits = self.source.getwhile(2, is_octdigit)?;
            let mut all = vec![c];
            all.extend(digits);
            return Ok(Node::Literal(parse_radix(&all, 8)));
        }
        if is_digit(c) {
            let mut digits = vec![c];
            if tok_is_digit(self.source.next) {
                let second = self.source.get()?.map_or(0, |t| t.ch);
                digits.push(second);
                escape.push_str(&cps_to_string(&[second]));
                if is_octdigit(c) && is_octdigit(second) && tok_is_octdigit(self.source.next) {
                    let third = self.source.get()?.map_or(0, |t| t.ch);
                    digits.push(third);
                    escape.push_str(&cps_to_string(&[third]));
                    let value = parse_radix(&digits, 8);
                    if value > 0o377 {
                        return Err(self.source.error(
                            format!("octal escape value {escape} outside of range 0-0o377"),
                            escape.chars().count(),
                        ));
                    }
                    return Ok(Node::Literal(value));
                }
            }
            // Not an octal escape, so this is a group reference.
            let group = parse_decimal(&digits);
            if group < u64::from(self.state.groups()) {
                if !self.state.checkgroup(group) {
                    return Err(self
                        .source
                        .error("cannot refer to an open group", escape.chars().count()));
                }
                self.checklookbehindgroup(group)?;
                return Ok(Node::GroupRef(group as u32));
            }
            return Err(self.source.error(
                format!("invalid group reference {group}"),
                escape.chars().count() - 1,
            ));
        }
        if is_ascii_letter(c) {
            return Err(self.bad_escape(&escape));
        }
        Ok(Node::Literal(c))
    }

    /// `State.checklookbehindgroup(gid, source)`.
    fn checklookbehindgroup(&self, gid: u64) -> PResult<()> {
        if let Some(limit) = self.state.lookbehindgroups {
            if !self.state.checkgroup(gid) {
                return Err(self.source.error("cannot refer to an open group", 0));
            }
            if gid >= u64::from(limit) {
                return Err(self.source.error(
                    "cannot refer to group defined in the same lookbehind subpattern",
                    0,
                ));
            }
        }
        Ok(())
    }

    fn warn(&mut self, kind: WarningKind, msg: String) {
        self.state.warnings.push((kind, msg));
    }

    /// `_parse_sub(source, state, verbose, nested)`.
    fn parse_sub(&mut self, verbose: bool, nested: usize) -> PResult<Seq> {
        if nested > self.max_nesting {
            return Err(ParseError::Recursion);
        }
        deep(|| self.parse_branches(verbose, nested))
    }

    fn parse_branches(&mut self, mut verbose: bool, nested: usize) -> PResult<Seq> {
        let mut items: Vec<Seq> = Vec::new();
        loop {
            let first = nested == 0 && items.is_empty();
            items.push(self.parse(verbose, nested + 1, first)?);
            if !self.source.eat('|')? {
                break;
            }
            if nested == 0 {
                verbose = self.state.flags & SRE_FLAG_VERBOSE != 0;
            }
        }

        if items.len() == 1 {
            return Ok(items.pop().unwrap_or_default());
        }

        let mut subpattern: Vec<Node> = Vec::new();

        // Check if all items share a common prefix.
        loop {
            let common = match items.first().and_then(|item| item.items.first()) {
                Some(prefix) => items
                    .iter()
                    .all(|item| item.items.first().is_some_and(|n| n.same_prefix(prefix))),
                None => false,
            };
            if !common {
                break;
            }
            // Move it out of the branch.
            let mut prefix = None;
            for item in &mut items {
                let node = item.items.remove(0);
                item.width.set(None);
                prefix.get_or_insert(node);
            }
            subpattern.extend(prefix);
        }

        // Check if the branch can be replaced by a character set.
        let mut set: Vec<SetItem> = Vec::new();
        let mut is_set = true;
        for item in &items {
            match item.items.as_slice() {
                [Node::Literal(c)] => set.push(SetItem::Literal(*c)),
                [Node::In(av)] if av.first() != Some(&SetItem::Negate) => {
                    set.extend(av.iter().cloned());
                }
                _ => {
                    is_set = false;
                    break;
                }
            }
        }
        if is_set {
            subpattern.push(Node::In(uniq(set)));
            return Ok(Seq::new(subpattern));
        }

        subpattern.push(Node::Branch(items));
        Ok(Seq::new(subpattern))
    }

    /// The `[...]` arm of `_parse`.
    fn parse_set(&mut self, nested: usize) -> PResult<Node> {
        let _ = nested;
        let here = self.source.tell() - 1;
        let mut set: Vec<SetItem> = Vec::new();
        if opt_is(self.source.next, '[') {
            let msg = format!("Possible nested set at position {}", self.source.tell());
            self.warn(WarningKind::Future, msg);
        }
        let negate = self.source.eat('^')?;
        loop {
            let Some(this) = self.source.get()? else {
                return Err(self
                    .source
                    .error("unterminated character set", self.source.tell() - here));
            };
            let code1 = if this.is(']') && !set.is_empty() {
                break;
            } else if this.esc {
                self.class_escape(this)?
            } else {
                if !set.is_empty()
                    && matches!(u8::try_from(this.ch), Ok(b'-' | b'&' | b'~' | b'|'))
                    && self.source.next == Some(this)
                {
                    let what = match this.ch as u8 {
                        b'-' => "difference",
                        b'&' => "intersection",
                        b'~' => "symmetric difference",
                        _ => "union",
                    };
                    let msg = format!("Possible set {what} at position {}", self.source.tell() - 1);
                    self.warn(WarningKind::Future, msg);
                }
                ClassCode::Literal(this.ch)
            };
            if self.source.eat('-')? {
                // Potential range.
                let Some(that) = self.source.get()? else {
                    return Err(self
                        .source
                        .error("unterminated character set", self.source.tell() - here));
                };
                if that.is(']') {
                    set.push(class_item(code1));
                    set.push(SetItem::Literal(b'-' as u32));
                    break;
                }
                let code2 = if that.esc {
                    self.class_escape(that)?
                } else {
                    if that.is('-') {
                        let msg = format!(
                            "Possible set difference at position {}",
                            self.source.tell() - 2
                        );
                        self.warn(WarningKind::Future, msg);
                    }
                    ClassCode::Literal(that.ch)
                };
                let bad_range = |source: &Tokenizer<'_>| {
                    source.error(
                        format!("bad character range {}-{}", this.text(), that.text()),
                        this.len() + 1 + that.len(),
                    )
                };
                let (ClassCode::Literal(lo), ClassCode::Literal(hi)) = (&code1, &code2) else {
                    return Err(bad_range(&self.source));
                };
                if hi < lo {
                    return Err(bad_range(&self.source));
                }
                set.push(SetItem::Range(*lo, *hi));
            } else {
                set.push(class_item(code1));
            }
        }

        let mut set = uniq(set);
        if let [SetItem::Literal(c)] = set.as_slice() {
            return Ok(if negate {
                Node::NotLiteral(*c)
            } else {
                Node::Literal(*c)
            });
        }
        if negate {
            set.insert(0, SetItem::Negate);
        }
        Ok(Node::In(set))
    }

    /// The repeat arm of `_parse`.  `Ok(false)` means the `{` was a literal.
    fn parse_repeat(&mut self, this: Tok, subpattern: &mut Vec<Node>) -> PResult<()> {
        let here = self.source.tell();
        let (min, max): (u32, u32);
        match this.ch as u8 {
            b'?' => (min, max) = (0, 1),
            b'*' => (min, max) = (0, MAXREPEAT),
            b'+' => (min, max) = (1, MAXREPEAT),
            _ => {
                if opt_is(self.source.next, '}') {
                    subpattern.push(Node::Literal(this.ch));
                    return Ok(());
                }
                let mut lo = Vec::new();
                while tok_is_digit(self.source.next) {
                    lo.push(self.source.get()?.map_or(0, |t| t.ch));
                }
                let hi = if self.source.eat(',')? {
                    let mut hi = Vec::new();
                    while tok_is_digit(self.source.next) {
                        hi.push(self.source.get()?.map_or(0, |t| t.ch));
                    }
                    hi
                } else {
                    lo.clone()
                };
                if !self.source.eat('}')? {
                    subpattern.push(Node::Literal(this.ch));
                    self.source.seek(here)?;
                    return Ok(());
                }
                let mut lo_value = 0;
                let mut hi_value = MAXREPEAT;
                let too_large =
                    || ParseError::Overflow("the repetition number is too large".to_string());
                if !lo.is_empty() {
                    let value = parse_decimal(&lo);
                    if value >= u64::from(MAXREPEAT) {
                        return Err(too_large());
                    }
                    lo_value = value as u32;
                }
                if !hi.is_empty() {
                    let value = parse_decimal(&hi);
                    if value >= u64::from(MAXREPEAT) {
                        return Err(too_large());
                    }
                    hi_value = value as u32;
                    if hi_value < lo_value {
                        return Err(self.source.error(
                            "min repeat greater than max repeat",
                            self.source.tell() - here,
                        ));
                    }
                }
                (min, max) = (lo_value, hi_value);
            }
        }
        // Figure out which item to repeat.
        let offset = self.source.tell() - here + this.len();
        match subpattern.last() {
            None | Some(Node::At(_)) => {
                return Err(self.source.error("nothing to repeat", offset));
            }
            Some(Node::Repeat { .. }) => {
                return Err(self.source.error("multiple repeat", offset));
            }
            Some(_) => {}
        }
        let item = subpattern.pop();
        let body = match item {
            Some(Node::Subpattern {
                group: None,
                add_flags: 0,
                del_flags: 0,
                p,
            }) => p,
            Some(node) => Seq::new(vec![node]),
            None => Seq::default(),
        };
        let kind = if self.source.eat('?')? {
            RepeatKind::Min
        } else if self.source.eat('+')? {
            RepeatKind::Possessive
        } else {
            RepeatKind::Max
        };
        subpattern.push(Node::Repeat {
            kind,
            min,
            max,
            body,
        });
        Ok(())
    }

    fn unterminated_subpattern(&self, start: usize) -> ParseError {
        self.source.error(
            "missing ), unterminated subpattern",
            self.source.tell() - start,
        )
    }

    /// The `(` arm of `_parse`.  Returns whether the caller's `verbose` must
    /// be refreshed from the state flags (a global flag group was parsed).
    fn parse_group(
        &mut self,
        subpattern: &mut Vec<Node>,
        verbose: bool,
        nested: usize,
        first: bool,
    ) -> PResult<bool> {
        let start = self.source.tell() - 1;
        let mut capture = true;
        let mut atomic = false;
        let mut name: Option<Vec<u32>> = None;
        let mut add_flags = 0;
        let mut del_flags = 0;
        if self.source.eat('?')? {
            // Options.
            let Some(char) = self.source.get()? else {
                return Err(self.source.error("unexpected end of pattern", 0));
            };
            let plain = char.plain().and_then(|c| u8::try_from(c).ok());
            match plain {
                Some(b'P') => {
                    // Python extensions.
                    if self.source.eat('<')? {
                        // Named group: skip forward to end of name.
                        let group_name = self.source.getuntil('>', "group name")?;
                        self.source.checkgroupname(self.host, &group_name, 1)?;
                        name = Some(group_name);
                    } else if self.source.eat('=')? {
                        // Named backreference.
                        let group_name = self.source.getuntil(')', "group name")?;
                        self.source.checkgroupname(self.host, &group_name, 1)?;
                        let text = cps_to_string(&group_name);
                        let Some(&gid) = self.state.groupdict.get(&text) else {
                            let msg = format!("unknown group name {}", self.host.repr(&text));
                            return Err(self.source.error(msg, group_name.len() + 1));
                        };
                        if !self.state.checkgroup(u64::from(gid)) {
                            return Err(self
                                .source
                                .error("cannot refer to an open group", group_name.len() + 1));
                        }
                        self.checklookbehindgroup(u64::from(gid))?;
                        subpattern.push(Node::GroupRef(gid));
                        return Ok(false);
                    } else {
                        let Some(char) = self.source.get()? else {
                            return Err(self.source.error("unexpected end of pattern", 0));
                        };
                        return Err(self.source.error(
                            format!("unknown extension ?P{}", char.text()),
                            char.len() + 2,
                        ));
                    }
                }
                Some(b':') => {
                    // Non-capturing group.
                    capture = false;
                }
                Some(b'#') => {
                    // Comment.
                    loop {
                        if self.source.next.is_none() {
                            return Err(self.source.error(
                                "missing ), unterminated comment",
                                self.source.tell() - start,
                            ));
                        }
                        if opt_is(self.source.get()?, ')') {
                            break;
                        }
                    }
                    return Ok(false);
                }
                Some(b'=' | b'!' | b'<') => {
                    // Lookahead assertions.
                    let mut char = char;
                    let mut behind = false;
                    let mut outer_lookbehind = None;
                    if char.is('<') {
                        let Some(next) = self.source.get()? else {
                            return Err(self.source.error("unexpected end of pattern", 0));
                        };
                        if !(next.is('=') || next.is('!')) {
                            return Err(self.source.error(
                                format!("unknown extension ?<{}", next.text()),
                                next.len() + 2,
                            ));
                        }
                        char = next;
                        behind = true;
                        outer_lookbehind = Some(self.state.lookbehindgroups);
                        if self.state.lookbehindgroups.is_none() {
                            self.state.lookbehindgroups = Some(self.state.groups());
                        }
                    }
                    let p = self.parse_sub(verbose, nested + 1)?;
                    if let Some(None) = outer_lookbehind {
                        self.state.lookbehindgroups = None;
                    }
                    if !self.source.eat(')')? {
                        return Err(self.unterminated_subpattern(start));
                    }
                    subpattern.push(Node::Assert {
                        behind,
                        negate: char.is('!'),
                        p,
                    });
                    return Ok(false);
                }
                Some(b'(') => {
                    // Conditional backreference group.
                    let condname = self.source.getuntil(')', "group name")?;
                    let is_number = condname.iter().all(|&c| is_digit(c));
                    let condgroup: u64;
                    if !is_number {
                        self.source.checkgroupname(self.host, &condname, 1)?;
                        let text = cps_to_string(&condname);
                        match self.state.groupdict.get(&text) {
                            Some(&gid) => condgroup = u64::from(gid),
                            None => {
                                let msg = format!("unknown group name {}", self.host.repr(&text));
                                return Err(self.source.error(msg, condname.len() + 1));
                            }
                        }
                    } else {
                        condgroup = parse_decimal(&condname);
                        if condgroup == 0 {
                            return Err(self.source.error("bad group number", condname.len() + 1));
                        }
                        if condgroup >= MAXGROUPS {
                            return Err(self.source.error(
                                format!("invalid group reference {condgroup}"),
                                condname.len() + 1,
                            ));
                        }
                        if !self.state.grouprefpos.contains_key(&condgroup) {
                            let pos = self.source.tell() - condname.len() - 1;
                            self.state.grouprefpos.insert(condgroup, pos);
                        }
                    }
                    self.checklookbehindgroup(condgroup)?;
                    let yes = self.parse(verbose, nested + 1, false)?;
                    let no = if self.source.eat('|')? {
                        let no = self.parse(verbose, nested + 1, false)?;
                        if opt_is(self.source.next, '|') {
                            return Err(self
                                .source
                                .error("conditional backref with more than two branches", 0));
                        }
                        Some(no)
                    } else {
                        None
                    };
                    if !self.source.eat(')')? {
                        return Err(self.unterminated_subpattern(start));
                    }
                    subpattern.push(Node::GroupRefExists {
                        group: condgroup as u32,
                        yes,
                        no,
                    });
                    return Ok(false);
                }
                Some(b'>') => {
                    // Non-capturing, atomic group.
                    capture = false;
                    atomic = true;
                }
                Some(c) if c == b'-' || flag_bit(u32::from(c)).is_some() => {
                    // Flags.
                    match self.parse_flags(char)? {
                        None => {
                            // Global flags.
                            if !first || !subpattern.is_empty() {
                                return Err(self.source.error(
                                    "global flags not at the start of the expression",
                                    self.source.tell() - start,
                                ));
                            }
                            return Ok(true);
                        }
                        Some((add, del)) => {
                            add_flags = add;
                            del_flags = del;
                            capture = false;
                        }
                    }
                }
                _ => {
                    return Err(self.source.error(
                        format!("unknown extension ?{}", char.text()),
                        char.len() + 1,
                    ));
                }
            }
        }

        // Parse group contents.
        let group = if capture {
            let named = match &name {
                Some(name) => {
                    let text = cps_to_string(name);
                    let repr = self.host.repr(&text);
                    Some((text, repr))
                }
                None => None,
            };
            let opened = self.state.opengroup(
                named
                    .as_ref()
                    .map(|(text, repr)| (text.as_str(), repr.clone())),
            );
            match opened {
                Ok(gid) => Some(gid),
                Err(msg) => {
                    let offset = name.as_ref().map_or(0, Vec::len) + 1;
                    return Err(self.source.error(msg, offset));
                }
            }
        } else {
            None
        };
        let sub_verbose =
            (verbose || add_flags & SRE_FLAG_VERBOSE != 0) && del_flags & SRE_FLAG_VERBOSE == 0;
        let p = self.parse_sub(sub_verbose, nested + 1)?;
        if !self.source.eat(')')? {
            return Err(self.unterminated_subpattern(start));
        }
        if let Some(gid) = group {
            self.state.closegroup(gid, &p);
        }
        if atomic {
            subpattern.push(Node::Atomic(p));
        } else {
            subpattern.push(Node::Subpattern {
                group,
                add_flags,
                del_flags,
                p,
            });
        }
        Ok(false)
    }

    /// `_parse(source, state, verbose, nested, first)`.
    fn parse(&mut self, mut verbose: bool, nested: usize, first: bool) -> PResult<Seq> {
        let mut subpattern: Vec<Node> = Vec::new();

        // Until the end of the pattern.
        while let Some(this) = self.source.next {
            if this.is('|') || this.is(')') {
                break; // end of subpattern
            }
            self.source.get()?;

            if verbose && !this.esc {
                // Skip whitespace and comments.
                if is_whitespace(this.ch) {
                    continue;
                }
                if this.is('#') {
                    loop {
                        match self.source.get()? {
                            None => break,
                            Some(t) if t.is('\n') => break,
                            Some(_) => {}
                        }
                    }
                    continue;
                }
            }

            if this.esc {
                let code = self.escape(this)?;
                subpattern.push(code);
                continue;
            }
            match u8::try_from(this.ch).unwrap_or(0) {
                b'[' => {
                    let node = self.parse_set(nested)?;
                    subpattern.push(node);
                }
                b'*' | b'+' | b'?' | b'{' => self.parse_repeat(this, &mut subpattern)?,
                b'.' => subpattern.push(Node::Any),
                b'(' => {
                    if self.parse_group(&mut subpattern, verbose, nested, first)? {
                        verbose = self.state.flags & SRE_FLAG_VERBOSE != 0;
                    }
                }
                b'^' => subpattern.push(Node::At(At::Beginning)),
                b'$' => subpattern.push(Node::At(At::End)),
                _ => subpattern.push(Node::Literal(this.ch)),
            }
        }

        // Unpack non-capturing groups.
        let mut unpacked = Vec::with_capacity(subpattern.len());
        for node in subpattern {
            match node {
                Node::Subpattern {
                    group: None,
                    add_flags: 0,
                    del_flags: 0,
                    p,
                } => unpacked.extend(p.items),
                node => unpacked.push(node),
            }
        }
        Ok(Seq::new(unpacked))
    }

    /// `_parse_flags(source, state, char)`: `None` for global flags.
    fn parse_flags(&mut self, first: Tok) -> PResult<Option<(u32, u32)>> {
        let mut add_flags = 0;
        let mut del_flags = 0;
        let mut char = first;
        let flag_of = |tok: Tok| tok.plain().and_then(flag_bit);
        let is_alpha_tok = |tok: Tok| !tok.esc && is_alpha(tok.ch);
        if !char.is('-') {
            loop {
                let flag = flag_of(char).unwrap_or(0);
                if self.source.istext {
                    if char.is('L') {
                        return Err(self.source.error(
                            "bad inline flags: cannot use 'L' flag with a str pattern",
                            0,
                        ));
                    }
                } else if char.is('u') {
                    return Err(self.source.error(
                        "bad inline flags: cannot use 'u' flag with a bytes pattern",
                        0,
                    ));
                }
                add_flags |= flag;
                if flag & TYPE_FLAGS != 0 && add_flags & TYPE_FLAGS != flag {
                    return Err(self.source.error(
                        "bad inline flags: flags 'a', 'u' and 'L' are incompatible",
                        0,
                    ));
                }
                let Some(next) = self.source.get()? else {
                    return Err(self.source.error("missing -, : or )", 0));
                };
                char = next;
                if char.is(')') || char.is('-') || char.is(':') {
                    break;
                }
                if flag_of(char).is_none() {
                    let msg = if is_alpha_tok(char) {
                        "unknown flag"
                    } else {
                        "missing -, : or )"
                    };
                    return Err(self.source.error(msg, char.len()));
                }
            }
        }
        if char.is(')') {
            self.state.flags |= add_flags;
            return Ok(None);
        }
        if add_flags & GLOBAL_FLAGS != 0 {
            return Err(self
                .source
                .error("bad inline flags: cannot turn on global flag", 1));
        }
        if char.is('-') {
            let Some(next) = self.source.get()? else {
                return Err(self.source.error("missing flag", 0));
            };
            char = next;
            if flag_of(char).is_none() {
                let msg = if is_alpha_tok(char) {
                    "unknown flag"
                } else {
                    "missing flag"
                };
                return Err(self.source.error(msg, char.len()));
            }
            loop {
                let flag = flag_of(char).unwrap_or(0);
                if flag & TYPE_FLAGS != 0 {
                    return Err(self.source.error(
                        "bad inline flags: cannot turn off flags 'a', 'u' and 'L'",
                        0,
                    ));
                }
                del_flags |= flag;
                let Some(next) = self.source.get()? else {
                    return Err(self.source.error("missing :", 0));
                };
                char = next;
                if char.is(':') {
                    break;
                }
                if flag_of(char).is_none() {
                    let msg = if is_alpha_tok(char) {
                        "unknown flag"
                    } else {
                        "missing :"
                    };
                    return Err(self.source.error(msg, char.len()));
                }
            }
        }
        if del_flags & GLOBAL_FLAGS != 0 {
            return Err(self
                .source
                .error("bad inline flags: cannot turn off global flag", 1));
        }
        if add_flags & del_flags != 0 {
            return Err(self
                .source
                .error("bad inline flags: flag turned on and off", 1));
        }
        Ok(Some((add_flags, del_flags)))
    }
}

fn class_item(code: ClassCode) -> SetItem {
    match code {
        ClassCode::Literal(c) => SetItem::Literal(c),
        ClassCode::Category(cat) => SetItem::Category(cat),
    }
}

/// `FLAGS`.
fn flag_bit(ch: u32) -> Option<u32> {
    Some(match u8::try_from(ch).ok()? {
        b'i' => SRE_FLAG_IGNORECASE,
        b'L' => SRE_FLAG_LOCALE,
        b'm' => SRE_FLAG_MULTILINE,
        b's' => SRE_FLAG_DOTALL,
        b'x' => SRE_FLAG_VERBOSE,
        b'a' => SRE_FLAG_ASCII,
        b't' => SRE_FLAG_TEMPLATE,
        b'u' => SRE_FLAG_UNICODE,
        _ => return None,
    })
}

/// `_uniq(items)`.
fn uniq(items: Vec<SetItem>) -> Vec<SetItem> {
    let mut seen = indexmap::IndexSet::with_capacity(items.len());
    for item in items {
        seen.insert(item);
    }
    seen.into_iter().collect()
}

/// `fix_flags(src, flags)`.
pub(super) fn fix_flags(istext: bool, mut flags: u32) -> PResult<u32> {
    if istext {
        if flags & SRE_FLAG_LOCALE != 0 {
            return Err(ParseError::Value(
                "cannot use LOCALE flag with a str pattern".to_string(),
            ));
        }
        if flags & SRE_FLAG_ASCII == 0 {
            flags |= SRE_FLAG_UNICODE;
        } else if flags & SRE_FLAG_UNICODE != 0 {
            return Err(ParseError::Value(
                "ASCII and UNICODE flags are incompatible".to_string(),
            ));
        }
    } else {
        if flags & SRE_FLAG_UNICODE != 0 {
            return Err(ParseError::Value(
                "cannot use UNICODE flag with a bytes pattern".to_string(),
            ));
        }
        if flags & SRE_FLAG_LOCALE != 0 && flags & SRE_FLAG_ASCII != 0 {
            return Err(ParseError::Value(
                "ASCII and LOCALE flags are incompatible".to_string(),
            ));
        }
    }
    Ok(flags)
}

/// A parsed pattern: the tree and the parse state.
pub(super) struct Parsed {
    pub(super) seq: Seq,
    pub(super) state: State,
}

/// `parse(str, flags)`: `pattern` holds the code points of a `str` pattern
/// (`istext`) or the bytes of a `bytes` pattern.
pub(super) fn parse(
    pattern: &[u32],
    istext: bool,
    flags: u32,
    host: &mut dyn Host,
    max_nesting: usize,
    warnings: &mut Vec<(WarningKind, String)>,
) -> PResult<Parsed> {
    let source = Tokenizer::new(pattern, istext)?;
    let mut parser = Parser {
        source,
        state: State::new(flags),
        host,
        max_nesting,
    };
    let result = parser.run(istext, flags);
    // Warnings are issued even when the parse fails after them.
    warnings.append(&mut parser.state.warnings);
    result.map(|seq| Parsed {
        seq,
        state: parser.state,
    })
}

impl Parser<'_, '_> {
    /// The body of `parse(str, flags)`.
    fn run(&mut self, istext: bool, flags: u32) -> PResult<Seq> {
        let seq = self.parse_sub(flags & SRE_FLAG_VERBOSE != 0, 0)?;
        self.state.flags = fix_flags(istext, self.state.flags)?;

        if self.source.next.is_some() {
            return Err(self.source.error("unbalanced parenthesis", 0));
        }

        let groups = u64::from(self.state.groups());
        for (&g, &pos) in &self.state.grouprefpos {
            if g >= groups {
                return Err(ParseError::Re {
                    msg: format!("invalid group reference {g}"),
                    pos: Some(pos),
                });
            }
        }
        Ok(seq)
    }
}

/// Compute and cache the width of every subpattern of `seq` against
/// `groupwidths` (the group table of the parse that produced it).
pub(super) fn prime_widths(seq: &Seq, groupwidths: &[Option<Width>]) {
    seq.width(groupwidths);
    deep(|| prime_children(seq, groupwidths));
}

fn prime_children(seq: &Seq, groupwidths: &[Option<Width>]) {
    for node in &seq.items {
        match node {
            Node::Branch(items) => {
                for item in items {
                    prime_widths(item, groupwidths);
                }
            }
            Node::Subpattern { p, .. } | Node::Atomic(p) | Node::Assert { p, .. } => {
                prime_widths(p, groupwidths);
            }
            Node::Repeat { body, .. } => prime_widths(body, groupwidths),
            Node::GroupRefExists { yes, no, .. } => {
                prime_widths(yes, groupwidths);
                if let Some(no) = no {
                    prime_widths(no, groupwidths);
                }
            }
            _ => {}
        }
    }
}

/// One piece of a parsed replacement template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TemplatePart {
    /// Literal text, as code points (`str`) or byte values (`bytes`).
    Literal(Vec<u32>),
    Group(usize),
}

/// What `parse_template` raises besides `re.error`.
#[derive(Debug)]
pub(super) enum TemplateError {
    Re {
        msg: String,
        pos: Option<usize>,
    },
    /// `IndexError(msg)`.
    Index(String),
}

/// `parse_template(source, pattern)`: the literals and group references of a
/// replacement string, literals and groups alternating as in CPython's list.
pub(super) fn parse_template(
    source: &[u32],
    istext: bool,
    groups: usize,
    groupindex: &IndexMap<String, u32>,
    host: &mut dyn Host,
) -> Result<Vec<TemplatePart>, TemplateError> {
    let convert = |err: ParseError| match err {
        ParseError::Re { msg, pos } => TemplateError::Re { msg, pos },
        ParseError::Overflow(msg) | ParseError::Value(msg) => TemplateError::Re { msg, pos: None },
        ParseError::Recursion => TemplateError::Re {
            msg: "maximum recursion depth exceeded".to_string(),
            pos: None,
        },
    };
    let mut s = Tokenizer::new(source, istext).map_err(convert)?;
    let mut result: Vec<TemplatePart> = Vec::new();
    let mut literal: Vec<u32> = Vec::new();
    // Until the end of the replacement string.
    while let Some(this) = s.get().map_err(convert)? {
        if !this.esc {
            literal.push(this.ch);
            continue;
        }
        let c = this.ch;
        let mut addgroup = |s: &Tokenizer<'_>,
                            literal: &mut Vec<u32>,
                            index: u64,
                            pos: usize|
         -> Result<(), TemplateError> {
            if index > groups as u64 {
                return Err(convert(
                    s.error(format!("invalid group reference {index}"), pos),
                ));
            }
            result.push(TemplatePart::Literal(std::mem::take(literal)));
            result.push(TemplatePart::Group(index as usize));
            Ok(())
        };
        if c == b'g' as u32 {
            if !s.eat('<').map_err(convert)? {
                return Err(convert(s.error("missing <", 0)));
            }
            let name = s.getuntil('>', "group name").map_err(convert)?;
            let is_number = name.iter().all(|&ch| is_digit(ch));
            let index: u64;
            if !is_number {
                s.checkgroupname(host, &name, 1).map_err(convert)?;
                let text = cps_to_string(&name);
                match groupindex.get(&text) {
                    Some(&gid) => index = u64::from(gid),
                    None => {
                        return Err(TemplateError::Index(format!(
                            "unknown group name {}",
                            host.repr(&text)
                        )));
                    }
                }
            } else {
                index = parse_decimal(&name);
                if index >= MAXGROUPS {
                    return Err(convert(
                        s.error(format!("invalid group reference {index}"), name.len() + 1),
                    ));
                }
            }
            addgroup(&s, &mut literal, index, name.len() + 1)?;
        } else if c == b'0' as u32 {
            let mut digits = vec![c];
            if tok_is_octdigit(s.next) {
                digits.push(s.get().map_err(convert)?.map_or(0, |t| t.ch));
                if tok_is_octdigit(s.next) {
                    digits.push(s.get().map_err(convert)?.map_or(0, |t| t.ch));
                }
            }
            literal.push(parse_radix(&digits, 8) & 0xff);
        } else if is_digit(c) {
            let mut digits = vec![c];
            let mut isoctal = false;
            if tok_is_digit(s.next) {
                let second = s.get().map_err(convert)?.map_or(0, |t| t.ch);
                digits.push(second);
                if is_octdigit(c) && is_octdigit(second) && tok_is_octdigit(s.next) {
                    let third = s.get().map_err(convert)?.map_or(0, |t| t.ch);
                    digits.push(third);
                    isoctal = true;
                    let value = parse_radix(&digits, 8);
                    if value > 0o377 {
                        let text = format!("\\{}", cps_to_string(&digits));
                        return Err(convert(s.error(
                            format!("octal escape value {text} outside of range 0-0o377"),
                            text.chars().count(),
                        )));
                    }
                    literal.push(value);
                }
            }
            if !isoctal {
                let index = parse_decimal(&digits);
                addgroup(&s, &mut literal, index, digits.len())?;
            }
        } else {
            match simple_escape(c) {
                Some(code) => literal.push(code),
                None => {
                    if is_ascii_letter(c) {
                        return Err(convert(
                            s.error(format!("bad escape {}", this.text()), this.len()),
                        ));
                    }
                    literal.push(b'\\' as u32);
                    literal.push(c);
                }
            }
        }
    }
    result.push(TemplatePart::Literal(literal));
    Ok(result)
}
