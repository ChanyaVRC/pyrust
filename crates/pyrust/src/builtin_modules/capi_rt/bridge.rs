//! `PyObject*` bridge: every interpreter [`Value`] handed to C is wrapped in a
//! heap *proxy* laid out as `[ProxyPrefix][PyVarObject head]`; C only ever
//! sees (and refcounts) the head, the prefix keeps the value alive.
//!
//! `None`/`True`/`False`/`NotImplemented` map to the shim's immortal singletons
//! and the ints `-5..=256` to immortal cached proxies. Every other value has at
//! most one live proxy (`PROXIES`, keyed by `proxy_key`), so
//! converting the same object twice yields the same `PyObject*`.
#![cfg(feature = "capi")]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{ManuallyDrop, offset_of};
use std::sync::OnceLock;

use rustc_hash::{FxHashMap, FxHashSet};

use super::abi::{EXC_VARS, ShimData};
use super::heap;
use crate::interpreter::{
    Interpreter, builtin_data_backing, module_type_singleton, object_class_singleton,
    type_class_singleton, value_class,
};
use crate::value::{PyDict, Value, ValueKind};

/// Layout of CPython 3.12 `PyVarObject` (the shim's `PyVarHead`).
#[repr(C)]
pub(super) struct Head {
    pub(super) ob_refcnt: Cell<isize>,
    pub(super) ob_type: Cell<*mut c_void>,
    pub(super) ob_size: Cell<isize>,
}

/// Same low-32-bit sign test as CPython 3.12's inline `_Py_IsImmortal`.
const IMMORTAL_REFCNT: isize = 0xFFFF_FFFF;

struct Shared(&'static ShimData);
// SAFETY: the pointees are the shim's process-wide statics; the pointers are
// only dereferenced while the GIL is held.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static DATA: OnceLock<Shared> = OnceLock::new();

/// Records the shim's data pointers (first call wins; the shim is process-wide).
pub(super) fn install(data: &'static ShimData) {
    let _ = DATA.set(Shared(data));
}

fn data() -> &'static ShimData {
    DATA.get().expect("C-API shim data not installed").0
}

/// Per-proxy state kept in front of the head.
struct Prefix {
    value: ManuallyDrop<Value>,
    /// Owned references behind pointers returned as *borrowed* (released with
    /// this proxy), one per slot of the container (see [`anchor`]).
    anchors: FxHashMap<Slot, usize>,
    /// NUL-terminated copy of the `str` (UTF-8) / `bytes` payload for
    /// `PyUnicode_AsUTF8AndSize` / `PyBytes_AsString`.
    text: Option<Box<[u8]>>,
    /// Items of a `PyTuple_New` tuple until its first conversion back.
    building: Option<Vec<Value>>,
    /// `PyBytes_FromStringAndSize(NULL, n)`: `text` is the buffer C fills in
    /// until the first conversion back turns it into the `bytes` value.
    bytes_building: bool,
}

#[repr(C)]
struct Proxy {
    prefix: Prefix,
    head: Head,
}

// Thread-local justification:
// (a) Why `gil_local!`: proxies hold `!Send` `Value`s and are created and freed
//     under the interpreter's GIL.
// (b) Isolation: independent interpreters on separate OS threads count only
//     their own proxies.
pyrust_core::gil_local! {
    static LIVE_PROXIES: Cell<usize> = const { Cell::new(0) };
    /// `PyExc_*` classes and their immortal proxies (pointer-identity answers
    /// for `PyErr_Occurred`).
    static EXC_REGISTRY: RefCell<Vec<(Value, usize)>> = const { RefCell::new(Vec::new()) };
    /// The head of every live proxy. `ob_type` alone cannot tell a proxy from
    /// the shim's static `Py*_Type` objects (their `ob_type` is `type`) or from
    /// an object the extension made itself.
    static HEADS: RefCell<FxHashSet<usize>> = RefCell::new(FxHashSet::default());
    /// The shim's static types and the builtin classes they stand for.
    static STATIC_TYPES: RefCell<Vec<(Value, usize)>> = const { RefCell::new(Vec::new()) };
    /// Identity map: `proxy_key` -> the live proxy of that value. A proxy
    /// holds its value, so the key cannot be reused while it is registered.
    static PROXIES: RefCell<FxHashMap<(u64, bool), usize>> = RefCell::new(FxHashMap::default());
    /// Immortal proxies of the ints `SMALL_INT_MIN..=SMALL_INT_MAX`, built on first use.
    static SMALL_INTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// CPython's small-int cache range.
const SMALL_INT_MIN: i64 = -5;
const SMALL_INT_MAX: i64 = 256;

/// Number of live (non-immortal) proxies, for leak checks.
pub(crate) fn live_proxies() -> usize {
    LIVE_PROXIES.with(Cell::get)
}

fn new_proxy(value: Value, ty: *mut c_void, size: usize, immortal: bool) -> *mut Head {
    if !immortal {
        LIVE_PROXIES.with(|n| n.set(n.get() + 1));
    }
    let proxy = Box::into_raw(Box::new(Proxy {
        prefix: Prefix {
            value: ManuallyDrop::new(value),
            anchors: FxHashMap::default(),
            text: None,
            building: None,
            bytes_building: false,
        },
        head: Head {
            ob_refcnt: Cell::new(if immortal { IMMORTAL_REFCNT } else { 1 }),
            ob_type: Cell::new(ty),
            ob_size: Cell::new(size as isize),
        },
    }));
    // SAFETY: `proxy` is a fresh allocation; stepping with `add` keeps the
    // provenance of the whole allocation (needed by `proxy_of`).
    let head = unsafe {
        proxy
            .cast::<u8>()
            .add(offset_of!(Proxy, head))
            .cast::<Head>()
    };
    HEADS.with(|h| h.borrow_mut().insert(head as usize));
    head
}

/// # Safety
/// `op` must be the head of a live proxy.
unsafe fn proxy_of(op: *mut Head) -> *mut Proxy {
    // SAFETY: the head sits `offset_of!(Proxy, head)` bytes into the proxy.
    unsafe { op.cast::<u8>().sub(offset_of!(Proxy, head)).cast::<Proxy>() }
}

/// The builtin value behind `v`: itself, or what an instance of a subclass of
/// `int` / `str` / `bytes` / `tuple` / `list` / `dict` (`IntEnum`, `namedtuple`)
/// is backed by.
pub(super) fn builtin_value(v: &Value) -> Value {
    builtin_data_backing(v).unwrap_or_else(|| v.clone())
}

/// Whether `op` is a proxy (not a singleton, a static type or a foreign object).
pub(super) fn is_proxy(op: *mut Head) -> bool {
    HEADS.with(|h| h.borrow().contains(&(op as usize)))
}

/// The builtin class a shim static type (`&PyLong_Type`, ...) stands for.
fn static_class(ty: *mut c_void) -> Option<Value> {
    with_static_types(|table| {
        table
            .iter()
            .find(|&&(_, p)| p == ty as usize)
            .map(|(class, _)| class.clone())
    })
}

/// The shim static type standing for `class`, if it is one of the builtins.
fn static_type_of(class: &Value) -> Option<*mut Head> {
    with_static_types(|table| {
        table
            .iter()
            .find(|(c, _)| c.is_identical_to(class))
            .map(|&(_, p)| p as *mut Head)
    })
}

fn with_static_types<R>(f: impl FnOnce(&[(Value, usize)]) -> R) -> R {
    STATIC_TYPES.with(|t| {
        let mut table = t.borrow_mut();
        if table.is_empty() {
            let d = data();
            // SAFETY: the singletons' heads are shim statics.
            let (none, not_implemented) =
                unsafe { ((*d.none).ob_type.get(), (*d.not_implemented).ob_type.get()) };
            let of = |sample: Value| value_class(&sample);
            *table = [
                (Value::py_class(object_class_singleton()), d.object_type),
                (Value::py_class(type_class_singleton()), d.type_type),
                (of(Value::int(0)), d.long_type),
                (of(Value::bool_(false)), d.bool_type),
                (of(Value::float(0.0)), d.float_type),
                (of(Value::string("")), d.unicode_type),
                (of(Value::bytes(Vec::new())), d.bytes_type),
                (of(Value::tuple(Vec::new())), d.tuple_type),
                (Value::py_class(module_type_singleton()), d.module_type),
                (of(Value::list(Vec::new())), d.list_type),
                (of(Value::dict(PyDict::default())), d.dict_type),
                (of(Value::none()), none),
                (of(Value::not_implemented()), not_implemented),
            ]
            .map(|(class, ty)| (class, ty as usize))
            .into();
        }
        f(&table)
    })
}

/// Where a borrowed child sits in its container: the list/tuple index, or the
/// dict key's bits plus whether the child is that key (not its value).
pub(super) type Slot = (u64, bool);

/// Keeps the owned reference `child` alive as the borrowed item of `parent` at
/// `slot` and returns it. Reading a slot again releases what it held before
/// (the item was replaced) or the extra reference just made (same child), so
/// the anchors of a long-lived container stay bounded by its size.
///
/// shortcut: two containers borrowing each other's items keep each other alive
/// (a reference cycle no GC sees), and fresh equal dict keys each take a slot;
/// upgrade when an extension relies on either.
///
/// # Safety
/// `parent` must be a proxy.
pub(super) unsafe fn anchor(parent: *mut Head, slot: Slot, child: *mut Head) -> *mut Head {
    // SAFETY: caller contract.
    let old = unsafe { with_prefix(parent, |p| p.prefix.anchors.insert(slot, child as usize)) };
    // Released after the prefix borrow ended: freeing the old child may free `parent`.
    // SAFETY: anchors are owned references created by `to_c`.
    unsafe { decref(old.unwrap_or(0) as *mut Head) };
    child
}

/// `true` if `op` is a proxy whose `ob_type` is `ty`.
pub(super) fn is_proxy_of_type(op: *mut Head, ty: *mut c_void) -> bool {
    // SAFETY: `is_proxy` vouches for the read.
    is_proxy(op) && unsafe { (*op).ob_type.get() } == ty
}

pub(super) fn tuple_type() -> *mut c_void {
    data().tuple_type
}

pub(super) fn type_type() -> *mut c_void {
    data().type_type
}

pub(super) fn object_type() -> *mut c_void {
    data().object_type
}

/// Whether `op` is what `PyModuleDef_Init` returned (a multi-phase module def).
pub(super) fn is_module_def(op: *mut Head) -> bool {
    // SAFETY: `op` is non-null here and was returned by an extension's `PyInit_*`.
    !op.is_null() && unsafe { (*op).ob_type.get() } == data().module_def_type
}

/// Runs `f` on the prefix of proxy `op`.
///
/// # Safety
/// `op` must satisfy [`is_proxy`].
pub(super) unsafe fn with_prefix<R>(op: *mut Head, f: impl FnOnce(&mut PrefixView<'_>) -> R) -> R {
    // SAFETY: caller contract; C never touches the prefix, and `f` cannot
    // reach another reference to it.
    let prefix = unsafe { &mut (*proxy_of(op)).prefix };
    f(&mut PrefixView { prefix })
}

/// The part of a proxy prefix the API functions use.
pub(super) struct PrefixView<'a> {
    prefix: &'a mut Prefix,
}

impl PrefixView<'_> {
    pub(super) fn value(&self) -> &Value {
        &self.prefix.value
    }

    /// Items of a tuple under construction, for `PyTuple_SetItem`.
    pub(super) fn building_mut(&mut self) -> Option<&mut Vec<Value>> {
        self.prefix.building.as_mut()
    }

    /// The writable buffer and length of a `bytes` still being filled by C.
    pub(super) fn building_bytes(&mut self) -> Option<(*mut u8, usize)> {
        let len = self.prefix.text.as_ref()?.len() - 1;
        self.prefix.bytes_building.then(|| (self.text(), len))
    }

    /// Runs `f` on the items of a tuple (finished, a subclass instance, or
    /// under construction); `None` if this is not a tuple.
    pub(super) fn with_tuple_items<R>(&self, f: impl FnOnce(&[Value]) -> R) -> Option<R> {
        match self.prefix.building.as_deref() {
            Some(items) => Some(f(items)),
            None => builtin_value(&self.prefix.value).as_tuple().map(f),
        }
    }

    /// Pointer to a NUL-terminated copy of the `str` (UTF-8) or `bytes`
    /// payload, valid while the proxy lives.
    pub(super) fn text(&mut self) -> *mut u8 {
        let prefix = &mut *self.prefix;
        let copy = prefix.text.get_or_insert_with(|| {
            let v = builtin_value(&prefix.value);
            let src = v
                .as_str()
                .map(str::as_bytes)
                .or_else(|| v.as_bytes())
                .unwrap_or_default();
            let mut copy = Vec::with_capacity(src.len() + 1);
            copy.extend_from_slice(src);
            copy.push(0);
            copy.into_boxed_slice()
        });
        copy.as_mut_ptr()
    }
}

/// The immortal cached proxy of the int `n` (`SMALL_INT_MIN..=SMALL_INT_MAX`).
fn small_int(n: i64) -> *mut Head {
    SMALL_INTS.with(|table| {
        let mut table = table.borrow_mut();
        if table.is_empty() {
            let long = data().long_type;
            table.extend(
                (SMALL_INT_MIN..=SMALL_INT_MAX)
                    .map(|n| new_proxy(Value::int(n), long, 0, true) as usize),
            );
        }
        table[(n - SMALL_INT_MIN) as usize] as *mut Head
    })
}

/// The identity-map key of `value`: its NaN-box bits, except for classes, whose
/// bits differ between slots wrapping the same `Rc` (the key is the allocation).
fn proxy_key(value: &Value) -> (u64, bool) {
    match value.kind() {
        ValueKind::PyClass(class) => (std::rc::Rc::as_ptr(class) as usize as u64, true),
        _ => (value.raw_bits(), false),
    }
}

/// A new reference to `value` as a `PyObject*`.
pub(super) fn to_c(value: &Value) -> *mut Head {
    let d = data();
    let (ty, size) = match value.kind() {
        ValueKind::None => return d.none,
        ValueKind::Bool(true) => return d.true_,
        ValueKind::Bool(false) => return d.false_,
        ValueKind::NotImplemented => return d.not_implemented,
        ValueKind::Int(n @ SMALL_INT_MIN..=SMALL_INT_MAX) => return small_int(n),
        ValueKind::Int(_) | ValueKind::BigInt(_) => (d.long_type, 0),
        ValueKind::Float(_) => (d.float_type, 0),
        ValueKind::Str(_) => (d.unicode_type, 0),
        ValueKind::Bytes(_) => (d.bytes_type, value.as_bytes().map_or(0, <[u8]>::len)),
        ValueKind::Tuple(items) => (d.tuple_type, items.len()),
        ValueKind::PyModule(_) => (d.module_type, 0),
        ValueKind::List(_) => (d.list_type, 0),
        ValueKind::Dict(_) => (d.dict_type, 0),
        ValueKind::PyClass(_) => match published_exception(value)
            .or_else(|| static_type_of(value))
            .or_else(|| heap::type_of_class(value))
        {
            Some(published) => return published,
            None => (d.type_type, 0),
        },
        _ => (d.object_type, 0),
    };
    if let Some(op) = heap::new_reference(value) {
        return op; // a wrapper of a C object stands for that object
    }
    let key = proxy_key(value);
    if let Some(op) = PROXIES.with(|m| m.borrow().get(&key).copied()) {
        let op = op as *mut Head;
        // SAFETY: registered proxies are live: `dealloc` unregisters first.
        unsafe { incref(op) };
        return op;
    }
    // shortcut: a module stays alive once handed to C (CPython keeps extension
    // modules in `sys.modules` for the process), because extensions keep
    // `PyInit_*` / `Py_mod_exec` module pointers and `PyModule_GetDict`
    // borrows in statics; upgrade when extensions create unbounded modules.
    let immortal = ty == d.module_type;
    let op = if matches!(value.kind(), ValueKind::PyInstance(_)) {
        // `Py_TYPE(instance)` is its class: `PyType_GetFlags(Py_TYPE(o))` backs
        // `PyLong_Check` & co. for subclasses and `PyExceptionInstance_Check`,
        // and `PyErr_SetObject(Py_TYPE(e), e)` must find the class again. The
        // proxy keeps the class proxy alive, as an instance does its type.
        let class = to_c(&value_class(value));
        let backing = builtin_value(value);
        let size = backing
            .as_bytes()
            .map(<[u8]>::len)
            .or_else(|| backing.as_tuple().map(<[Value]>::len))
            .unwrap_or(0);
        let op = new_proxy(value.clone(), class.cast(), size, false);
        // SAFETY: `op` is a fresh proxy.
        unsafe { anchor(op, (u64::MAX, true), class) };
        op
    } else {
        new_proxy(value.clone(), ty, size, immortal)
    };
    PROXIES.with(|m| m.borrow_mut().insert(key, op as usize));
    op
}

/// The value behind a `PyObject*` (`None` for NULL and for objects that are
/// not proxies or singletons).
pub(super) fn from_c(op: *mut Head) -> Option<Value> {
    let d = data();
    if op == d.none {
        return Some(Value::none());
    }
    if op == d.true_ {
        return Some(Value::bool_(true));
    }
    if op == d.false_ {
        return Some(Value::bool_(false));
    }
    if op == d.not_implemented {
        return Some(Value::not_implemented());
    }
    if !is_proxy(op) {
        return static_class(op.cast()).or_else(|| heap::value_of(op));
    }
    // SAFETY: `is_proxy` just vouched for `op`.
    Some(unsafe {
        with_prefix(op, |p| {
            let finished = match p.prefix.building.take() {
                Some(items) => Some(Value::tuple(items)),
                None if p.prefix.bytes_building => {
                    p.prefix.bytes_building = false;
                    p.prefix
                        .text
                        .as_ref()
                        .map(|t| Value::bytes(t[..t.len() - 1].to_vec()))
                }
                None => None,
            };
            if let Some(value) = finished {
                *p.prefix.value = value;
                // From now on this proxy is the value's identity (unless an
                // equal-bits value already has one).
                let key = proxy_key(&p.prefix.value);
                PROXIES.with(|m| {
                    m.borrow_mut().entry(key).or_insert(op as usize);
                });
            }
            Value::clone(&p.prefix.value)
        })
    })
}

/// A new `PyBytes_FromStringAndSize(NULL, len)` proxy: a zeroed buffer C writes
/// through `PyBytes_AsString`, frozen into the `bytes` value on first use.
pub(super) fn new_building_bytes(len: usize) -> *mut Head {
    let op = new_proxy(Value::none(), data().bytes_type, len, false);
    // SAFETY: `op` is a fresh proxy.
    unsafe {
        with_prefix(op, |p| {
            p.prefix.text = Some(vec![0; len + 1].into_boxed_slice());
            p.prefix.bytes_building = true;
        })
    };
    op
}

/// The buffer and length of `op` while it is a `bytes` still being filled.
pub(super) fn building_bytes(op: *mut Head) -> Option<(*mut u8, usize)> {
    // SAFETY: `is_proxy` vouches for `op`.
    is_proxy(op)
        .then(|| unsafe { with_prefix(op, |p| p.building_bytes()) })
        .flatten()
}

/// A new `PyTuple_New(size)` proxy whose items are filled by `PyTuple_SetItem`.
pub(super) fn new_building_tuple(size: usize) -> *mut Head {
    let op = new_proxy(Value::none(), data().tuple_type, size, false);
    // SAFETY: `op` is a fresh proxy.
    unsafe { with_prefix(op, |p| p.prefix.building = Some(vec![Value::none(); size])) };
    op
}

/// Registers `class` as the object behind the `PyExc_*` variable `index`.
pub(super) fn publish_exception(index: usize, class: Value) {
    let ptr = new_proxy(class.clone(), data().type_type, 0, true);
    // SAFETY: `exc[index]` is the shim's `PyExc_*` variable; written under the GIL.
    unsafe { *data().exc[index] = ptr };
    EXC_REGISTRY.with(|r| r.borrow_mut().push((class, ptr as usize)));
}

/// Whether the `PyExc_*` classes are published for this interpreter group.
pub(super) fn exceptions_published() -> bool {
    EXC_REGISTRY.with(|r| !r.borrow().is_empty())
}

/// The `PyExc_*` pointer of `class`, if it is one of the published classes.
pub(super) fn published_exception(class: &Value) -> Option<*mut Head> {
    EXC_REGISTRY.with(|r| {
        r.borrow()
            .iter()
            .find(|(c, _)| c.is_identical_to(class))
            .map(|&(_, p)| p as *mut Head)
    })
}

/// # Safety
/// `op` must be a live `PyObject*` of this bridge.
pub(super) unsafe fn incref(op: *mut Head) {
    // SAFETY: caller contract.
    let rc = unsafe { &(*op).ob_refcnt };
    if (rc.get() as i32) >= 0 {
        rc.set(rc.get() + 1);
    }
}

/// Releases one owned reference (NULL is ignored), freeing the proxy at zero.
///
/// # Safety
/// `op` must be null or a live `PyObject*` of this bridge (or a singleton),
/// and the caller must own a reference to it.
pub(super) unsafe fn decref(op: *mut Head) {
    if op.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let rc = unsafe { &(*op).ob_refcnt };
    let n = rc.get();
    if (n as i32) < 0 {
        return;
    }
    rc.set(n - 1);
    if n == 1 {
        // SAFETY: the count reached zero, so this is the last reference.
        unsafe { dealloc(op) };
    }
}

/// `tp_dealloc` of every proxy type: drops the anchored references and the value.
///
/// # Safety
/// `op` must be a proxy whose reference count just reached zero.
pub(super) unsafe fn dealloc(op: *mut Head) {
    if !is_proxy(op) {
        // SAFETY: not a proxy, so a C object of a heap type.
        return unsafe { heap::dealloc(op) };
    }
    // SAFETY: sole owner after the count reached zero; the `Box` was made in
    // `new_proxy`.
    let mut proxy = unsafe { Box::from_raw(proxy_of(op)) };
    // Unregister before anything below runs: releasing children and the value
    // re-enters `to_c`/`dealloc`, so no `PROXIES` borrow may be held across it.
    let key = proxy_key(&proxy.prefix.value);
    HEADS.with(|h| h.borrow_mut().remove(&(op as usize)));
    PROXIES.with(|m| {
        let mut m = m.borrow_mut();
        if m.get(&key) == Some(&(op as usize)) {
            m.remove(&key);
        }
    });
    // Release in dependency order: anchored children first (they may free
    // further proxies), then the value (may run `__del__`).
    for (_, child) in std::mem::take(&mut proxy.prefix.anchors) {
        // SAFETY: anchors are owned references created by `to_c`.
        unsafe { decref(child as *mut Head) };
    }
    // SAFETY: dropped exactly once; `proxy` is freed right after.
    unsafe { ManuallyDrop::drop(&mut proxy.prefix.value) };
    LIVE_PROXIES.with(|n| n.set(n.get() - 1));
}

/// Publishes the `PyExc_*` classes once per interpreter group.
pub(super) fn init_exceptions(interp: &mut Interpreter) -> crate::error::Result<()> {
    if exceptions_published() {
        return Ok(());
    }
    let builtins = interp.load_module("builtins")?;
    for (index, var) in EXC_VARS.iter().enumerate() {
        let class = interp.get_attr(&builtins, var.strip_prefix("PyExc_").unwrap_or(var))?;
        publish_exception(index, class);
    }
    Ok(())
}
