//! `PyObject*` bridge: every interpreter [`Value`] handed to C is wrapped in a
//! heap *proxy* laid out as `[ProxyPrefix][PyVarObject head]`; C only ever
//! sees (and refcounts) the head, the prefix keeps the value alive.
//!
//! `None`/`True`/`False`/`NotImplemented` map to the shim's immortal singletons.
//! A proxy is created per conversion (no identity map): C code that needs
//! pointer identity for a Python object other than those singletons and the
//! `PyExc_*` classes cannot rely on it yet.
#![cfg(feature = "capi")]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{ManuallyDrop, offset_of};
use std::sync::OnceLock;

use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

/// Layout of CPython 3.12 `PyVarObject` (the shim's `PyVarHead`).
#[repr(C)]
pub(super) struct Head {
    ob_refcnt: Cell<isize>,
    ob_type: Cell<*mut c_void>,
    ob_size: Cell<isize>,
}

/// Same low-32-bit sign test as CPython 3.12's inline `_Py_IsImmortal`.
const IMMORTAL_REFCNT: isize = 0xFFFF_FFFF;

/// Host-side names of the `PyExc_*` variables, in the order of `ShimData::exc`.
pub(super) const EXC_NAMES: [&str; 12] = [
    "BaseException",
    "Exception",
    "TypeError",
    "ValueError",
    "RuntimeError",
    "SystemError",
    "OverflowError",
    "IndexError",
    "KeyError",
    "AttributeError",
    "ImportError",
    "MemoryError",
];

/// Mirrors `pyrust_capi::ShimData`.
#[repr(C)]
pub(super) struct ShimData {
    pub abi_version: u32,
    pub vtable_len: u32,
    pub none: *mut Head,
    pub true_: *mut Head,
    pub false_: *mut Head,
    pub not_implemented: *mut Head,
    pub object_type: *mut c_void,
    pub type_type: *mut c_void,
    pub long_type: *mut c_void,
    pub bool_type: *mut c_void,
    pub float_type: *mut c_void,
    pub unicode_type: *mut c_void,
    pub bytes_type: *mut c_void,
    pub tuple_type: *mut c_void,
    pub module_type: *mut c_void,
    pub module_def_type: *mut c_void,
    pub exc: [*mut *mut Head; EXC_NAMES.len()],
}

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
    /// this proxy).
    anchors: Vec<*mut Head>,
    /// NUL-terminated copy of the `str` (UTF-8) / `bytes` payload for
    /// `PyUnicode_AsUTF8AndSize` / `PyBytes_AsString`.
    text: Option<Box<[u8]>>,
    /// Items of a `PyTuple_New` tuple until its first conversion back.
    building: Option<Vec<Value>>,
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
}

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
            anchors: Vec::new(),
            text: None,
            building: None,
        },
        head: Head {
            ob_refcnt: Cell::new(if immortal { IMMORTAL_REFCNT } else { 1 }),
            ob_type: Cell::new(ty),
            ob_size: Cell::new(size as isize),
        },
    }));
    // SAFETY: `proxy` is a fresh allocation; stepping with `add` keeps the
    // provenance of the whole allocation (needed by `proxy_of`).
    unsafe {
        proxy
            .cast::<u8>()
            .add(offset_of!(Proxy, head))
            .cast::<Head>()
    }
}

/// # Safety
/// `op` must be the head of a live proxy.
unsafe fn proxy_of(op: *mut Head) -> *mut Proxy {
    // SAFETY: the head sits `offset_of!(Proxy, head)` bytes into the proxy.
    unsafe { op.cast::<u8>().sub(offset_of!(Proxy, head)).cast::<Proxy>() }
}

/// Whether `op` is a proxy (not a singleton or a foreign object).
fn is_proxy(op: *mut Head) -> bool {
    if op.is_null() {
        return false;
    }
    let d = data();
    // SAFETY: `op` is a live `PyObject*` handed over by C.
    let ty = unsafe { (*op).ob_type.get() };
    [
        d.object_type,
        d.type_type,
        d.long_type,
        d.float_type,
        d.unicode_type,
        d.bytes_type,
        d.tuple_type,
        d.module_type,
    ]
    .contains(&ty)
}

/// `true` if `op` is a proxy whose `ob_type` is `ty`.
pub(super) fn is_proxy_of_type(op: *mut Head, ty: *mut c_void) -> bool {
    // SAFETY: `is_proxy` vouches for the read.
    is_proxy(op) && unsafe { (*op).ob_type.get() } == ty
}

pub(super) fn tuple_type() -> *mut c_void {
    data().tuple_type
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

    /// Items of a tuple (finished or under construction).
    pub(super) fn items(&self) -> Option<&[Value]> {
        self.prefix
            .building
            .as_deref()
            .or_else(|| self.prefix.value.as_tuple())
    }

    /// Pointer to a NUL-terminated copy of the `str` (UTF-8) or `bytes`
    /// payload, valid while the proxy lives.
    pub(super) fn text(&mut self) -> *mut u8 {
        let prefix = &mut *self.prefix;
        let copy = prefix.text.get_or_insert_with(|| {
            let v: &Value = &prefix.value;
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

    /// Keeps the owned reference `child` alive for as long as this proxy lives.
    pub(super) fn anchor(&mut self, child: *mut Head) -> *mut Head {
        self.prefix.anchors.push(child);
        child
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
        ValueKind::Int(_) | ValueKind::BigInt(_) => (d.long_type, 0),
        ValueKind::Float(_) => (d.float_type, 0),
        ValueKind::Str(_) => (d.unicode_type, 0),
        ValueKind::Bytes(_) => (d.bytes_type, value.as_bytes().map_or(0, <[u8]>::len)),
        ValueKind::Tuple(items) => (d.tuple_type, items.len()),
        ValueKind::PyModule(_) => (d.module_type, 0),
        ValueKind::PyClass(_) => match published_exception(value) {
            Some(published) => return published,
            None => (d.type_type, 0),
        },
        _ => (d.object_type, 0),
    };
    new_proxy(value.clone(), ty, size, false)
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
        return None;
    }
    // SAFETY: `is_proxy` just vouched for `op`.
    Some(unsafe {
        with_prefix(op, |p| {
            if let Some(items) = p.prefix.building.take() {
                *p.prefix.value = Value::tuple(items);
            }
            Value::clone(&p.prefix.value)
        })
    })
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
    // SAFETY: sole owner after the count reached zero; the `Box` was made in
    // `new_proxy`.
    let mut proxy = unsafe { Box::from_raw(proxy_of(op)) };
    // Release in dependency order: anchored children first (they may free
    // further proxies), then the value (may run `__del__`).
    for child in std::mem::take(&mut proxy.prefix.anchors) {
        // SAFETY: anchors are owned references created by `to_c`.
        unsafe { decref(child) };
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
    for (index, name) in EXC_NAMES.iter().enumerate() {
        let class = interp.get_attr(&builtins, name)?;
        publish_exception(index, class);
    }
    Ok(())
}
