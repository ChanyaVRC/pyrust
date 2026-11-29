//! The `SequenceMatcher` algorithm of CPython 3.12.3 over interned elements.
//!
//! `__chain_b` gives every distinct element of `b` an id (its position in
//! `b2j`'s insertion order); the elements of `a` are looked up once per
//! computation with Python's hashing and equality.  `find_longest_match`,
//! `get_matching_blocks`, `get_opcodes` and the ratios then run on those ids,
//! with the exact junk / popular-element rules and tie-breaking of the
//! Python source.
//!
//! [`Matcher`] is the internal matcher the module's own functions use when
//! `difflib.SequenceMatcher` is still the stock class (`get_close_matches`,
//! `Differ.compare`, `unified_diff`, ...): no Python object is created, but
//! its attribute life cycle (`set_seq1` / `set_seq2` identity checks, the
//! `matching_blocks` / `opcodes` caches) is the source's.

use std::cell::RefCell;
use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyDict, PyKey, PySet, Value, ValueKind};

use super::dispatch::{is_stock_character_junk, is_stock_line_junk};
use super::support::{PyIter, call, char_count, item, len_of, str_of, truthy};

/// `a` element absent from `b`.
pub(super) const NO_ID: u32 = u32::MAX;

/// How the distinct elements of `b` are keyed.
enum Table {
    /// `b` is a `str`: its elements are characters.
    Chars(FxHashMap<char, u32>),
    /// `b` is a `bytes`: its elements are the ints `0..=255`.
    Bytes(Box<[u32; 256]>),
    /// Anything else: a private dict whose entry positions are the ids.
    Dict(Value),
}

/// The result of `__chain_b`: the interned second sequence.
pub(super) struct Chain {
    table: Table,
    /// A private dict of the `keys` (for looking up elements that are not a
    /// `str` / `int` in a `Chars` / `Bytes` table), created on first use.
    dict: RefCell<Option<Value>>,
    /// The first occurrence of each distinct element (the `b2j` keys), by id.
    pub(super) keys: Vec<Value>,
    /// The id of every element of `b`.
    pub(super) b_ids: Vec<u32>,
    /// `b2j[x]`: the indices of `x` in `b`; empty for junk and popular `x`.
    pub(super) b2j: Vec<Vec<usize>>,
    /// How often each element occurs in `b` (`fullbcount`).
    pub(super) counts: Vec<usize>,
    pub(super) junk: Vec<bool>,
    pub(super) popular: Vec<bool>,
}

/// How far `__chain_b` got (it assigns `b2j`, `bjunk` and `bpopular` as it
/// goes, so a failure leaves the earlier ones in place).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    /// Indexing `b` (`b2j` is partially filled).
    Index,
    /// Calling `isjunk` (`b2j` is full, `bjunk` partially filled).
    Junk,
    /// `len(b)` / `autojunk` (`b2j` purged of junk, `bpopular` empty).
    Popular,
    /// Finished.
    Done,
}

/// `__chain_b` in progress.
pub(super) struct ChainBuilder {
    pub(super) chain: Chain,
    pub(super) phase: Phase,
    /// The junk ids found so far, in `b2j` order.
    pub(super) junk_order: Vec<u32>,
}

/// A source of `isjunk` / `autojunk`, read when `__chain_b` reads them.
pub(super) trait ChainParams {
    fn isjunk(&mut self, interp: &mut Interpreter) -> Result<Value>;
    fn autojunk(&mut self, interp: &mut Interpreter) -> Result<Value>;
}

/// Fixed parameters (the internal matcher's).
pub(super) struct FixedParams<'a> {
    pub(super) isjunk: &'a Value,
    pub(super) autojunk: &'a Value,
}

impl ChainParams for FixedParams<'_> {
    fn isjunk(&mut self, _interp: &mut Interpreter) -> Result<Value> {
        Ok(self.isjunk.clone())
    }

    fn autojunk(&mut self, _interp: &mut Interpreter) -> Result<Value> {
        Ok(self.autojunk.clone())
    }
}

/// `re.compile(r"\s*(?:#\s*)?$").match(line) is not None`.
pub(super) fn is_line_junk_text(line: &str) -> bool {
    let is_space = |c: char| pyrust_builtins::string::is_python_space_cp(c as u32);
    let rest = line.trim_start_matches(is_space);
    let rest = rest.strip_prefix('#').unwrap_or(rest);
    rest.chars().all(is_space)
}

/// `IS_CHARACTER_JUNK(ch)` (`ch in " \t"`) for a `str` element.
pub(super) fn is_character_junk_text(ch: &str) -> bool {
    " \t".contains(ch)
}

impl ChainBuilder {
    fn new(table: Table) -> Self {
        Self {
            chain: Chain {
                table,
                dict: RefCell::new(None),
                keys: Vec::new(),
                b_ids: Vec::new(),
                b2j: Vec::new(),
                counts: Vec::new(),
                junk: Vec::new(),
                popular: Vec::new(),
            },
            phase: Phase::Index,
            junk_order: Vec::new(),
        }
    }

    fn push_new(&mut self, key: Value, j: usize) -> u32 {
        let id = self.chain.keys.len() as u32;
        self.chain.keys.push(key);
        self.chain.b2j.push(vec![j]);
        self.chain.b_ids.push(id);
        id
    }

    fn push_seen(&mut self, id: u32, j: usize) {
        self.chain.b2j[id as usize].push(j);
        self.chain.b_ids.push(id);
    }

    /// `for i, elt in enumerate(b): b2j.setdefault(elt, []).append(i)`.
    fn index(&mut self, interp: &mut Interpreter, b: &Value) -> Result<()> {
        match &mut self.chain.table {
            Table::Chars(map) => {
                let text = b.as_str().unwrap_or_default().to_string();
                let mut map = std::mem::take(map);
                for (j, c) in text.chars().enumerate() {
                    match map.get(&c) {
                        Some(&id) => self.push_seen(id, j),
                        None => {
                            let id = self.push_new(Value::string(c.to_string()), j);
                            map.insert(c, id);
                        }
                    }
                }
                self.chain.table = Table::Chars(map);
            }
            Table::Bytes(_) => {
                let data: Vec<u8> = match b.kind() {
                    ValueKind::Bytes(data) => data.to_vec(),
                    _ => Vec::new(),
                };
                let mut ids = Box::new([NO_ID; 256]);
                for (j, byte) in data.into_iter().enumerate() {
                    let slot = &mut ids[usize::from(byte)];
                    if *slot == NO_ID {
                        *slot = self.push_new(Value::int(i64::from(byte)), j);
                    } else {
                        self.push_seen(*slot, j);
                    }
                }
                self.chain.table = Table::Bytes(ids);
            }
            Table::Dict(dict) => {
                let dict = dict.clone();
                let add = |this: &mut Self, interp: &mut Interpreter, elt: Value| {
                    let j = this.chain.b_ids.len();
                    match interp.dict_lookup_value(&dict, &elt)? {
                        Some((id, _)) => this.push_seen(id as u32, j),
                        None => {
                            interp.dict_set_value(&dict, elt.clone(), Value::none())?;
                            this.push_new(elt, j);
                        }
                    }
                    Ok::<(), PyError>(())
                };
                if let Some(items) = b.list_with(Vec::clone) {
                    for elt in items {
                        add(self, interp, elt)?;
                    }
                } else if let Some(items) = b.as_tuple() {
                    for elt in items.iter().cloned() {
                        add(self, interp, elt)?;
                    }
                } else {
                    let iter = PyIter::new(interp, b)?;
                    while let Some(elt) = iter.next(interp)? {
                        add(self, interp, elt)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The `isjunk` purge.
    fn purge_junk(&mut self, interp: &mut Interpreter, isjunk: &Value) -> Result<()> {
        let n = self.chain.keys.len();
        self.chain.junk = vec![false; n];
        self.chain.popular = vec![false; n];
        if !truthy(interp, isjunk)? {
            return Ok(());
        }
        let char_junk = is_stock_character_junk(isjunk);
        let line_junk = is_stock_line_junk(isjunk);
        for id in 0..n {
            let key = self.chain.keys[id].clone();
            let native = if char_junk || line_junk {
                str_of(&key).map(|text| {
                    if char_junk {
                        is_character_junk_text(&text)
                    } else {
                        is_line_junk_text(&text)
                    }
                })
            } else {
                None
            };
            let is_junk = match native {
                Some(verdict) => verdict,
                None => {
                    let verdict = call(interp, isjunk.clone(), std::slice::from_ref(&key))?;
                    truthy(interp, &verdict)?
                }
            };
            if is_junk {
                self.chain.junk[id] = true;
                self.junk_order.push(id as u32);
            }
        }
        for id in &self.junk_order {
            self.chain.b2j[*id as usize] = Vec::new();
        }
        Ok(())
    }

    /// The popular-element purge (`n` is `len(b)`).
    fn purge_popular(
        &mut self,
        interp: &mut Interpreter,
        n: usize,
        autojunk: &Value,
    ) -> Result<()> {
        if truthy(interp, autojunk)? && n >= 200 {
            let ntest = n / 100 + 1;
            for (id, idxs) in self.chain.b2j.iter_mut().enumerate() {
                if !self.chain.junk[id] && idxs.len() > ntest {
                    self.chain.popular[id] = true;
                    *idxs = Vec::new();
                }
            }
        }
        Ok(())
    }

    /// Run `__chain_b` for `b`.  On failure `self` keeps the partial state
    /// (see [`Phase`]).
    pub(super) fn run(
        &mut self,
        interp: &mut Interpreter,
        b: &Value,
        params: &mut dyn ChainParams,
    ) -> Result<()> {
        self.index(interp, b)?;
        self.chain.counts = self.chain.b2j.iter().map(Vec::len).collect();
        self.phase = Phase::Junk;
        let isjunk = params.isjunk(interp)?;
        self.purge_junk(interp, &isjunk)?;
        self.phase = Phase::Popular;
        let n = match &self.chain.table {
            Table::Chars(_) | Table::Bytes(_) => self.chain.b_ids.len(),
            Table::Dict(_) => len_of(interp, b)?,
        };
        let autojunk = params.autojunk(interp)?;
        self.purge_popular(interp, n, &autojunk)?;
        self.phase = Phase::Done;
        Ok(())
    }

    /// A builder for `b`.
    pub(super) fn for_seq(b: &Value) -> Self {
        let table = match b.kind() {
            ValueKind::Str(_) => Table::Chars(FxHashMap::default()),
            ValueKind::Bytes(_) => Table::Bytes(Box::new([NO_ID; 256])),
            _ => Table::Dict(Value::dict(PyDict::default())),
        };
        Self::new(table)
    }
}

impl Chain {
    /// `__chain_b` for `b` with fixed parameters.
    pub(super) fn build(
        interp: &mut Interpreter,
        b: &Value,
        isjunk: &Value,
        autojunk: &Value,
    ) -> Result<Self> {
        let mut builder = ChainBuilder::for_seq(b);
        builder.run(interp, b, &mut FixedParams { isjunk, autojunk })?;
        Ok(builder.chain)
    }

    /// The `b2j` / `bjunk` / `bpopular` key of element `id`.
    pub(super) fn pykey(&self, interp: &mut Interpreter, id: usize) -> Result<PyKey> {
        match &self.table {
            Table::Chars(_) => Ok(PyKey::Str(self.keys[id].clone())),
            Table::Bytes(_) => Ok(PyKey::Int(self.keys[id].as_int().unwrap_or(0))),
            Table::Dict(dict) => {
                let key = dict
                    .dict_with(|d| d.get_index(id).map(|(key, _)| key.clone()))
                    .flatten();
                match key {
                    Some(key) => Ok(key),
                    None => interp.value_to_pykey(&self.keys[id]),
                }
            }
        }
    }

    /// The private dict of the keys (entry position = id).
    fn key_dict(&self, interp: &mut Interpreter) -> Result<Value> {
        if let Table::Dict(dict) = &self.table {
            return Ok(dict.clone());
        }
        if let Some(dict) = self.dict.borrow().clone() {
            return Ok(dict);
        }
        let mut dict = PyDict::default();
        for id in 0..self.keys.len() {
            dict.insert(self.pykey(interp, id)?, Value::none());
        }
        let dict = Value::dict(dict);
        *self.dict.borrow_mut() = Some(dict.clone());
        Ok(dict)
    }

    /// The id of an element equal to `elt`, or [`NO_ID`].
    pub(super) fn lookup(&self, interp: &mut Interpreter, elt: &Value) -> Result<u32> {
        match (&self.table, elt.kind()) {
            (Table::Chars(map), ValueKind::Str(s)) => {
                let mut chars = s.chars();
                return Ok(match (chars.next(), chars.next()) {
                    (Some(c), None) => map.get(&c).copied().unwrap_or(NO_ID),
                    _ => NO_ID,
                });
            }
            (Table::Bytes(ids), ValueKind::Int(n)) => {
                return Ok(u8::try_from(n).map_or(NO_ID, |byte| ids[usize::from(byte)]));
            }
            (Table::Bytes(ids), ValueKind::Bool(b)) => return Ok(ids[usize::from(b)]),
            _ => {}
        }
        let dict = self.key_dict(interp)?;
        Ok(interp
            .dict_lookup_value(&dict, elt)?
            .map_or(NO_ID, |(id, _)| id as u32))
    }

    /// The ids of the elements of `a` (`a[i]` for `i in range(len(a))`).
    pub(super) fn encode(&self, interp: &mut Interpreter, a: &Value) -> Result<Vec<u32>> {
        match (&self.table, a.kind()) {
            (Table::Chars(map), ValueKind::Str(s)) => {
                return Ok(s
                    .chars()
                    .map(|c| map.get(&c).copied().unwrap_or(NO_ID))
                    .collect());
            }
            (Table::Bytes(ids), ValueKind::Bytes(data)) => {
                return Ok(data.iter().map(|byte| ids[usize::from(*byte)]).collect());
            }
            _ => {}
        }
        let items = seq_items(interp, a)?;
        let mut ids = Vec::with_capacity(items.len());
        for elt in &items {
            ids.push(self.lookup(interp, elt)?);
        }
        Ok(ids)
    }

    pub(super) fn len(&self) -> usize {
        self.b_ids.len()
    }

    /// `b[j] in bjunk`.
    fn is_bjunk(&self, j: usize) -> bool {
        self.junk[self.b_ids[j] as usize]
    }

    fn same(&self, a_ids: &[u32], i: usize, j: usize) -> bool {
        let id = a_ids[i];
        id != NO_ID && id == self.b_ids[j]
    }
}

/// The elements of a sequence, as `a[i]` reads them.
pub(super) fn seq_items(interp: &mut Interpreter, seq: &Value) -> Result<Vec<Value>> {
    match seq.kind() {
        ValueKind::Str(s) => return Ok(s.chars().map(|c| Value::string(c.to_string())).collect()),
        ValueKind::Bytes(data) => {
            return Ok(data.iter().map(|b| Value::int(i64::from(*b))).collect());
        }
        ValueKind::Tuple(items) => return Ok(items.to_vec()),
        _ => {}
    }
    if let Some(items) = seq.list_with(Vec::clone) {
        return Ok(items);
    }
    let n = len_of(interp, seq)?;
    let mut items = Vec::with_capacity(n);
    for i in 0..n {
        items.push(item(interp, seq, i as i64)?);
    }
    Ok(items)
}

/// `len(a)` of an `a` whose ids are known (`str` lengths count characters).
pub(super) fn seq_len(interp: &mut Interpreter, seq: &Value) -> Result<usize> {
    match seq.kind() {
        ValueKind::Str(s) => Ok(char_count(s)),
        _ => len_of(interp, seq),
    }
}

/// `j2len` of `find_longest_match` as two dense arrays (index `j + 1`) that
/// are reset after every use.
pub(super) struct Scratch {
    prev: Vec<usize>,
    cur: Vec<usize>,
    prev_touched: Vec<usize>,
    cur_touched: Vec<usize>,
}

impl Scratch {
    pub(super) fn new(lb: usize) -> Self {
        Self {
            prev: vec![0; lb + 1],
            cur: vec![0; lb + 1],
            prev_touched: Vec::new(),
            cur_touched: Vec::new(),
        }
    }

    fn reset(&mut self) {
        for &t in &self.prev_touched {
            self.prev[t] = 0;
        }
        for &t in &self.cur_touched {
            self.cur[t] = 0;
        }
        self.prev_touched.clear();
        self.cur_touched.clear();
    }
}

/// `find_longest_match(alo, ahi, blo, bhi)` with `0 <= alo`, `ahi <= len(a)`,
/// `0 <= blo`, `bhi <= len(b)`.
pub(super) fn longest_match(
    chain: &Chain,
    a_ids: &[u32],
    (alo, ahi, blo, bhi): (usize, usize, usize, usize),
    scratch: &mut Scratch,
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
    for (i, &id) in a_ids.iter().enumerate().take(ahi).skip(alo) {
        if id != NO_ID {
            for &j in &chain.b2j[id as usize] {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = scratch.prev[j] + 1;
                scratch.cur[j + 1] = k;
                scratch.cur_touched.push(j + 1);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        for &t in &scratch.prev_touched {
            scratch.prev[t] = 0;
        }
        std::mem::swap(&mut scratch.prev, &mut scratch.cur);
        std::mem::swap(&mut scratch.prev_touched, &mut scratch.cur_touched);
        scratch.cur_touched.clear();
    }
    scratch.reset();

    // Extend the best by non-junk elements on each end.
    while besti > alo
        && bestj > blo
        && !chain.is_bjunk(bestj - 1)
        && chain.same(a_ids, besti - 1, bestj - 1)
    {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && !chain.is_bjunk(bestj + bestsize)
        && chain.same(a_ids, besti + bestsize, bestj + bestsize)
    {
        bestsize += 1;
    }
    // Suck up the matching junk on each side.
    while besti > alo
        && bestj > blo
        && chain.is_bjunk(bestj - 1)
        && chain.same(a_ids, besti - 1, bestj - 1)
    {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && chain.is_bjunk(bestj + bestsize)
        && chain.same(a_ids, besti + bestsize, bestj + bestsize)
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

pub(super) type Block = (usize, usize, usize);

/// `get_matching_blocks()` (the `(la, lb, 0)` sentinel included).
pub(super) fn matching_blocks(chain: &Chain, a_ids: &[u32], la: usize, lb: usize) -> Vec<Block> {
    let mut scratch = Scratch::new(chain.len().max(lb));
    let mut queue = vec![(0, la, 0, lb)];
    let mut blocks = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(chain, a_ids, (alo, ahi, blo, bhi), &mut scratch);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    blocks.sort_unstable();
    collapse(blocks, la, lb)
}

/// Merge adjacent equal blocks and append the sentinel.
pub(super) fn collapse(blocks: Vec<Block>, la: usize, lb: usize) -> Vec<Block> {
    let (mut i1, mut j1, mut k1) = (0, 0, 0);
    let mut non_adjacent = Vec::with_capacity(blocks.len() + 1);
    for (i2, j2, k2) in blocks {
        if i1 + k1 == i2 && j1 + k1 == j2 {
            k1 += k2;
        } else {
            if k1 > 0 {
                non_adjacent.push((i1, j1, k1));
            }
            (i1, j1, k1) = (i2, j2, k2);
        }
    }
    if k1 > 0 {
        non_adjacent.push((i1, j1, k1));
    }
    non_adjacent.push((la, lb, 0));
    non_adjacent
}

/// An opcode tag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tag {
    Replace,
    Delete,
    Insert,
    Equal,
}

impl Tag {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Delete => "delete",
            Self::Insert => "insert",
            Self::Equal => "equal",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "replace" => Self::Replace,
            "delete" => Self::Delete,
            "insert" => Self::Insert,
            "equal" => Self::Equal,
            _ => return None,
        })
    }
}

/// `(tag, i1, i2, j1, j2)`.
pub(super) type Opcode = (Tag, usize, usize, usize, usize);

/// `get_opcodes()` from matching blocks.
pub(super) fn opcodes(blocks: &[Block]) -> Vec<Opcode> {
    let (mut i, mut j) = (0, 0);
    let mut answer = Vec::with_capacity(blocks.len() * 2);
    for &(ai, bj, size) in blocks {
        let tag = if i < ai && j < bj {
            Some(Tag::Replace)
        } else if i < ai {
            Some(Tag::Delete)
        } else if j < bj {
            Some(Tag::Insert)
        } else {
            None
        };
        if let Some(tag) = tag {
            answer.push((tag, i, ai, j, bj));
        }
        (i, j) = (ai + size, bj + size);
        if size > 0 {
            answer.push((Tag::Equal, ai, i, bj, j));
        }
    }
    answer
}

/// `(tag, i1, i2, j1, j2)` as a Python tuple.
pub(super) fn opcode_value(op: &Opcode) -> Value {
    use super::support::usize_value;
    Value::tuple(vec![
        Value::string(op.0.name()),
        usize_value(op.1),
        usize_value(op.2),
        usize_value(op.3),
        usize_value(op.4),
    ])
}

/// The number of `quick_ratio` matches: the size of the multiset
/// intersection of `a` and `b`.
pub(super) fn quick_matches(chain: &Chain, a_ids: &[u32]) -> usize {
    let mut avail: Vec<usize> = chain.counts.clone();
    let mut matches = 0;
    for &id in a_ids {
        if id != NO_ID {
            let slot = &mut avail[id as usize];
            if *slot > 0 {
                *slot -= 1;
                matches += 1;
            }
        }
    }
    matches
}

/// A Python `set` of the elements whose `flags` are set.
pub(super) fn key_set(
    interp: &mut Interpreter,
    chain: &Chain,
    ids: impl IntoIterator<Item = usize>,
) -> Result<Value> {
    let mut set = PySet::default();
    for id in ids {
        set.insert(chain.pykey(interp, id)?);
    }
    Ok(Value::set(set))
}

// --- the internal matcher ---------------------------------------------------------

/// A `SequenceMatcher` that is never visible to Python code.
pub(super) struct Matcher {
    isjunk: Value,
    autojunk: Value,
    a: Value,
    b: Value,
    /// `set_seq1` / `set_seq2` ran past their `is` check (so the
    /// `matching_blocks` / `opcodes` attributes exist).
    has_caches: bool,
    chain: Option<Rc<Chain>>,
    a_ids: Option<Rc<Vec<u32>>>,
    blocks: Option<Rc<Vec<Block>>>,
    opcodes: Option<Rc<Vec<Opcode>>>,
}

fn missing_attribute(name: &str) -> PyError {
    PyError::named(
        "AttributeError",
        format!("'SequenceMatcher' object has no attribute '{name}'"),
    )
}

impl Matcher {
    /// `SequenceMatcher(isjunk, a, b)`.
    pub(super) fn new(interp: &mut Interpreter, isjunk: Value, a: Value, b: Value) -> Result<Self> {
        let mut matcher = Self {
            isjunk,
            autojunk: Value::bool_(true),
            a: Value::none(),
            b: Value::none(),
            has_caches: false,
            chain: None,
            a_ids: None,
            blocks: None,
            opcodes: None,
        };
        matcher.set_seq1(a);
        matcher.set_seq2(interp, b)?;
        Ok(matcher)
    }

    pub(super) fn set_seq1(&mut self, a: Value) {
        if a.is_identical_to(&self.a) {
            return;
        }
        self.a = a;
        self.a_ids = None;
        self.blocks = None;
        self.opcodes = None;
        self.has_caches = true;
    }

    pub(super) fn set_seq2(&mut self, interp: &mut Interpreter, b: Value) -> Result<()> {
        if b.is_identical_to(&self.b) {
            return Ok(());
        }
        self.b = b;
        self.blocks = None;
        self.opcodes = None;
        self.has_caches = true;
        self.a_ids = None;
        self.chain = None;
        let b = self.b.clone();
        self.chain = Some(Rc::new(Chain::build(
            interp,
            &b,
            &self.isjunk,
            &self.autojunk,
        )?));
        Ok(())
    }

    fn chain(&self, interp: &mut Interpreter) -> Result<Rc<Chain>> {
        match &self.chain {
            Some(chain) => Ok(Rc::clone(chain)),
            None => {
                // `b` was never set: the source fails on `len(self.b)` (or on
                // the missing `b2j`).
                len_of(interp, &self.b)?;
                Err(missing_attribute("b2j"))
            }
        }
    }

    fn a_ids(&mut self, interp: &mut Interpreter, chain: &Chain) -> Result<Rc<Vec<u32>>> {
        if let Some(ids) = &self.a_ids {
            return Ok(Rc::clone(ids));
        }
        let a = self.a.clone();
        let ids = Rc::new(chain.encode(interp, &a)?);
        self.a_ids = Some(Rc::clone(&ids));
        Ok(ids)
    }

    /// `get_matching_blocks()`.
    pub(super) fn matching_blocks(&mut self, interp: &mut Interpreter) -> Result<Rc<Vec<Block>>> {
        if !self.has_caches {
            return Err(missing_attribute("matching_blocks"));
        }
        if let Some(blocks) = &self.blocks {
            return Ok(Rc::clone(blocks));
        }
        let a = self.a.clone();
        let la = seq_len(interp, &a)?;
        let b = self.b.clone();
        let lb = seq_len(interp, &b)?;
        let chain = self.chain(interp)?;
        let a_ids = self.a_ids(interp, &chain)?;
        if a_ids.len() != la || chain.len() != lb {
            return Err(PyError::named(
                "IndexError",
                "list index out of range".to_string(),
            ));
        }
        let blocks = Rc::new(matching_blocks(&chain, &a_ids, la, lb));
        self.blocks = Some(Rc::clone(&blocks));
        Ok(blocks)
    }

    /// `get_opcodes()`.
    pub(super) fn opcodes(&mut self, interp: &mut Interpreter) -> Result<Rc<Vec<Opcode>>> {
        if !self.has_caches {
            return Err(missing_attribute("opcodes"));
        }
        if let Some(codes) = &self.opcodes {
            return Ok(Rc::clone(codes));
        }
        let blocks = self.matching_blocks(interp)?;
        let codes = Rc::new(opcodes(&blocks));
        self.opcodes = Some(Rc::clone(&codes));
        Ok(codes)
    }

    fn lengths(&self, interp: &mut Interpreter) -> Result<(usize, usize)> {
        let a = self.a.clone();
        let b = self.b.clone();
        Ok((seq_len(interp, &a)?, seq_len(interp, &b)?))
    }

    /// `ratio()`.
    pub(super) fn ratio(&mut self, interp: &mut Interpreter) -> Result<f64> {
        let blocks = self.matching_blocks(interp)?;
        let matches: usize = blocks.iter().map(|block| block.2).sum();
        let (la, lb) = self.lengths(interp)?;
        Ok(ratio_f64(matches, la + lb))
    }

    /// `quick_ratio()`.
    pub(super) fn quick_ratio(&mut self, interp: &mut Interpreter) -> Result<f64> {
        let chain = self.chain(interp)?;
        let a_ids = self.a_ids(interp, &chain)?;
        let matches = quick_matches(&chain, &a_ids);
        let (la, lb) = self.lengths(interp)?;
        Ok(ratio_f64(matches, la + lb))
    }

    /// `real_quick_ratio()`.
    pub(super) fn real_quick_ratio(&mut self, interp: &mut Interpreter) -> Result<f64> {
        let (la, lb) = self.lengths(interp)?;
        Ok(ratio_f64(la.min(lb), la + lb))
    }
}

/// `_calculate_ratio(matches, length)`.
pub(super) fn ratio_f64(matches: usize, length: usize) -> f64 {
    if length > 0 {
        2.0 * matches as f64 / length as f64
    } else {
        1.0
    }
}
