//! Per-interpreter `gil_local!` state, class registry, per-class weak/strong
//! `ZoneInfo` cache, and `ZoneInfoState` native instance payload.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{
    Interpreter, class_is_subclass_of, instantiate_exception, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

use super::tzif::TzData;

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

const STRONG_CACHE_SIZE: usize = 8;

/// Native payload attached to every `ZoneInfo` (or subclass) instance.
#[derive(Clone, Debug)]
pub(super) struct ZoneInfoState {
    pub(super) key: Option<Value>,
    pub(super) file_repr: Option<String>,
    pub(super) from_file: bool,
    pub(super) from_cache: bool,
    pub(super) data: TzData,
}

/// Classes created for one import generation of `zoneinfo`.
#[derive(Clone)]
pub(super) struct Classes {
    pub(super) zoneinfo: ClassRc,
    pub(super) not_found_error: ClassRc,
    pub(super) invalid_tzpath_warning: ClassRc,
}

/// Per-class weak + bounded-LRU strong cache matching CPython `_zoneinfo`.
struct ClassCache {
    owner: Weak<RefCell<PyClass>>,
    weak: HashMap<String, Weak<RefCell<PyInstance>>>,
    strong: VecDeque<(String, Value)>,
}

impl ClassCache {
    fn new(cls: &ClassRc) -> Self {
        Self {
            owner: Rc::downgrade(cls),
            weak: HashMap::new(),
            strong: VecDeque::new(),
        }
    }

    fn is_same_owner(&self, cls: &ClassRc) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|existing| Rc::ptr_eq(&existing, cls))
    }

    fn get(&mut self, key: &str) -> Option<Value> {
        let inst_rc = self.weak.get(key).and_then(Weak::upgrade)?;
        let val = Value::py_instance(inst_rc);
        self.touch_strong(key, val.clone());
        Some(val)
    }

    fn insert(&mut self, key: &str, instance: Value) {
        if let ValueKind::PyInstance(inst_rc) = instance.kind() {
            self.weak.insert(key.to_string(), Rc::downgrade(inst_rc));
        }
        self.touch_strong(key, instance);
    }

    fn touch_strong(&mut self, key: &str, instance: Value) {
        if let Some(pos) = self.strong.iter().position(|(k, _)| k == key) {
            self.strong.remove(pos);
        }
        self.strong.push_back((key.to_string(), instance));
        while self.strong.len() > STRONG_CACHE_SIZE {
            self.strong.pop_front();
        }
    }

    fn clear_all(&mut self) {
        self.weak.clear();
        self.strong.clear();
    }

    fn remove_key(&mut self, key: &str) {
        self.weak.remove(key);
        if let Some(pos) = self.strong.iter().position(|(k, _)| k == key) {
            self.strong.remove(pos);
        }
    }
}

/// Per-interpreter `TZPATH` configuration.
pub(super) struct TzpathState {
    pub(super) paths: Vec<String>,
    pub(super) is_default: bool,
}

impl TzpathState {
    const fn empty() -> Self {
        Self {
            paths: Vec::new(),
            is_default: true,
        }
    }
}

pyrust_core::gil_local! {
    static CLASSES: RefCell<Vec<Classes>> = const { RefCell::new(Vec::new()) };
    static CACHES: RefCell<HashMap<usize, ClassCache>> = RefCell::new(HashMap::new());
    static TZPATH_STATE: RefCell<TzpathState> = const { RefCell::new(TzpathState::empty()) };
}

pub(super) fn register(classes: Classes) {
    CLASSES.with(|list| list.borrow_mut().push(classes));
}

pub(super) fn is_exact_zoneinfo_class(cls: &ClassRc) -> bool {
    CLASSES.with(|list| list.borrow().iter().any(|c| Rc::ptr_eq(&c.zoneinfo, cls)))
}

pub(super) fn is_zoneinfo_subclass(cls: &ClassRc) -> bool {
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|c| class_is_subclass_of(cls, &c.zoneinfo))
    })
}

// ── TZPATH state accessors ──────────────────────────────────────────────────

pub(super) fn set_tzpath(paths: Vec<String>, is_default: bool) {
    TZPATH_STATE.with(|st| {
        let mut guard = st.borrow_mut();
        guard.paths = paths;
        guard.is_default = is_default;
    });
}

pub(super) fn get_tzpath_snapshot() -> (Vec<String>, bool) {
    TZPATH_STATE.with(|st| {
        let guard = st.borrow();
        (guard.paths.clone(), guard.is_default)
    })
}

pub(super) fn get_tzpath_tuple() -> Value {
    TZPATH_STATE.with(|st| {
        let guard = st.borrow();
        Value::tuple(guard.paths.iter().map(Value::string).collect())
    })
}

// ── Per-class ZoneInfo cache ────────────────────────────────────────────────

fn class_key(cls: &ClassRc) -> usize {
    Rc::as_ptr(cls) as usize
}

fn prune_dead_caches(map: &mut HashMap<usize, ClassCache>) {
    map.retain(|_, cache| cache.owner.strong_count() > 0);
}

pub(super) fn cache_get(cls: &ClassRc, key: &str) -> Option<Value> {
    let cid = class_key(cls);
    CACHES.with(|caches| {
        let mut map = caches.borrow_mut();
        let entry = map.get_mut(&cid)?;
        if !entry.is_same_owner(cls) {
            map.remove(&cid);
            return None;
        }
        entry.get(key)
    })
}

pub(super) fn cache_insert(cls: &ClassRc, key: &str, instance: Value) {
    let cid = class_key(cls);
    CACHES.with(|caches| {
        let mut map = caches.borrow_mut();
        if map.len() > 32 {
            prune_dead_caches(&mut map);
        }
        let needs_new = map
            .get(&cid)
            .is_none_or(|existing| !existing.is_same_owner(cls));
        if needs_new {
            map.insert(cid, ClassCache::new(cls));
        }
        if let Some(entry) = map.get_mut(&cid) {
            entry.insert(key, instance);
        }
    });
}

pub(super) fn cache_clear(cls: &ClassRc, only_keys: Option<&[String]>) {
    let cid = class_key(cls);
    CACHES.with(|caches| {
        let mut map = caches.borrow_mut();
        let Some(entry) = map.get_mut(&cid) else {
            return;
        };
        if !entry.is_same_owner(cls) {
            map.remove(&cid);
            return;
        }
        match only_keys {
            None => entry.clear_all(),
            Some(keys) => {
                for key in keys {
                    entry.remove_key(key);
                }
            }
        }
    });
}

// ── Instance allocation & native state helpers ──────────────────────────────

pub(super) fn alloc_zoneinfo(cls: &ClassRc, state: ZoneInfoState) -> Result<Value> {
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, state)?;
    Ok(inst)
}

pub(super) fn with_zi_state<R>(
    value: &Value,
    f: impl FnOnce(&ZoneInfoState) -> Result<R>,
) -> Result<R> {
    with_native_state::<ZoneInfoState, R>(value, "ZoneInfo", f)
}

// ── Exception & datetime helpers ────────────────────────────────────────────

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn not_found_error(msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    let cls = CLASSES.with(|list| list.borrow().last().map(|c| Rc::clone(&c.not_found_error)));
    match cls {
        Some(class) => PyError::raised(instantiate_exception(class, vec![Value::string(msg)])),
        None => PyError::named("KeyError", msg),
    }
}

pub(super) fn invalid_tzpath_warning_value() -> Option<Value> {
    CLASSES.with(|list| {
        list.borrow()
            .last()
            .map(|c| Value::py_class(Rc::clone(&c.invalid_tzpath_warning)))
    })
}

pub(super) fn pickling_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(pickle_mod) = interp.load_module("pickle")
        && let Ok(err_cls) = interp.get_attr(&pickle_mod, "PicklingError")
        && let ValueKind::PyClass(cls) = err_cls.kind()
    {
        return PyError::raised(instantiate_exception(
            Rc::clone(cls),
            vec![Value::string(msg)],
        ));
    }
    PyError::named("TypeError", msg.to_string())
}

pub(super) fn make_timedelta(interp: &mut Interpreter, seconds: i64) -> Result<Value> {
    match crate::builtin_modules::datetime::make_timedelta_seconds(seconds) {
        Ok(val) => Ok(val),
        Err(_) => {
            interp.load_module("datetime")?;
            crate::builtin_modules::datetime::make_timedelta_seconds(seconds)
        }
    }
}

pub(super) fn expect_class_arg(val: &Value, fn_name: &str) -> Result<ClassRc> {
    match val.kind() {
        ValueKind::PyClass(cls) => Ok(Rc::clone(cls)),
        _ => Err(type_error(format!(
            "{fn_name} requires a class, not '{}'",
            value_type_name_str(val)
        ))),
    }
}
