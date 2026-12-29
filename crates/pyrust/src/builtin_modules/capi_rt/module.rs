//! Extension-module import (`_imp.create_dynamic` / `exec_dynamic`), the
//! `PyModule_*` C-API, and `PyMethodDef` dispatch.
//!
//! Single-phase init: `PyInit_x` returns a finished module. Multi-phase (PEP
//! 489): it returns `PyModuleDef_Init(&def)`; the module is built from the def
//! and the spec, and `Py_mod_exec` slots run in `exec_dynamic`.
#![cfg(feature = "capi")]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::rc::Rc;

use indexmap::IndexMap;

use super::bridge::{Head, anchor, decref, from_c, init_exceptions, is_module_def, to_c};
use super::errors::{self, set_named, set_pyerror, take_pyerror};
use super::heap;
use super::lend::{entry_interp, lend};
use super::loader;
use crate::builtin_modules::importlib_machinery::import_error;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{ModuleAttrs, PyDict, PyKey, PyModule, Value, ValueKind};

/// `PyModuleDef` (CPython 3.12, 64-bit); `m_base` is `PyObject_HEAD` + three words.
#[repr(C)]
pub(super) struct ModuleDef {
    m_base: [usize; 5],
    m_name: *const c_char,
    m_doc: *const c_char,
    m_size: isize,
    m_methods: *const MethodDef,
    m_slots: *const ModuleSlot,
    m_traverse: *const c_void,
    m_clear: *const c_void,
    m_free: *const c_void,
}

#[repr(C)]
pub(super) struct MethodDef {
    pub(super) ml_name: *const c_char,
    pub(super) ml_meth: *const c_void,
    pub(super) ml_flags: c_int,
    pub(super) ml_doc: *const c_char,
}

#[repr(C)]
pub(super) struct ModuleSlot {
    slot: c_int,
    value: *mut c_void,
}

const METH_VARARGS: c_int = 0x1;
const METH_KEYWORDS: c_int = 0x2;
const METH_NOARGS: c_int = 0x4;
const METH_O: c_int = 0x8;
const METH_CLASS: c_int = 0x10;
const METH_STATIC: c_int = 0x20;
const METH_FASTCALL: c_int = 0x80;
const METH_METHOD: c_int = 0x200;
const PY_MOD_CREATE: c_int = 1;
const PY_MOD_EXEC: c_int = 2;
const PY_MOD_MULTIPLE_INTERPRETERS: c_int = 3;

// Thread-local justification:
// (a) Why `gil_local!`: holds `!Send` module `Value`s, touched only under the GIL.
// (b) Isolation: independent interpreters on separate OS threads keep their own
//     list of modules awaiting `exec_dynamic`.
pyrust_core::gil_local! {
    /// Multi-phase modules created by `create_dynamic`, with their def.
    static AWAITING_EXEC: RefCell<Vec<(Value, usize)>> = const { RefCell::new(Vec::new()) };
}

/// # Safety
/// `p` must be null or NUL-terminated.
pub(super) unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: caller contract.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn new_module(name: &str) -> Value {
    Value::py_module(Rc::new(RefCell::new(PyModule::new(
        name.to_string(),
        ModuleAttrs::default(),
    ))))
}

fn system_error(message: String) -> PyError {
    PyError::named("SystemError", message)
}

/// `_Py_CheckFunctionResult`: turns the C return value plus the pending
/// exception into a `Result`, and releases the owned result reference.
pub(super) fn finish(interp: &mut Interpreter, result: *mut Head, what: &str) -> Result<Value> {
    let pending = errors::is_set();
    if result.is_null() {
        return Err(if pending {
            take_pyerror(interp)
        } else {
            system_error(format!("{what} returned NULL without setting an exception"))
        });
    }
    let value = from_c(result);
    if value.is_some() {
        // SAFETY: `result` is the owned reference the C function returned (a
        // pointer `from_c` does not recognise is not ours to release).
        unsafe { decref(result) };
    }
    if pending {
        let _ = take_pyerror(interp);
        return Err(system_error(format!(
            "{what} returned a result with an exception set"
        )));
    }
    value.ok_or_else(|| system_error(format!("{what} returned an unsupported object")))
}

// ── PyMethodDef dispatch ────────────────────────────────────────────────────

/// How a [`CapiMethod`]'s function is called.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Slot {
    /// A `PyMethodDef` function, called as its `ml_flags` say.
    Function,
    /// `tp_new(type, args, kwargs)`.
    New,
    /// `tp_init(self, args, kwargs)`, returning a status.
    Init,
    /// `tp_hash(self)`.
    Hash,
    /// `tp_richcompare(self, other, op)` with this `Py_LT..=Py_GE`.
    Compare(c_int),
}

/// CPython's `check_num_args` wording for a slot wrapper such as `__eq__`.
fn slot_arity_error(want: usize, got: usize) -> PyError {
    let s = if want == 1 { "" } else { "s" };
    PyError::named(
        "TypeError",
        format!("expected {want} argument{s}, got {got}"),
    )
}

/// Native state of an `_imp._CapiMethod`: a C function and what it is bound to.
#[derive(Clone)]
pub(crate) struct CapiMethod {
    pub(super) meth: usize,
    pub(super) flags: c_int,
    pub(super) slot: Slot,
    /// `None` for what a heap type declares: `self` is the first argument
    /// until `__get__` binds an instance.
    pub(super) self_obj: Option<Value>,
    pub(super) name: Rc<str>,
    /// `<module>.<name>`, which CPython uses in argument-count errors.
    pub(super) qualified: Rc<str>,
    /// The class handed to `METH_METHOD` functions (default: the class of `self`).
    pub(super) cls: Option<Value>,
    /// The heap type (`PyTypeObject *`) whose instances `self` must be; 0: any.
    pub(super) owner: usize,
}

type Meth2 = unsafe extern "C" fn(*mut Head, *mut Head) -> *mut Head;
type Meth3 = unsafe extern "C" fn(*mut Head, *mut Head, *mut Head) -> *mut Head;
type MethInit = unsafe extern "C" fn(*mut Head, *mut Head, *mut Head) -> c_int;
type MethHash = unsafe extern "C" fn(*mut Head) -> isize;
type MethCompare = unsafe extern "C" fn(*mut Head, *mut Head, c_int) -> *mut Head;
type MethFast = unsafe extern "C" fn(*mut Head, *const *mut Head, isize) -> *mut Head;
type MethFastKw = unsafe extern "C" fn(*mut Head, *const *mut Head, isize, *mut Head) -> *mut Head;
type MethMethod =
    unsafe extern "C" fn(*mut Head, *mut Head, *const *mut Head, usize, *mut Head) -> *mut Head;

/// A new instance of the `_imp` class `class` holding `state`.
pub(super) fn native_instance<T: 'static>(
    interp: &mut Interpreter,
    class: &str,
    state: T,
) -> Result<Value> {
    let imp = interp.load_module("_imp")?;
    let class = interp.get_attr(&imp, class)?;
    let value = interp.call_function_expanded(class, &[])?;
    crate::builtin_modules::macros::native_state::set_native_state(&value, state)?;
    Ok(value)
}

/// The Python callable for `method`, named `method.name` and documented by `doc`.
pub(super) fn new_method(
    interp: &mut Interpreter,
    method: CapiMethod,
    doc: Option<Value>,
) -> Result<Value> {
    let name = Value::string(&*method.name);
    let function = native_instance(interp, "_CapiMethod", method)?;
    interp.assign_attr(function.clone(), "__name__", name)?;
    if let Some(doc) = doc {
        interp.assign_attr(function.clone(), "__doc__", doc)?;
    }
    Ok(function)
}

/// The `PyMethodDef` flags `CapiMethod` can call.
pub(super) fn supported_flags(flags: c_int) -> bool {
    let kind =
        flags & (METH_VARARGS | METH_KEYWORDS | METH_NOARGS | METH_O | METH_FASTCALL | METH_METHOD);
    [
        METH_NOARGS,
        METH_O,
        METH_VARARGS,
        METH_VARARGS | METH_KEYWORDS,
        METH_FASTCALL,
        METH_FASTCALL | METH_KEYWORDS,
        METH_METHOD | METH_FASTCALL | METH_KEYWORDS,
    ]
    .contains(&kind)
        && flags & (METH_CLASS | METH_STATIC) == 0
}

impl CapiMethod {
    /// `meth(self, *args, **kwargs)` per the method's `ml_flags`.
    pub(crate) fn call(
        &self,
        interp: &mut Interpreter,
        args: &[Value],
        kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        if self.slot == Slot::New {
            return self.call_new(interp, args, kwargs);
        }
        let (slf, args) = match &self.self_obj {
            Some(slf) => (slf.clone(), args),
            None => {
                let Some((first, rest)) = args.split_first() else {
                    return Err(PyError::named(
                        "TypeError",
                        format!("unbound method {}() needs an argument", self.qualified),
                    ));
                };
                (first.clone(), rest)
            }
        };
        self.check_self(&slf)?;
        let mut owned = vec![to_c(&slf)];
        let result = self.invoke(interp, &slf, args, kwargs, &mut owned);
        for reference in owned {
            // SAFETY: each entry is a reference created by `to_c` above.
            unsafe { decref(reference) };
        }
        result
    }

    /// The C method reads `self` as its own struct: refuse any other object.
    fn check_self(&self, slf: &Value) -> Result<()> {
        if self.owner == 0 || heap::is_instance(slf, self.owner) {
            return Ok(());
        }
        Err(PyError::named(
            "TypeError",
            format!(
                "descriptor '{}' for '{}' objects doesn't apply to a '{}' object",
                self.name,
                heap::type_name(self.owner),
                crate::interpreter::value_type_name_str(slf)
            ),
        ))
    }

    /// `type.__new__(cls, *args, **kwargs)` through `tp_new`.
    fn call_new(
        &self,
        interp: &mut Interpreter,
        args: &[Value],
        kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        let ty = args
            .first()
            .and_then(heap::type_of_class)
            .filter(|&ty| ty as usize == self.owner)
            .ok_or_else(|| {
                PyError::named(
                    "TypeError",
                    format!(
                        "{}.__new__(X): X is not this C type or a subclass of it",
                        self.name
                    ),
                )
            })?;
        let mut owned = vec![to_c(&Value::tuple(args[1..].to_vec()))];
        let kw = if kwargs.is_empty() {
            null_mut()
        } else {
            owned.push(to_c(&Value::dict(kwargs_dict(kwargs))));
            owned[1]
        };
        // SAFETY: `meth` is the `tp_new` of the heap type `ty`.
        let f: Meth3 = unsafe { std::mem::transmute(self.meth) };
        let a = owned[0];
        let result = lend(interp, || unsafe { f(ty, a, kw) });
        for reference in owned {
            // SAFETY: each entry is a reference created by `to_c` above.
            unsafe { decref(reference) };
        }
        finish(interp, result, "tp_new")
    }

    /// This method bound to `instance` (`instance.method`); what is already
    /// bound, `__new__` and access through the class stay as they are.
    pub(crate) fn bind(
        &self,
        interp: &mut Interpreter,
        this: &Value,
        instance: &Value,
    ) -> Result<Value> {
        if self.self_obj.is_some() || self.slot == Slot::New || instance.is_none() {
            return Ok(this.clone());
        }
        self.check_self(instance)?;
        let doc = interp
            .get_attr(this, "__doc__")
            .ok()
            .filter(|d| !d.is_none());
        let bound = CapiMethod {
            self_obj: Some(instance.clone()),
            ..self.clone()
        };
        new_method(interp, bound, doc)
    }

    fn invoke(
        &self,
        interp: &mut Interpreter,
        slf_value: &Value,
        args: &[Value],
        kwargs: IndexMap<String, Value>,
        owned: &mut Vec<*mut Head>,
    ) -> Result<Value> {
        let (name, qual) = (&*self.name, &*self.qualified);
        let (slf, meth) = (owned[0], self.meth);
        let what = format!("{name}()");
        let takes_keywords = self.slot == Slot::Init
            || (self.slot == Slot::Function
                && self.flags & METH_KEYWORDS != 0
                && self.flags & (METH_VARARGS | METH_FASTCALL) != 0);
        if !takes_keywords && !kwargs.is_empty() {
            // CPython words it differently for the plain `METH_VARARGS` path.
            let who = if self.slot == Slot::Function && self.flags & METH_VARARGS != 0 {
                name
            } else {
                qual
            };
            return Err(PyError::named(
                "TypeError",
                format!("{who}() takes no keyword arguments"),
            ));
        }
        let mut arg = |v: &Value| {
            let p = to_c(v);
            owned.push(p);
            p
        };
        // SAFETY (all transmutes and calls below): `meth` is the function of a
        // `PyMethodDef` / type slot whose kind selects exactly this signature;
        // the argument pointers stay alive in `owned` until the call returned.
        match self.slot {
            Slot::New => unreachable!("handled by `call_new`"),
            Slot::Init => {
                let f: MethInit = unsafe { std::mem::transmute(meth) };
                let a = arg(&Value::tuple(args.to_vec()));
                let kw = if kwargs.is_empty() {
                    null_mut()
                } else {
                    arg(&Value::dict(kwargs_dict(kwargs)))
                };
                let status = lend(interp, || unsafe { f(slf, a, kw) });
                finish_status(interp, status.into(), &what)?;
                Ok(Value::none())
            }
            Slot::Hash => {
                if !args.is_empty() {
                    return Err(slot_arity_error(0, args.len()));
                }
                let f: MethHash = unsafe { std::mem::transmute(meth) };
                let hash = lend(interp, || unsafe { f(slf) });
                // `-1` is only an error with an exception set.
                if hash == -1 && errors::is_set() {
                    return Err(take_pyerror(interp));
                }
                Ok(Value::int(hash as i64))
            }
            Slot::Compare(op) => {
                let f: MethCompare = unsafe { std::mem::transmute(meth) };
                let [other] = args else {
                    return Err(slot_arity_error(1, args.len()));
                };
                let other = arg(other);
                let result = lend(interp, || unsafe { f(slf, other, op) });
                finish(interp, result, &what)
            }
            Slot::Function => {
                let kind = self.flags
                    & (METH_VARARGS
                        | METH_KEYWORDS
                        | METH_NOARGS
                        | METH_O
                        | METH_FASTCALL
                        | METH_METHOD);
                let result = match kind {
                    METH_NOARGS if args.is_empty() => {
                        let f: Meth2 = unsafe { std::mem::transmute(meth) };
                        lend(interp, || unsafe { f(slf, null_mut()) })
                    }
                    METH_NOARGS => {
                        return Err(PyError::named(
                            "TypeError",
                            format!("{qual}() takes no arguments ({} given)", args.len()),
                        ));
                    }
                    METH_O if args.len() == 1 => {
                        let f: Meth2 = unsafe { std::mem::transmute(meth) };
                        let a = arg(&args[0]);
                        lend(interp, || unsafe { f(slf, a) })
                    }
                    METH_O => {
                        return Err(PyError::named(
                            "TypeError",
                            format!("{qual}() takes exactly one argument ({} given)", args.len()),
                        ));
                    }
                    METH_VARARGS => {
                        let f: Meth2 = unsafe { std::mem::transmute(meth) };
                        let a = arg(&Value::tuple(args.to_vec()));
                        lend(interp, || unsafe { f(slf, a) })
                    }
                    k if k == METH_VARARGS | METH_KEYWORDS => {
                        let f: Meth3 = unsafe { std::mem::transmute(meth) };
                        let a = arg(&Value::tuple(args.to_vec()));
                        // CPython passes an (empty) dict even without keywords.
                        let kw = arg(&Value::dict(kwargs_dict(kwargs)));
                        lend(interp, || unsafe { f(slf, a, kw) })
                    }
                    METH_FASTCALL => {
                        let f: MethFast = unsafe { std::mem::transmute(meth) };
                        let argv: Vec<*mut Head> = args.iter().map(&mut arg).collect();
                        lend(interp, || unsafe {
                            f(slf, argv.as_ptr(), argv.len() as isize)
                        })
                    }
                    k if k == METH_FASTCALL | METH_KEYWORDS
                        || k == METH_METHOD | METH_FASTCALL | METH_KEYWORDS =>
                    {
                        // Positional arguments, then the keyword values; the
                        // names travel in a tuple (NULL without keywords).
                        let mut argv: Vec<*mut Head> = args.iter().map(&mut arg).collect();
                        let mut names = Vec::new();
                        for (key, value) in kwargs {
                            names.push(Value::string(key));
                            argv.push(arg(&value));
                        }
                        let kwnames = if names.is_empty() {
                            null_mut()
                        } else {
                            arg(&Value::tuple(names))
                        };
                        let nargs = args.len();
                        if k & METH_METHOD != 0 {
                            let f: MethMethod = unsafe { std::mem::transmute(meth) };
                            let cls = arg(&self
                                .cls
                                .clone()
                                .unwrap_or_else(|| crate::interpreter::value_class(slf_value)));
                            lend(interp, || unsafe {
                                f(slf, cls, argv.as_ptr(), nargs, kwnames)
                            })
                        } else {
                            let f: MethFastKw = unsafe { std::mem::transmute(meth) };
                            lend(interp, || unsafe {
                                f(slf, argv.as_ptr(), nargs as isize, kwnames)
                            })
                        }
                    }
                    _ => {
                        return Err(system_error(format!(
                            "{name}() has unsupported call flags {:#x}",
                            self.flags
                        )));
                    }
                };
                finish(interp, result, &what)
            }
        }
    }
}

/// `kwargs` as the `dict` C functions receive.
fn kwargs_dict(kwargs: IndexMap<String, Value>) -> PyDict {
    let mut dict = PyDict::default();
    for (key, value) in kwargs {
        dict.insert(PyKey::str_from(&key), value);
    }
    dict
}

/// Turns the `int` status of a C function (`-1` or another non-zero value means
/// failure) plus the pending exception into a `Result`.
pub(super) fn finish_status(interp: &mut Interpreter, status: i64, what: &str) -> Result<()> {
    match (status, errors::is_set()) {
        (0, false) => Ok(()),
        (0, true) => {
            let _ = take_pyerror(interp);
            Err(system_error(format!(
                "{what} returned a result with an exception set"
            )))
        }
        (_, true) => Err(take_pyerror(interp)),
        (_, false) => Err(system_error(format!(
            "{what} returned an error without setting an exception"
        ))),
    }
}

/// Binds every entry of the NULL-terminated `methods` to `module`.
///
/// # Safety
/// `methods` must be null or a valid `PyMethodDef` array ending in a NULL name.
unsafe fn add_methods(
    interp: &mut Interpreter,
    module: &Value,
    mut methods: *const MethodDef,
) -> Result<()> {
    if methods.is_null() {
        return Ok(());
    }
    // SAFETY: caller contract for every dereference below.
    unsafe {
        while !(*methods).ml_name.is_null() {
            let def = &*methods;
            let name = cstr(def.ml_name);
            let qualified = match interp.get_attr(module, "__name__") {
                Ok(module_name) => format!("{}.{name}", module_name.as_str().unwrap_or("")),
                Err(_) => name.clone(),
            };
            let method = CapiMethod {
                meth: def.ml_meth as usize,
                flags: def.ml_flags,
                slot: Slot::Function,
                self_obj: Some(module.clone()),
                name: name.as_str().into(),
                qualified: qualified.into(),
                cls: None,
                owner: 0,
            };
            let doc = (!def.ml_doc.is_null()).then(|| Value::string(cstr(def.ml_doc)));
            let function = new_method(interp, method, doc)?;
            interp.assign_attr(module.clone(), &name, function)?;
            methods = methods.add(1);
        }
    }
    Ok(())
}

/// Sets `__doc__` and binds the methods of `def` on `module`.
///
/// # Safety
/// `def` must be a valid `PyModuleDef`.
unsafe fn populate(interp: &mut Interpreter, module: &Value, def: *const ModuleDef) -> Result<()> {
    // SAFETY: caller contract.
    unsafe {
        if !(*def).m_doc.is_null() {
            interp.assign_attr(module.clone(), "__doc__", Value::string(cstr((*def).m_doc)))?;
        }
        add_methods(interp, module, (*def).m_methods)
    }
}

/// The slots of `def` (up to the zero terminator).
///
/// # Safety
/// `def` must be a valid `PyModuleDef`.
unsafe fn slots<'a>(def: *const ModuleDef) -> &'a [ModuleSlot] {
    // SAFETY: caller contract; the array ends with a `{0, NULL}` entry.
    unsafe {
        let start = (*def).m_slots;
        if start.is_null() {
            return &[];
        }
        let mut len = 0;
        while (*start.add(len)).slot != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(start, len)
    }
}

/// `PyModule_FromDefAndSpec`: honours `Py_mod_create`, then fills the module.
///
/// # Safety
/// `def` must be a valid `PyModuleDef`.
unsafe fn from_def_and_spec(
    interp: &mut Interpreter,
    def: *const ModuleDef,
    spec: &Value,
) -> Result<Value> {
    let name_value = interp.get_attr(spec, "name")?;
    let name = name_value
        .as_str()
        .ok_or_else(|| PyError::named("TypeError", "spec.name must be a str"))?
        .to_string();
    let mut module = None;
    // SAFETY: caller contract.
    for slot in unsafe { slots(def) } {
        if slot.slot == PY_MOD_CREATE {
            type Create = unsafe extern "C" fn(*mut Head, *const ModuleDef) -> *mut Head;
            // SAFETY: `Py_mod_create` values have this signature.
            let create: Create = unsafe { std::mem::transmute(slot.value) };
            let spec_ptr = to_c(spec);
            let result = lend(interp, || unsafe { create(spec_ptr, def) });
            // SAFETY: owned reference from `to_c`.
            unsafe { decref(spec_ptr) };
            module = Some(finish(interp, result, "Py_mod_create")?);
        }
    }
    let module = module.unwrap_or_else(|| new_module(&name));
    if matches!(module.kind(), ValueKind::PyModule(_)) {
        // SAFETY: caller contract.
        unsafe { populate(interp, &module, def)? };
    }
    Ok(module)
}

/// `PyModule_ExecDef`: runs the `Py_mod_exec` slots in order.
///
/// # Safety
/// `def` must be a valid `PyModuleDef`.
unsafe fn exec_def(interp: &mut Interpreter, module: &Value, def: *const ModuleDef) -> Result<()> {
    // SAFETY: caller contract.
    let (name, slots) = unsafe { (cstr((*def).m_name), slots(def)) };
    for slot in slots {
        match slot.slot {
            PY_MOD_CREATE | PY_MOD_MULTIPLE_INTERPRETERS => {}
            PY_MOD_EXEC => {
                type Exec = unsafe extern "C" fn(*mut Head) -> c_int;
                // SAFETY: `Py_mod_exec` values have this signature.
                let exec: Exec = unsafe { std::mem::transmute(slot.value) };
                let module_ptr = to_c(module);
                let status = lend(interp, || unsafe { exec(module_ptr) });
                // SAFETY: owned reference from `to_c`.
                unsafe { decref(module_ptr) };
                match (status, errors::is_set()) {
                    (0, false) => {}
                    (0, true) => {
                        let _ = take_pyerror(interp);
                        return Err(system_error(format!(
                            "execution of module {name} raised unreported exception"
                        )));
                    }
                    (_, true) => return Err(take_pyerror(interp)),
                    (_, false) => {
                        return Err(system_error(format!(
                            "execution of module {name} failed without setting an exception"
                        )));
                    }
                }
            }
            other => {
                return Err(system_error(format!(
                    "module {name} initialized with unknown slot {other}"
                )));
            }
        }
    }
    Ok(())
}

// ── `_imp.create_dynamic` / `_imp.exec_dynamic` ─────────────────────────────

/// Loads the extension named by `spec`, runs `PyInit_<name>` and returns the
/// module (multi-phase modules still await [`exec_dynamic`]).
pub(crate) fn create_dynamic(interp: &mut Interpreter, spec: &Value) -> Result<Value> {
    let name = interp.get_attr(spec, "name")?;
    let origin = interp.get_attr(spec, "origin")?;
    let fail = |interp: &mut Interpreter, message: String| {
        import_error(interp, message, Some(name.clone()), Some(origin.clone()))
    };
    let (Some(full_name), Some(path)) = (name.as_str(), origin.as_str()) else {
        return Err(fail(
            interp,
            "extension module spec has no file origin".to_string(),
        ));
    };
    let short = full_name.rsplit('.').next().unwrap_or(full_name);
    let init = match loader::load_init(full_name, path, short) {
        Ok(init) => init,
        Err(message) => return Err(fail(interp, message)),
    };
    init_exceptions(interp)?;
    errors::clear();
    // SAFETY: `load_init` resolved `PyInit_<short>`, which is `PyObject *(void)`.
    let object = lend(interp, || unsafe { init() }).cast::<Head>();
    if is_module_def(object) {
        let def = object.cast::<ModuleDef>();
        // SAFETY: `PyModuleDef_Init` tagged a valid, static `PyModuleDef`.
        let module = unsafe { from_def_and_spec(interp, def, spec)? };
        AWAITING_EXEC.with(|a| a.borrow_mut().push((module.clone(), def as usize)));
        return Ok(module);
    }
    finish(interp, object, &format!("PyInit_{short}"))
}

/// Runs the `Py_mod_exec` slots of a multi-phase module (no-op otherwise).
pub(crate) fn exec_dynamic(interp: &mut Interpreter, module: &Value) -> Result<Value> {
    let def = AWAITING_EXEC.with(|a| {
        let mut awaiting = a.borrow_mut();
        let at = awaiting
            .iter()
            .position(|(m, _)| m.is_identical_to(module))?;
        Some(awaiting.remove(at).1)
    });
    if let Some(def) = def {
        // SAFETY: `def` was registered by `create_dynamic` from a valid def.
        unsafe { exec_def(interp, module, def as *const ModuleDef)? };
    }
    Ok(Value::int(0))
}

// ── PyModule_* entries ───────────────────────────────────────────────────────

pub(super) extern "C" fn py_module_create2(def: *mut c_void, _apiver: c_int) -> *mut Head {
    entry_interp(null_mut(), |interp| {
        let def = def.cast::<ModuleDef>();
        // SAFETY: C passes a valid `PyModuleDef`.
        let name = unsafe { cstr((*def).m_name) };
        if unsafe { !(*def).m_slots.is_null() } {
            set_named(
                "SystemError",
                format!("module {name}: PyModule_Create is incompatible with m_slots"),
            );
            return null_mut();
        }
        let module = new_module(&name);
        // SAFETY: as above.
        match unsafe { populate(interp, &module, def) } {
            Ok(()) => to_c(&module),
            Err(e) => {
                set_pyerror(interp, e);
                null_mut()
            }
        }
    })
}

pub(super) extern "C" fn py_module_from_def_and_spec2(
    def: *mut c_void,
    spec: *mut Head,
    _apiver: c_int,
) -> *mut Head {
    entry_interp(null_mut(), |interp| {
        let Some(spec) = from_c(spec) else {
            set_named("SystemError", "bad argument to PyModule_FromDefAndSpec2");
            return null_mut();
        };
        // SAFETY: C passes a valid `PyModuleDef`.
        match unsafe { from_def_and_spec(interp, def.cast(), &spec) } {
            Ok(module) => to_c(&module),
            Err(e) => {
                set_pyerror(interp, e);
                null_mut()
            }
        }
    })
}

pub(super) extern "C" fn py_module_exec_def(module: *mut Head, def: *mut c_void) -> c_int {
    entry_interp(-1, |interp| {
        let Some(module) = from_c(module) else {
            set_named("SystemError", "bad argument to PyModule_ExecDef");
            return -1;
        };
        // SAFETY: C passes a valid `PyModuleDef`.
        match unsafe { exec_def(interp, &module, def.cast()) } {
            Ok(()) => 0,
            Err(e) => {
                set_pyerror(interp, e);
                -1
            }
        }
    })
}

fn module_arg(op: *mut Head, what: &str) -> Option<Value> {
    let module = from_c(op).filter(|v| matches!(v.kind(), ValueKind::PyModule(_)));
    if module.is_none() {
        set_named("SystemError", format!("bad argument to {what}"));
    }
    module
}

/// Returns a *borrowed* reference, kept alive by `module`.
pub(super) extern "C" fn py_module_get_dict(module: *mut Head) -> *mut Head {
    entry_interp(null_mut(), |_| {
        let Some(module_value) = module_arg(module, "PyModule_GetDict") else {
            return null_mut();
        };
        let ValueKind::PyModule(m) = module_value.kind() else {
            return null_mut();
        };
        let namespace = {
            let mut m = m.borrow_mut();
            match m.exposed_live_namespace() {
                Some(ns) => ns,
                None => m.attach_live_namespace_with_dunders(),
            }
        };
        let child = to_c(&namespace);
        // SAFETY: `module_arg` validated `module` as a module proxy.
        unsafe { anchor(module, (0, false), child) }
    })
}

/// Does not steal `value`.
pub(super) extern "C" fn py_module_add_object_ref(
    module: *mut Head,
    name: *const c_char,
    value: *mut Head,
) -> c_int {
    entry_interp(-1, |interp| {
        let (Some(module), Some(value)) =
            (module_arg(module, "PyModule_AddObjectRef"), from_c(value))
        else {
            set_named("SystemError", "bad argument to PyModule_AddObjectRef");
            return -1;
        };
        // SAFETY: C passes a NUL-terminated name.
        let name = unsafe { cstr(name) };
        match interp.assign_attr(module, &name, value) {
            Ok(()) => 0,
            Err(e) => {
                set_pyerror(interp, e);
                -1
            }
        }
    })
}

pub(super) extern "C" fn py_module_get_name_object(module: *mut Head) -> *mut Head {
    entry_interp(null_mut(), |interp| {
        let Some(module) = module_arg(module, "PyModule_GetNameObject") else {
            return null_mut();
        };
        match interp.get_attr(&module, "__name__") {
            Ok(name) if name.is_str() => to_c(&name),
            _ => {
                set_named("SystemError", "nameless module");
                null_mut()
            }
        }
    })
}

// ── PyImport_* ───────────────────────────────────────────────────────────────

/// `importlib.import_module(name)`: the submodule itself, as CPython's
/// `PyImport_Import` / `PyImport_ImportModule` return.
///
/// shortcut: a replaced `builtins.__import__` is not consulted; upgrade when an
/// extension relies on an import hook installed that way.
fn import_module(interp: &mut Interpreter, op: *mut Head) -> *mut Head {
    let name = from_c(op).and_then(|v| v.as_str().map(str::to_string));
    let Some(name) = name else {
        set_named("TypeError", "module name must be a string");
        return null_mut();
    };
    match interp.load_module(&name) {
        Ok(module) => to_c(&module),
        Err(e) => {
            set_pyerror(interp, e);
            null_mut()
        }
    }
}

pub(super) extern "C" fn py_import_import(name: *mut Head) -> *mut Head {
    entry_interp(null_mut(), |interp| import_module(interp, name))
}

pub(super) extern "C" fn py_import_import_module(name: *const c_char) -> *mut Head {
    // `to_c` and `decref` touch the proxy tables, so they too stay inside the entry.
    entry_interp(null_mut(), |interp| {
        // SAFETY: C passes a NUL-terminated name.
        let name = to_c(&Value::string(unsafe { cstr(name) }));
        let module = import_module(interp, name);
        // SAFETY: `to_c` returned an owned reference.
        unsafe { decref(name) };
        module
    })
}

// ── PyCMethod_New ────────────────────────────────────────────────────────────

/// A callable for the `PyMethodDef` `ml`, bound to `slf` (may be NULL) and
/// named `<module>.<name>` when `module` (a name or a module) is given; `cls`
/// is what `METH_METHOD` functions receive as their defining class.
pub(super) extern "C" fn py_cmethod_new(
    ml: *mut c_void,
    slf: *mut Head,
    module: *mut Head,
    cls: *mut Head,
) -> *mut Head {
    entry_interp(null_mut(), |interp| {
        // SAFETY: C passes a valid `PyMethodDef`.
        let def = unsafe { &*ml.cast::<MethodDef>() };
        let name = unsafe { cstr(def.ml_name) };
        if !supported_flags(def.ml_flags) {
            set_named("SystemError", "Bad call flags in PyCFunction_NewEx");
            return null_mut();
        }
        if def.ml_flags & METH_METHOD != 0 && cls.is_null() {
            set_named(
                "SystemError",
                "attempting to create PyCMethod with a METH_METHOD flag but no class",
            );
            return null_mut();
        }
        let module_name = from_c(module).and_then(|m| {
            m.as_str().map(str::to_string).or_else(|| {
                interp
                    .get_attr(&m, "__name__")
                    .ok()?
                    .as_str()
                    .map(str::to_string)
            })
        });
        // CPython's `__qualname__`: `<type of self>.<name>` unless `self` is a
        // module (or NULL), with `__module__` in front.
        let self_value = from_c(slf);
        let base = match self_value
            .as_ref()
            .filter(|v| !matches!(v.kind(), ValueKind::PyModule(_)))
        {
            Some(v) => {
                let class = crate::interpreter::value_class(v);
                let qualname = interp.get_attr(&class, "__qualname__").ok();
                let qualname = qualname
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                format!("{qualname}.{name}")
            }
            None => name.clone(),
        };
        let qualified = module_name
            .as_ref()
            .map_or(base.clone(), |m| format!("{m}.{base}"));
        let method = CapiMethod {
            meth: def.ml_meth as usize,
            flags: def.ml_flags,
            slot: Slot::Function,
            self_obj: Some(self_value.unwrap_or_else(Value::none)),
            name: name.as_str().into(),
            qualified: qualified.into(),
            cls: from_c(cls),
            owner: 0,
        };
        let doc = (!def.ml_doc.is_null()).then(|| Value::string(unsafe { cstr(def.ml_doc) }));
        let function = new_method(interp, method, doc).and_then(|function| {
            if let Some(module) = module_name {
                interp.assign_attr(function.clone(), "__module__", Value::string(module))?;
            }
            Ok(function)
        });
        match function {
            Ok(function) => to_c(&function),
            Err(e) => {
                set_pyerror(interp, e);
                null_mut()
            }
        }
    })
}
