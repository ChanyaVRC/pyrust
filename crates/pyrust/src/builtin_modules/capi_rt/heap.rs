//! `PyType_FromSpec` heap types and the C objects of those types.
//!
//! A heap type is two things: a real `PyTypeObject` (what C reads through
//! `PyType_GetSlot`, `Py_TYPE`) and a PyRust class that mirrors it (what Python
//! sees: methods, getsets and slot wrappers calling back into C). An object
//! the extension allocated with such a type is *foreign*, not a proxy: it is
//! wrapped in an instance of the class holding a [`ForeignRef`], one strong C
//! reference that the wrapper releases when it dies. `to_c` of that wrapper
//! hands the original pointer back, so a proxy is never wrapped in a proxy
//! nor a C object in a second proxy.
//!
//! shortcut: heap types are never freed and cannot be subclassed from Python,
//! cannot be GC types, and only the slots in [`SLOT_FIELDS`] are supported;
//! upgrade when an extension needs one of them.
#![cfg(feature = "capi")]

use std::cell::RefCell;
use std::ffi::{CString, c_char, c_int, c_ulong, c_void};
use std::mem::offset_of;
use std::ptr::null_mut;
use std::rc::{Rc, Weak};

use rustc_hash::FxHashMap;

use super::bridge::{Head, decref, incref, object_type, to_c, type_type};
use super::containers::{arg, run};
use super::errors::{set_named, set_pyerror};
use super::lend::{entry, entry_interp, lend};
use super::module::{
    CapiMethod, MethodDef, Slot, cstr, finish, finish_status, native_instance, new_method,
    supported_flags,
};
use crate::builtin_modules::bz2::support::truthy;
use crate::builtin_modules::email_parseaddr::support::call_builtin;
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{InstanceAttrs, PyDict, PyInstance, PyKey, Value, ValueKind};

/// CPython 3.12 `PyTypeObject` (64-bit); a unit test pins the offsets.
#[repr(C)]
struct RawType {
    ob_refcnt: isize,
    ob_type: *mut c_void,
    ob_size: isize,
    tp_name: *const c_char,
    tp_basicsize: isize,
    tp_itemsize: isize,
    tp_dealloc: *const c_void,
    tp_vectorcall_offset: isize,
    tp_getattr: *const c_void,
    tp_setattr: *const c_void,
    tp_as_async: *const c_void,
    tp_repr: *const c_void,
    tp_as_number: *const c_void,
    tp_as_sequence: *const c_void,
    tp_as_mapping: *const c_void,
    tp_hash: *const c_void,
    tp_call: *const c_void,
    tp_str: *const c_void,
    tp_getattro: *const c_void,
    tp_setattro: *const c_void,
    tp_as_buffer: *const c_void,
    tp_flags: c_ulong,
    tp_doc: *const c_char,
    tp_traverse: *const c_void,
    tp_clear: *const c_void,
    tp_richcompare: *const c_void,
    tp_weaklistoffset: isize,
    tp_iter: *const c_void,
    tp_iternext: *const c_void,
    tp_methods: *const c_void,
    tp_members: *const c_void,
    tp_getset: *const c_void,
    tp_base: *const c_void,
    tp_dict: *const c_void,
    tp_descr_get: *const c_void,
    tp_descr_set: *const c_void,
    tp_dictoffset: isize,
    tp_init: *const c_void,
    tp_alloc: *const c_void,
    tp_new: *const c_void,
    tp_free: *const c_void,
    tp_is_gc: *const c_void,
    tp_bases: *const c_void,
    tp_mro: *const c_void,
    tp_cache: *const c_void,
    tp_subclasses: *const c_void,
    tp_weaklist: *const c_void,
    tp_del: *const c_void,
    tp_version_tag: u32,
    tp_finalize: *const c_void,
    tp_vectorcall: *const c_void,
    tp_watched: u8,
}

#[repr(C)]
struct TypeSpec {
    name: *const c_char,
    basicsize: c_int,
    itemsize: c_int,
    flags: u32,
    slots: *const TypeSlot,
}

#[repr(C)]
struct TypeSlot {
    slot: c_int,
    pfunc: *const c_void,
}

#[repr(C)]
struct GetSetDef {
    name: *const c_char,
    get: *const c_void,
    set: *const c_void,
    doc: *const c_char,
    closure: *mut c_void,
}

// The C runtime's allocator, as `PyObject_Malloc` / `PyObject_Free` promise
// extensions a plain `malloc`/`free` pair they never see the layout of.
unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

const IMMORTAL_REFCNT: isize = 0xFFFF_FFFF;
/// `sizeof(PyObject)`: `ob_refcnt` + `ob_type`, what `object` itself occupies.
const OBJECT_SIZE: c_int = 16;
const TPFLAGS_DISALLOW_INSTANTIATION: c_ulong = 1 << 7;
const TPFLAGS_HEAPTYPE: c_ulong = 1 << 9;
const TPFLAGS_READY: c_ulong = 1 << 12;
const TPFLAGS_HAVE_GC: c_ulong = 1 << 14;
const METH_NOARGS: c_int = 0x4;
const METH_VARARGS_KEYWORDS: c_int = 0x3;
/// `Py_LT..=Py_GE`: the dunder each `tp_richcompare` operator becomes.
const COMPARE_DUNDERS: [&str; 6] = ["__lt__", "__le__", "__eq__", "__ne__", "__gt__", "__ge__"];

/// The `Py_tp_*` slot ids (`typeslots.h`, 3.12) PyRust supports, and the
/// `PyTypeObject` field each fills.
const SLOT_FIELDS: [(c_int, usize); 13] = [
    (47, offset_of!(RawType, tp_alloc)),
    (50, offset_of!(RawType, tp_call)),
    (52, offset_of!(RawType, tp_dealloc)),
    (56, offset_of!(RawType, tp_doc)),
    (59, offset_of!(RawType, tp_hash)),
    (60, offset_of!(RawType, tp_init)),
    (64, offset_of!(RawType, tp_methods)),
    (65, offset_of!(RawType, tp_new)),
    (66, offset_of!(RawType, tp_repr)),
    (67, offset_of!(RawType, tp_richcompare)),
    (70, offset_of!(RawType, tp_str)),
    (73, offset_of!(RawType, tp_getset)),
    (74, offset_of!(RawType, tp_free)),
];

fn slot_offset(slot: c_int) -> Option<usize> {
    SLOT_FIELDS
        .iter()
        .find(|&&(id, _)| id == slot)
        .map(|&(_, off)| off)
}

struct HeapType {
    raw: *mut RawType,
    class: Value,
}

// Thread-local justification:
// (a) Why `gil_local!`: the registries hold `!Send` class `Value`s and weak
//     instance handles, touched only under the interpreter's GIL.
// (b) Isolation: independent interpreters on separate OS threads keep their
//     own heap types, wrappers and pending releases.
pyrust_core::gil_local! {
    static HEAP_TYPES: RefCell<Vec<HeapType>> = const { RefCell::new(Vec::new()) };
    /// C object -> the wrapper currently standing for it (identity).
    static WRAPPERS: RefCell<FxHashMap<usize, Weak<RefCell<PyInstance>>>> =
        RefCell::new(FxHashMap::default());
    /// C objects whose last Rust reference died with a count of one: releasing
    /// them runs C code, so it waits for the next call into C (`lend`).
    static PENDING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// The strong C reference a wrapper of a foreign object holds.
pub(super) struct ForeignRef {
    ptr: *mut Head,
}

impl Drop for ForeignRef {
    fn drop(&mut self) {
        let ptr = self.ptr;
        let _ = WRAPPERS.try_with(|w| {
            if let Ok(mut w) = w.try_borrow_mut()
                && w.get(&(ptr as usize))
                    .is_some_and(|x| x.strong_count() == 0)
            {
                w.remove(&(ptr as usize));
            }
        });
        // SAFETY: the wrapper owned one reference, so `ptr` is live.
        let count = unsafe { &(*ptr).ob_refcnt };
        if count.get() > 1 {
            count.set(count.get() - 1);
        } else {
            // The last reference: `tp_dealloc` may run arbitrary C code, which
            // cannot happen inside `Drop`. `flush_pending` releases it.
            let _ = PENDING.try_with(|q| q.try_borrow_mut().map(|mut q| q.push(ptr as usize)));
        }
    }
}

/// Releases the C objects queued by [`ForeignRef`]'s `drop`.
pub(super) fn flush_pending() {
    loop {
        let batch = PENDING
            .try_with(|q| q.try_borrow_mut().map(|mut q| std::mem::take(&mut *q)).ok())
            .ok()
            .flatten()
            .unwrap_or_default();
        if batch.is_empty() {
            return;
        }
        for ptr in batch {
            // SAFETY: the queue owned the reference the dead wrapper held.
            unsafe { decref(ptr as *mut Head) };
        }
    }
}

fn heap_class_of(ty: usize) -> Option<Value> {
    HEAP_TYPES.with(|h| {
        h.borrow()
            .iter()
            .find(|t| t.raw as usize == ty)
            .map(|t| t.class.clone())
    })
}

fn raw_of(ty: *mut Head) -> Option<*mut RawType> {
    HEAP_TYPES.with(|h| {
        h.borrow()
            .iter()
            .find(|t| std::ptr::eq(t.raw.cast::<Head>(), ty))
            .map(|t| t.raw)
    })
}

/// The `PyTypeObject *` mirrored by `class`, if it came from `PyType_FromSpec`.
pub(super) fn type_of_class(class: &Value) -> Option<*mut Head> {
    HEAP_TYPES.with(|h| {
        h.borrow()
            .iter()
            .find(|t| t.class.is_identical_to(class))
            .map(|t| t.raw.cast())
    })
}

/// Whether `class` is a type of `PyType_FromSpec`: its instances are C structs
/// that only its `tp_new` can make, so no `object` allocation may stand for one.
pub(crate) fn is_heap_class(class: &Rc<RefCell<crate::value::PyClass>>) -> bool {
    HEAP_TYPES.with(|h| {
        h.borrow()
            .iter()
            .any(|t| matches!(t.class.kind(), ValueKind::PyClass(c) if Rc::ptr_eq(c, class)))
    })
}

/// `is_heap_class` for `class` or any ancestor, through `base` and `extra_bases`:
/// a heap type as a later base still makes instances that `object` cannot stand for.
fn is_heap_class_or_subclass(class: &Rc<RefCell<crate::value::PyClass>>) -> bool {
    if is_heap_class(class) {
        return true;
    }
    let bases: Vec<_> = {
        let c = class.borrow();
        c.base.iter().chain(&c.extra_bases).cloned().collect()
    };
    bases.iter().any(is_heap_class_or_subclass)
}

/// `tp_name` of the heap type `owner` (`"module.Name"`).
pub(super) fn type_name(owner: usize) -> String {
    // SAFETY: `owner` is a type object made by `from_spec`, whose name is leaked.
    unsafe { cstr((*(owner as *const RawType)).tp_name) }
}

/// The real `tp_flags` of a heap type.
pub(super) fn type_flags(ty: *mut Head) -> Option<c_ulong> {
    // SAFETY: `raw_of` only returns the leaked type objects made here.
    raw_of(ty).map(|raw| unsafe { (*raw).tp_flags })
}

/// The class behind a heap `PyTypeObject *`, or the instance wrapping a C
/// object of a heap type (a new wrapper holds its own reference). `None` for
/// any other pointer.
pub(super) fn value_of(op: *mut Head) -> Option<Value> {
    if op.is_null() || HEAP_TYPES.with(|h| h.borrow().is_empty()) {
        return None;
    }
    if let Some(class) = heap_class_of(op as usize) {
        return Some(class);
    }
    // SAFETY: a `PyObject *` that is neither a proxy nor a singleton was made
    // by an extension and starts with its `PyObject` head.
    let class = heap_class_of(unsafe { (*op).ob_type.get() } as usize)?;
    if let Some(live) = WRAPPERS
        .with(|w| w.borrow().get(&(op as usize)).cloned())
        .and_then(|w| w.upgrade())
    {
        return Some(Value::py_instance(live));
    }
    let ValueKind::PyClass(class_rc) = class.kind() else {
        return None;
    };
    let instance = Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class_rc),
        attrs: InstanceAttrs::new(),
    }));
    let weak = Rc::downgrade(&instance);
    let wrapper = Value::py_instance(instance);
    // SAFETY: `op` is a live C object; the wrapper takes its own reference.
    unsafe { incref(op) };
    set_native_state(&wrapper, ForeignRef { ptr: op }).ok()?;
    WRAPPERS.with(|w| w.borrow_mut().insert(op as usize, weak));
    Some(wrapper)
}

/// A new reference to the C object `value` wraps, if it wraps one.
pub(super) fn new_reference(value: &Value) -> Option<*mut Head> {
    if HEAP_TYPES.with(|h| h.borrow().is_empty()) {
        return None;
    }
    let ptr = try_with_native_state::<ForeignRef, _>(value, |r| r.ptr)?;
    // SAFETY: the wrapper keeps `ptr` alive.
    unsafe { incref(ptr) };
    Some(ptr)
}

/// Whether `value` wraps a C object of the heap type `owner` (0: any type).
pub(super) fn is_instance(value: &Value, owner: usize) -> bool {
    // SAFETY: the wrapper keeps its object alive.
    try_with_native_state::<ForeignRef, _>(value, |r| {
        owner == 0 || unsafe { (*r.ptr).ob_type.get() } as usize == owner
    })
    .unwrap_or(false)
}

/// `tp_dealloc` of a foreign object whose count reached zero.
///
/// # Safety
/// `op` must be a C object of a heap type with no references left.
pub(super) unsafe fn dealloc(op: *mut Head) {
    // SAFETY: caller contract.
    let Some(raw) = raw_of(unsafe { (*op).ob_type.get() }.cast()) else {
        return; // not ours to free
    };
    // SAFETY: `tp_dealloc` of a type made here has this signature.
    let free: extern "C" fn(*mut Head) = unsafe { std::mem::transmute((*raw).tp_dealloc) };
    free(op);
}

// ── allocation ───────────────────────────────────────────────────────────────

pub(super) extern "C" fn object_malloc(size: usize) -> *mut c_void {
    // SAFETY: plain C allocation.
    entry(null_mut(), || unsafe { malloc(size.max(1)) })
}

pub(super) extern "C" fn object_free(p: *mut c_void) {
    // SAFETY: C passes a block from `PyObject_Malloc` / `PyType_GenericAlloc`.
    entry((), || unsafe { free(p) });
}

/// Bytes of one `PyType_GenericAlloc` block: `basicsize + itemsize * (nitems + 1)`
/// (the extra item is CPython's sentinel), rounded up to 8 like `_PyObject_VAR_SIZE`.
/// `None` on overflow.
fn alloc_size(basicsize: usize, itemsize: usize, nitems: isize) -> Option<usize> {
    let count = usize::try_from(nitems.max(0)).ok()?;
    let extra = itemsize.checked_mul(count.checked_add(1)?)?;
    Some(basicsize.checked_add(extra)?.checked_add(7)? & !7)
}

/// `PyType_GenericAlloc`: a zeroed object of heap type `ty`, count 1.
pub(super) extern "C" fn type_generic_alloc(ty: *mut Head, nitems: isize) -> *mut Head {
    entry(null_mut(), || {
        let Some(raw) = raw_of(ty) else {
            set_named(
                "SystemError",
                "PyType_GenericAlloc: not a type of PyType_FromSpec",
            );
            return null_mut();
        };
        // SAFETY: `raw_of` only returns the leaked type objects made here.
        let (basicsize, itemsize) = unsafe { ((*raw).tp_basicsize, (*raw).tp_itemsize) };
        // `basicsize >= 16` (checked in `from_spec`); a negative `itemsize` wraps and overflows.
        let Some(size) = alloc_size(basicsize as usize, itemsize as usize, nitems) else {
            set_named("MemoryError", "");
            return null_mut();
        };
        // SAFETY: plain C allocation of `size` zeroed bytes.
        let op = unsafe { calloc(1, size) }.cast::<Head>();
        if op.is_null() {
            set_named("MemoryError", "");
            return null_mut();
        }
        // SAFETY: `op` is a fresh block of `size >= basicsize >= 16` bytes, and when
        // `itemsize != 0` it is `>= 24` (`16 + 1`, rounded to 8), which covers `ob_size` at 16..24.
        unsafe {
            (*op).ob_refcnt.set(1);
            (*op).ob_type.set(ty.cast());
            if itemsize != 0 {
                (*op).ob_size.set(nitems);
            }
        }
        op
    })
}

/// `PyType_GenericNew`: `ty->tp_alloc(ty, 0)`.
pub(super) extern "C" fn type_generic_new(
    ty: *mut Head,
    _args: *mut Head,
    _kwargs: *mut Head,
) -> *mut Head {
    entry(null_mut(), || {
        let Some(raw) = raw_of(ty) else {
            set_named(
                "SystemError",
                "PyType_GenericNew: not a type of PyType_FromSpec",
            );
            return null_mut();
        };
        // SAFETY: `tp_alloc` of a type made here has this signature.
        let alloc: extern "C" fn(*mut Head, isize) -> *mut Head =
            unsafe { std::mem::transmute((*raw).tp_alloc) };
        alloc(ty, 0)
    })
}

/// The `tp_dealloc` of a type that gave none: free the memory.
extern "C" fn default_dealloc(op: *mut Head) {
    object_free(op.cast());
}

// ── PyType_* ─────────────────────────────────────────────────────────────────

pub(super) extern "C" fn type_get_slot(ty: *mut Head, slot: c_int) -> *mut c_void {
    entry(null_mut(), || {
        if !(1..=81).contains(&slot) {
            set_named("SystemError", "bad argument to internal function");
            return null_mut();
        }
        match (raw_of(ty), slot_offset(slot)) {
            // SAFETY: `off` is a pointer-sized field of the type made here.
            (Some(raw), Some(off)) => unsafe { *raw.cast::<u8>().add(off).cast::<*mut c_void>() },
            _ => null_mut(),
        }
    })
}

fn class_arg(op: *mut Head) -> Result<Value> {
    arg(op)
        .ok()
        .filter(|v| matches!(v.kind(), ValueKind::PyClass(_)))
        .ok_or_else(|| PyError::named("SystemError", "bad argument to internal function"))
}

fn type_attr(ty: *mut Head, name: &str) -> *mut Head {
    run(null_mut(), |interp| {
        Ok(to_c(&interp.get_attr(&class_arg(ty)?, name)?))
    })
}

pub(super) extern "C" fn type_get_name(ty: *mut Head) -> *mut Head {
    type_attr(ty, "__name__")
}

pub(super) extern "C" fn type_get_qual_name(ty: *mut Head) -> *mut Head {
    type_attr(ty, "__qualname__")
}

/// `PyType_IsSubtype`: never raises, `0` for anything that is not a type.
pub(super) extern "C" fn type_is_subtype(a: *mut Head, b: *mut Head) -> c_int {
    entry_interp(0, |interp| {
        let (Ok(a), Ok(b)) = (class_arg(a), class_arg(b)) else {
            return 0;
        };
        call_builtin(interp, "issubclass", &[a, b])
            .ok()
            .and_then(|r| truthy(interp, &r).ok())
            .unwrap_or(false) as c_int
    })
}

pub(super) extern "C" fn type_from_spec(spec: *mut c_void) -> *mut Head {
    entry_interp(null_mut(), |interp| {
        // SAFETY: C passes a valid `PyType_Spec`.
        match unsafe { from_spec(interp, spec.cast()) } {
            Ok(ty) => ty,
            Err(e) => {
                set_pyerror(interp, e);
                null_mut()
            }
        }
    })
}

fn leak_cstring(text: &str) -> *const c_char {
    CString::new(text.replace('\0', ""))
        .unwrap_or_default()
        .into_raw()
}

/// # Safety
/// `spec` must be a valid `PyType_Spec`.
unsafe fn from_spec(interp: &mut Interpreter, spec: *const TypeSpec) -> Result<*mut Head> {
    // A class made here must never become the `__class__` of a plain instance.
    let _ = crate::interpreter::FOREIGN_LAYOUT_ANCHOR.set(is_heap_class_or_subclass);
    // SAFETY: caller contract for every dereference below.
    let spec = unsafe { &*spec };
    let full_name = unsafe { cstr(spec.name) };
    let (module, short) = match full_name.rsplit_once('.') {
        Some((module, short)) => (Some(module), short),
        None => (None, &*full_name),
    };
    let flags = c_ulong::from(spec.flags);
    if flags & (TPFLAGS_HAVE_GC | TPFLAGS_DISALLOW_INSTANTIATION) != 0 {
        return Err(PyError::named(
            "RuntimeError",
            format!(
                "{full_name}: GC types and Py_TPFLAGS_DISALLOW_INSTANTIATION are not supported"
            ),
        ));
    }

    // 0 inherits `object`'s size; `PyType_GenericAlloc` always writes the 16-byte head.
    // shortcut: negative (base-relative) sizes are refused, upgrade when a spec needs a base other than `object`.
    let basicsize = match spec.basicsize {
        0 => OBJECT_SIZE,
        n if n < OBJECT_SIZE => {
            return Err(PyError::named(
                "RuntimeError",
                format!(
                    "{full_name}: PyType_Spec.basicsize {n} is not supported (need 0 or >= {OBJECT_SIZE})"
                ),
            ));
        }
        n => n,
    };
    // SAFETY: `RawType` holds only integers and pointers, for which zero is valid.
    let mut zeroed: RawType = unsafe { std::mem::zeroed() };
    zeroed.ob_refcnt = IMMORTAL_REFCNT;
    zeroed.ob_type = type_type();
    zeroed.tp_name = leak_cstring(&full_name);
    zeroed.tp_basicsize = basicsize as isize;
    zeroed.tp_itemsize = spec.itemsize as isize;
    zeroed.tp_flags = flags | TPFLAGS_HEAPTYPE | TPFLAGS_READY;
    zeroed.tp_base = object_type();
    zeroed.tp_alloc = type_generic_alloc as *const c_void;
    zeroed.tp_new = type_generic_new as *const c_void;
    zeroed.tp_free = object_free as *const c_void;
    zeroed.tp_dealloc = default_dealloc as *const c_void;
    let raw = Box::into_raw(Box::new(zeroed));
    let mut slot = spec.slots;
    // SAFETY: the slot array ends with a `{0, NULL}` entry.
    while !slot.is_null() && unsafe { (*slot).slot } != 0 {
        let (id, pfunc) = unsafe { ((*slot).slot, (*slot).pfunc) };
        let Some(offset) = slot_offset(id) else {
            return Err(PyError::named(
                "RuntimeError",
                format!("{full_name}: type slot {id} is not supported by PyRust"),
            ));
        };
        // SAFETY: `offset` is a pointer-sized field of `*raw`.
        unsafe { *raw.cast::<u8>().add(offset).cast::<*const c_void>() = pfunc };
        slot = unsafe { slot.add(1) };
    }
    // SAFETY: `raw` is the type just made; its tables came from the extension.
    let raw_ref = unsafe { &mut *raw };
    let doc = (!raw_ref.tp_doc.is_null()).then(|| {
        // SAFETY: `Py_tp_doc` is a NUL-terminated string.
        let text = unsafe { cstr(raw_ref.tp_doc) };
        raw_ref.tp_doc = leak_cstring(&text);
        Value::string(text)
    });

    let owner = raw as usize;
    let method = |name: &str, meth: *const c_void, flags: c_int, slot: Slot| CapiMethod {
        meth: meth as usize,
        flags,
        slot,
        self_obj: None,
        name: name.into(),
        qualified: format!("{short}.{name}").into(),
        cls: None,
        owner,
    };
    let mut namespace = PyDict::default();
    let mut put = |name: &str, value: Value| namespace.insert(PyKey::str_from(name), value);
    if let Some(module) = module {
        put("__module__", Value::string(module));
    }
    put("__qualname__", Value::string(short));
    // The C object has no `__dict__`: attributes cannot be added to it.
    put("__slots__", Value::tuple(Vec::new()));
    if let Some(doc) = doc {
        put("__doc__", doc);
    }

    let mut def = raw_ref.tp_methods.cast::<MethodDef>();
    // SAFETY: `Py_tp_methods` is a `PyMethodDef` array ending in a NULL name.
    while !def.is_null() && unsafe { !(*def).ml_name.is_null() } {
        let def_ref = unsafe { &*def };
        let name = unsafe { cstr(def_ref.ml_name) };
        if !supported_flags(def_ref.ml_flags) {
            return Err(PyError::named(
                "RuntimeError",
                format!(
                    "{full_name}.{name}: unsupported method flags {:#x}",
                    def_ref.ml_flags
                ),
            ));
        }
        let doc =
            (!def_ref.ml_doc.is_null()).then(|| Value::string(unsafe { cstr(def_ref.ml_doc) }));
        let function = new_method(
            interp,
            method(&name, def_ref.ml_meth, def_ref.ml_flags, Slot::Function),
            doc,
        )?;
        put(&name, function);
        def = unsafe { def.add(1) };
    }

    let mut getset = raw_ref.tp_getset.cast::<GetSetDef>();
    // SAFETY: `Py_tp_getset` is a `PyGetSetDef` array ending in a NULL name.
    while !getset.is_null() && unsafe { !(*getset).name.is_null() } {
        let def_ref = unsafe { &*getset };
        let name = unsafe { cstr(def_ref.name) };
        let state = CapiGetSet {
            get: def_ref.get as usize,
            set: def_ref.set as usize,
            closure: def_ref.closure as usize,
            name: name.as_str().into(),
            type_name: full_name.as_str().into(),
            owner,
        };
        let descriptor = native_instance(interp, "_CapiGetSet", state)?;
        if !def_ref.doc.is_null() {
            let doc = Value::string(unsafe { cstr(def_ref.doc) });
            interp.assign_attr(descriptor.clone(), "__doc__", doc)?;
        }
        put(&name, descriptor);
        getset = unsafe { getset.add(1) };
    }

    let mut slot_methods = vec![
        ("__new__", raw_ref.tp_new, 0, Slot::New),
        ("__repr__", raw_ref.tp_repr, METH_NOARGS, Slot::Function),
        ("__str__", raw_ref.tp_str, METH_NOARGS, Slot::Function),
        (
            "__call__",
            raw_ref.tp_call,
            METH_VARARGS_KEYWORDS,
            Slot::Function,
        ),
        ("__init__", raw_ref.tp_init, 0, Slot::Init),
        ("__hash__", raw_ref.tp_hash, 0, Slot::Hash),
    ];
    for (op, dunder) in COMPARE_DUNDERS.iter().enumerate() {
        slot_methods.push((
            dunder,
            raw_ref.tp_richcompare,
            0,
            Slot::Compare(op as c_int),
        ));
    }
    for (name, meth, flags, slot) in slot_methods {
        if !meth.is_null() {
            put(
                name,
                new_method(interp, method(name, meth, flags, slot), None)?,
            );
        }
    }

    let builtins = interp.load_module("builtins")?;
    let object = interp.get_attr(&builtins, "object")?;
    let bases = Value::tuple(vec![object]);
    let class = call_builtin(
        interp,
        "type",
        &[Value::string(short), bases, Value::dict(namespace)],
    )?;
    HEAP_TYPES.with(|h| h.borrow_mut().push(HeapType { raw, class }));
    Ok(raw.cast())
}

// ── getset descriptors ───────────────────────────────────────────────────────

type Getter = unsafe extern "C" fn(*mut Head, *mut c_void) -> *mut Head;
type Setter = unsafe extern "C" fn(*mut Head, *mut Head, *mut c_void) -> c_int;

/// Native state of an `_imp._CapiGetSet`: one `PyGetSetDef` of a heap type.
#[derive(Clone)]
pub(crate) struct CapiGetSet {
    get: usize,
    set: usize,
    closure: usize,
    name: Rc<str>,
    /// `tp_name` of the type, which CPython's error messages use.
    type_name: Rc<str>,
    owner: usize,
}

impl CapiGetSet {
    fn check(&self, instance: &Value) -> Result<()> {
        if is_instance(instance, self.owner) {
            return Ok(());
        }
        Err(PyError::named(
            "TypeError",
            format!(
                "descriptor '{}' for '{}' objects doesn't apply to a '{}' object",
                self.name,
                self.type_name,
                crate::interpreter::value_type_name_str(instance)
            ),
        ))
    }

    /// `instance.name`; the descriptor itself through the class.
    pub(crate) fn get(
        &self,
        interp: &mut Interpreter,
        this: &Value,
        instance: &Value,
    ) -> Result<Value> {
        if instance.is_none() {
            return Ok(this.clone());
        }
        self.check(instance)?;
        if self.get == 0 {
            return Err(self.not_accessible("readable"));
        }
        let slf = to_c(instance);
        // SAFETY: `get` is the `getter` of a `PyGetSetDef`.
        let f: Getter = unsafe { std::mem::transmute(self.get) };
        let closure = self.closure as *mut c_void;
        let result = lend(interp, || unsafe { f(slf, closure) });
        // SAFETY: owned reference from `to_c`.
        unsafe { decref(slf) };
        finish(interp, result, &format!("{}.__get__", self.name))
    }

    /// `instance.name = value`, or `del instance.name` without a `value`.
    pub(crate) fn set(
        &self,
        interp: &mut Interpreter,
        instance: &Value,
        value: Option<&Value>,
    ) -> Result<Value> {
        self.check(instance)?;
        if self.set == 0 {
            return Err(self.not_accessible("writable"));
        }
        let slf = to_c(instance);
        let new = value.map_or(null_mut(), to_c);
        // SAFETY: `set` is the `setter` of a `PyGetSetDef`.
        let f: Setter = unsafe { std::mem::transmute(self.set) };
        let closure = self.closure as *mut c_void;
        let status = lend(interp, || unsafe { f(slf, new, closure) });
        // SAFETY: owned references from `to_c`.
        unsafe {
            decref(slf);
            decref(new);
        }
        finish_status(interp, status.into(), &format!("{}.__set__", self.name))?;
        Ok(Value::none())
    }

    fn not_accessible(&self, what: &str) -> PyError {
        PyError::named(
            "AttributeError",
            format!(
                "attribute '{}' of '{}' objects is not {what}",
                self.name, self.type_name
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::PyClass;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Offsets from `Include/cpython/object.h` (3.12, LP64).
    #[test]
    fn raw_type_layout_matches_cpython_312() {
        assert_eq!(offset_of!(RawType, tp_name), 24);
        assert_eq!(offset_of!(RawType, tp_dealloc), 48);
        assert_eq!(offset_of!(RawType, tp_hash), 120);
        assert_eq!(offset_of!(RawType, tp_flags), 168);
        assert_eq!(offset_of!(RawType, tp_doc), 176);
        assert_eq!(offset_of!(RawType, tp_richcompare), 200);
        assert_eq!(offset_of!(RawType, tp_methods), 232);
        assert_eq!(offset_of!(RawType, tp_getset), 248);
        assert_eq!(offset_of!(RawType, tp_init), 296);
        assert_eq!(offset_of!(RawType, tp_alloc), 304);
        assert_eq!(offset_of!(RawType, tp_new), 312);
        assert_eq!(offset_of!(RawType, tp_free), 320);
        assert_eq!(offset_of!(RawType, tp_version_tag), 384);
        assert_eq!(size_of::<RawType>(), 416);
    }

    /// `ob_size` sits at 16..24, so a var-sized block must reach 24 bytes (CPython rounds to 8).
    #[test]
    fn alloc_size_rounds_up_to_eight_and_checks_overflow() {
        assert_eq!(alloc_size(16, 0, 0), Some(16));
        assert_eq!(alloc_size(16, 1, 0), Some(24));
        assert_eq!(alloc_size(16, 1, 8), Some(32));
        assert_eq!(alloc_size(24, 4, 3), Some(40));
        assert_eq!(alloc_size(usize::MAX, 1, 0), None);
    }

    /// A size below the 16-byte head would make `PyType_GenericAlloc` overrun the block.
    /// (CPython takes a negative one as base-relative, so the E2E fixture cannot cover it.)
    #[test]
    fn from_spec_refuses_basicsize_below_the_object_head() {
        let mut interp = Interpreter::default();
        for basicsize in [-8, 1, 15] {
            let spec = TypeSpec {
                name: c"m.Tiny".as_ptr(),
                basicsize,
                itemsize: 0,
                flags: 0,
                slots: std::ptr::null(),
            };
            // SAFETY: `spec` is a valid `PyType_Spec` with no slots.
            let err = unsafe { from_spec(&mut interp, &spec) }.unwrap_err();
            assert!(
                format!("{err:?}").contains("basicsize"),
                "{basicsize}: {err:?}"
            );
        }
    }

    static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn count_dealloc(_: *mut Head) {
        DEALLOCS.fetch_add(1, Ordering::SeqCst);
    }

    /// The wrapper of a C object is unique, hands the same pointer back, and the
    /// last Rust reference only queues `tp_dealloc`: it runs in `flush_pending`.
    #[test]
    fn wrapper_releases_its_c_reference_and_defers_the_last_one() {
        let _interp = Interpreter::default();
        let class = Value::py_class(Rc::new(RefCell::new(PyClass {
            name: "Fake".to_string(),
            qualname: "Fake".to_string(),
            ..Default::default()
        })));
        // SAFETY: `RawType` holds only integers and pointers.
        let mut raw: RawType = unsafe { std::mem::zeroed() };
        raw.tp_dealloc = count_dealloc as *const c_void;
        let raw = Box::into_raw(Box::new(raw));
        HEAP_TYPES.with(|h| h.borrow_mut().push(HeapType { raw, class }));
        let object = Box::into_raw(Box::new(Head {
            ob_refcnt: Cell::new(1),
            ob_type: Cell::new(raw.cast()),
            ob_size: Cell::new(0),
        }));

        let first = value_of(object).unwrap();
        assert!(value_of(object).unwrap().is_identical_to(&first));
        assert_eq!(new_reference(&first), Some(object));
        // SAFETY: the test owns `object`.
        let count = || unsafe { (*object).ob_refcnt.get() };
        assert_eq!(count(), 3); // C + the wrapper + the reference just made
        unsafe { decref(object) };
        drop(first);
        assert_eq!(count(), 1); // C's own reference; nothing queued
        flush_pending();
        assert_eq!(DEALLOCS.load(Ordering::SeqCst), 0);

        // Now the wrapper holds the last reference.
        let wrapper = value_of(object).unwrap();
        // SAFETY: C gives up its reference without freeing (count 2 -> 1).
        unsafe { (*object).ob_refcnt.set(1) };
        drop(wrapper);
        assert_eq!(
            DEALLOCS.load(Ordering::SeqCst),
            0,
            "Drop must not run C code"
        );
        flush_pending();
        assert_eq!(DEALLOCS.load(Ordering::SeqCst), 1);
    }
}
