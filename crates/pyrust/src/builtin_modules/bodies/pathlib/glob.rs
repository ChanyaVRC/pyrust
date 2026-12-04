//! Lazy Python 3.12 `Path.glob()` / `Path.rglob()` generators.
//!
//! A direct port of CPython 3.12's selector chain (`_make_selector`,
//! `_ParentSelector`, `_WildcardSelector`, `_RecursiveWildcardSelector`,
//! `_DoubleRecursiveWildcardSelector`). The generator body runs on the first
//! `next()`, so an empty or non-relative pattern raises there rather than at
//! the call. Nested selector generators are replaced by an explicit stack of
//! frames, so directories are scanned only as the consumer pulls results.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::{PyInstance, Value, ValueKind};

use super::class_registry::{
    PathFlavor, derive_path, derives_natively, expect_self, flavor_for_instance, get_path,
    make_path_instance_for_class,
};
use super::filesystem::{MethodSig, bind_method_args, method_qualname};
use super::lexical::parse_path;
use super::walk::scan_directory;

/// `Path.glob(pattern, *, case_sensitive=None)`.
pub(super) fn path_glob(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    glob_generator(args, fn_name, false)
}

/// `Path.rglob(pattern, *, case_sensitive=None)`.
pub(super) fn path_rglob(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    glob_generator(args, fn_name, true)
}

fn glob_generator(args: &[ExpandedCallArg], fn_name: &str, recursive: bool) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let bound = bind_method_args(
        args,
        &MethodSig {
            qualname: method_qualname(fn_name),
            positional: &["pattern"],
            required: 1,
            keyword_only: &["case_sensitive"],
        },
    )?;
    let pattern = bound[0].cloned().unwrap_or_else(Value::none);
    let case_sensitive = bound[1].cloned().unwrap_or_else(Value::none);
    let state = GlobState {
        flavor: flavor_for_instance(&inst),
        base: get_path(&inst, fn_name)?,
        inst,
        recursive,
        pattern,
        case_sensitive,
        run: Run::NotStarted,
    };
    Ok(Value::generator(Box::new(
        ProviderIterator::new(
            Box::new(state),
            advance_glob,
            "generator",
            "generator",
            None,
        )
        .with_copy_hook(refuse_copy, false),
    )))
}

/// A real generator cannot be copied or pickled, so neither can this one.
fn refuse_copy(
    _: &ProviderIterator,
    _deep: bool,
    _: &mut dyn FnMut(Value) -> Result<Value>,
    _: &mut dyn FnMut(i64) -> Option<Value>,
    _: &mut dyn FnMut(i64, Value),
    _: Option<i64>,
) -> Result<Value> {
    Err(PyError::named(
        "TypeError",
        "cannot pickle 'generator' object".to_string(),
    ))
}

struct GlobState {
    inst: Rc<RefCell<PyInstance>>,
    flavor: PathFlavor,
    base: String,
    recursive: bool,
    pattern: Value,
    case_sensitive: Value,
    run: Run,
}

enum Run {
    NotStarted,
    Running(Box<Machine>),
    Done,
}

/// One selector of the chain; the chain always ends in `Terminating`.
enum Selector {
    Terminating,
    Parent,
    Wildcard(NameMatcher),
    Recursive,
}

struct Machine {
    selectors: Vec<Selector>,
    /// Per selector: more pattern parts follow, so only directories descend.
    dir_only: Vec<bool>,
    /// Results seen so far when the pattern has several non-adjacent `**`.
    yielded: Option<HashSet<String>>,
    stack: Vec<Frame>,
    sep: &'static str,
    case_fold_keys: bool,
}

/// A suspended selector generator.
enum Frame {
    /// Run selector `index` on `path`.
    Select {
        index: usize,
        path: String,
        has_tail: bool,
    },
    /// `_WildcardSelector`: the listed children of `parent`, from `pos` on.
    Entries {
        index: usize,
        parent: String,
        has_tail: bool,
        names: Vec<String>,
        pos: usize,
    },
    /// `_RecursiveWildcardSelector`: `_iterate_directories` over `Path.walk()`.
    Directories(Walk),
}

struct Walk {
    /// Selector that receives every directory.
    successor: usize,
    /// The top directory, still to be offered to the successor.
    start: Option<(String, bool)>,
    /// Directories still to be scanned, with whether each has a tail.
    pending: Vec<(String, bool)>,
    /// The scanned directory's subdirectory paths being offered, and the next.
    current: Option<(Vec<String>, usize)>,
}

fn with_state<R>(
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
    f: impl FnOnce(&mut GlobState) -> R,
) -> Result<R> {
    let mut borrow = state_rc.borrow_mut();
    let state = borrow
        .downcast_mut::<GlobState>()
        .ok_or_else(|| PyError::runtime("internal: Path.glob generator state corrupted".into()))?;
    Ok(f(state))
}

fn advance_glob(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let outcome = step(interp, state_rc);
    if !matches!(outcome, Ok(Some(_))) {
        // A finished or failed generator stays exhausted, as in CPython.
        with_state(state_rc, |state| state.run = Run::Done)?;
    }
    outcome
}

fn step(interp: &mut Interpreter, state_rc: &Rc<RefCell<Box<dyn Any>>>) -> Result<Option<Value>> {
    // User code (`__bool__`, `with_segments`) runs with no state borrow held.
    let start = with_state(state_rc, |state| match state.run {
        Run::Done => Some(None),
        Run::Running(_) => None,
        Run::NotStarted => Some(Some(StartArgs {
            flavor: state.flavor,
            base: state.base.clone(),
            recursive: state.recursive,
            pattern: state.pattern.clone(),
            case_sensitive: state.case_sensitive.clone(),
        })),
    })?;
    match start {
        Some(None) => return Ok(None),
        Some(Some(args)) => {
            let machine = start_machine(interp, &args)?;
            with_state(state_rc, |state| {
                state.run = Run::Running(Box::new(machine));
            })?;
        }
        None => {}
    }
    let (path, inst) = with_state(state_rc, |state| {
        let Run::Running(machine) = &mut state.run else {
            return (None, Rc::clone(&state.inst));
        };
        (machine.next_path(), Rc::clone(&state.inst))
    })?;
    let Some(path) = path else {
        return Ok(None);
    };
    let class = Rc::clone(&inst.borrow().class);
    if derives_natively(&class) {
        return Ok(Some(make_path_instance_for_class(class, &path)));
    }
    derive_path(interp, &inst, &path).map(Some)
}

struct StartArgs {
    flavor: PathFlavor,
    base: String,
    recursive: bool,
    pattern: Value,
    case_sensitive: Value,
}

/// The generator body up to the first result: validate the pattern and build
/// the selector chain. A receiver that is not a directory selects nothing.
fn start_machine(interp: &mut Interpreter, args: &StartArgs) -> Result<Machine> {
    let flavor = args.flavor;
    let parts = pattern_parts(&args.pattern, flavor, args.recursive)?;
    let case_sensitive = if args.case_sensitive.is_none() {
        flavor == PathFlavor::Posix
    } else {
        interp.truthy_value(&args.case_sensitive)?
    };
    let (selectors, dir_only, dedupe) = make_selectors(&parts, case_sensitive)?;
    let is_dir = std::fs::metadata(&args.base).is_ok_and(|meta| meta.is_dir());
    let has_tail = !parse_path(&args.base, flavor).tail.is_empty();
    Ok(Machine {
        selectors,
        dir_only,
        yielded: dedupe.then(HashSet::new),
        stack: if is_dir {
            vec![Frame::Select {
                index: 0,
                path: args.base.clone(),
                has_tail,
            }]
        } else {
            Vec::new()
        },
        sep: match flavor {
            PathFlavor::Posix => "/",
            PathFlavor::Windows => "\\",
        },
        case_fold_keys: flavor == PathFlavor::Windows,
    })
}

/// The `pattern_parts` CPython hands to `_make_selector`: the parsed pattern
/// (`rglob` prefixes `**`) plus a trailing `''` for a pattern ending in a
/// separator.
fn pattern_parts(pattern: &Value, flavor: PathFlavor, recursive: bool) -> Result<Vec<String>> {
    let text = match pattern.kind() {
        ValueKind::Str(text) => text.to_string(),
        ValueKind::None if recursive => String::new(),
        ValueKind::None => {
            return Err(PyError::named(
                "ValueError",
                "Unacceptable pattern: None".to_string(),
            ));
        }
        _ => {
            let type_name = pyrust_core::builtin_type_name(pattern);
            return Err(match flavor {
                PathFlavor::Posix => PyError::named(
                    "TypeError",
                    format!("expected str, bytes or os.PathLike object, not {type_name}"),
                ),
                PathFlavor::Windows => PyError::named(
                    "AttributeError",
                    format!("'{type_name}' object has no attribute 'replace'"),
                ),
            });
        }
    };
    if text.is_empty() && !recursive {
        return Err(PyError::named(
            "ValueError",
            "Unacceptable pattern: ''".to_string(),
        ));
    }
    let parsed = match flavor {
        PathFlavor::Posix => parse_path(&text, flavor),
        PathFlavor::Windows => parse_path(&text.replace('/', "\\"), flavor),
    };
    if !parsed.drive.is_empty() || !parsed.root.is_empty() {
        return Err(PyError::named(
            "NotImplementedError",
            "Non-relative patterns are unsupported".to_string(),
        ));
    }
    let mut parts = parsed.tail;
    if text.ends_with('/') || (flavor == PathFlavor::Windows && text.ends_with('\\')) {
        parts.push(String::new());
    }
    if recursive {
        parts.insert(0, "**".to_string());
    }
    Ok(parts)
}

/// `_make_selector`, unrolled into a chain. Also reports whether the pattern
/// needs `_DoubleRecursiveWildcardSelector`'s de-duplication.
fn make_selectors(
    parts: &[String],
    case_sensitive: bool,
) -> Result<(Vec<Selector>, Vec<bool>, bool)> {
    if parts.is_empty() {
        return Err(PyError::named(
            "IndexError",
            "tuple index out of range".to_string(),
        ));
    }
    let mut selectors = Vec::new();
    let mut dir_only = Vec::new();
    let mut dedupe = false;
    let mut index = 0;
    while index < parts.len() {
        let part = parts[index].as_str();
        if part.is_empty() {
            break;
        }
        if part == "**" {
            while index + 1 < parts.len() && parts[index + 1] == "**" {
                index += 1;
            }
            if parts[index + 1..].iter().any(|rest| rest == "**") {
                dedupe = true;
            }
            selectors.push(Selector::Recursive);
        } else if part == ".." {
            selectors.push(Selector::Parent);
        } else if part.contains("**") {
            return Err(PyError::named(
                "ValueError",
                "Invalid pattern: '**' can only be an entire path component".to_string(),
            ));
        } else {
            selectors.push(Selector::Wildcard(NameMatcher::compile(
                part,
                case_sensitive,
            )));
        }
        dir_only.push(index + 1 < parts.len());
        index += 1;
    }
    selectors.push(Selector::Terminating);
    dir_only.push(false);
    Ok((selectors, dir_only, dedupe))
}

/// `_make_child_relpath`: join with the separator after a tail, append
/// directly to a bare anchor, and replace an empty (`.`) path.
pub(super) fn child_relpath(parent: &str, has_tail: bool, sep: &str, name: &str) -> String {
    if has_tail {
        format!("{parent}{sep}{name}")
    } else if parent != "." {
        format!("{parent}{name}")
    } else {
        name.to_string()
    }
}

impl Machine {
    fn next_path(&mut self) -> Option<String> {
        while let Some(frame) = self.stack.pop() {
            match frame {
                Frame::Select {
                    index,
                    path,
                    has_tail,
                } => {
                    if let Some(found) = self.select(index, path, has_tail) {
                        return Some(found);
                    }
                }
                Frame::Entries {
                    index,
                    parent,
                    has_tail,
                    names,
                    pos,
                } => self.step_entries(index, parent, has_tail, names, pos),
                Frame::Directories(walk) => self.step_directories(walk),
            }
        }
        None
    }

    /// Start selector `index` on `path`; `Some` when it terminates the chain.
    fn select(&mut self, index: usize, path: String, has_tail: bool) -> Option<String> {
        match &self.selectors[index] {
            Selector::Terminating => {
                if let Some(seen) = &mut self.yielded {
                    let key = if self.case_fold_keys {
                        path.to_lowercase()
                    } else {
                        path.clone()
                    };
                    if !seen.insert(key) {
                        return None;
                    }
                }
                Some(path)
            }
            Selector::Parent => {
                let child = child_relpath(&path, has_tail, self.sep, "..");
                self.stack.push(Frame::Select {
                    index: index + 1,
                    path: child,
                    has_tail: true,
                });
                None
            }
            Selector::Wildcard(_) => {
                let names = std::fs::read_dir(&path)
                    .and_then(|entries| {
                        entries
                            .map(|entry| {
                                entry.map(|entry| entry.file_name().to_string_lossy().into_owned())
                            })
                            .collect::<std::io::Result<Vec<String>>>()
                    })
                    .unwrap_or_default();
                self.stack.push(Frame::Entries {
                    index,
                    parent: path,
                    has_tail,
                    names,
                    pos: 0,
                });
                None
            }
            Selector::Recursive => {
                self.stack.push(Frame::Directories(Walk {
                    successor: index + 1,
                    start: Some((path, has_tail)),
                    pending: Vec::new(),
                    current: None,
                }));
                None
            }
        }
    }

    fn step_entries(
        &mut self,
        index: usize,
        parent: String,
        has_tail: bool,
        names: Vec<String>,
        mut pos: usize,
    ) {
        let Selector::Wildcard(matcher) = &self.selectors[index] else {
            return;
        };
        while pos < names.len() {
            let name = &names[pos];
            pos += 1;
            let child = child_relpath(&parent, has_tail, self.sep, name);
            if self.dir_only[index] && !std::fs::metadata(&child).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            if !matcher.is_match(name) {
                continue;
            }
            if pos < names.len() {
                self.stack.push(Frame::Entries {
                    index,
                    parent,
                    has_tail,
                    names,
                    pos,
                });
            }
            self.stack.push(Frame::Select {
                index: index + 1,
                path: child,
                has_tail: true,
            });
            return;
        }
    }

    fn step_directories(&mut self, mut walk: Walk) {
        if let Some((path, has_tail)) = walk.start.take() {
            // `yield parent_path` comes before the walk's first scan.
            walk.pending.push((path.clone(), has_tail));
            let successor = walk.successor;
            self.stack.push(Frame::Directories(walk));
            self.stack.push(Frame::Select {
                index: successor,
                path,
                has_tail,
            });
            return;
        }
        loop {
            if let Some((children, pos)) = &mut walk.current {
                if let Some(child) = children.get(*pos) {
                    let child = child.clone();
                    *pos += 1;
                    let successor = walk.successor;
                    self.stack.push(Frame::Directories(walk));
                    self.stack.push(Frame::Select {
                        index: successor,
                        path: child,
                        has_tail: true,
                    });
                    return;
                }
                walk.current = None;
            }
            let Some((dir, has_tail)) = walk.pending.pop() else {
                return;
            };
            // An unreadable directory is skipped, like `walk()` without
            // `on_error`.
            let Ok((dirs, _files)) = scan_directory(&dir, false) else {
                continue;
            };
            let children: Vec<String> = dirs
                .iter()
                .map(|name| child_relpath(&dir, has_tail, self.sep, name))
                .collect();
            walk.pending
                .extend(children.iter().rev().map(|child| (child.clone(), true)));
            walk.current = Some((children, 0));
        }
    }
}

/// A compiled `fnmatch.translate()` pattern matched against one name.
struct NameMatcher {
    pieces: Vec<Piece>,
    ignore_case: bool,
}

enum Piece {
    Star,
    Any,
    Literal(char),
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl NameMatcher {
    fn compile(pattern: &str, case_sensitive: bool) -> Self {
        let chars: Vec<char> = pattern.chars().collect();
        let mut pieces = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match c {
                '*' => {
                    if !matches!(pieces.last(), Some(Piece::Star)) {
                        pieces.push(Piece::Star);
                    }
                }
                '?' => pieces.push(Piece::Any),
                '[' => {
                    let mut j = i;
                    if j < chars.len() && chars[j] == '!' {
                        j += 1;
                    }
                    if j < chars.len() && chars[j] == ']' {
                        j += 1;
                    }
                    while j < chars.len() && chars[j] != ']' {
                        j += 1;
                    }
                    if j >= chars.len() {
                        pieces.push(Piece::Literal('['));
                        continue;
                    }
                    let mut set = &chars[i..j];
                    i = j + 1;
                    let negated = set.first() == Some(&'!');
                    if negated {
                        set = &set[1..];
                    }
                    pieces.push(Piece::Class {
                        negated,
                        ranges: class_ranges(set),
                    });
                }
                other => pieces.push(Piece::Literal(other)),
            }
        }
        Self {
            pieces,
            ignore_case: !case_sensitive,
        }
    }

    fn is_match(&self, name: &str) -> bool {
        let name: Vec<char> = name.chars().collect();
        let (mut p, mut n) = (0, 0);
        // Backtracking point of the most recent `*`.
        let mut star: Option<(usize, usize)> = None;
        loop {
            match self.pieces.get(p) {
                Some(Piece::Star) => {
                    star = Some((p, n));
                    p += 1;
                    continue;
                }
                Some(piece) if n < name.len() && self.piece_matches(piece, name[n]) => {
                    p += 1;
                    n += 1;
                    continue;
                }
                None if n == name.len() => return true,
                _ => {}
            }
            match star {
                Some((star_p, star_n)) if star_n < name.len() => {
                    star = Some((star_p, star_n + 1));
                    p = star_p + 1;
                    n = star_n + 1;
                }
                _ => return false,
            }
        }
    }

    fn piece_matches(&self, piece: &Piece, c: char) -> bool {
        match piece {
            Piece::Star => true,
            Piece::Any => true,
            Piece::Literal(expected) => self.same_char(*expected, c),
            Piece::Class { negated, ranges } => {
                let inside = ranges.iter().any(|&(lo, hi)| self.in_range(lo, hi, c));
                inside != *negated
            }
        }
    }

    fn same_char(&self, expected: char, c: char) -> bool {
        expected == c || (self.ignore_case && fold(expected) == fold(c))
    }

    fn in_range(&self, lo: char, hi: char, c: char) -> bool {
        if (lo..=hi).contains(&c) {
            return true;
        }
        if !self.ignore_case {
            return false;
        }
        let lower = fold(c);
        let upper = c.to_uppercase().next().unwrap_or(c);
        (lo..=hi).contains(&lower) || (lo..=hi).contains(&upper)
    }
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The members of an `[...]` set body: `a-z` ranges (reversed ones match
/// nothing, as in `fnmatch.translate`) and single characters.
fn class_ranges(set: &[char]) -> Vec<(char, char)> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < set.len() {
        if i + 2 < set.len() && set[i + 1] == '-' {
            if set[i] <= set[i + 2] {
                ranges.push((set[i], set[i + 2]));
            }
            i += 3;
        } else {
            ranges.push((set[i], set[i]));
            i += 1;
        }
    }
    ranges
}
