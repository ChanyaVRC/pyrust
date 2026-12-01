//! Backtracking matcher of the native `re` engine.
//!
//! The matcher reproduces the semantics of CPython 3.12.3's `_sre`
//! (`Modules/_sre/sre_lib.h`): leftmost alternative first, greedy / lazy /
//! possessive repeats with `_sre`'s zero-width-iteration rule, atomic groups
//! and assertions as sub-matches that are never re-entered, group references
//! and conditionals on the current marks, and the `match_all` /
//! `must_advance` conditions of `fullmatch` and of iteration.
//!
//! It runs iteratively over an explicit backtrack stack (no native recursion,
//! so the subject length never limits the nesting depth).  Backtracking
//! restores exactly what `_sre` restores: `lastmark` / `lastindex` at every
//! resume point, the marks themselves only where `_sre` pushes them
//! (`MARK_PUSH`), so a group that `_sre` leaves set after a failed
//! alternative is left set here too.
//!
//! Two subject encodings are supported behind [`Text`]: one byte per
//! character (`bytes` and ASCII `str`), and UTF-8 with positions in bytes
//! (non-ASCII `str`), so no subject is ever decoded up front.

use super::compiler::{AtCode, Fold, Inst, Matcher, Program, UNBOUNDED};
use super::parser::RepeatKind;
use super::unicode;

/// A subject string.  Positions are opaque offsets that only grow through
/// [`Text::next`] and shrink through [`Text::prev`].
pub(super) trait Text: Copy {
    fn len(&self) -> usize;
    /// The character at `pos` (`pos < len`) and the position after it.
    fn next(&self, pos: usize) -> (u32, usize);
    /// The character before `pos` (`pos > 0`) and its position.
    fn prev(&self, pos: usize) -> (u32, usize);
    /// The raw units of the subject.
    fn units(&self) -> &[u8];
    /// Whether every character is one unit.
    const FIXED: bool;
}

/// One byte per character: `bytes`-like subjects and ASCII `str`.
#[derive(Clone, Copy)]
pub(super) struct Bytes<'a>(pub(super) &'a [u8]);

impl Text for Bytes<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.0.len()
    }
    #[inline]
    fn next(&self, pos: usize) -> (u32, usize) {
        (u32::from(self.0[pos]), pos + 1)
    }
    #[inline]
    fn prev(&self, pos: usize) -> (u32, usize) {
        (u32::from(self.0[pos - 1]), pos - 1)
    }
    #[inline]
    fn units(&self) -> &[u8] {
        self.0
    }
    const FIXED: bool = true;
}

/// UTF-8 (with pyrust's CESU-8 lone surrogates): non-ASCII `str`.
#[derive(Clone, Copy)]
pub(super) struct Utf8<'a>(pub(super) &'a [u8]);

impl Text for Utf8<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.0.len()
    }
    #[inline]
    fn next(&self, pos: usize) -> (u32, usize) {
        let b = self.0;
        let b0 = b[pos];
        if b0 < 0x80 {
            return (u32::from(b0), pos + 1);
        }
        let cont = |i: usize| u32::from(b.get(pos + i).copied().unwrap_or(0) & 0x3F);
        if b0 < 0xE0 {
            (
                (u32::from(b0 & 0x1F) << 6) | cont(1),
                (pos + 2).min(b.len()),
            )
        } else if b0 < 0xF0 {
            (
                (u32::from(b0 & 0x0F) << 12) | (cont(1) << 6) | cont(2),
                (pos + 3).min(b.len()),
            )
        } else {
            (
                (u32::from(b0 & 0x07) << 18) | (cont(1) << 12) | (cont(2) << 6) | cont(3),
                (pos + 4).min(b.len()),
            )
        }
    }
    #[inline]
    fn prev(&self, pos: usize) -> (u32, usize) {
        let b = self.0;
        let mut start = pos - 1;
        while start > 0 && pos - start < 4 && b[start] & 0xC0 == 0x80 {
            start -= 1;
        }
        (self.next(start).0, start)
    }
    #[inline]
    fn units(&self) -> &[u8] {
        self.0
    }
    const FIXED: bool = false;
}

/// An unset mark.
pub(super) const NONE: usize = usize::MAX;

/// A repeat context (`SRE_REPEAT`): the iteration count, the position the
/// last iteration started at, and the enclosing repeat context.
#[derive(Clone, Copy)]
struct Rep {
    count: i64,
    last: usize,
    /// `prev`: the repeat context that was current when this one started,
    /// `-1` for none.
    prev: i32,
}

enum RepUndo {
    Rep(u32, Rep),
    Current(i32),
}

/// What a resume point restores when it is backtracked to: `_sre`'s
/// `LASTMARK_SAVE` (always) and `MARK_PUSH` (only where `_sre` pushes the
/// marks; elsewhere a mark set on the failed path stays written and is only
/// hidden by the restored `lastmark`).
#[derive(Clone, Copy)]
struct Snap {
    reps: u32,
    marks: u32,
    lastmark: i32,
    lastindex: i32,
    restore_marks: bool,
}

/// A point to resume from when the current path fails.
enum Frame {
    /// The next alternative of a `BRANCH`: resume at `pc` with `pos`.
    Alt { pc: u32, pos: usize, snap: Snap },
    /// A context without an alternative left that still restores what it
    /// saved before the failure moves on (`MARK_POP` on the way out).
    Restore { snap: Snap },
    /// A greedy single-character repeat that can give characters back.
    RepOne {
        pc: u32,
        min_pos: usize,
        cur: usize,
        snap: Snap,
    },
    /// A lazy single-character repeat that can take one more character.
    LazyOne {
        pc: u32,
        pos: usize,
        remaining: u32,
        snap: Snap,
    },
    /// A greedy general repeat whose extra iteration failed: on with the
    /// tail after the `MaxUntil` at `pc`.
    UntilTail { pc: u32, pos: usize, snap: Snap },
    /// A lazy general repeat whose tail failed: run its body once more when
    /// `more` iterations are allowed.
    LazyRep {
        pc: u32,
        pos: usize,
        count: i64,
        more: bool,
        snap: Snap,
    },
    /// The start of a sub-match whose failure is the failure of its caller
    /// (an atomic group, a required possessive iteration).
    Barrier,
    /// An optional possessive iteration: when it fails, continue at `tail`.
    PossAlt { tail: u32, pos: usize, snap: Snap },
    /// An assertion: `pos` is where matching continues afterwards.
    Assert {
        negate: bool,
        end: u32,
        pos: usize,
        snap: Snap,
    },
}

/// Reusable matcher state: the marks of the last match and scratch stacks.
pub(super) struct Machine {
    /// `state->mark`: start and end position of every group, or [`NONE`].
    slots: Vec<usize>,
    /// `state->lastmark`: the highest valid index of `slots`, `-1` for none.
    lastmark: i32,
    /// `state->lastindex`, `-1` when no group closed.
    pub(super) lastindex: i32,
    reps: Vec<Rep>,
    /// `state->repeat`: the current repeat context, `-1` for none.
    current: i32,
    stack: Vec<Frame>,
    mark_trail: Vec<(u32, usize)>,
    rep_trail: Vec<RepUndo>,
}

impl Machine {
    pub(super) fn new(prog: &Program) -> Self {
        Machine {
            slots: vec![NONE; prog.nslots],
            lastmark: -1,
            lastindex: -1,
            reps: vec![
                Rep {
                    count: -1,
                    last: NONE,
                    prev: -1,
                };
                prog.nreps
            ],
            current: -1,
            stack: Vec::new(),
            mark_trail: Vec::new(),
            rep_trail: Vec::new(),
        }
    }

    /// Forget the previous match (`RESET_CAPTURE_GROUP`).
    #[inline]
    fn reset(&mut self) {
        self.lastmark = -1;
        self.lastindex = -1;
        self.current = -1;
        self.stack.clear();
        self.mark_trail.clear();
        self.rep_trail.clear();
    }

    /// `LASTMARK_SAVE`, plus `MARK_PUSH` when `restore_marks`.
    #[inline]
    fn snap(&self, restore_marks: bool) -> Snap {
        Snap {
            reps: self.rep_trail.len() as u32,
            marks: self.mark_trail.len() as u32,
            lastmark: self.lastmark,
            lastindex: self.lastindex,
            restore_marks,
        }
    }

    /// `LASTMARK_RESTORE`, plus `MARK_POP` when the snapshot pushed the
    /// marks.  Repeat contexts always return to their saved state.
    #[inline]
    fn restore(&mut self, snap: &Snap) {
        while self.rep_trail.len() > snap.reps as usize {
            match self.rep_trail.pop() {
                Some(RepUndo::Rep(id, old)) => self.reps[id as usize] = old,
                Some(RepUndo::Current(old)) => self.current = old,
                None => break,
            }
        }
        if snap.restore_marks {
            while self.mark_trail.len() > snap.marks as usize {
                match self.mark_trail.pop() {
                    Some((slot, old)) => self.slots[slot as usize] = old,
                    None => break,
                }
            }
        }
        self.lastmark = snap.lastmark;
        self.lastindex = snap.lastindex;
    }

    /// Whether a repeat context is current (`state->repeat != NULL`).
    #[inline]
    fn in_repeat(&self) -> bool {
        self.current >= 0
    }

    #[inline]
    fn set_rep(&mut self, id: u32, rep: Rep) {
        if !self.stack.is_empty() {
            self.rep_trail
                .push(RepUndo::Rep(id, self.reps[id as usize]));
        }
        self.reps[id as usize] = rep;
    }

    #[inline]
    fn set_current(&mut self, current: i32) {
        if self.current != current {
            if !self.stack.is_empty() {
                self.rep_trail.push(RepUndo::Current(self.current));
            }
            self.current = current;
        }
    }

    #[inline]
    fn write(&mut self, slot: usize, value: usize) {
        if !self.stack.is_empty() {
            self.mark_trail.push((slot as u32, self.slots[slot]));
        }
        self.slots[slot] = value;
    }

    /// `MARK`: record `pos` in a slot.  Raising `lastmark` by more than one
    /// clears the marks in between: they have not been encountered.
    #[inline]
    fn mark(&mut self, slot: u32, pos: usize) {
        if slot & 1 == 1 {
            self.lastindex = (slot / 2 + 1) as i32;
        }
        let index = slot as i32;
        if index > self.lastmark {
            for between in (self.lastmark + 1)..index {
                self.write(between as usize, NONE);
            }
            self.lastmark = index;
        }
        self.write(slot as usize, pos);
    }

    /// Discard every resume point of the innermost running sub-match and
    /// return its start frame.
    fn cut(&mut self) -> Option<Frame> {
        while let Some(frame) = self.stack.pop() {
            if matches!(
                frame,
                Frame::Barrier | Frame::PossAlt { .. } | Frame::Assert { .. }
            ) {
                return Some(frame);
            }
        }
        None
    }

    /// The two marks of group `index` (0-based) when both are valid: within
    /// `lastmark` and set.
    #[inline]
    pub(super) fn marks(&self, index: usize) -> Option<(usize, usize)> {
        let slot = index * 2;
        if slot as i32 >= self.lastmark {
            return None;
        }
        let start = *self.slots.get(slot)?;
        let end = *self.slots.get(slot + 1)?;
        (start != NONE && end != NONE).then_some((start, end))
    }

    /// The span of group `index` (0-based) when it has matched.
    #[inline]
    fn group(&self, index: u32) -> Option<(usize, usize)> {
        self.marks(index as usize)
            .filter(|(start, end)| end >= start)
    }
}

/// One search or match over a subject.
pub(super) struct Exec<'a, T: Text> {
    pub(super) prog: &'a Program,
    pub(super) text: T,
    /// `state->end`: the position matching stops at (`endpos`).
    pub(super) end: usize,
}

#[inline]
fn is_word(code: AtCode, ch: u32) -> bool {
    match code {
        AtCode::Boundary | AtCode::NonBoundary => unicode::is_ascii_word(ch),
        AtCode::LocBoundary | AtCode::LocNonBoundary => unicode::is_loc_word(ch),
        _ => unicode::is_uni_word(ch),
    }
}

#[inline]
fn fold(mode: Fold, ch: u32) -> u32 {
    match mode {
        Fold::None => ch,
        Fold::Ascii => unicode::lower_ascii(ch),
        Fold::Unicode => unicode::lower_unicode(ch),
        Fold::Locale => unicode::lower_locale(ch),
    }
}

impl<T: Text> Exec<'_, T> {
    /// `SRE(at)`.
    fn at(&self, code: AtCode, pos: usize) -> bool {
        let text = self.text;
        let end = self.end;
        match code {
            AtCode::Beginning | AtCode::BeginningString => pos == 0,
            AtCode::BeginningLine => pos == 0 || unicode::is_linebreak(text.prev(pos).0),
            AtCode::End => {
                pos == end
                    || (pos < end && {
                        let (ch, after) = text.next(pos);
                        after == end && unicode::is_linebreak(ch)
                    })
            }
            AtCode::EndLine => {
                pos == end || (pos < text.len() && unicode::is_linebreak(text.next(pos).0))
            }
            AtCode::EndString => pos == end,
            AtCode::Boundary
            | AtCode::LocBoundary
            | AtCode::UniBoundary
            | AtCode::NonBoundary
            | AtCode::LocNonBoundary
            | AtCode::UniNonBoundary => {
                if end == 0 {
                    return false;
                }
                let that = pos > 0 && is_word(code, text.prev(pos).0);
                let this = pos < end && is_word(code, text.next(pos).0);
                let boundary = matches!(
                    code,
                    AtCode::Boundary | AtCode::LocBoundary | AtCode::UniBoundary
                );
                (this != that) == boundary
            }
        }
    }

    /// `SRE(count)`: how many characters from `pos` on match `matcher`, at
    /// most `limit`.  Returns the count, the position after them, and the
    /// position after the first `min` of them.
    #[inline]
    fn count(&self, matcher: Matcher, pos: usize, limit: u32, min: u32) -> (u32, usize, usize) {
        let sets = self.prog.sets.as_slice();
        let end = self.end;
        if T::FIXED {
            // One unit per character: scan the units themselves.
            if pos >= end {
                return (0, pos, pos);
            }
            let room = (end - pos).min(limit as usize);
            let run = &self.text.units()[pos..pos + room];
            let count = match matcher {
                Matcher::Set(index) => {
                    let set = &sets[index as usize];
                    run.iter()
                        .position(|&unit| !set.contains_byte(unit))
                        .unwrap_or(room)
                }
                Matcher::Lit(c) => match u8::try_from(c) {
                    Ok(c) => run.iter().position(|&unit| unit != c).unwrap_or(room),
                    Err(_) => 0,
                },
                Matcher::NotLit(c) => match u8::try_from(c) {
                    Ok(c) => memchr::memchr(c, run).unwrap_or(room),
                    Err(_) => room,
                },
                Matcher::Any => memchr::memchr(b'\n', run).unwrap_or(room),
                Matcher::AnyAll => room,
                other => run
                    .iter()
                    .position(|&unit| !other.matches(sets, u32::from(unit)))
                    .unwrap_or(room),
            };
            let min_pos = if count >= min as usize {
                pos + min as usize
            } else {
                pos
            };
            return (count as u32, pos + count, min_pos);
        }
        let text = self.text;
        let mut count: u32 = 0;
        let mut cur = pos;
        let mut min_pos = pos;
        while count < limit && cur < end {
            let (ch, after) = text.next(cur);
            if !matcher.matches(sets, ch) {
                break;
            }
            cur = after;
            count += 1;
            if count == min {
                min_pos = cur;
            }
        }
        (count, cur, min_pos)
    }

    /// Give back characters of a greedy single-character repeat until the
    /// instruction after it can possibly match (`_sre`'s literal-tail skip).
    #[inline]
    fn settle(&self, next_pc: usize, min_pos: usize, mut cur: usize) -> Option<usize> {
        if let Inst::Char(Matcher::Lit(c)) = self.prog.insts[next_pc] {
            loop {
                if cur < self.end && self.text.next(cur).0 == c {
                    break;
                }
                if cur <= min_pos {
                    return None;
                }
                cur = self.text.prev(cur).1;
            }
        }
        Some(cur)
    }

    /// `SRE(match)`: match at `start`.  Returns the end position; the marks
    /// are left in `m`.
    pub(super) fn run(
        &self,
        m: &mut Machine,
        start: usize,
        match_all: bool,
        must_advance: bool,
    ) -> Option<usize> {
        let insts = self.prog.insts.as_slice();
        let sets = self.prog.sets.as_slice();
        let text = self.text;
        let end = self.end;
        m.reset();

        let mut pc: usize = 0;
        let mut pos: usize = start;
        loop {
            let ok = match insts[pc] {
                Inst::Char(matcher) => {
                    if pos < end {
                        let (ch, after) = text.next(pos);
                        if matcher.matches(sets, ch) {
                            pos = after;
                            pc += 1;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                Inst::At(code) => {
                    if self.at(code, pos) {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::Split(alt) => {
                    // An alternative that starts with a character test fails
                    // at once when that test does: go straight to the next
                    // one (`_sre`'s BRANCH does the same for literals).
                    let hopeless = match insts[pc + 1] {
                        Inst::Char(matcher) => {
                            pos >= end || !matcher.matches(sets, text.next(pos).0)
                        }
                        _ => false,
                    };
                    if hopeless {
                        pc = alt as usize;
                    } else {
                        // BRANCH pushes the marks only inside a repeat.
                        let snap = m.snap(m.in_repeat());
                        m.stack.push(Frame::Alt { pc: alt, pos, snap });
                        pc += 1;
                    }
                    true
                }
                Inst::LastAlt => {
                    // The last alternative has nothing to fall back to, but
                    // inside a repeat BRANCH still pops its marks when it
                    // fails.
                    if m.in_repeat() {
                        let snap = m.snap(true);
                        m.stack.push(Frame::Restore { snap });
                    }
                    pc += 1;
                    true
                }
                Inst::Jmp(target) => {
                    pc = target as usize;
                    true
                }
                Inst::Save(slot) => {
                    m.mark(slot, pos);
                    pc += 1;
                    true
                }
                Inst::RepeatOne {
                    m: matcher,
                    min,
                    max,
                    kind,
                } => {
                    // Lazy repeats take only the minimum up front.
                    let limit = if kind == RepeatKind::Min { min } else { max };
                    let (count, cur, min_pos) = self.count(matcher, pos, limit, min);
                    if count < min {
                        false
                    } else {
                        match kind {
                            RepeatKind::Possessive => {
                                pos = cur;
                                pc += 1;
                                true
                            }
                            RepeatKind::Min => {
                                let snap = m.snap(m.in_repeat());
                                if max > min || snap.restore_marks {
                                    m.stack.push(Frame::LazyOne {
                                        pc: pc as u32,
                                        pos: cur,
                                        remaining: if max == UNBOUNDED {
                                            UNBOUNDED
                                        } else {
                                            max - min
                                        },
                                        snap,
                                    });
                                }
                                pos = cur;
                                pc += 1;
                                true
                            }
                            RepeatKind::Max => match self.settle(pc + 1, min_pos, cur) {
                                Some(cur) => {
                                    let snap = m.snap(m.in_repeat());
                                    if cur > min_pos {
                                        m.stack.push(Frame::RepOne {
                                            pc: pc as u32,
                                            min_pos,
                                            cur,
                                            snap,
                                        });
                                    } else if snap.restore_marks {
                                        m.stack.push(Frame::Restore { snap });
                                    }
                                    pos = cur;
                                    pc += 1;
                                    true
                                }
                                None => false,
                            },
                        }
                    }
                }
                Inst::RepStart { id, until } => {
                    // Install a new repeat context.
                    let prev = m.current;
                    m.set_rep(
                        id,
                        Rep {
                            count: -1,
                            last: NONE,
                            prev,
                        },
                    );
                    m.set_current(id as i32);
                    pc = until as usize;
                    true
                }
                Inst::MaxUntil { id, min, max, body } => {
                    let rep = m.reps[id as usize];
                    let count = rep.count + 1;
                    if count < i64::from(min) {
                        // Not enough matches.
                        m.set_rep(id, Rep { count, ..rep });
                        pc = body as usize;
                    } else if (count < i64::from(max) || max == UNBOUNDED) && pos != rep.last {
                        // We may have enough matches, but if we can match
                        // another item, do so; otherwise the tail.
                        let snap = m.snap(true);
                        m.stack.push(Frame::UntilTail {
                            pc: pc as u32,
                            pos,
                            snap,
                        });
                        m.set_rep(
                            id,
                            Rep {
                                count,
                                last: pos,
                                ..rep
                            },
                        );
                        pc = body as usize;
                    } else {
                        // The tail runs in the enclosing repeat context.
                        m.set_current(rep.prev);
                        pc += 1;
                    }
                    true
                }
                Inst::MinUntil { id, min, max, body } => {
                    let rep = m.reps[id as usize];
                    let count = rep.count + 1;
                    if count < i64::from(min) {
                        m.set_rep(id, Rep { count, ..rep });
                        pc = body as usize;
                    } else {
                        // See if the tail matches; if not, one more item.
                        let more =
                            !((count >= i64::from(max) && max != UNBOUNDED) || pos == rep.last);
                        // MIN_UNTIL pushes the marks only when the tail runs
                        // inside an enclosing repeat.
                        let snap = m.snap(rep.prev >= 0);
                        if more || snap.restore_marks {
                            m.stack.push(Frame::LazyRep {
                                pc: pc as u32,
                                pos,
                                count,
                                more,
                                snap,
                            });
                        }
                        m.set_current(rep.prev);
                        pc += 1;
                    }
                    true
                }
                Inst::PossStart { id, .. } => {
                    let rep = m.reps[id as usize];
                    m.set_rep(
                        id,
                        Rep {
                            count: 0,
                            last: NONE,
                            ..rep
                        },
                    );
                    pc = self.poss_iter(m, pc, pos);
                    true
                }
                Inst::PossEnd { start } => {
                    // The iteration matched: it is never re-entered.
                    m.cut();
                    if let Inst::PossStart { id, .. } = insts[start as usize] {
                        let rep = m.reps[id as usize];
                        m.set_rep(
                            id,
                            Rep {
                                count: rep.count + 1,
                                ..rep
                            },
                        );
                    }
                    pc = self.poss_iter(m, start as usize, pos);
                    true
                }
                Inst::AtomicStart => {
                    m.stack.push(Frame::Barrier);
                    pc += 1;
                    true
                }
                Inst::AtomicEnd => {
                    m.cut();
                    pc += 1;
                    true
                }
                Inst::AssertStart {
                    back,
                    negate,
                    end: after,
                } => {
                    // Step back over the look-behind width.
                    let mut from = pos;
                    let mut fits = true;
                    if T::FIXED {
                        if (back as usize) > pos {
                            fits = false;
                        } else {
                            from = pos - back as usize;
                        }
                    } else {
                        for _ in 0..back {
                            if from == 0 {
                                fits = false;
                                break;
                            }
                            from = text.prev(from).1;
                        }
                    }
                    if !fits {
                        // Not enough text behind: the assertion cannot match.
                        if negate {
                            pc = after as usize;
                            true
                        } else {
                            false
                        }
                    } else {
                        // ASSERT_NOT pushes the marks only inside a repeat;
                        // ASSERT saves nothing.
                        let snap = m.snap(negate && m.in_repeat());
                        m.stack.push(Frame::Assert {
                            negate,
                            end: after,
                            pos,
                            snap,
                        });
                        pos = from;
                        pc += 1;
                        true
                    }
                }
                Inst::AssertEnd { negate } => match m.cut() {
                    Some(Frame::Assert { pos: saved, .. }) => {
                        if negate {
                            // The body matched, so the assertion fails (and
                            // what the body marked stays marked).
                            false
                        } else {
                            pos = saved;
                            pc += 1;
                            true
                        }
                    }
                    _ => false,
                },
                Inst::Ref { group, fold: mode } => match m.group(group) {
                    Some((from, to)) => {
                        let mut p = from;
                        let mut cur = pos;
                        let mut same = true;
                        if mode == Fold::None {
                            let len = to - from;
                            if cur + len > end || cur + len > text.len() {
                                same = false;
                            } else {
                                let units = text.units();
                                same = units[from..to] == units[cur..cur + len];
                                cur += len;
                            }
                        } else {
                            while p < to {
                                if cur >= end {
                                    same = false;
                                    break;
                                }
                                let (a, pa) = text.next(p);
                                let (b, pb) = text.next(cur);
                                if fold(mode, a) != fold(mode, b) {
                                    same = false;
                                    break;
                                }
                                p = pa;
                                cur = pb;
                            }
                        }
                        if same {
                            pos = cur;
                            pc += 1;
                        }
                        same
                    }
                    None => false,
                },
                Inst::CondRef { group, no } => {
                    if m.group(group).is_some() {
                        pc += 1;
                    } else {
                        pc = no as usize;
                    }
                    true
                }
                Inst::Match => {
                    if (match_all && pos != end) || (must_advance && pos == start) {
                        false
                    } else {
                        return Some(pos);
                    }
                }
            };
            if ok {
                continue;
            }

            // Backtrack to the most recent resume point.
            loop {
                let frame = m.stack.pop()?;
                match frame {
                    Frame::Alt {
                        pc: target,
                        pos: saved,
                        snap,
                    } => {
                        m.restore(&snap);
                        pc = target as usize;
                        pos = saved;
                        break;
                    }
                    Frame::Restore { snap } => m.restore(&snap),
                    Frame::RepOne {
                        pc: rep_pc,
                        min_pos,
                        cur,
                        snap,
                    } => {
                        m.restore(&snap);
                        // `cur > min_pos` holds for every pushed frame.
                        let cur = text.prev(cur).1;
                        let Some(cur) = self.settle(rep_pc as usize + 1, min_pos, cur) else {
                            continue;
                        };
                        if cur > min_pos {
                            m.stack.push(Frame::RepOne {
                                pc: rep_pc,
                                min_pos,
                                cur,
                                snap,
                            });
                        } else if snap.restore_marks {
                            m.stack.push(Frame::Restore { snap });
                        }
                        pc = rep_pc as usize + 1;
                        pos = cur;
                        break;
                    }
                    Frame::LazyOne {
                        pc: rep_pc,
                        pos: saved,
                        remaining,
                        snap,
                    } => {
                        m.restore(&snap);
                        if remaining == 0 {
                            continue;
                        }
                        let Inst::RepeatOne { m: matcher, .. } = insts[rep_pc as usize] else {
                            continue;
                        };
                        // When the tail starts with a literal, only a
                        // position followed by it can match: keep taking
                        // characters until one is.
                        let tail = match insts[rep_pc as usize + 1] {
                            Inst::Char(Matcher::Lit(c)) => Some(c),
                            _ => None,
                        };
                        let mut cur = saved;
                        let mut left = remaining;
                        let mut viable = false;
                        while cur < end {
                            let (ch, after) = text.next(cur);
                            if !matcher.matches(sets, ch) {
                                break;
                            }
                            cur = after;
                            if left != UNBOUNDED {
                                left -= 1;
                            }
                            viable = match tail {
                                Some(c) => cur < end && text.next(cur).0 == c,
                                None => true,
                            };
                            if viable || left == 0 {
                                break;
                            }
                        }
                        if !viable {
                            continue;
                        }
                        if left > 0 || snap.restore_marks {
                            m.stack.push(Frame::LazyOne {
                                pc: rep_pc,
                                pos: cur,
                                remaining: left,
                                snap,
                            });
                        }
                        pc = rep_pc as usize + 1;
                        pos = cur;
                        break;
                    }
                    Frame::UntilTail {
                        pc: until_pc,
                        pos: saved,
                        snap,
                    } => {
                        // The extra iteration failed: make sure the tail
                        // matches, in the enclosing repeat context.
                        m.restore(&snap);
                        if let Inst::MaxUntil { id, .. } = insts[until_pc as usize] {
                            let prev = m.reps[id as usize].prev;
                            m.set_current(prev);
                        }
                        pc = until_pc as usize + 1;
                        pos = saved;
                        break;
                    }
                    Frame::LazyRep {
                        pc: until_pc,
                        pos: saved,
                        count,
                        more,
                        snap,
                    } => {
                        m.restore(&snap);
                        if !more {
                            continue;
                        }
                        let Inst::MinUntil { id, body, .. } = insts[until_pc as usize] else {
                            continue;
                        };
                        let rep = m.reps[id as usize];
                        m.set_rep(
                            id,
                            Rep {
                                count,
                                last: saved,
                                ..rep
                            },
                        );
                        pc = body as usize;
                        pos = saved;
                        break;
                    }
                    Frame::Barrier => {}
                    Frame::PossAlt {
                        tail,
                        pos: saved,
                        snap,
                    } => {
                        // The optional iteration failed: on with the tail.
                        m.restore(&snap);
                        pc = tail as usize;
                        pos = saved;
                        break;
                    }
                    Frame::Assert {
                        negate,
                        end: after,
                        pos: saved,
                        snap,
                    } => {
                        if negate {
                            // The body did not match: the assertion holds.
                            m.restore(&snap);
                            pc = after as usize;
                            pos = saved;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Start the next iteration of the possessive repeat at `start`, or move
    /// on to its tail.  Returns the next instruction.
    fn poss_iter(&self, m: &mut Machine, start: usize, pos: usize) -> usize {
        let Inst::PossStart { id, min, max, end } = self.prog.insts[start] else {
            return start + 1;
        };
        let rep = m.reps[id as usize];
        if rep.count < i64::from(min) {
            // A required iteration: its failure fails the repeat.
            m.stack.push(Frame::Barrier);
            start + 1
        } else if (rep.count < i64::from(max) || max == UNBOUNDED) && pos != rep.last {
            let snap = m.snap(true);
            m.stack.push(Frame::PossAlt {
                tail: end,
                pos,
                snap,
            });
            m.set_rep(id, Rep { last: pos, ..rep });
            start + 1
        } else {
            end as usize
        }
    }

    /// `SRE(search)`: the first match starting at or after `start`.
    /// Returns its start and end positions.
    pub(super) fn search(
        &self,
        m: &mut Machine,
        start: usize,
        must_advance: bool,
    ) -> Option<(usize, usize)> {
        let end = self.end;
        if start > end {
            return None;
        }
        let text = self.text;
        let prog = self.prog;
        // No match can start where fewer than `min_width` units remain.
        let last_start = end.checked_sub(prog.min_width)?;
        if !prog.prefix.is_empty() {
            // Every match starts with the literal prefix.
            let needle = if T::FIXED {
                &prog.prefix_narrow
            } else {
                &prog.prefix_utf8
            };
            let Some(needle) = needle.as_deref() else {
                if T::FIXED {
                    // A character no byte holds: nothing can match.
                    return None;
                }
                // A lone surrogate: fall back to the plain scan.
                return self.scan(m, start, last_start, must_advance);
            };
            let units = &text.units()[..end];
            let mut pos = start;
            while pos <= last_start {
                let found = if let [byte] = needle {
                    memchr::memchr(*byte, &units[pos..])
                } else {
                    memchr::memmem::find(&units[pos..], needle)
                };
                pos += found?;
                if prog.literal_only {
                    // The prefix is the whole match; no group exists.
                    m.reset();
                    return Some((pos, pos + needle.len()));
                }
                if let Some(stop) = self.run(m, pos, false, false) {
                    return Some((pos, stop));
                }
                pos += 1;
            }
            return None;
        }
        self.scan(m, start, last_start, must_advance)
    }

    /// The general search loop, skipping positions no match can start at.
    fn scan(
        &self,
        m: &mut Machine,
        start: usize,
        last_start: usize,
        must_advance: bool,
    ) -> Option<(usize, usize)> {
        let text = self.text;
        let end = self.end;
        let mut pos = start;
        loop {
            if pos > last_start {
                return None;
            }
            let candidate = match &self.prog.first {
                Some(first) => pos < end && first.test(text.next(pos).0),
                None => true,
            };
            if candidate && let Some(stop) = self.run(m, pos, false, must_advance && pos == start) {
                return Some((pos, stop));
            }
            if pos >= end {
                return None;
            }
            pos = text.next(pos).1;
        }
    }
}
