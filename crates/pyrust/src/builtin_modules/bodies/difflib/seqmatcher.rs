//! The Python-visible `SequenceMatcher` class and `get_close_matches`.
//!
//! Every method works through the instance attributes exactly as the Python
//! source does (`self.a`, `self.b`, `self.b2j`, `self.bjunk`,
//! `self.matching_blocks`, `self.opcodes`, `self.fullbcount`), and calls the
//! other methods through `self`.  `__chain_b` additionally keeps the interned
//! [`Chain`] in the instance's native state; a computation uses it only while
//! `self.b`, `self.b2j` and `self.bjunk` still are the objects it built (and
//! a mutable `b` still holds the same elements).  Anything else — attributes
//! replaced by hand, a copied instance, negative or out-of-range indices —
//! runs the generic code, which evaluates the source's expressions on the
//! Python objects.

use std::collections::VecDeque;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::args::{self, bind};
use super::dispatch::{NativeId, resolve};
use super::matcher::{
    Chain, ChainBuilder, ChainParams, Matcher, Phase, Scratch, collapse, key_set, longest_match,
    matching_blocks, quick_matches,
};
use super::support::{
    GenBody, PyIter, arith, call, collect, compare, generator, global, index_i64, is_stock,
    item_at, len_of, make_match, match_of, max2, min2, percent, ratio_value, set_item, small_int,
    truthy, tuple_items, unpack, unpack_ints, usize_value, value_error,
};

const STATE_NAME: &str = "SequenceMatcher";

/// The objects `__chain_b` built and the interned chain behind them.
struct ChainRecord {
    chain: Rc<Chain>,
    b: Value,
    b2j: Value,
    b2j_len: usize,
    bjunk: Value,
    bjunk_len: usize,
    /// The elements of a mutable `b` when the chain was built.
    b_items: Option<Vec<Value>>,
    /// The `fullbcount` dict `quick_ratio` materialised from the chain.
    fullbcount: Option<(Value, usize)>,
}

/// The ids of the last `a` encoded against the chain.
struct ACache {
    a: Value,
    items: Option<Vec<Value>>,
    ids: Rc<Vec<u32>>,
}

/// The native state of a `SequenceMatcher` instance.
#[derive(Default)]
pub(super) struct SmState {
    record: Option<ChainRecord>,
    a_cache: Option<ACache>,
}

/// Run `f` on the native state of `this`, creating it for instances of a
/// stock `SequenceMatcher` (or a subclass).  Anything else (a method applied
/// to a foreign object) gets no native state and takes the generic paths.
fn with_state<R>(this: &Value, f: impl FnOnce(&mut SmState) -> R) -> Option<R> {
    let instance = this.as_py_instance_rc()?;
    if !native_state::has_native_state::<SmState>(this) {
        let class = Rc::clone(&instance.borrow().class);
        if !super::support::is_stock_subclass(&class, |state| &state.sequence_matcher) {
            return None;
        }
        native_state::set_native_state(this, SmState::default()).ok()?;
    }
    native_state::with_native_state_mut::<SmState, R>(this, STATE_NAME, |state| Ok(f(state))).ok()
}

/// Containers whose elements cannot change behind the chain's back.
fn is_immutable_seq(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::Str(_) | ValueKind::Bytes(_) | ValueKind::Tuple(_)
    )
}

/// The elements of a mutable sequence, for identity snapshots.
fn snapshot(interp: &mut Interpreter, value: &Value) -> Result<Option<Vec<Value>>> {
    if is_immutable_seq(value) {
        return Ok(None);
    }
    if let Some(items) = value.list_with(Vec::clone) {
        return Ok(Some(items));
    }
    Ok(Some(collect(interp, value)?))
}

fn same_items(interp: &mut Interpreter, value: &Value, items: &Option<Vec<Value>>) -> Result<bool> {
    let Some(items) = items else {
        return Ok(true);
    };
    if let Some(same) = value.list_with(|now| {
        now.len() == items.len() && now.iter().zip(items).all(|(x, y)| x.is_identical_to(y))
    }) {
        return Ok(same);
    }
    let now = collect(interp, value)?;
    Ok(now.len() == items.len() && now.iter().zip(items).all(|(x, y)| x.is_identical_to(y)))
}

fn set_len(value: &Value) -> Option<usize> {
    value.as_set().map(|set| set.len())
}

fn dict_len(value: &Value) -> Option<usize> {
    value.as_dict().map(|dict| dict.len())
}

/// The chain for `(b, b2j, bjunk)` when they still are `__chain_b`'s.
fn valid_chain(
    interp: &mut Interpreter,
    this: &Value,
    b: &Value,
    b2j: &Value,
    bjunk: &Value,
) -> Result<Option<Rc<Chain>>> {
    let found = with_state(this, |state| {
        let record = state.record.as_ref()?;
        let fresh = record.b.is_identical_to(b)
            && record.b2j.is_identical_to(b2j)
            && dict_len(b2j) == Some(record.b2j_len)
            && record.bjunk.is_identical_to(bjunk)
            && set_len(bjunk) == Some(record.bjunk_len);
        fresh.then(|| (Rc::clone(&record.chain), record.b_items.clone()))
    })
    .flatten();
    let Some((chain, items)) = found else {
        return Ok(None);
    };
    Ok(same_items(interp, b, &items)?.then_some(chain))
}

/// The ids of `a` against `chain`, cached while `a` is unchanged.
fn a_ids(interp: &mut Interpreter, this: &Value, chain: &Chain, a: &Value) -> Result<Rc<Vec<u32>>> {
    let cached = with_state(this, |state| {
        state
            .a_cache
            .as_ref()
            .filter(|cache| cache.a.is_identical_to(a))
            .map(|cache| (Rc::clone(&cache.ids), cache.items.clone()))
    })
    .flatten();
    if let Some((ids, items)) = cached
        && same_items(interp, a, &items)?
    {
        return Ok(ids);
    }
    let ids = Rc::new(chain.encode(interp, a)?);
    let items = snapshot(interp, a)?;
    with_state(this, |state| {
        state.a_cache = Some(ACache {
            a: a.clone(),
            items,
            ids: Rc::clone(&ids),
        });
    });
    Ok(ids)
}

fn attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr(this, name)
}

fn set_attr(interp: &mut Interpreter, this: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(this.clone(), name, value)
}

/// `self.<method>(*pos)` for a method resolved to Python code.
fn call_resolved(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    call(interp, callee, pos)
}

// --- __init__ / set_seqs / set_seq1 / set_seq2 / __chain_b ------------------------------

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::SM_INIT, args)?;
    let this = b.or_none(0);
    let isjunk = b.or_none(1);
    let a = b.or(2, || Value::string(""));
    let seq_b = b.or(3, || Value::string(""));
    let autojunk = b.or(4, || Value::bool_(true));
    let _frame = super::support::frame(interp)?;
    set_attr(interp, &this, "isjunk", isjunk)?;
    set_attr(interp, &this, "a", Value::none())?;
    set_attr(interp, &this, "b", Value::none())?;
    set_attr(interp, &this, "autojunk", autojunk)?;
    set_seqs(interp, &this, a, seq_b)?;
    Ok(Value::none())
}

/// `self.set_seqs(a, b)`.
fn set_seqs(interp: &mut Interpreter, this: &Value, a: Value, b: Value) -> Result<()> {
    match resolve(interp, this, NativeId::SetSeqs)? {
        None => set_seqs_body(interp, this, a, b),
        Some(callee) => call_resolved(interp, callee, &[a, b]).map(drop),
    }
}

fn set_seqs_body(interp: &mut Interpreter, this: &Value, a: Value, b: Value) -> Result<()> {
    match resolve(interp, this, NativeId::SetSeq1)? {
        None => set_seq1_body(interp, this, a)?,
        Some(callee) => drop(call_resolved(interp, callee, &[a])?),
    }
    match resolve(interp, this, NativeId::SetSeq2)? {
        None => set_seq2_body(interp, this, b),
        Some(callee) => call_resolved(interp, callee, &[b]).map(drop),
    }
}

pub(super) fn set_seqs_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::SM_SET_SEQS, args)?;
    let this = bound.or_none(0);
    let a = bound.or_none(1);
    let b = bound.or_none(2);
    let _frame = super::support::frame(interp)?;
    set_seqs_body(interp, &this, a, b)?;
    Ok(Value::none())
}

fn set_seq1_body(interp: &mut Interpreter, this: &Value, a: Value) -> Result<()> {
    let current = attr(interp, this, "a")?;
    if a.is_identical_to(&current) {
        return Ok(());
    }
    set_attr(interp, this, "a", a)?;
    set_attr(interp, this, "matching_blocks", Value::none())?;
    set_attr(interp, this, "opcodes", Value::none())
}

pub(super) fn set_seq1_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::SM_SET_SEQ1, args)?;
    let this = bound.or_none(0);
    let a = bound.or_none(1);
    let _frame = super::support::frame(interp)?;
    set_seq1_body(interp, &this, a)?;
    Ok(Value::none())
}

fn set_seq2_body(interp: &mut Interpreter, this: &Value, b: Value) -> Result<()> {
    let current = attr(interp, this, "b")?;
    if b.is_identical_to(&current) {
        return Ok(());
    }
    set_attr(interp, this, "b", b)?;
    set_attr(interp, this, "matching_blocks", Value::none())?;
    set_attr(interp, this, "opcodes", Value::none())?;
    set_attr(interp, this, "fullbcount", Value::none())?;
    match resolve(interp, this, NativeId::ChainB)? {
        None => chain_b_body(interp, this),
        Some(callee) => call_resolved(interp, callee, &[]).map(drop),
    }
}

pub(super) fn set_seq2_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::SM_SET_SEQ2, args)?;
    let this = bound.or_none(0);
    let b = bound.or_none(1);
    let _frame = super::support::frame(interp)?;
    set_seq2_body(interp, &this, b)?;
    Ok(Value::none())
}

/// `isjunk` / `autojunk` read from the instance when `__chain_b` reads them.
struct AttrParams<'a> {
    this: &'a Value,
}

impl ChainParams for AttrParams<'_> {
    fn isjunk(&mut self, interp: &mut Interpreter) -> Result<Value> {
        interp.get_attr(self.this, "isjunk")
    }

    fn autojunk(&mut self, interp: &mut Interpreter) -> Result<Value> {
        interp.get_attr(self.this, "autojunk")
    }
}

/// The `b2j` dict of a (possibly partial) chain.
fn b2j_value(interp: &mut Interpreter, builder: &ChainBuilder) -> Result<Value> {
    let chain = &builder.chain;
    let mut dict = PyDict::default();
    for id in 0..chain.keys.len() {
        let junk = chain.junk.get(id).copied().unwrap_or(false);
        let popular = chain.popular.get(id).copied().unwrap_or(false);
        if (builder.phase >= Phase::Popular && junk) || (builder.phase == Phase::Done && popular) {
            continue;
        }
        let indices = chain.b2j[id].iter().map(|&j| usize_value(j)).collect();
        dict.insert(chain.pykey(interp, id)?, Value::list(indices));
    }
    Ok(Value::dict(dict))
}

fn chain_b_body(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let b = attr(interp, this, "b")?;
    with_state(this, |state| {
        state.record = None;
        state.a_cache = None;
    });
    let mut builder = ChainBuilder::for_seq(&b);
    let result = builder.run(interp, &b, &mut AttrParams { this });

    let b2j = b2j_value(interp, &builder)?;
    set_attr(interp, this, "b2j", b2j.clone())?;
    let mut bjunk = None;
    if builder.phase >= Phase::Junk {
        let junk = builder.junk_order.iter().map(|&id| id as usize);
        let set = key_set(interp, &builder.chain, junk)?;
        set_attr(interp, this, "bjunk", set.clone())?;
        bjunk = Some(set);
    }
    if builder.phase >= Phase::Popular {
        let popular: Vec<usize> = if builder.phase == Phase::Done {
            (0..builder.chain.keys.len())
                .filter(|&id| builder.chain.popular[id])
                .collect()
        } else {
            Vec::new()
        };
        let set = key_set(interp, &builder.chain, popular)?;
        set_attr(interp, this, "bpopular", set)?;
    }
    result?;

    let bjunk = bjunk.unwrap_or_else(Value::none);
    let b_items = snapshot(interp, &b)?;
    let record = ChainRecord {
        b2j_len: dict_len(&b2j).unwrap_or(0),
        bjunk_len: set_len(&bjunk).unwrap_or(0),
        chain: Rc::new(builder.chain),
        b,
        b2j,
        bjunk,
        b_items,
        fullbcount: None,
    };
    with_state(this, |state| state.record = Some(record));
    Ok(())
}

pub(super) fn chain_b_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::SM_CHAIN_B, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    chain_b_body(interp, &this)?;
    Ok(Value::none())
}

// --- find_longest_match ---------------------------------------------------------------

/// `0 <= value <= len` as a native index.
fn native_bound(value: &Value, len: usize) -> Option<usize> {
    let n = small_int(value)?;
    let n = usize::try_from(n).ok()?;
    (n <= len).then_some(n)
}

/// `b[x] in bjunk` through `bjunk.__contains__`.
fn contains(interp: &mut Interpreter, container: &Value, x: &Value) -> Result<bool> {
    if container.as_set().is_some() {
        let found = interp.eval_binary(x.clone(), BinaryOp::In, container.clone())?;
        return truthy(interp, &found);
    }
    let found =
        super::support::call_method(interp, container, "__contains__", std::slice::from_ref(x))?;
    truthy(interp, &found)
}

/// `b2j.get(x, nothing)`.
fn b2j_get(interp: &mut Interpreter, b2j: &Value, x: &Value) -> Result<Vec<Value>> {
    let found = if b2j.as_dict().is_some() {
        interp.dict_lookup_value(b2j, x)?.map(|(_, value)| value)
    } else {
        let get = interp.get_attr(b2j, "get")?;
        Some(call(interp, get, &[x.clone(), Value::list(Vec::new())])?)
    };
    match found {
        Some(value) => collect(interp, &value),
        None => Ok(Vec::new()),
    }
}

/// `find_longest_match` evaluated on the Python objects.
#[allow(clippy::too_many_arguments)]
fn longest_match_generic(
    interp: &mut Interpreter,
    a: &Value,
    b: &Value,
    b2j: &Value,
    bjunk: &Value,
    alo: &Value,
    ahi: &Value,
    blo: &Value,
    bhi: &Value,
) -> Result<Value> {
    let start = index_i64(interp, alo)?;
    let stop = index_i64(interp, ahi)?;
    let one = Value::int(1);
    let (mut besti, mut bestj, mut bestsize) = (alo.clone(), blo.clone(), Value::int(0));
    let mut j2len = Value::dict(PyDict::default());
    for i in start..stop.max(start) {
        let newj2len = Value::dict(PyDict::default());
        let ai = item_at(interp, a, &Value::int(i))?;
        for j in b2j_get(interp, b2j, &ai)? {
            if compare(interp, &j, BinaryOp::Lt, blo)? {
                continue;
            }
            if compare(interp, &j, BinaryOp::Ge, bhi)? {
                break;
            }
            let prev = arith(interp, &j, BinaryOp::Sub, &one)?;
            let base = interp
                .dict_lookup_value(&j2len, &prev)?
                .map_or_else(|| Value::int(0), |(_, value)| value);
            let k = arith(interp, &base, BinaryOp::Add, &one)?;
            interp.dict_set_value(&newj2len, j.clone(), k.clone())?;
            if compare(interp, &k, BinaryOp::Gt, &bestsize)? {
                let back = arith(interp, &k, BinaryOp::Sub, &one)?;
                besti = arith(interp, &Value::int(i), BinaryOp::Sub, &back)?;
                bestj = arith(interp, &j, BinaryOp::Sub, &back)?;
                bestsize = k;
            }
        }
        j2len = newj2len;
    }

    for want_junk in [false, true] {
        loop {
            if !(compare(interp, &besti, BinaryOp::Gt, alo)?
                && compare(interp, &bestj, BinaryOp::Gt, blo)?)
            {
                break;
            }
            let bj = arith(interp, &bestj, BinaryOp::Sub, &one)?;
            let bx = item_at(interp, b, &bj)?;
            if contains(interp, bjunk, &bx)? != want_junk {
                break;
            }
            let ai = arith(interp, &besti, BinaryOp::Sub, &one)?;
            let ax = item_at(interp, a, &ai)?;
            if !compare(interp, &ax, BinaryOp::Eq, &bx)? {
                break;
            }
            besti = ai;
            bestj = bj;
            bestsize = arith(interp, &bestsize, BinaryOp::Add, &one)?;
        }
        loop {
            let ai = arith(interp, &besti, BinaryOp::Add, &bestsize)?;
            let bj = arith(interp, &bestj, BinaryOp::Add, &bestsize)?;
            if !(compare(interp, &ai, BinaryOp::Lt, ahi)?
                && compare(interp, &bj, BinaryOp::Lt, bhi)?)
            {
                break;
            }
            let bx = item_at(interp, b, &bj)?;
            if contains(interp, bjunk, &bx)? != want_junk {
                break;
            }
            let ax = item_at(interp, a, &ai)?;
            if !compare(interp, &ax, BinaryOp::Eq, &bx)? {
                break;
            }
            bestsize = arith(interp, &bestsize, BinaryOp::Add, &one)?;
        }
    }
    make_match(besti, bestj, bestsize)
}

fn find_longest_match_body(
    interp: &mut Interpreter,
    this: &Value,
    alo: Value,
    ahi: Value,
    blo: Value,
    bhi: Value,
) -> Result<Value> {
    let a = attr(interp, this, "a")?;
    let b = attr(interp, this, "b")?;
    let b2j = attr(interp, this, "b2j")?;
    let bjunk = attr(interp, this, "bjunk")?;
    if bjunk.as_set().is_none() {
        interp.get_attr(&bjunk, "__contains__")?;
    }
    let ahi = if ahi.is_none() {
        usize_value(len_of(interp, &a)?)
    } else {
        ahi
    };
    let bhi = if bhi.is_none() {
        usize_value(len_of(interp, &b)?)
    } else {
        bhi
    };
    if let Some(chain) = valid_chain(interp, this, &b, &b2j, &bjunk)? {
        let ids = a_ids(interp, this, &chain, &a)?;
        let lb = chain.len();
        if let (Some(lo_a), Some(hi_a), Some(lo_b), Some(hi_b)) = (
            native_bound(&alo, ids.len()),
            native_bound(&ahi, ids.len()),
            native_bound(&blo, lb),
            native_bound(&bhi, lb),
        ) {
            let mut scratch = Scratch::new(lb);
            let (i, j, k) = longest_match(&chain, &ids, (lo_a, hi_a, lo_b, hi_b), &mut scratch);
            // An index that was never reassigned is the argument object itself.
            let i = if i == lo_a && k == 0 {
                alo
            } else {
                usize_value(i)
            };
            let j = if j == lo_b && k == 0 {
                blo
            } else {
                usize_value(j)
            };
            return make_match(i, j, usize_value(k));
        }
    }
    longest_match_generic(interp, &a, &b, &b2j, &bjunk, &alo, &ahi, &blo, &bhi)
}

pub(super) fn find_longest_match_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_FIND_LONGEST_MATCH, args)?;
    let this = bound.or_none(0);
    let alo = bound.or(1, || Value::int(0));
    let ahi = bound.or_none(2);
    let blo = bound.or(3, || Value::int(0));
    let bhi = bound.or_none(4);
    let _frame = super::support::frame(interp)?;
    find_longest_match_body(interp, &this, alo, ahi, blo, bhi)
}

// --- get_matching_blocks / get_opcodes ----------------------------------------------------

/// The native blocks of `self`, when `find_longest_match` is the native method
/// and the chain is current.
fn native_blocks(
    interp: &mut Interpreter,
    this: &Value,
    la: usize,
    lb: usize,
) -> Result<Option<Vec<(usize, usize, usize)>>> {
    let a = attr(interp, this, "a")?;
    let b = attr(interp, this, "b")?;
    let b2j = attr(interp, this, "b2j")?;
    let bjunk = attr(interp, this, "bjunk")?;
    let Some(chain) = valid_chain(interp, this, &b, &b2j, &bjunk)? else {
        return Ok(None);
    };
    let ids = a_ids(interp, this, &chain, &a)?;
    if ids.len() != la || chain.len() != lb {
        return Ok(None);
    }
    Ok(Some(matching_blocks(&chain, &ids, la, lb)))
}

/// The generic `get_matching_blocks` loop calling `flm` (a Python callable, or
/// `None` for the native method on the Python objects).
fn generic_blocks(
    interp: &mut Interpreter,
    this: &Value,
    flm: Option<Value>,
    la: Value,
    lb: Value,
) -> Result<Value> {
    let mut queue = vec![[Value::int(0), la.clone(), Value::int(0), lb.clone()]];
    let mut found = Vec::new();
    while let Some([alo, ahi, blo, bhi]) = queue.pop() {
        let x = match &flm {
            Some(callee) => call(
                interp,
                callee.clone(),
                &[alo.clone(), ahi.clone(), blo.clone(), bhi.clone()],
            )?,
            None => find_longest_match_body(
                interp,
                this,
                alo.clone(),
                ahi.clone(),
                blo.clone(),
                bhi.clone(),
            )?,
        };
        let [i, j, k] = unpack::<3>(interp, &x)?;
        if truthy(interp, &k)? {
            found.push(x);
            if compare(interp, &alo, BinaryOp::Lt, &i)? && compare(interp, &blo, BinaryOp::Lt, &j)?
            {
                queue.push([alo.clone(), i.clone(), blo.clone(), j.clone()]);
            }
            let ik = arith(interp, &i, BinaryOp::Add, &k)?;
            let jk = arith(interp, &j, BinaryOp::Add, &k)?;
            if compare(interp, &ik, BinaryOp::Lt, &ahi)?
                && compare(interp, &jk, BinaryOp::Lt, &bhi)?
            {
                queue.push([ik, ahi, jk, bhi]);
            }
        }
    }
    let list = Value::list(found);
    super::support::call_method(interp, &list, "sort", &[])?;
    let sorted = collect(interp, &list)?;

    // Collapse adjacent equal blocks.
    let all_int = sorted.iter().all(|x| {
        tuple_items(x).is_some_and(|items| {
            items.len() == 3 && items.iter().all(|v| small_int(v).is_some_and(|n| n >= 0))
        })
    });
    let mut out = Vec::new();
    if all_int && let (Some(la_n), Some(lb_n)) = (small_int(&la), small_int(&lb)) {
        let blocks = sorted
            .iter()
            .filter_map(tuple_items)
            .map(|items| {
                let n = |v: &Value| small_int(v).unwrap_or(0) as usize;
                (n(&items[0]), n(&items[1]), n(&items[2]))
            })
            .collect();
        for (i, j, k) in collapse(blocks, la_n.max(0) as usize, lb_n.max(0) as usize) {
            out.push(match_of(i, j, k)?);
        }
        return Ok(Value::list(out));
    }
    let (mut i1, mut j1, mut k1) = (Value::int(0), Value::int(0), Value::int(0));
    for x in sorted {
        let [i2, j2, k2] = unpack::<3>(interp, &x)?;
        let ik = arith(interp, &i1, BinaryOp::Add, &k1)?;
        let jk = arith(interp, &j1, BinaryOp::Add, &k1)?;
        if compare(interp, &ik, BinaryOp::Eq, &i2)? && compare(interp, &jk, BinaryOp::Eq, &j2)? {
            k1 = arith(interp, &k1, BinaryOp::Add, &k2)?;
        } else {
            if truthy(interp, &k1)? {
                out.push(make_match(i1, j1, k1)?);
            }
            (i1, j1, k1) = (i2, j2, k2);
        }
    }
    if truthy(interp, &k1)? {
        out.push(make_match(i1, j1, k1)?);
    }
    out.push(make_match(la, lb, Value::int(0))?);
    Ok(Value::list(out))
}

fn get_matching_blocks_body(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let cached = attr(interp, this, "matching_blocks")?;
    if !cached.is_none() {
        return Ok(cached);
    }
    let a = attr(interp, this, "a")?;
    let la = len_of(interp, &a)?;
    let b = attr(interp, this, "b")?;
    let lb = len_of(interp, &b)?;
    let flm = resolve(interp, this, NativeId::FindLongestMatch)?;
    let blocks = match &flm {
        None => match native_blocks(interp, this, la, lb)? {
            Some(blocks) => {
                let mut out = Vec::with_capacity(blocks.len());
                for (i, j, k) in blocks {
                    out.push(match_of(i, j, k)?);
                }
                Value::list(out)
            }
            None => generic_blocks(interp, this, None, usize_value(la), usize_value(lb))?,
        },
        Some(_) => generic_blocks(interp, this, flm, usize_value(la), usize_value(lb))?,
    };
    set_attr(interp, this, "matching_blocks", blocks)?;
    attr(interp, this, "matching_blocks")
}

pub(super) fn get_matching_blocks_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_GET_MATCHING_BLOCKS, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    get_matching_blocks_body(interp, &this)
}

/// `self.get_matching_blocks()`.
fn matching_blocks_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    match resolve(interp, this, NativeId::GetMatchingBlocks)? {
        None => get_matching_blocks_body(interp, this),
        Some(callee) => call(interp, callee, &[]),
    }
}

fn get_opcodes_body(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let cached = attr(interp, this, "opcodes")?;
    if !cached.is_none() {
        return Ok(cached);
    }
    let answer = Value::list(Vec::new());
    set_attr(interp, this, "opcodes", answer.clone())?;
    let blocks = matching_blocks_of(interp, this)?;
    let (mut i, mut j) = (Value::int(0), Value::int(0));
    let iter = PyIter::new(interp, &blocks)?;
    while let Some(block) = iter.next(interp)? {
        let [ai, bj, size] = unpack::<3>(interp, &block)?;
        let tag =
            if compare(interp, &i, BinaryOp::Lt, &ai)? && compare(interp, &j, BinaryOp::Lt, &bj)? {
                "replace"
            } else if compare(interp, &i, BinaryOp::Lt, &ai)? {
                "delete"
            } else if compare(interp, &j, BinaryOp::Lt, &bj)? {
                "insert"
            } else {
                ""
            };
        if !tag.is_empty() {
            answer.list_push(Value::tuple(vec![
                Value::string(tag),
                i.clone(),
                ai.clone(),
                j.clone(),
                bj.clone(),
            ]))?;
        }
        i = arith(interp, &ai, BinaryOp::Add, &size)?;
        j = arith(interp, &bj, BinaryOp::Add, &size)?;
        if truthy(interp, &size)? {
            answer.list_push(Value::tuple(vec![
                Value::string("equal"),
                ai,
                i.clone(),
                bj,
                j.clone(),
            ]))?;
        }
    }
    Ok(answer)
}

pub(super) fn get_opcodes_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_GET_OPCODES, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    get_opcodes_body(interp, &this)
}

/// `self.get_opcodes()`.
fn opcodes_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    match resolve(interp, this, NativeId::GetOpcodes)? {
        None => get_opcodes_body(interp, this),
        Some(callee) => call(interp, callee, &[]),
    }
}

// --- get_grouped_opcodes --------------------------------------------------------------------

/// `(tag, i1, i2, j1, j2)` of one opcode.
fn opcode_parts(interp: &mut Interpreter, code: &Value) -> Result<[Value; 5]> {
    unpack::<5>(interp, code)
}

fn opcode_tuple(parts: [Value; 5]) -> Value {
    Value::tuple(parts.to_vec())
}

fn is_equal_tag(interp: &mut Interpreter, tag: &Value) -> Result<bool> {
    if let Some(text) = tag.as_str() {
        return Ok(text == "equal");
    }
    compare(interp, tag, BinaryOp::Eq, &Value::string("equal"))
}

/// The groups of `get_grouped_opcodes(n)` for the opcode list `codes`
/// (mutated in place like the source does).
pub(super) fn grouped_opcodes(
    interp: &mut Interpreter,
    codes: Value,
    n: &Value,
) -> Result<VecDeque<Value>> {
    let codes = if truthy(interp, &codes)? {
        codes
    } else {
        Value::list(vec![Value::tuple(vec![
            Value::string("equal"),
            Value::int(0),
            Value::int(1),
            Value::int(0),
            Value::int(1),
        ])])
    };
    // Fixup leading and trailing groups if they show no changes.
    let first = item_at(interp, &codes, &Value::int(0))?;
    let first_tag = item_at(interp, &first, &Value::int(0))?;
    if is_equal_tag(interp, &first_tag)? {
        let [tag, i1, i2, j1, j2] = opcode_parts(interp, &first)?;
        let i2n = arith(interp, &i2, BinaryOp::Sub, n)?;
        let j2n = arith(interp, &j2, BinaryOp::Sub, n)?;
        let lo_i = max2(interp, &i1, &i2n)?;
        let lo_j = max2(interp, &j1, &j2n)?;
        set_item(interp, &codes, 0, opcode_tuple([tag, lo_i, i2, lo_j, j2]))?;
    }
    let last = item_at(interp, &codes, &Value::int(-1))?;
    let last_tag = item_at(interp, &last, &Value::int(0))?;
    if is_equal_tag(interp, &last_tag)? {
        let [tag, i1, i2, j1, j2] = opcode_parts(interp, &last)?;
        let i1n = arith(interp, &i1, BinaryOp::Add, n)?;
        let j1n = arith(interp, &j1, BinaryOp::Add, n)?;
        let hi_i = min2(interp, &i2, &i1n)?;
        let hi_j = min2(interp, &j2, &j1n)?;
        set_item(interp, &codes, -1, opcode_tuple([tag, i1, hi_i, j1, hi_j]))?;
    }

    let nn = arith(interp, n, BinaryOp::Add, n)?;
    let mut groups = VecDeque::new();
    let mut group = Vec::new();
    let iter = PyIter::new(interp, &codes)?;
    while let Some(code) = iter.next(interp)? {
        let [tag, mut i1, i2, mut j1, j2] = opcode_parts(interp, &code)?;
        let span = arith(interp, &i2, BinaryOp::Sub, &i1)?;
        // End the current group and start a new one whenever there is a large
        // range with no changes.
        if is_equal_tag(interp, &tag)? && compare(interp, &span, BinaryOp::Gt, &nn)? {
            let i1n = arith(interp, &i1, BinaryOp::Add, n)?;
            let j1n = arith(interp, &j1, BinaryOp::Add, n)?;
            let hi_i = min2(interp, &i2, &i1n)?;
            let hi_j = min2(interp, &j2, &j1n)?;
            group.push(opcode_tuple([
                tag.clone(),
                i1.clone(),
                hi_i,
                j1.clone(),
                hi_j,
            ]));
            groups.push_back(Value::list(std::mem::take(&mut group)));
            let i2n = arith(interp, &i2, BinaryOp::Sub, n)?;
            let j2n = arith(interp, &j2, BinaryOp::Sub, n)?;
            i1 = max2(interp, &i1, &i2n)?;
            j1 = max2(interp, &j1, &j2n)?;
        }
        group.push(opcode_tuple([tag, i1, i2, j1, j2]));
    }
    let lone_equal = group.len() == 1 && {
        let tag = item_at(interp, &group[0], &Value::int(0))?;
        is_equal_tag(interp, &tag)?
    };
    if !group.is_empty() && !lone_equal {
        groups.push_back(Value::list(group));
    }
    Ok(groups)
}

/// The `get_grouped_opcodes` generator of a Python-visible matcher.
struct GroupedGen {
    this: Value,
    n: Value,
    groups: Option<VecDeque<Value>>,
}

impl GenBody for GroupedGen {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.groups.is_none() {
            let _frame = super::support::frame(interp)?;
            let codes = opcodes_of(interp, &self.this)?;
            self.groups = Some(grouped_opcodes(interp, codes, &self.n)?);
        }
        Ok(self.groups.as_mut().and_then(VecDeque::pop_front))
    }
}

pub(super) fn get_grouped_opcodes_method(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_GET_GROUPED_OPCODES, args)?;
    let this = bound.or_none(0);
    let n = bound.or(1, || Value::int(3));
    Ok(generator(GroupedGen {
        this,
        n,
        groups: None,
    }))
}

// --- ratios ---------------------------------------------------------------------------

/// `_calculate_ratio(matches, length)` for Python values.
pub(super) fn calculate_ratio(
    interp: &mut Interpreter,
    matches: &Value,
    length: &Value,
) -> Result<Value> {
    if let (Some(m), Some(l)) = (small_int(matches), small_int(length))
        && m >= 0
        && l >= 0
    {
        return Ok(ratio_value(m as usize, l as usize));
    }
    if truthy(interp, length)? {
        let twice = interp.eval_binary(Value::float(2.0), BinaryOp::Mul, matches.clone())?;
        return interp.eval_binary(twice, BinaryOp::Div, length.clone());
    }
    Ok(Value::float(1.0))
}

fn total_len(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let a = attr(interp, this, "a")?;
    let la = len_of(interp, &a)?;
    let b = attr(interp, this, "b")?;
    let lb = len_of(interp, &b)?;
    Ok(usize_value(la + lb))
}

pub(super) fn ratio_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::SM_RATIO, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    let blocks = matching_blocks_of(interp, &this)?;
    let mut matches = Value::int(0);
    let iter = PyIter::new(interp, &blocks)?;
    while let Some(triple) = iter.next(interp)? {
        let size = match tuple_items(&triple).and_then(|items| items.last().cloned()) {
            Some(size) => size,
            None => item_at(interp, &triple, &Value::int(-1))?,
        };
        matches = arith(interp, &matches, BinaryOp::Add, &size)?;
    }
    let length = total_len(interp, &this)?;
    calculate_ratio(interp, &matches, &length)
}

/// `quick_ratio` on the Python objects.
fn quick_ratio_generic(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let fullbcount = attr(interp, this, "fullbcount")?;
    let one = Value::int(1);
    let fullbcount = if fullbcount.is_none() {
        let counts = Value::dict(PyDict::default());
        set_attr(interp, this, "fullbcount", counts.clone())?;
        let b = attr(interp, this, "b")?;
        let iter = PyIter::new(interp, &b)?;
        while let Some(elt) = iter.next(interp)? {
            let old = interp
                .dict_lookup_value(&counts, &elt)?
                .map_or_else(|| Value::int(0), |(_, v)| v);
            let new = arith(interp, &old, BinaryOp::Add, &one)?;
            interp.dict_set_value(&counts, elt, new)?;
        }
        attr(interp, this, "fullbcount")?
    } else {
        fullbcount
    };
    let avail = Value::dict(PyDict::default());
    let mut matches = 0usize;
    let a = attr(interp, this, "a")?;
    let iter = PyIter::new(interp, &a)?;
    while let Some(elt) = iter.next(interp)? {
        let numb = match interp.dict_lookup_value(&avail, &elt)? {
            Some((_, numb)) => numb,
            None => {
                if fullbcount.as_dict().is_some() {
                    interp
                        .dict_lookup_value(&fullbcount, &elt)?
                        .map_or_else(|| Value::int(0), |(_, v)| v)
                } else {
                    let get = interp.get_attr(&fullbcount, "get")?;
                    call(interp, get, &[elt.clone(), Value::int(0)])?
                }
            }
        };
        let less = arith(interp, &numb, BinaryOp::Sub, &one)?;
        interp.dict_set_value(&avail, elt, less)?;
        if compare(interp, &numb, BinaryOp::Gt, &Value::int(0))? {
            matches += 1;
        }
    }
    let length = total_len(interp, this)?;
    calculate_ratio(interp, &usize_value(matches), &length)
}

/// The `fullbcount` dict of `chain`.
fn fullbcount_value(interp: &mut Interpreter, chain: &Chain) -> Result<Value> {
    let mut dict = PyDict::default();
    for id in 0..chain.keys.len() {
        dict.insert(chain.pykey(interp, id)?, usize_value(chain.counts[id]));
    }
    Ok(Value::dict(dict))
}

pub(super) fn quick_ratio_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_QUICK_RATIO, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    let fullbcount = attr(interp, &this, "fullbcount")?;
    let b = attr(interp, &this, "b")?;
    let b2j = attr(interp, &this, "b2j")?;
    let bjunk = attr(interp, &this, "bjunk")?;
    let chain = valid_chain(interp, &this, &b, &b2j, &bjunk)?;
    if let Some(chain) = chain {
        let ours = with_state(&this, |state| {
            state
                .record
                .as_ref()
                .and_then(|record| record.fullbcount.clone())
        })
        .flatten();
        let usable = if fullbcount.is_none() {
            let counts = fullbcount_value(interp, &chain)?;
            set_attr(interp, &this, "fullbcount", counts.clone())?;
            let len = dict_len(&counts).unwrap_or(0);
            with_state(&this, |state| {
                if let Some(record) = state.record.as_mut() {
                    record.fullbcount = Some((counts, len));
                }
            });
            true
        } else {
            ours.is_some_and(|(dict, len)| {
                dict.is_identical_to(&fullbcount) && dict_len(&fullbcount) == Some(len)
            })
        };
        if usable {
            let a = attr(interp, &this, "a")?;
            let ids = a_ids(interp, &this, &chain, &a)?;
            let matches = quick_matches(&chain, &ids);
            let length = total_len(interp, &this)?;
            return calculate_ratio(interp, &usize_value(matches), &length);
        }
    }
    quick_ratio_generic(interp, &this)
}

pub(super) fn real_quick_ratio_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SM_REAL_QUICK_RATIO, args)?;
    let this = bound.or_none(0);
    let _frame = super::support::frame(interp)?;
    let a = attr(interp, &this, "a")?;
    let la = len_of(interp, &a)?;
    let b = attr(interp, &this, "b")?;
    let lb = len_of(interp, &b)?;
    Ok(ratio_value(la.min(lb), la + lb))
}

// --- get_close_matches ---------------------------------------------------------------------

/// `ratio >= cutoff`.
fn at_least(interp: &mut Interpreter, ratio: &Value, cutoff: &Value) -> Result<bool> {
    if let (ValueKind::Float(r), ValueKind::Float(c)) = (ratio.kind(), cutoff.kind()) {
        return Ok(r >= c);
    }
    compare(interp, ratio, BinaryOp::Ge, cutoff)
}

/// A `SequenceMatcher()` the module's functions drive: the internal matcher
/// while `difflib.SequenceMatcher` is the stock class, otherwise an instance
/// of whatever the global names, called through its methods.
pub(super) enum Cruncher {
    Native(Box<Matcher>),
    Py(Value),
}

impl Cruncher {
    /// `SequenceMatcher(isjunk, a, b)` (the arguments CPython passes
    /// positionally; `None` entries are omitted).
    pub(super) fn new(
        interp: &mut Interpreter,
        isjunk: Option<Value>,
        a: Option<Value>,
        b: Option<Value>,
    ) -> Result<Self> {
        let class = global(interp, "SequenceMatcher")?;
        if is_stock(&class, |state| &state.sequence_matcher) {
            let matcher = Matcher::new(
                interp,
                isjunk.unwrap_or_else(Value::none),
                a.unwrap_or_else(|| Value::string("")),
                b.unwrap_or_else(|| Value::string("")),
            )?;
            return Ok(Self::Native(Box::new(matcher)));
        }
        let pos: Vec<Value> = [isjunk, a, b].into_iter().flatten().collect();
        Ok(Self::Py(call(interp, class, &pos)?))
    }

    pub(super) fn set_seq1(&mut self, interp: &mut Interpreter, a: Value) -> Result<()> {
        match self {
            Self::Native(m) => {
                m.set_seq1(a);
                Ok(())
            }
            Self::Py(obj) => super::support::call_method(interp, obj, "set_seq1", &[a]).map(drop),
        }
    }

    pub(super) fn set_seq2(&mut self, interp: &mut Interpreter, b: Value) -> Result<()> {
        match self {
            Self::Native(m) => m.set_seq2(interp, b),
            Self::Py(obj) => super::support::call_method(interp, obj, "set_seq2", &[b]).map(drop),
        }
    }

    pub(super) fn set_seqs(&mut self, interp: &mut Interpreter, a: Value, b: Value) -> Result<()> {
        match self {
            Self::Native(m) => {
                m.set_seq1(a);
                m.set_seq2(interp, b)
            }
            Self::Py(obj) => {
                super::support::call_method(interp, obj, "set_seqs", &[a, b]).map(drop)
            }
        }
    }

    fn ratio_call(&mut self, interp: &mut Interpreter, which: u8) -> Result<Value> {
        match self {
            Self::Native(m) => Ok(Value::float(match which {
                0 => m.real_quick_ratio(interp)?,
                1 => m.quick_ratio(interp)?,
                _ => m.ratio(interp)?,
            })),
            Self::Py(obj) => {
                let name = match which {
                    0 => "real_quick_ratio",
                    1 => "quick_ratio",
                    _ => "ratio",
                };
                super::support::call_method(interp, obj, name, &[])
            }
        }
    }

    pub(super) fn real_quick_ratio(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.ratio_call(interp, 0)
    }

    pub(super) fn quick_ratio(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.ratio_call(interp, 1)
    }

    pub(super) fn ratio(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.ratio_call(interp, 2)
    }

    /// `get_opcodes()` as native opcodes, with the `ValueError` an unknown tag
    /// raises once the opcodes before it are processed.
    pub(super) fn opcodes(&mut self, interp: &mut Interpreter) -> Result<Opcodes> {
        match self {
            Self::Native(m) => Ok(Opcodes {
                codes: m.opcodes(interp)?,
                error: None,
            }),
            Self::Py(obj) => {
                let codes = super::support::call_method(interp, obj, "get_opcodes", &[])?;
                py_opcodes(interp, &codes)
            }
        }
    }
}

/// Native opcodes and the error that ends them early.
pub(super) struct Opcodes {
    pub(super) codes: Rc<Vec<super::matcher::Opcode>>,
    pub(super) error: Option<crate::error::PyError>,
}

/// Opcodes returned by Python code, as native opcodes.  An unknown tag stops
/// the list with `ValueError('unknown tag %r' % (tag,))`, as `Differ` raises.
pub(super) fn py_opcodes(interp: &mut Interpreter, codes: &Value) -> Result<Opcodes> {
    let mut out = Vec::new();
    let mut error = None;
    let iter = PyIter::new(interp, codes)?;
    while let Some(code) = iter.next(interp)? {
        let [tag, i1, i2, j1, j2] = unpack::<5>(interp, &code)?;
        let Some(parsed) = tag.as_str().and_then(super::matcher::Tag::from_name) else {
            let shown = percent(interp, "unknown tag %r", Value::tuple(vec![tag]))?;
            error = Some(value_error(
                super::support::str_of(&shown).unwrap_or_default(),
            ));
            break;
        };
        let [i1, i2, j1, j2] = unpack_ints::<4>(interp, &Value::tuple(vec![i1, i2, j1, j2]))?;
        let n = |v: i64| usize::try_from(v).unwrap_or(0);
        out.push((parsed, n(i1), n(i2), n(j1), n(j2)));
    }
    Ok(Opcodes {
        codes: Rc::new(out),
        error,
    })
}

pub(super) fn get_close_matches(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::GET_CLOSE_MATCHES, args)?;
    let word = bound.or_none(0);
    let possibilities = bound.or_none(1);
    let n = bound.or(2, || Value::int(3));
    let cutoff = bound.or(3, || Value::float(0.6));
    let _frame = super::support::frame(interp)?;

    if !compare(interp, &n, BinaryOp::Gt, &Value::int(0))? {
        let msg = percent(interp, "n must be > 0: %r", Value::tuple(vec![n]))?;
        return Err(value_error(
            super::support::str_of(&msg).unwrap_or_default(),
        ));
    }
    if !(compare(interp, &Value::float(0.0), BinaryOp::Le, &cutoff)?
        && compare(interp, &cutoff, BinaryOp::Le, &Value::float(1.0))?)
    {
        let msg = percent(
            interp,
            "cutoff must be in [0.0, 1.0]: %r",
            Value::tuple(vec![cutoff]),
        )?;
        return Err(value_error(
            super::support::str_of(&msg).unwrap_or_default(),
        ));
    }
    let mut result = Vec::new();
    let mut s = Cruncher::new(interp, None, None, None)?;
    s.set_seq2(interp, word)?;
    let iter = PyIter::new(interp, &possibilities)?;
    while let Some(x) = iter.next(interp)? {
        s.set_seq1(interp, x.clone())?;
        let r = s.real_quick_ratio(interp)?;
        if !at_least(interp, &r, &cutoff)? {
            continue;
        }
        let r = s.quick_ratio(interp)?;
        if !at_least(interp, &r, &cutoff)? {
            continue;
        }
        let r = s.ratio(interp)?;
        if !at_least(interp, &r, &cutoff)? {
            continue;
        }
        let score = s.ratio(interp)?;
        result.push(Value::tuple(vec![score, x]));
    }
    // Move the best scorers to head of list.
    let nlargest = global(interp, "_nlargest")?;
    let best = call(interp, nlargest, &[n, Value::list(result)])?;
    // Strip scores for the best n matches.
    let mut out = Vec::new();
    let iter = PyIter::new(interp, &best)?;
    while let Some(pair) = iter.next(interp)? {
        let [_score, x] = unpack::<2>(interp, &pair)?;
        out.push(x);
    }
    Ok(Value::list(out))
}
