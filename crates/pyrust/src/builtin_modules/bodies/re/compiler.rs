//! Regular-expression compiler: turns the parser's intermediate form into
//! the instruction program the matcher in `vm` runs.
//!
//! The lowering follows CPython 3.12.3's `Lib/re/_compiler.py` decision for
//! decision (which literal / set / group-reference opcode a flag combination
//! selects, how `_optimize_charset` folds case into a set, when a repeat is a
//! single-character `REPEAT_ONE`), so the program matches exactly what `_sre`
//! would match for the same pattern.

use super::parser::{
    At, Cat, MAXREPEAT, Node, RepeatKind, SRE_FLAG_DOTALL, SRE_FLAG_IGNORECASE, SRE_FLAG_LOCALE,
    SRE_FLAG_MULTILINE, SRE_FLAG_TEMPLATE, SRE_FLAG_UNICODE, Seq, SetItem, TYPE_FLAGS, Width,
};
use super::unicode;

/// `MAXCODE` for 4-byte code units.
const MAXCODE: u128 = 0xFFFF_FFFF;

/// How a set or a group reference folds case.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Fold {
    /// No folding (`IN`, `GROUPREF`).
    None,
    /// `sre_lower_ascii` (`IN_IGNORE`, `GROUPREF_IGNORE`).
    Ascii,
    /// `sre_lower_unicode` (`IN_UNI_IGNORE`, `GROUPREF_UNI_IGNORE`).
    Unicode,
    /// The current locale (`IN_LOC_IGNORE`, `GROUPREF_LOC_IGNORE`).
    Locale,
}

/// A resolved `CATEGORY_*` code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Category {
    Digit,
    Space,
    Word,
    UniDigit,
    UniSpace,
    UniWord,
    LocWord,
}

/// One member of a compiled set that is not part of its range table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TailItem {
    Literal(u32),
    Range(u32, u32),
    /// `RANGE_UNI_IGNORE`: also matches when the uppercase is in the range.
    RangeUniIgnore(u32, u32),
    Category {
        cat: Category,
        negate: bool,
    },
}

impl Category {
    #[inline]
    fn matches(self, ch: u32) -> bool {
        match self {
            Category::Digit => unicode::is_ascii_digit(ch),
            Category::Space => unicode::is_ascii_space(ch),
            Category::Word => unicode::is_ascii_word(ch),
            Category::UniDigit => unicode::is_uni_digit(ch),
            Category::UniSpace => unicode::is_uni_space(ch),
            Category::UniWord => unicode::is_uni_word(ch),
            Category::LocWord => unicode::is_loc_word(ch),
        }
    }
}

/// A compiled character set (`IN ... FAILURE`).
#[derive(Clone, Debug)]
pub(super) struct CharSet {
    fold: Fold,
    negate: bool,
    /// Sorted, non-overlapping code point ranges (the `CHARSET` / `BIGCHARSET`
    /// part of `_optimize_charset`).
    ranges: Vec<(u32, u32)>,
    tail: Vec<TailItem>,
    /// The final answer for every code point below 256.
    bitmap: [u64; 4],
}

impl CharSet {
    fn new(fold: Fold, negate: bool, mut ranges: Vec<(u32, u32)>, tail: Vec<TailItem>) -> Self {
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (lo, hi) in ranges {
            match merged.last_mut() {
                Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        let mut set = CharSet {
            fold,
            negate,
            ranges: merged,
            tail,
            bitmap: [0; 4],
        };
        for ch in 0..256u32 {
            if set.eval(ch) {
                set.bitmap[(ch >> 6) as usize] |= 1 << (ch & 63);
            }
        }
        set
    }

    /// `SRE(charset)`: membership of an already folded character.
    fn raw(&self, ch: u32) -> bool {
        let in_ranges = self
            .ranges
            .binary_search_by(|&(lo, hi)| {
                if ch < lo {
                    std::cmp::Ordering::Greater
                } else if ch > hi {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok();
        let found = in_ranges
            || self.tail.iter().any(|item| match *item {
                TailItem::Literal(c) => ch == c,
                TailItem::Range(lo, hi) => lo <= ch && ch <= hi,
                TailItem::RangeUniIgnore(lo, hi) => {
                    if lo <= ch && ch <= hi {
                        true
                    } else {
                        let upper = unicode::upper_unicode(ch);
                        lo <= upper && upper <= hi
                    }
                }
                TailItem::Category { cat, negate } => cat.matches(ch) != negate,
            });
        found != self.negate
    }

    fn eval(&self, ch: u32) -> bool {
        match self.fold {
            Fold::None => self.raw(ch),
            Fold::Ascii => self.raw(unicode::lower_ascii(ch)),
            Fold::Unicode => self.raw(unicode::lower_unicode(ch)),
            Fold::Locale => {
                let lo = unicode::lower_locale(ch);
                if self.raw(lo) {
                    return true;
                }
                let up = unicode::upper_locale(ch);
                up != lo && self.raw(up)
            }
        }
    }

    /// Membership of a character below 256.
    #[inline]
    pub(super) fn contains_byte(&self, unit: u8) -> bool {
        self.bitmap[(unit >> 6) as usize] & (1 << (unit & 63)) != 0
    }

    #[inline]
    pub(super) fn contains(&self, ch: u32) -> bool {
        if ch < 256 {
            self.bitmap[(ch >> 6) as usize] & (1 << (ch & 63)) != 0
        } else {
            self.eval(ch)
        }
    }

    /// Whether a code point of 256 or more can be a member.
    fn may_match_high(&self) -> bool {
        self.negate
            || matches!(self.fold, Fold::Unicode)
            || !self.tail.is_empty()
            || self.ranges.last().is_some_and(|&(_, hi)| hi >= 256)
    }
}

/// A single-character matcher.
#[derive(Clone, Copy, Debug)]
pub(super) enum Matcher {
    Lit(u32),
    NotLit(u32),
    /// `LITERAL_IGNORE`: `sre_lower_ascii(ch) == lo`.
    LitIgnore(u32),
    NotLitIgnore(u32),
    /// `LITERAL_UNI_IGNORE`: `sre_lower_unicode(ch) == lo`.
    LitUniIgnore(u32),
    NotLitUniIgnore(u32),
    /// `LITERAL_LOC_IGNORE`.
    LitLocIgnore(u32),
    NotLitLocIgnore(u32),
    /// `ANY`: anything but a newline.
    Any,
    AnyAll,
    /// An index into [`Program::sets`].
    Set(u32),
}

fn char_loc_ignore(pat: u32, ch: u32) -> bool {
    ch == pat || unicode::lower_locale(ch) == pat || unicode::upper_locale(ch) == pat
}

impl Matcher {
    #[inline]
    pub(super) fn matches(self, sets: &[CharSet], ch: u32) -> bool {
        match self {
            Matcher::Lit(c) => ch == c,
            Matcher::NotLit(c) => ch != c,
            Matcher::LitIgnore(lo) => unicode::lower_ascii(ch) == lo,
            Matcher::NotLitIgnore(lo) => unicode::lower_ascii(ch) != lo,
            Matcher::LitUniIgnore(lo) => unicode::lower_unicode(ch) == lo,
            Matcher::NotLitUniIgnore(lo) => unicode::lower_unicode(ch) != lo,
            Matcher::LitLocIgnore(c) => char_loc_ignore(c, ch),
            Matcher::NotLitLocIgnore(c) => !char_loc_ignore(c, ch),
            Matcher::Any => ch != b'\n' as u32,
            Matcher::AnyAll => true,
            Matcher::Set(index) => sets[index as usize].contains(ch),
        }
    }
}

/// A resolved `AT_*` code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AtCode {
    Beginning,
    BeginningLine,
    BeginningString,
    Boundary,
    NonBoundary,
    End,
    EndLine,
    EndString,
    LocBoundary,
    LocNonBoundary,
    UniBoundary,
    UniNonBoundary,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Inst {
    Char(Matcher),
    At(AtCode),
    /// Continue with the next instruction; on failure resume at the target.
    Split(u32),
    /// The last alternative of a `BRANCH` follows.
    LastAlt,
    Jmp(u32),
    /// `MARK`: record the current position in a slot.
    Save(u32),
    /// `REPEAT_ONE` / `MIN_REPEAT_ONE` / `POSSESSIVE_REPEAT_ONE`.
    RepeatOne {
        m: Matcher,
        min: u32,
        max: u32,
        kind: RepeatKind,
    },
    /// `REPEAT`: reset the repeat context and go to its `*_UNTIL`.
    RepStart {
        id: u32,
        until: u32,
    },
    MaxUntil {
        id: u32,
        min: u32,
        max: u32,
        body: u32,
    },
    MinUntil {
        id: u32,
        min: u32,
        max: u32,
        body: u32,
    },
    /// `POSSESSIVE_REPEAT`; `end` is the instruction after its `PossEnd`.
    PossStart {
        id: u32,
        min: u32,
        max: u32,
        end: u32,
    },
    PossEnd {
        start: u32,
    },
    AtomicStart,
    AtomicEnd,
    /// `ASSERT` / `ASSERT_NOT`; `back` is the look-behind width.
    AssertStart {
        back: u32,
        negate: bool,
        end: u32,
    },
    AssertEnd {
        negate: bool,
    },
    Ref {
        group: u32,
        fold: Fold,
    },
    /// `GROUPREF_EXISTS`: fall through when the group matched.
    CondRef {
        group: u32,
        no: u32,
    },
    Match,
}

/// The characters a match can start with.
#[derive(Clone, Debug)]
pub(super) struct FirstSet {
    bitmap: [u64; 4],
    /// Whether a code point of 256 or more can start a match.
    high: bool,
}

impl FirstSet {
    fn empty() -> Self {
        FirstSet {
            bitmap: [0; 4],
            high: false,
        }
    }

    fn union(&mut self, other: &FirstSet) {
        for (a, b) in self.bitmap.iter_mut().zip(other.bitmap) {
            *a |= b;
        }
        self.high |= other.high;
    }

    #[inline]
    pub(super) fn test(&self, ch: u32) -> bool {
        if ch < 256 {
            self.bitmap[(ch >> 6) as usize] & (1 << (ch & 63)) != 0
        } else {
            self.high
        }
    }
}

/// A compiled pattern.
#[derive(Debug)]
pub(crate) struct Program {
    pub(super) insts: Vec<Inst>,
    pub(super) sets: Vec<CharSet>,
    /// Number of mark slots (two per group the program can set).
    pub(super) nslots: usize,
    pub(super) nreps: usize,
    /// Leading case-sensitive literals every match starts with.
    pub(super) prefix: Vec<u32>,
    /// `prefix` with one byte per character (`bytes` and ASCII `str`
    /// subjects); `None` when a character does not fit a byte.
    pub(super) prefix_narrow: Option<Vec<u8>>,
    /// `prefix` in UTF-8 (non-ASCII `str` subjects); `None` when it holds a
    /// lone surrogate.
    pub(super) prefix_utf8: Option<Vec<u8>>,
    /// The whole pattern is `prefix` and nothing else.
    pub(super) literal_only: bool,
    pub(super) first: Option<FirstSet>,
    /// A lower bound on the number of characters a match consumes.
    pub(super) min_width: usize,
}

/// `error(msg)` raised by the compiler (no pattern, no position).
#[derive(Debug)]
pub(crate) struct CompileError(pub(crate) String);

type CResult<T> = Result<T, CompileError>;

/// `_combine_flags(flags, add_flags, del_flags)`.
fn combine_flags(mut flags: u32, add_flags: u32, del_flags: u32) -> u32 {
    if add_flags & TYPE_FLAGS != 0 {
        flags &= !TYPE_FLAGS;
    }
    (flags | add_flags) & !del_flags
}

struct Compiler<'a> {
    insts: Vec<Inst>,
    sets: Vec<CharSet>,
    nreps: u32,
    max_slot: Option<u32>,
    groupwidths: &'a [Option<Width>],
}

/// The case-folding functions `_compile` selects for a flag combination.
#[derive(Clone, Copy)]
struct Casing {
    iscased: fn(u32) -> bool,
    tolower: fn(u32) -> u32,
    /// `fixes = _EXTRA_CASES` (Unicode mode only).
    fixes: bool,
}

fn casing(flags: u32) -> Option<Casing> {
    if flags & SRE_FLAG_IGNORECASE == 0 || flags & SRE_FLAG_LOCALE != 0 {
        return None;
    }
    Some(if flags & SRE_FLAG_UNICODE != 0 {
        Casing {
            iscased: unicode::unicode_iscased,
            tolower: unicode::lower_unicode,
            fixes: true,
        }
    } else {
        Casing {
            iscased: unicode::ascii_iscased,
            tolower: unicode::lower_ascii,
            fixes: false,
        }
    })
}

fn category(cat: Cat, flags: u32) -> TailItem {
    let (base, negate) = match cat {
        Cat::Digit => (Category::Digit, false),
        Cat::NotDigit => (Category::Digit, true),
        Cat::Space => (Category::Space, false),
        Cat::NotSpace => (Category::Space, true),
        Cat::Word => (Category::Word, false),
        Cat::NotWord => (Category::Word, true),
    };
    let cat = if flags & SRE_FLAG_LOCALE != 0 {
        // CH_LOCALE
        match base {
            Category::Word => Category::LocWord,
            other => other,
        }
    } else if flags & SRE_FLAG_UNICODE != 0 {
        // CH_UNICODE
        match base {
            Category::Digit => Category::UniDigit,
            Category::Space => Category::UniSpace,
            _ => Category::UniWord,
        }
    } else {
        base
    };
    TailItem::Category { cat, negate }
}

impl Compiler<'_> {
    fn emit(&mut self, inst: Inst) -> u32 {
        self.insts.push(inst);
        (self.insts.len() - 1) as u32
    }

    fn here(&self) -> u32 {
        self.insts.len() as u32
    }

    fn add_set(&mut self, set: CharSet) -> Matcher {
        self.sets.push(set);
        Matcher::Set((self.sets.len() - 1) as u32)
    }

    /// The `LITERAL` / `NOT_LITERAL` arm of `_compile`.
    fn literal(&mut self, negate: bool, av: u32, flags: u32) -> Matcher {
        let pick = |plain: Matcher, negated: Matcher| if negate { negated } else { plain };
        if flags & SRE_FLAG_IGNORECASE == 0 {
            return pick(Matcher::Lit(av), Matcher::NotLit(av));
        }
        if flags & SRE_FLAG_LOCALE != 0 {
            return pick(Matcher::LitLocIgnore(av), Matcher::NotLitLocIgnore(av));
        }
        let Some(casing) = casing(flags) else {
            return pick(Matcher::Lit(av), Matcher::NotLit(av));
        };
        if !(casing.iscased)(av) {
            return pick(Matcher::Lit(av), Matcher::NotLit(av));
        }
        let lo = (casing.tolower)(av);
        if !casing.fixes {
            return pick(Matcher::LitIgnore(lo), Matcher::NotLitIgnore(lo));
        }
        let extra = unicode::extra_cases(lo);
        if extra.is_empty() {
            return pick(Matcher::LitUniIgnore(lo), Matcher::NotLitUniIgnore(lo));
        }
        let mut tail = vec![TailItem::Literal(lo)];
        tail.extend(extra.iter().map(|&k| TailItem::Literal(k)));
        self.add_set(CharSet::new(Fold::Unicode, negate, Vec::new(), tail))
    }

    /// The `IN` arm of `_compile` with `_optimize_charset`.
    fn charset(&mut self, av: &[SetItem], flags: u32) -> Matcher {
        let casing = casing(flags);
        let mut negate = false;
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut tail: Vec<TailItem> = Vec::new();
        let mut hascased = false;
        for item in av {
            match *item {
                SetItem::Negate => negate = true,
                SetItem::Literal(av) => match casing {
                    Some(casing) => {
                        let lo = (casing.tolower)(av);
                        if lo >= 0x10000 {
                            hascased = true;
                            tail.push(TailItem::Literal(av));
                            continue;
                        }
                        ranges.push((lo, lo));
                        if casing.fixes {
                            ranges.extend(unicode::extra_cases(lo).iter().map(|&k| (k, k)));
                        }
                        if !hascased && (casing.iscased)(av) {
                            hascased = true;
                        }
                    }
                    None => {
                        if av >= 0x10000 {
                            tail.push(TailItem::Literal(av));
                        } else {
                            ranges.push((av, av));
                        }
                    }
                },
                SetItem::Range(lo, hi) => match casing {
                    Some(casing) => {
                        for i in lo..=hi.min(0xFFFF) {
                            let folded = (casing.tolower)(i);
                            ranges.push((folded, folded));
                            if casing.fixes {
                                ranges.extend(unicode::extra_cases(folded).iter().map(|&k| (k, k)));
                            }
                        }
                        if hi >= 0x10000 {
                            hascased = true;
                            tail.push(TailItem::RangeUniIgnore(lo, hi));
                        } else if !hascased {
                            hascased = (lo..=hi).any(casing.iscased);
                        }
                    }
                    None => {
                        if lo < 0x10000 {
                            ranges.push((lo, hi.min(0xFFFF)));
                        }
                        if hi >= 0x10000 {
                            tail.push(TailItem::Range(lo, hi));
                        }
                    }
                },
                SetItem::Category(cat) => tail.push(category(cat, flags)),
            }
        }
        let fold = if flags & SRE_FLAG_IGNORECASE != 0 && flags & SRE_FLAG_LOCALE != 0 {
            Fold::Locale
        } else if !hascased {
            Fold::None
        } else if casing.is_some_and(|c| c.fixes) {
            Fold::Unicode
        } else {
            Fold::Ascii
        };
        self.add_set(CharSet::new(fold, negate, ranges, tail))
    }

    /// The matcher of a single-character node (`_UNIT_CODES`).
    fn unit(&mut self, node: &Node, flags: u32) -> Option<Matcher> {
        Some(match node {
            Node::Literal(av) => self.literal(false, *av, flags),
            Node::NotLiteral(av) => self.literal(true, *av, flags),
            Node::In(av) => self.charset(av, flags),
            Node::Any => {
                if flags & SRE_FLAG_DOTALL != 0 {
                    Matcher::AnyAll
                } else {
                    Matcher::Any
                }
            }
            _ => return None,
        })
    }

    /// `_simple(p)`: the flags its single unit is compiled with.
    fn simple(p: &Seq, flags: u32) -> Option<(&Node, u32)> {
        let [node] = p.items.as_slice() else {
            return None;
        };
        match node {
            Node::Subpattern {
                group: None,
                add_flags,
                del_flags,
                p,
            } => Self::simple(p, combine_flags(flags, *add_flags, *del_flags)),
            Node::Literal(_) | Node::NotLiteral(_) | Node::Any | Node::In(_) => Some((node, flags)),
            _ => None,
        }
    }

    fn fold_of(flags: u32) -> Fold {
        if flags & SRE_FLAG_IGNORECASE == 0 {
            Fold::None
        } else if flags & SRE_FLAG_LOCALE != 0 {
            Fold::Locale
        } else if flags & SRE_FLAG_UNICODE == 0 {
            Fold::Ascii
        } else {
            Fold::Unicode
        }
    }

    fn at(av: At, flags: u32) -> AtCode {
        let multiline = flags & SRE_FLAG_MULTILINE != 0;
        match av {
            At::Beginning if multiline => AtCode::BeginningLine,
            At::Beginning => AtCode::Beginning,
            At::End if multiline => AtCode::EndLine,
            At::End => AtCode::End,
            At::BeginningString => AtCode::BeginningString,
            At::EndString => AtCode::EndString,
            At::Boundary => {
                if flags & SRE_FLAG_LOCALE != 0 {
                    AtCode::LocBoundary
                } else if flags & SRE_FLAG_UNICODE != 0 {
                    AtCode::UniBoundary
                } else {
                    AtCode::Boundary
                }
            }
            At::NonBoundary => {
                if flags & SRE_FLAG_LOCALE != 0 {
                    AtCode::LocNonBoundary
                } else if flags & SRE_FLAG_UNICODE != 0 {
                    AtCode::UniNonBoundary
                } else {
                    AtCode::NonBoundary
                }
            }
        }
    }

    fn note_slot(&mut self, slot: u32) {
        self.max_slot = Some(self.max_slot.map_or(slot, |m| m.max(slot)));
    }

    fn patch(&mut self, at: u32, target: u32) {
        match &mut self.insts[at as usize] {
            Inst::Split(t) | Inst::Jmp(t) => *t = target,
            Inst::RepStart { until, .. } => *until = target,
            Inst::PossStart { end, .. } | Inst::AssertStart { end, .. } => *end = target,
            Inst::CondRef { no, .. } => *no = target,
            _ => {}
        }
    }

    /// `_compile(code, pattern, flags)`.
    fn compile(&mut self, pattern: &Seq, flags: u32) -> CResult<()> {
        super::parser::deep(|| self.compile_items(pattern, flags))
    }

    fn compile_items(&mut self, pattern: &Seq, flags: u32) -> CResult<()> {
        for node in &pattern.items {
            match node {
                Node::Literal(_) | Node::NotLiteral(_) | Node::In(_) | Node::Any => {
                    if let Some(m) = self.unit(node, flags) {
                        self.emit(Inst::Char(m));
                    }
                }
                Node::Repeat {
                    kind,
                    min,
                    max,
                    body,
                } => {
                    if flags & SRE_FLAG_TEMPLATE != 0 {
                        return Err(CompileError(format!(
                            "internal: unsupported template operator {}",
                            kind.op_name()
                        )));
                    }
                    if let Some((unit, unit_flags)) = Self::simple(body, flags) {
                        if let Some(m) = self.unit(unit, unit_flags) {
                            self.emit(Inst::RepeatOne {
                                m,
                                min: *min,
                                max: *max,
                                kind: *kind,
                            });
                        }
                        continue;
                    }
                    let id = self.nreps;
                    self.nreps += 1;
                    match kind {
                        RepeatKind::Possessive => {
                            let start = self.emit(Inst::PossStart {
                                id,
                                min: *min,
                                max: *max,
                                end: 0,
                            });
                            self.compile(body, flags)?;
                            self.emit(Inst::PossEnd { start });
                            let end = self.here();
                            self.patch(start, end);
                        }
                        RepeatKind::Max | RepeatKind::Min => {
                            let start = self.emit(Inst::RepStart { id, until: 0 });
                            let body_pc = self.here();
                            self.compile(body, flags)?;
                            let until = self.here();
                            self.patch(start, until);
                            self.emit(if *kind == RepeatKind::Max {
                                Inst::MaxUntil {
                                    id,
                                    min: *min,
                                    max: *max,
                                    body: body_pc,
                                }
                            } else {
                                Inst::MinUntil {
                                    id,
                                    min: *min,
                                    max: *max,
                                    body: body_pc,
                                }
                            });
                        }
                    }
                }
                Node::Subpattern {
                    group,
                    add_flags,
                    del_flags,
                    p,
                } => {
                    // `if group:` — a missing group emits no marks.
                    let slot = group.filter(|g| *g != 0).map(|g| (g - 1) * 2);
                    if let Some(slot) = slot {
                        self.note_slot(slot + 1);
                        self.emit(Inst::Save(slot));
                    }
                    self.compile(p, combine_flags(flags, *add_flags, *del_flags))?;
                    if let Some(slot) = slot {
                        self.emit(Inst::Save(slot + 1));
                    }
                }
                Node::Atomic(p) => {
                    self.emit(Inst::AtomicStart);
                    self.compile(p, flags)?;
                    self.emit(Inst::AtomicEnd);
                }
                Node::Assert { behind, negate, p } => {
                    let back = if *behind {
                        let (lo, hi) = p.width(self.groupwidths);
                        if lo > MAXCODE {
                            return Err(CompileError("looks too much behind".to_string()));
                        }
                        if lo != hi {
                            return Err(CompileError(
                                "look-behind requires fixed-width pattern".to_string(),
                            ));
                        }
                        lo as u32
                    } else {
                        0
                    };
                    let start = self.emit(Inst::AssertStart {
                        back,
                        negate: *negate,
                        end: 0,
                    });
                    self.compile(p, flags)?;
                    self.emit(Inst::AssertEnd { negate: *negate });
                    let end = self.here();
                    self.patch(start, end);
                }
                Node::At(av) => {
                    self.emit(Inst::At(Self::at(*av, flags)));
                }
                Node::Branch(items) => {
                    let mut jumps = Vec::with_capacity(items.len());
                    let last = items.len().saturating_sub(1);
                    for (i, item) in items.iter().enumerate() {
                        let split = (i != last).then(|| self.emit(Inst::Split(0)));
                        if i == last {
                            self.emit(Inst::LastAlt);
                        }
                        self.compile(item, flags)?;
                        if i != last {
                            jumps.push(self.emit(Inst::Jmp(0)));
                        }
                        if let Some(split) = split {
                            let next = self.here();
                            self.patch(split, next);
                        }
                    }
                    let end = self.here();
                    for jump in jumps {
                        self.patch(jump, end);
                    }
                }
                Node::GroupRef(group) => {
                    self.emit(Inst::Ref {
                        group: group.saturating_sub(1),
                        fold: Self::fold_of(flags),
                    });
                }
                Node::GroupRefExists { group, yes, no } => {
                    let cond = self.emit(Inst::CondRef {
                        group: group.saturating_sub(1),
                        no: 0,
                    });
                    self.compile(yes, flags)?;
                    match no {
                        Some(no) => {
                            let jump = self.emit(Inst::Jmp(0));
                            let no_pc = self.here();
                            self.patch(cond, no_pc);
                            self.compile(no, flags)?;
                            let end = self.here();
                            self.patch(jump, end);
                        }
                        None => {
                            let end = self.here();
                            self.patch(cond, end);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn matcher_first(&self, m: Matcher) -> FirstSet {
        let mut first = FirstSet::empty();
        for ch in 0..256u32 {
            if m.matches(&self.sets, ch) {
                first.bitmap[(ch >> 6) as usize] |= 1 << (ch & 63);
            }
        }
        first.high = match m {
            Matcher::Lit(c) | Matcher::LitIgnore(c) | Matcher::LitLocIgnore(c) => c >= 256,
            Matcher::Set(index) => self.sets[index as usize].may_match_high(),
            _ => true,
        };
        first
    }

    /// The characters `items` can start with and whether it can match the
    /// empty string; `None` when that is not known.
    fn first(&mut self, items: &[Node], flags: u32) -> Option<(FirstSet, bool)> {
        super::parser::deep(|| self.first_of(items, flags))
    }

    fn first_of(&mut self, items: &[Node], flags: u32) -> Option<(FirstSet, bool)> {
        let mut acc = FirstSet::empty();
        for node in items {
            let (set, nullable) = match node {
                Node::Literal(_) | Node::NotLiteral(_) | Node::In(_) | Node::Any => {
                    let m = self.unit(node, flags)?;
                    (self.matcher_first(m), false)
                }
                Node::At(_) | Node::Assert { .. } => (FirstSet::empty(), true),
                Node::Subpattern {
                    add_flags,
                    del_flags,
                    p,
                    ..
                } => self.first(&p.items, combine_flags(flags, *add_flags, *del_flags))?,
                Node::Atomic(p) => self.first(&p.items, flags)?,
                Node::Branch(branches) => {
                    let mut set = FirstSet::empty();
                    let mut nullable = false;
                    for branch in branches {
                        let (s, n) = self.first(&branch.items, flags)?;
                        set.union(&s);
                        nullable |= n;
                    }
                    (set, nullable)
                }
                Node::Repeat { min, body, .. } => {
                    let (set, nullable) = self.first(&body.items, flags)?;
                    (set, nullable || *min == 0)
                }
                Node::GroupRefExists { yes, no, .. } => {
                    let (mut set, mut nullable) = self.first(&yes.items, flags)?;
                    match no {
                        Some(no) => {
                            let (s, n) = self.first(&no.items, flags)?;
                            set.union(&s);
                            nullable |= n;
                        }
                        None => nullable = true,
                    }
                    (set, nullable)
                }
                Node::GroupRef(_) => return None,
            };
            acc.union(&set);
            if !nullable {
                return Some((acc, false));
            }
        }
        Some((acc, true))
    }
}

/// Compile `pattern` (already parsed with final `flags`) for `groups`
/// capturing groups.
pub(crate) fn compile(
    pattern: &Seq,
    flags: u32,
    groups: u32,
    groupwidths: &[Option<Width>],
) -> CResult<Program> {
    let mut compiler = Compiler {
        insts: Vec::new(),
        sets: Vec::new(),
        nreps: 0,
        max_slot: None,
        groupwidths,
    };
    compiler.compile(pattern, flags)?;
    compiler.emit(Inst::Match);

    // Search acceleration (the role of `_compile_info`).
    let mut prefix = Vec::new();
    let mut literal_only = false;
    if flags & SRE_FLAG_IGNORECASE == 0 {
        let mut all = true;
        for node in &pattern.items {
            match node {
                Node::Literal(c) => prefix.push(*c),
                _ => {
                    all = false;
                    break;
                }
            }
        }
        literal_only = all && !prefix.is_empty();
    }
    // The set table must not grow from the analysis below: matchers built
    // for it index sets that are dropped again.
    let set_count = compiler.sets.len();
    let first = match compiler.first(&pattern.items, flags) {
        Some((set, false)) => Some(set),
        _ => None,
    };
    compiler.sets.truncate(set_count);

    let (min_width, _) = pattern.width(groupwidths);
    let nslots = (groups as usize * 2).max(compiler.max_slot.map_or(0, |m| m as usize + 1));
    let prefix_narrow = prefix
        .iter()
        .map(|&c| u8::try_from(c).ok())
        .collect::<Option<Vec<u8>>>();
    let prefix_utf8 = prefix
        .iter()
        .map(|&c| char::from_u32(c))
        .collect::<Option<String>>()
        .map(String::into_bytes);
    Ok(Program {
        insts: compiler.insts,
        sets: compiler.sets,
        nslots,
        nreps: compiler.nreps as usize,
        prefix,
        prefix_narrow,
        prefix_utf8,
        literal_only,
        first,
        min_width: usize::try_from(min_width.min(MAXCODE)).unwrap_or(usize::MAX),
    })
}

/// `MAXREPEAT` as the "no upper bound" marker of repeat instructions.
pub(super) const UNBOUNDED: u32 = MAXREPEAT;
