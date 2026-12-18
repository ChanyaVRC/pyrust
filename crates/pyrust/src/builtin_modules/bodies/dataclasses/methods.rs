//! The methods `@dataclass` adds to a class: `__init__`, `__repr__`,
//! `__eq__`, the ordering methods, `__hash__`, the frozen `__setattr__` /
//! `__delattr__`, and the `__getstate__` / `__setstate__` pair of frozen
//! slotted classes.
//!
//! CPython generates each method with `exec` as a closure over the class's
//! fields.  Here every generated method is its own function object (a fresh
//! copy of one `_dataclass_fn.*` dispatcher) registered against a
//! [`ClassSpec`] snapshot of what CPython's closure captured.  A dispatcher
//! finds its spec through the receiver: the first class on `type(self)`'s
//! MRO whose own `__dict__` entry for the method's name is a generated
//! function of that kind.  This is the function attribute lookup would
//! resolve, and `super()` calls from user overrides skip over the overriding
//! class to the generated one, as they do in CPython.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_builtin_exception_subclass, is_custom_getattribute,
    lookup_class_attr,
};
use crate::value::{PyInstance, UserFunction, Value, ValueKind};

use super::args::{Sig, bind, type_error};
use super::field::recursive_repr;
use super::support::{
    ClassRc, binary, call, call_builtin, call_method, class_of, generation, mro_classes,
    object_setattr, own_class_attr, repr_of, set_attr, text_of, type_of,
};

/// Registry names of the generated-method dispatchers.
pub(super) const INIT_FN: &str = "dataclasses._dataclass_fn.__init__";
pub(super) const REPR_FN: &str = "dataclasses._dataclass_fn.__repr__";
pub(super) const REPR_INNER_FN: &str = "dataclasses._dataclass_fn._repr_inner";
pub(super) const EQ_FN: &str = "dataclasses._dataclass_fn.__eq__";
pub(super) const LT_FN: &str = "dataclasses._dataclass_fn.__lt__";
pub(super) const LE_FN: &str = "dataclasses._dataclass_fn.__le__";
pub(super) const GT_FN: &str = "dataclasses._dataclass_fn.__gt__";
pub(super) const GE_FN: &str = "dataclasses._dataclass_fn.__ge__";
pub(super) const HASH_FN: &str = "dataclasses._dataclass_fn.__hash__";
pub(super) const SETATTR_FN: &str = "dataclasses._dataclass_fn.__setattr__";
pub(super) const DELATTR_FN: &str = "dataclasses._dataclass_fn.__delattr__";
pub(super) const GETSTATE_FN: &str = "dataclasses._dataclass_fn._dataclass_getstate";
pub(super) const SETSTATE_FN: &str = "dataclasses._dataclass_fn._dataclass_setstate";

/// The kind of a generated method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Method {
    Init,
    Repr,
    /// The function `__repr__.__wrapped__` refers to.
    ReprInner,
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
    Hash,
    SetAttr,
    DelAttr,
}

impl Method {
    /// The class attribute the method is installed under.
    pub(super) fn attr_name(self) -> &'static str {
        match self {
            Method::Init => "__init__",
            Method::Repr | Method::ReprInner => "__repr__",
            Method::Eq => "__eq__",
            Method::Lt => "__lt__",
            Method::Le => "__le__",
            Method::Gt => "__gt__",
            Method::Ge => "__ge__",
            Method::Hash => "__hash__",
            Method::SetAttr => "__setattr__",
            Method::DelAttr => "__delattr__",
        }
    }

    fn registry_name(self) -> &'static str {
        match self {
            Method::Init => INIT_FN,
            Method::Repr => REPR_FN,
            Method::ReprInner => REPR_INNER_FN,
            Method::Eq => EQ_FN,
            Method::Lt => LT_FN,
            Method::Le => LE_FN,
            Method::Gt => GT_FN,
            Method::Ge => GE_FN,
            Method::Hash => HASH_FN,
            Method::SetAttr => SETATTR_FN,
            Method::DelAttr => DELATTR_FN,
        }
    }

    /// The comparison operator of `__eq__` and the ordering methods.
    fn operator(self) -> Option<BinaryOp> {
        match self {
            Method::Eq => Some(BinaryOp::Eq),
            Method::Lt => Some(BinaryOp::Lt),
            Method::Le => Some(BinaryOp::Le),
            Method::Gt => Some(BinaryOp::Gt),
            Method::Ge => Some(BinaryOp::Ge),
            _ => None,
        }
    }

    /// The ordering methods in CPython's installation order.
    pub(super) const ORDER: [Method; 4] = [Method::Lt, Method::Le, Method::Gt, Method::Ge];
}

/// One field `__init__` initialises (a regular field or an `InitVar`
/// pseudo-field), as `_init_fn` captured it.
pub(super) struct InitField {
    pub(super) name: String,
    /// The annotation (`__init__.__annotations__[name]`).
    pub(super) ty: Value,
    pub(super) initvar: bool,
    pub(super) init: bool,
    /// The default value (`None`: `MISSING`).
    pub(super) default: Option<Value>,
    /// The default factory (`None`: `MISSING`).
    pub(super) factory: Option<Value>,
    /// The argument slot of an `init` field in the bound arguments.
    pub(super) slot: Option<usize>,
}

/// What a generated `__init__` closes over.
pub(super) struct InitSpec {
    /// `self` (or `__dataclass_self__` when a field is called `self`)
    /// followed by the positional parameters.
    pub(super) params: Vec<String>,
    /// How many trailing positional parameters have defaults.
    pub(super) defaults: usize,
    pub(super) kwonly: Vec<String>,
    pub(super) kwonly_required: Vec<bool>,
    /// Every regular and `InitVar` field, in field order.
    pub(super) fields: Vec<InitField>,
    pub(super) frozen: bool,
    pub(super) has_post_init: bool,
    pub(super) slots: bool,
}

/// The snapshot of one `_process_class` call that its generated methods
/// share.
pub(super) struct ClassSpec {
    /// The class `_process_class` received (the frozen methods' `cls`).
    pub(super) class: Weak<RefCell<crate::value::PyClass>>,
    /// The generated functions' `__module__`: the `__name__` of the class's
    /// module (`None` when `cls.__module__` is not in `sys.modules`).
    pub(super) module: Value,
    pub(super) init: Option<InitSpec>,
    pub(super) repr_fields: Vec<String>,
    pub(super) compare_fields: Vec<String>,
    pub(super) hash_fields: Vec<String>,
    /// The regular fields (`fields` of the frozen `__setattr__` check).
    pub(super) frozen_fields: Vec<String>,
    /// The last class whose instances read every field plainly (see
    /// [`reads_plainly`]).
    pub(super) plain_reads: RefCell<Option<PlainStamp>>,
    /// How `__init__` stores each field on instances of the last class it
    /// initialised (see [`InitWrites`]).
    pub(super) init_writes: RefCell<Option<Rc<InitWrites>>>,
}

/// Compact per-field plan entry used by the side-effect-free fast path in
/// [`init_body`] (#4021), packing slot, default, store kind, and pre-interned
/// key into one contiguous slice.
struct FastInitField {
    /// Bound-argument slot index, or `u16::MAX` when no argument binds this
    /// field (e.g. slotted `field(init=False, default=...)`).
    slot: u16,
    /// Fallback default value (`Value::unset()` when the field has no default).
    default: Value,
    /// Direct store target (`FieldStore::Dict` or `FieldStore::Slot`).
    store: FieldStore,
    /// Pre-interned attribute key (`pyrust_core::intern_attr_key`).
    key: Rc<str>,
    /// Whether `key` is the canonical thread-interned allocation.
    key_interned: bool,
    /// Predicted entry index in `InstanceAttrs::entries`.
    hint: std::cell::Cell<u16>,
}

/// Precomputed keyed-store metadata for one field in [`InitWrites`] (#4021).
pub(super) struct InitFieldKey {
    /// Pre-interned attribute key (`pyrust_core::intern_attr_key`).
    pub(super) key: Rc<str>,
    /// Whether `key` is the canonical thread-interned allocation, allowing
    /// pointer-only (`Rc::ptr_eq`) matching in `insert_hinted_keyed`.
    pub(super) key_interned: bool,
    /// Predicted entry index in `InstanceAttrs::entries`.
    pub(super) hint: std::cell::Cell<u16>,
}

/// How a generated `__init__` stores each of its regular fields on an
/// instance whose class is exactly `class`, valid while the class version and
/// the global class epoch match the stamp (issue #3566, #4021).
///
/// It stands in for the `SetAttr` write caches the bytecode of CPython's
/// generated `__init__` gets: each entry is the `attributes` domain's typed
/// classification of `self.<name> = value` (or, for a frozen class,
/// `object.__setattr__(self, '<name>', value)`), pre-interned keyed-store
/// metadata, and the method-call cache of `self.__post_init__(...)`.
pub(super) struct InitWrites {
    class: Weak<RefCell<crate::value::PyClass>>,
    version: u64,
    epoch: u64,
    /// One entry per [`InitSpec::fields`] element (`InitVar`s: `Generic`).
    pub(super) stores: Vec<FieldStore>,
    /// Pre-interned field keys and index hints, aligned 1:1 with `stores`.
    pub(super) keys: Vec<InitFieldKey>,
    /// Contiguous fast-path field table, populated when `all_direct_no_factory`
    /// is true and slot indices fit in `u16` (omitting skipped `init=False`
    /// non-slotted fields).
    fast_fields: Vec<FastInitField>,
    /// Number of `FieldStore::Dict` fields that `__init__` stores on a fresh
    /// instance, used for initial inline capacity reservation.
    pub(super) dict_field_count: usize,
    /// Capacity reservation hint passed to `insert_hinted_keyed`.
    pub(super) reserve_hint: std::cell::Cell<u16>,
    /// True when every field has no `default_factory` and stores directly via
    /// `FieldStore::Dict` or `FieldStore::Slot` (excluding `InitVar`s and any
    /// `FieldStore::Generic`), so field initialization cannot run Python code.
    pub(super) all_direct_no_factory: bool,
    /// The plain Python function `self.__post_init__` binds while no
    /// instance attribute shadows it; `None`: the generic lookup.  Weak: the
    /// stamp proves it is still stored on the class.
    pub(super) post_init: Option<Weak<UserFunction>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldStore {
    /// An instance `__dict__` insert.
    Dict,
    /// `member_descriptor.__set__` of a `__slots__` member.
    Slot(pyrust_core::MemberSlotId),
    /// The full attribute-assignment protocol.
    Generic,
}

impl InitWrites {
    fn holds_for(&self, class: &ClassRc) -> bool {
        self.class.as_ptr() == Rc::as_ptr(class)
            && pyrust_core::class_cache_stamp_matches(
                class.borrow().mutation_version.get(),
                self.version,
                self.epoch,
            )
    }
}

/// The current [`InitWrites`] of `spec` for `this`, an instance of `class`,
/// resolving (and caching) it afresh when the cached one is stale.
pub(super) fn init_writes(
    this: &Value,
    class: &ClassRc,
    spec: &ClassSpec,
    init: &InitSpec,
) -> Option<Rc<InitWrites>> {
    if let Some(writes) = spec.init_writes.borrow().as_ref()
        && writes.holds_for(class)
    {
        return Some(Rc::clone(writes));
    }
    let (version, epoch) = pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
    let post_init = if init.has_post_init {
        match crate::interpreter::read_method_cache_plan(this, "__post_init__") {
            crate::interpreter::ReadMethodCachePlan::Class(value) => match value.kind() {
                ValueKind::UserFunction(function) => Some(Rc::downgrade(function)),
                _ => None,
            },
            _ => None,
        }
    } else {
        None
    };
    let mut stores = Vec::with_capacity(init.fields.len());
    let mut keys = Vec::with_capacity(init.fields.len());
    let mut dict_field_count = 0usize;
    let mut all_direct_no_factory =
        init.params.len().saturating_add(init.kwonly.len()) < usize::from(u16::MAX);
    for field in &init.fields {
        let store = if field.initvar {
            FieldStore::Generic
        } else {
            match crate::interpreter::instance_write_attribute_plan(
                Rc::clone(class),
                &field.name,
                init.frozen,
            ) {
                crate::interpreter::WriteAttributeCachePlan::Instance(_) => FieldStore::Dict,
                crate::interpreter::WriteAttributeCachePlan::Slot(_, slot) => {
                    FieldStore::Slot(slot)
                }
                crate::interpreter::WriteAttributeCachePlan::Uncacheable => FieldStore::Generic,
            }
        };
        if field.factory.is_some() || matches!(store, FieldStore::Generic) {
            all_direct_no_factory = false;
        }
        let key = pyrust_core::intern_attr_key(&field.name);
        let key_interned = Rc::ptr_eq(&key, &pyrust_core::intern_attr_key(&field.name));
        let will_store_dict = matches!(store, FieldStore::Dict)
            && (field.init || field.factory.is_some() || (init.slots && field.default.is_some()));
        let hint_idx = if will_store_dict {
            let idx = dict_field_count;
            dict_field_count += 1;
            u16::try_from(idx).unwrap_or(u16::MAX)
        } else {
            u16::try_from(dict_field_count).unwrap_or(u16::MAX)
        };
        stores.push(store);
        keys.push(InitFieldKey {
            key,
            key_interned,
            hint: std::cell::Cell::new(hint_idx),
        });
    }
    let fast_fields = if all_direct_no_factory {
        init.fields
            .iter()
            .zip(&stores)
            .zip(&keys)
            .filter_map(|((field, &store), key_info)| {
                if !field.init && !(init.slots && field.default.is_some()) {
                    return None;
                }
                let slot = if field.init {
                    field
                        .slot
                        .and_then(|s| u16::try_from(s).ok())
                        .unwrap_or(u16::MAX)
                } else {
                    u16::MAX
                };
                Some(FastInitField {
                    slot,
                    default: field.default.clone().unwrap_or_else(Value::unset),
                    store,
                    key: Rc::clone(&key_info.key),
                    key_interned: key_info.key_interned,
                    hint: std::cell::Cell::new(key_info.hint.get()),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let reserve_hint = std::cell::Cell::new(dict_field_count.clamp(4, 64) as u16);
    let writes = Rc::new(InitWrites {
        class: Rc::downgrade(class),
        version,
        epoch,
        stores,
        keys,
        fast_fields,
        dict_field_count,
        reserve_hint,
        all_direct_no_factory,
        post_init,
    });
    *spec.init_writes.borrow_mut() = Some(Rc::clone(&writes));
    Some(writes)
}

/// Fast-path lookup of [`InitWrites`] for a `PyInstance` without cloning its
/// class `Rc` on cache hits.
#[inline]
fn cached_init_writes(
    this: &Value,
    instance: &Rc<RefCell<PyInstance>>,
    spec: &ClassSpec,
    init: &InitSpec,
) -> Option<Rc<InitWrites>> {
    {
        let inst = instance.borrow();
        if let Some(writes) = spec.init_writes.borrow().as_ref()
            && writes.holds_for(&inst.class)
        {
            return Some(Rc::clone(writes));
        }
    }
    let class = Rc::clone(&instance.borrow().class);
    init_writes(this, &class, spec, init)
}

/// Store a field into `attrs` using pre-interned keys and initial capacity
/// reservation (#4021), preserving exact `InstanceAttrs::insert` semantics
/// including dict-backed `MAINTAIN_TRACKING`.
#[inline(always)]
fn store_dict_keyed(
    attrs: &mut pyrust_core::InstanceAttrs,
    key: &Rc<str>,
    key_interned: bool,
    hint: &std::cell::Cell<u16>,
    value: Value,
    dict_field_count: usize,
    reserve_hint: &std::cell::Cell<u16>,
) -> Option<Value> {
    if !attrs.is_dict_backed() && attrs.inline_len() == 0 {
        attrs.append_first_inline_keyed(key, value, dict_field_count);
        None
    } else {
        attrs.insert_hinted_keyed(key, key_interned, value, hint, reserve_hint)
    }
}

/// Precomputed plain-read strategy for one field in [`ClassSpec::compare_fields`].
enum EqFieldRead {
    /// Plain instance `__dict__` lookup with an inline-entry index hint.
    Dict(std::cell::Cell<u16>),
    /// `member_descriptor.__get__` for a `__slots__` member owned by an ancestor.
    Slot(pyrust_core::MemberSlotId),
}

/// Cached plain-read classification of a [`ClassSpec`] for instances whose
/// exact class is `class`, valid while `version` and `epoch` match (#4063).
pub(super) struct PlainStamp {
    class: Weak<RefCell<crate::value::PyClass>>,
    version: u64,
    epoch: u64,
    /// Every regular field in `spec.frozen_fields` reads straight from the
    /// instance `__dict__` (the [`reads_plainly`] contract used by
    /// `field_tuple`, `same_class`, and `hash_method`).
    dict_plain: bool,
    /// `class` has default `object.__getattribute__`, no custom `__class__`
    /// override, is not a built-in exception subclass, has no canonical builtin
    /// tag, and every field in `spec.compare_fields` reads plainly via
    /// `eq_fields`.
    eq_plain: bool,
    /// Per-field read plan aligned 1:1 with `spec.compare_fields` when
    /// `eq_plain` is true.
    eq_fields: Vec<EqFieldRead>,
    /// `class` has default `object.__getattribute__`, no custom `__class__`
    /// override, is not a built-in exception subclass, has no canonical builtin
    /// tag, and every field in `spec.repr_fields` reads plainly via
    /// `repr_fields` (#4078).
    repr_plain: bool,
    /// Per-field read plan aligned 1:1 with `spec.repr_fields` when
    /// `repr_plain` is true.
    repr_fields: Vec<EqFieldRead>,
}

impl PlainStamp {
    #[inline]
    fn holds_for_ptr_version(
        &self,
        class_ptr: *const RefCell<crate::value::PyClass>,
        version: u64,
    ) -> bool {
        self.class.as_ptr() == class_ptr
            && pyrust_core::class_cache_stamp_matches(version, self.version, self.epoch)
    }
}

struct Entry {
    function: Weak<UserFunction>,
    method: Method,
    spec: Rc<ClassSpec>,
}

/// ABA-safe class-stamp cache entry for resolving `Method::Eq` specs (#4063).
///
/// Holding `class` as a `Weak` keeps its `RcBox` allocation pinned for as long
/// as the slot holds it, so a live `PyClass` pointer matching `class.as_ptr()`
/// is guaranteed to be the exact same class allocation.  `version` and `epoch`
/// invalidate on any class or MRO mutation (including `__bases__` writes) and
/// refuse saturated stamps; `spec` is held weakly so cached entries never
/// retain classes or field defaults past collection.
struct EqSpecCacheEntry {
    class: Weak<RefCell<crate::value::PyClass>>,
    version: u64,
    epoch: u64,
    spec: Weak<ClassSpec>,
}

const EQ_SPEC_CACHE_SLOTS: usize = 8;

type SpecCache = RefCell<[Option<EqSpecCacheEntry>; EQ_SPEC_CACHE_SLOTS]>;

// Per-interpreter state (`gil_local!`):
// (a) Why: a generated method is a native function object shared by no
//     other class; its dispatcher needs the fields the CPython closure
//     captured.  The registry maps each generated function object to that
//     snapshot without exposing it in the class `__dict__`.
// (b) Each interpreter (GIL context) has its own registry.  Entries are keyed
//     by the function allocation and hold it weakly; dead entries are pruned
//     as the registry grows, so classes of one interpreter never see another
//     interpreter's entries.
pyrust_core::gil_local! {
    static GENERATED: RefCell<HashMap<usize, Entry>> = RefCell::new(HashMap::new());
    static PRUNE_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(64) };
    static EQ_SPEC_CACHE: RefCell<[Option<EqSpecCacheEntry>; EQ_SPEC_CACHE_SLOTS]> =
        const { RefCell::new([const { None }; EQ_SPEC_CACHE_SLOTS]) };
    // The `Method::Repr` twin of `EQ_SPEC_CACHE` (#4078): a class whose
    // generated `__eq__` and `__repr__` come from different `_process_class`
    // snapshots (e.g. `repr=False` on a dataclass subclass) needs both.
    static REPR_SPEC_CACHE: RefCell<[Option<EqSpecCacheEntry>; EQ_SPEC_CACHE_SLOTS]> =
        const { RefCell::new([const { None }; EQ_SPEC_CACHE_SLOTS]) };
}

#[inline]
fn eq_spec_cache_slot(class_ptr: usize) -> usize {
    ((class_ptr >> 5) ^ (class_ptr >> 12)) & (EQ_SPEC_CACHE_SLOTS - 1)
}

#[inline]
fn lookup_spec_cache(
    cache: &SpecCache,
    class_ptr: *const RefCell<crate::value::PyClass>,
    version: u64,
) -> Option<Rc<ClassSpec>> {
    let slot = eq_spec_cache_slot(class_ptr as usize);
    let cache = cache.borrow();
    let entry = cache[slot].as_ref()?;
    if entry.class.as_ptr() == class_ptr
        && pyrust_core::class_cache_stamp_matches(version, entry.version, entry.epoch)
    {
        entry.spec.upgrade()
    } else {
        None
    }
}

fn store_spec_cache(cache: &SpecCache, class: &ClassRc, spec: &Rc<ClassSpec>) {
    let version = class.borrow().mutation_version.get();
    let Some((version, epoch)) = pyrust_core::class_cache_stamp(version) else {
        return;
    };
    let slot = eq_spec_cache_slot(Rc::as_ptr(class) as usize);
    cache.borrow_mut()[slot] = Some(EqSpecCacheEntry {
        class: Rc::downgrade(class),
        version,
        epoch,
        spec: Rc::downgrade(spec),
    });
}

#[inline]
fn cached_eq_spec(
    class_ptr: *const RefCell<crate::value::PyClass>,
    version: u64,
) -> Option<Rc<ClassSpec>> {
    EQ_SPEC_CACHE.with(|cache| lookup_spec_cache(cache, class_ptr, version))
}

fn store_eq_spec_cache(class: &ClassRc, spec: &Rc<ClassSpec>) {
    EQ_SPEC_CACHE.with(|cache| store_spec_cache(cache, class, spec));
}

#[inline]
fn cached_repr_spec(
    class_ptr: *const RefCell<crate::value::PyClass>,
    version: u64,
) -> Option<Rc<ClassSpec>> {
    REPR_SPEC_CACHE.with(|cache| lookup_spec_cache(cache, class_ptr, version))
}

fn store_repr_spec_cache(class: &ClassRc, spec: &Rc<ClassSpec>) {
    REPR_SPEC_CACHE.with(|cache| store_spec_cache(cache, class, spec));
}

fn register(function: &Rc<UserFunction>, method: Method, spec: &Rc<ClassSpec>) {
    GENERATED.with(|generated| {
        let mut generated = generated.borrow_mut();
        let limit = PRUNE_AT.with(std::cell::Cell::get);
        if generated.len() >= limit {
            generated.retain(|_, entry| entry.function.strong_count() > 0);
            PRUNE_AT.with(|cell| cell.set((generated.len() * 2).max(64)));
        }
        generated.insert(
            Rc::as_ptr(function) as usize,
            Entry {
                function: Rc::downgrade(function),
                method,
                spec: Rc::clone(spec),
            },
        );
    });
}

/// The spec of `value` when it is a generated function of kind `method`.
fn generated_spec(value: &Value, method: Method) -> Option<Rc<ClassSpec>> {
    let function = value.as_function_rc()?;
    GENERATED.with(|generated| {
        let generated = generated.borrow();
        let entry = generated.get(&(Rc::as_ptr(function) as usize))?;
        let alive = entry
            .function
            .upgrade()
            .is_some_and(|live| Rc::ptr_eq(&live, function));
        (alive && entry.method == method).then(|| Rc::clone(&entry.spec))
    })
}

/// Whether `value` is a generated `__init__` (used by the `__doc__`
/// signature) and its spec.
pub(super) fn generated_init_spec(value: &Value) -> Option<Rc<ClassSpec>> {
    generated_spec(value, Method::Init)
}

/// A fresh generated function of kind `method`, presented as `name` /
/// `qualname`.
///
/// Like CPython's generated function it reports the class's module as
/// `__module__`; its `__signature__` is a factory `inspect` calls to build
/// the `inspect.Signature` CPython derives from the function's code.
pub(super) fn make_method(
    method: Method,
    name: &str,
    qualname: &str,
    spec: &Rc<ClassSpec>,
) -> Result<Value> {
    let function = Value::fresh_builtin_function(method.registry_name());
    if let Some(rc) = function.as_function_rc() {
        rc.set_user_name(name.to_string());
        rc.set_user_qualname(qualname.to_string());
        register(rc, method, spec);
    }
    let class = generation()?.signature_class.clone();
    let factory = Value::py_instance(Rc::new(RefCell::new(crate::value::PyInstance {
        class,
        attrs: crate::value::InstanceAttrs::new(),
    })));
    crate::builtin_modules::macros::native_state::set_native_state(
        &factory,
        SignatureState {
            spec: Rc::clone(spec),
            method,
        },
    )?;
    add_function_attrs(
        &function,
        vec![
            ("__module__", spec.module.clone()),
            ("__signature__", factory),
        ],
    )?;
    Ok(function)
}

/// What a generated function's `__signature__` factory describes.
pub(super) struct SignatureState {
    spec: Rc<ClassSpec>,
    method: Method,
}

const SIGNATURE_TYPE: &str = "dataclasses._DataclassSignature";

/// `function.__signature__()`: the `inspect.Signature` of a generated
/// method, as `inspect.signature` reports it for CPython's function.
pub(super) fn signature_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|arg| arg.value.clone())
        .unwrap_or_else(Value::none);
    if args.len() != 1 || args.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error("__signature__() takes no arguments".to_string()));
    }
    let (spec, method) = crate::builtin_modules::macros::native_state::with_native_state(
        &this,
        SIGNATURE_TYPE,
        |state: &SignatureState| Ok((Rc::clone(&state.spec), state.method)),
    )?;
    let inspect = interp.load_module("inspect")?;
    let parameter = interp.get_attr(&inspect, "Parameter")?;
    let signature = interp.get_attr(&inspect, "Signature")?;
    let positional = interp.get_attr(&parameter, "POSITIONAL_OR_KEYWORD")?;
    let keyword_only = interp.get_attr(&parameter, "KEYWORD_ONLY")?;
    let plain = |names: &[&str]| -> Vec<(String, Value, Option<Value>, Option<Value>)> {
        names
            .iter()
            .map(|name| (name.to_string(), positional.clone(), None, None))
            .collect()
    };
    let generation = generation()?;
    let (params, returns_none) = match method {
        Method::Init => {
            let Some(init) = spec.init.as_ref() else {
                return Err(PyError::runtime(
                    "dataclasses: generated __init__ without a spec".to_string(),
                ));
            };
            let mut params = vec![(init.params[0].clone(), positional.clone(), None, None)];
            let describe = |name: &String, kind: &Value| {
                let field = init.fields.iter().find(|f| f.name == *name);
                let default = field.and_then(|f| match (&f.default, &f.factory) {
                    (Some(default), _) => Some(default.clone()),
                    (None, Some(_)) => Some(generation.has_default_factory.clone()),
                    (None, None) => None,
                });
                let annotation = field.map(|f| f.ty.clone());
                (name.clone(), kind.clone(), default, annotation)
            };
            params.extend(
                init.params[1..]
                    .iter()
                    .map(|name| describe(name, &positional)),
            );
            params.extend(init.kwonly.iter().map(|name| describe(name, &keyword_only)));
            (params, true)
        }
        Method::Repr | Method::ReprInner | Method::Hash => (plain(&["self"]), false),
        Method::Eq | Method::Lt | Method::Le | Method::Gt | Method::Ge => {
            (plain(&["self", "other"]), false)
        }
        Method::SetAttr => (plain(&["self", "name", "value"]), false),
        Method::DelAttr => (plain(&["self", "name"]), false),
    };
    let mut parameters = Vec::with_capacity(params.len());
    for (name, kind, default, annotation) in params {
        let mut keywords = Vec::new();
        if let Some(default) = default {
            keywords.push(("default", default));
        }
        if let Some(annotation) = annotation {
            keywords.push(("annotation", annotation));
        }
        parameters.push(super::support::call_kw(
            interp,
            parameter.clone(),
            &[Value::string(name), kind],
            &keywords,
        )?);
    }
    let keywords: Vec<(&str, Value)> = if returns_none {
        vec![("return_annotation", Value::none())]
    } else {
        Vec::new()
    };
    super::support::call_kw(interp, signature, &[Value::list(parameters)], &keywords)
}

/// The generated function that handles a call of kind `method` on `this`,
/// and its spec.
fn resolve(
    interp: &mut Interpreter,
    this: &Value,
    method: Method,
) -> Result<(Value, Rc<ClassSpec>)> {
    let wanted = if method == Method::ReprInner {
        Method::Repr
    } else {
        method
    };
    let name = method.attr_name();
    if let Some(class) = class_of(this) {
        if let Some(value) = own_class_attr(&class, name)
            && let Some(spec) = generated_spec(&value, wanted)
        {
            return Ok((value, spec));
        }
        for base in mro_classes(interp, &class)?.iter().skip(1) {
            if let Some(value) = own_class_attr(base, name)
                && let Some(spec) = generated_spec(&value, wanted)
            {
                return Ok((value, spec));
            }
        }
    }
    Err(type_error(format!(
        "{name}() requires an instance of the dataclass that defines it, not '{}'",
        crate::interpreter::value_type_name_str(this)
    )))
}

fn qualname_of(function: &Value) -> String {
    function
        .as_function_rc()
        .map(|rc| rc.effective_qualname())
        .unwrap_or_default()
}

fn receiver(args: &[ExpandedCallArg]) -> Value {
    args.iter()
        .find(|arg| arg.name.is_none())
        .map(|arg| arg.value.clone())
        .unwrap_or_else(Value::none)
}

/// Bind `args` to a generated method's signature.  Its `TypeError`s name the
/// function's current `__qualname__`, which is only built when binding fails
/// (rebinding then reproduces the same error with that name).
fn bind_method<S: AsRef<str>>(
    function: &Value,
    sig: Sig<'_, S>,
    args: &[ExpandedCallArg],
) -> Result<super::args::Bound> {
    if let Ok(bound) = bind(&sig, args) {
        return Ok(bound);
    }
    let qualname = qualname_of(function);
    bind(
        &Sig {
            qualname: &qualname,
            ..sig
        },
        args,
    )
}

fn bind_plain(
    function: &Value,
    params: &[&str],
    args: &[ExpandedCallArg],
) -> Result<super::args::Bound> {
    let sig = Sig {
        qualname: "",
        params,
        posonly: 0,
        defaults: 0,
        var_pos: false,
        kwonly: &[],
        kwonly_required: &[],
        var_kw: false,
    };
    bind_method(function, sig, args)
}

#[inline]
fn is_plain_scalar(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::None
            | ValueKind::Bool(_)
            | ValueKind::Int(_)
            | ValueKind::BigInt(_)
            | ValueKind::Float(_)
            | ValueKind::Str(_)
    )
}

/// The plain-read plan for `names` on instances of `class`, aligned 1:1 with
/// `names`, or `None` when any name could resolve through a descriptor, a
/// dunder, or anything other than the instance `__dict__` / an owned
/// `__slots__` member.
fn plan_field_reads(class: &ClassRc, names: &[String]) -> Option<Vec<EqFieldRead>> {
    let mut fields = Vec::with_capacity(names.len());
    for (idx, name) in names.iter().enumerate() {
        if name.starts_with("__") && name.ends_with("__") {
            return None;
        }
        match lookup_class_attr(class, name) {
            None => {
                fields.push(EqFieldRead::Dict(std::cell::Cell::new(
                    u16::try_from(idx).unwrap_or(u16::MAX),
                )));
            }
            Some(attr) if is_plain_scalar(&attr) => {
                fields.push(EqFieldRead::Dict(std::cell::Cell::new(
                    u16::try_from(idx).unwrap_or(u16::MAX),
                )));
            }
            Some(attr) => {
                if let Some(info) =
                    pyrust_builtins::member_descriptor::as_member_descriptor_full(&attr)
                    && info
                        .owner
                        .as_ref()
                        .is_some_and(|owner| crate::interpreter::class_is_subclass_of(class, owner))
                {
                    fields.push(EqFieldRead::Slot(info.slot_id));
                } else {
                    return None;
                }
            }
        }
    }
    Some(fields)
}

/// Recompute and cache [`PlainStamp`] for `(class, spec)` when the cached
/// stamp is missing or stale.  Returns `dict_plain`.
#[cold]
#[inline(never)]
fn refresh_plain_stamp(class: &ClassRc, spec: &ClassSpec) -> bool {
    let version = class.borrow().mutation_version.get();
    let base_plain = lookup_class_attr(class, "__getattribute__")
        .is_none_or(|value| !is_custom_getattribute(&value))
        && lookup_class_attr(class, "__class__").is_none()
        && !class_is_builtin_exception_subclass(class, "BaseException");
    let dict_plain = base_plain
        && spec.frozen_fields.iter().all(|name| {
            !(name.starts_with("__") && name.ends_with("__"))
                && lookup_class_attr(class, name).is_none_or(|value| is_plain_scalar(&value))
        });
    let reads_allowed = base_plain && class.borrow().canonical_tag.is_none();
    let (eq_plain, eq_fields) = match reads_allowed
        .then(|| plan_field_reads(class, &spec.compare_fields))
        .flatten()
    {
        Some(fields) => (true, fields),
        None => (false, Vec::new()),
    };
    let (repr_plain, repr_fields) = match reads_allowed
        .then(|| plan_field_reads(class, &spec.repr_fields))
        .flatten()
    {
        Some(fields) => (true, fields),
        None => (false, Vec::new()),
    };
    if let Some((v, e)) = pyrust_core::class_cache_stamp(version) {
        *spec.plain_reads.borrow_mut() = Some(PlainStamp {
            class: Rc::downgrade(class),
            version: v,
            epoch: e,
            dict_plain,
            eq_plain,
            eq_fields,
            repr_plain,
            repr_fields,
        });
    } else {
        *spec.plain_reads.borrow_mut() = None;
    }
    dict_plain
}

/// Whether `this.<field>` on an instance of `class` is a plain read of the
/// instance `__dict__` for every regular field of `spec`: no custom
/// `__getattribute__`, no custom `__class__` override, no built-in exception
/// slots, and no class attribute of a field's name other than an immutable
/// scalar default (which cannot be a data descriptor).  The answer is cached
/// on the spec against the class version and the global class epoch; it stands
/// in for the attribute caches the bytecode of CPython's generated methods
/// gets.
fn reads_plainly(class: &ClassRc, spec: &ClassSpec) -> bool {
    let class_ptr = Rc::as_ptr(class);
    let version = class.borrow().mutation_version.get();
    if let Some(stamp) = spec.plain_reads.borrow().as_ref()
        && stamp.holds_for_ptr_version(class_ptr, version)
    {
        return stamp.dict_plain;
    }
    refresh_plain_stamp(class, spec)
}

/// The instance behind `value` when its fields read plainly.
fn plain_instance(value: &Value, spec: &ClassSpec) -> Option<Rc<RefCell<PyInstance>>> {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let class = Rc::clone(&instance.borrow().class);
    reads_plainly(&class, spec).then(|| Rc::clone(instance))
}

/// `(this.a, this.b, ...)`.
fn field_tuple(
    interp: &mut Interpreter,
    this: &Value,
    names: &[String],
    spec: &ClassSpec,
) -> Result<Value> {
    let mut items = Vec::with_capacity(names.len());
    let plain = plain_instance(this, spec);
    for name in names {
        let value = plain
            .as_ref()
            .and_then(|instance| instance.borrow().attrs.get_cloned(name));
        items.push(match value {
            Some(value) => value,
            None => interp.get_attr(this, name)?,
        });
    }
    Ok(Value::tuple(items))
}

/// `other.__class__ is self.__class__`, evaluated in the source's order.
fn same_class(
    interp: &mut Interpreter,
    this: &Value,
    other: &Value,
    spec: &ClassSpec,
) -> Result<bool> {
    // Two instances of one class whose `__getattribute__` is `object`'s:
    // both `__class__` reads are that class and have no side effects.
    if let (Some(instance), ValueKind::PyInstance(other_instance)) =
        (plain_instance(this, spec), other.kind())
        && Rc::ptr_eq(&instance.borrow().class, &other_instance.borrow().class)
    {
        return Ok(true);
    }
    let other_class = interp.get_attr(other, "__class__")?;
    let self_class = interp.get_attr(this, "__class__")?;
    Ok(other_class.is_identical_to(&self_class))
}

// ---------------------------------------------------------------------------
// __init__
// ---------------------------------------------------------------------------

fn init_spec_of(spec: &ClassSpec) -> Result<&InitSpec> {
    spec.init.as_ref().ok_or_else(|| {
        PyError::runtime("dataclasses: generated __init__ without a spec".to_string())
    })
}

fn init_sig(init: &InitSpec) -> Sig<'_, String> {
    Sig {
        qualname: "",
        params: &init.params,
        posonly: 0,
        defaults: init.defaults,
        var_pos: false,
        kwonly: &init.kwonly,
        kwonly_required: &init.kwonly_required,
        var_kw: false,
    }
}

pub(super) fn init_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::Init)?;
    let init = init_spec_of(&spec)?;
    let mut bound = bind_method(&function, init_sig(init), args)?;
    let this = bound.or_none(0);
    init_body(interp, &spec, init, &this, |slot| bound.take(slot))?;
    Ok(Value::none())
}

/// The [`crate::interpreter::NativeInitPlan`] of a generated `__init__`: a
/// construction through the class's call-site plan runs the body directly on
/// the new instance, without the dispatcher's MRO search (issue #3566).
///
/// The spec is held weakly: a call-site plan must not keep the class's field
/// defaults alive.  While the plan is current its function, and therefore
/// its registry entry and spec, are alive.
#[derive(Debug)]
struct InitPlan {
    spec: Weak<ClassSpec>,
}

impl crate::interpreter::NativeInitPlan for InitPlan {
    fn run(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<()> {
        let Some(spec) = self.spec.upgrade() else {
            // Unreachable while the plan is current; the dispatcher is
            // always correct.
            let mut full = Vec::with_capacity(args.len() + 1);
            full.push(ExpandedCallArg {
                name: None,
                value: instance.clone(),
            });
            full.extend_from_slice(args);
            return init_method(interp, &full).map(drop);
        };
        let init = init_spec_of(&spec)?;
        // An all-positional call that supplies every required parameter
        // binds each argument to its own slot; everything else (keywords,
        // arity errors, required keyword-only parameters) takes the binder,
        // which owns the diagnostics.
        let supplied = args.len() + 1;
        if supplied <= init.params.len()
            && supplied + init.defaults >= init.params.len()
            && !init.kwonly_required.contains(&true)
            && args.iter().all(|arg| arg.name.is_none())
        {
            return init_body(interp, &spec, init, instance, |slot| {
                (slot >= 1 && slot < supplied).then(|| args[slot - 1].value.clone())
            });
        }
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push(ExpandedCallArg {
            name: None,
            value: instance.clone(),
        });
        full.extend_from_slice(args);
        let function = Value::user_function(Rc::clone(function));
        let mut bound = bind_method(&function, init_sig(init), &full)?;
        let this = bound.or_none(0);
        init_body(interp, &spec, init, &this, |slot| bound.take(slot))
    }

    fn can_run_positional_callback_free(&self, class: &ClassRc, argc: usize) -> bool {
        let Some(spec) = self.spec.upgrade() else {
            return false;
        };
        let Some(init) = spec.init.as_ref() else {
            return false;
        };
        if init.has_post_init {
            return false;
        }
        let supplied = argc + 1;
        if supplied > init.params.len()
            || supplied + init.defaults < init.params.len()
            || init.kwonly_required.contains(&true)
        {
            return false;
        }
        spec.init_writes
            .borrow()
            .as_ref()
            .is_some_and(|writes| writes.all_direct_no_factory && writes.holds_for(class))
    }

    fn run_positional(
        &self,
        interp: &mut Interpreter,
        _function: &Rc<UserFunction>,
        instance: &Value,
        args: &[Value],
    ) -> Result<Option<()>> {
        // Bitmask matching `VM_HOOK_FRAME_EVENTS` (`VM_HOOK_TRACE |
        // VM_HOOK_PROFILE | VM_HOOK_MONITOR` in `interpreter/runtime/vm/hooks.rs`).
        const FRAME_EVENT_HOOKS_MASK: u8 = (1 << 0) | (1 << 1) | (1 << 7);
        if interp.vm_hooks_flags & FRAME_EVENT_HOOKS_MASK != 0 {
            return Ok(None);
        }
        let Some(spec) = self.spec.upgrade() else {
            return Ok(None);
        };
        let Some(init) = spec.init.as_ref() else {
            return Ok(None);
        };
        let supplied = args.len() + 1;
        if supplied <= init.params.len()
            && supplied + init.defaults >= init.params.len()
            && !init.kwonly_required.contains(&true)
        {
            init_body(interp, &spec, init, instance, |slot| {
                (slot >= 1 && slot < supplied).then(|| args[slot - 1].clone())
            })?;
            return Ok(Some(()));
        }
        Ok(None)
    }

    /// A keyword construction `DC(x=..., y=...)` (issue #3592): each keyword
    /// binds to its parameter by name without building named arguments.
    /// Any call that is not provably complete (an unknown, duplicate or
    /// `self` keyword, too many positionals, a missing required parameter)
    /// takes [`Self::run`], whose binder owns the diagnostics.
    fn run_keywords(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        positional: &[Value],
        kwnames: &[Value],
        kwvalues: &[Value],
    ) -> Result<()> {
        if let Some(spec) = self.spec.upgrade()
            && let Some(init) = spec.init.as_ref()
            && let Some(mut slots) = bind_init_keywords(init, positional, kwnames, kwvalues)
        {
            return init_body(interp, &spec, init, instance, |slot| {
                slots.get_mut(slot).and_then(Option::take)
            });
        }
        let mut args = Vec::with_capacity(positional.len() + kwvalues.len());
        args.extend(positional.iter().map(|value| ExpandedCallArg {
            name: None,
            value: value.clone(),
        }));
        for (name, value) in kwnames.iter().zip(kwvalues) {
            args.push(ExpandedCallArg {
                name: Some(name.as_str().unwrap_or_default().to_string()),
                value: value.clone(),
            });
        }
        self.run(interp, function, instance, &args)
    }
}

/// Bind a keyword call of a generated `__init__` (`self` already supplied)
/// into the binder's slot layout: the positional parameters, `self` first,
/// then the keyword-only ones.  `None` unless the binding is complete and
/// error-free, so the caller can leave every diagnostic to the binder.
pub(super) fn bind_init_keywords(
    init: &InitSpec,
    positional: &[Value],
    kwnames: &[Value],
    kwvalues: &[Value],
) -> Option<smallvec::SmallVec<[Option<Value>; 8]>> {
    let n = init.params.len();
    if positional.len() + 1 > n {
        return None;
    }
    let mut slots: smallvec::SmallVec<[Option<Value>; 8]> =
        smallvec::smallvec![None; n + init.kwonly.len()];
    for (slot, value) in slots[1..].iter_mut().zip(positional) {
        *slot = Some(value.clone());
    }
    for (name, value) in kwnames.iter().zip(kwvalues) {
        let name = name.as_str()?;
        let slot = init
            .params
            .iter()
            .chain(init.kwonly.iter())
            .position(|param| param == name)?;
        // `self` by keyword, or a parameter bound twice.
        if slot == 0 || slots[slot].is_some() {
            return None;
        }
        slots[slot] = Some(value.clone());
    }
    let required = n.checked_sub(init.defaults)?;
    if slots[1..required].iter().any(Option::is_none) {
        return None;
    }
    if init
        .kwonly_required
        .iter()
        .zip(&slots[n..])
        .any(|(required, slot)| *required && slot.is_none())
    {
        return None;
    }
    Some(slots)
}

/// Plans a generated `__init__` for class construction.
pub(super) fn plan_init(
    function: &Rc<UserFunction>,
) -> Option<Rc<dyn crate::interpreter::NativeInitPlan>> {
    let spec = generated_spec(&Value::user_function(Rc::clone(function)), Method::Init)?;
    spec.init.as_ref()?;
    Some(Rc::new(InitPlan {
        spec: Rc::downgrade(&spec),
    }))
}

/// Let class construction run generated `__init__`s through [`plan_init`].
pub(super) fn install_init_planner() {
    crate::interpreter::install_native_init_planner(INIT_FN, plan_init);
}

/// The body of a generated `__init__` on `this`, with `param(slot)` the
/// argument bound to parameter slot `slot` (`None`: not passed).
#[inline]
fn init_body(
    interp: &mut Interpreter,
    spec: &ClassSpec,
    init: &InitSpec,
    this: &Value,
    mut param: impl FnMut(usize) -> Option<Value>,
) -> Result<()> {
    // Fast path (#4021): when `this` is a `PyInstance` whose cached `InitWrites`
    // holds and every field is a direct Dict/Slot store with no `default_factory`
    // or `InitVar`, no Python code can execute between field stores. Hoist
    // `holds_for` and `instance.borrow_mut()` once across all fields, and defer
    // dropping any displaced values until after the borrow ends.
    if let ValueKind::PyInstance(instance) = this.kind() {
        let mut displaced: Vec<Value> = Vec::new();
        let mut fast_done = false;
        let mut post_init_call: Option<Option<Rc<UserFunction>>> = None;
        {
            let writes_ref = spec.init_writes.borrow();
            if let Some(writes) = writes_ref.as_ref()
                && writes.all_direct_no_factory
            {
                let mut inst = instance.borrow_mut();
                if writes.holds_for(&inst.class) {
                    let attrs = &mut inst.attrs;
                    let dict_cap = writes.dict_field_count;
                    for field in &writes.fast_fields {
                        let value = if field.slot != u16::MAX {
                            param(usize::from(field.slot)).unwrap_or_else(|| field.default.clone())
                        } else {
                            field.default.clone()
                        };
                        if value.is_unset() {
                            continue;
                        }
                        let old = match field.store {
                            FieldStore::Dict => store_dict_keyed(
                                attrs,
                                &field.key,
                                field.key_interned,
                                &field.hint,
                                value,
                                dict_cap,
                                &writes.reserve_hint,
                            ),
                            FieldStore::Slot(slot) => attrs.insert_member_slot(slot, value),
                            FieldStore::Generic => {
                                unreachable!("all_direct_no_factory excludes FieldStore::Generic")
                            }
                        };
                        if let Some(old) = old {
                            displaced.push(old);
                        }
                    }
                    if init.has_post_init {
                        let cached = (!inst.attrs.contains_key("__post_init__"))
                            .then(|| writes.post_init.as_ref()?.upgrade())
                            .flatten();
                        post_init_call = Some(cached);
                    }
                    fast_done = true;
                }
            }
        }
        if !displaced.is_empty() {
            drop(displaced);
        }
        if fast_done {
            if let Some(cached) = post_init_call {
                return call_fast_post_init(interp, this, cached);
            }
            return Ok(());
        }
    }

    init_body_slow(interp, spec, init, this, param)
}

#[cold]
#[inline(never)]
fn call_fast_post_init(
    interp: &mut Interpreter,
    this: &Value,
    cached: Option<Rc<UserFunction>>,
) -> Result<()> {
    match cached {
        Some(function) => {
            interp.call_user_function_expanded(function, &[], std::slice::from_ref(this))?;
        }
        None => {
            call_method(interp, this, "__post_init__", &[])?;
        }
    }
    Ok(())
}

/// General body of a generated `__init__` for cold cache misses, classes with
/// `default_factory` / `InitVar` / custom `__setattr__` / data descriptors, or
/// non-`PyInstance` receivers.
#[cold]
#[inline(never)]
fn init_body_slow(
    interp: &mut Interpreter,
    spec: &ClassSpec,
    init: &InitSpec,
    this: &Value,
    mut param: impl FnMut(usize) -> Option<Value>,
) -> Result<()> {
    let mut generation: Option<Rc<super::support::Generation>> = None;
    let writes = match this.kind() {
        ValueKind::PyInstance(instance) => {
            cached_init_writes(this, instance, spec, init).map(|writes| (instance, writes))
        }
        _ => None,
    };
    // `cached_init_writes` just validated `holds_for`, so hoist the check
    // across side-effect-free runs and only re-validate after arbitrary Python
    // code (`default_factory` or a generic store via `__setattr__`/descriptor).
    let mut plan_valid = writes.is_some();
    let mut needs_recheck = false;
    let mut initvar_args = Vec::new();
    for (index, field) in init.fields.iter().enumerate() {
        let param = field.slot.and_then(&mut param);
        let value = if let Some(factory) = &field.factory {
            let sentinel = match &generation {
                Some(generation) => generation,
                None => generation.insert(super::support::generation()?),
            };
            match param {
                Some(value) if !value.is_identical_to(&sentinel.has_default_factory) => Some(value),
                _ => {
                    let v = call(interp, factory.clone(), &[])?;
                    needs_recheck = true;
                    Some(v)
                }
            }
        } else if field.init {
            param.or_else(|| field.default.clone())
        } else if init.slots {
            field.default.clone()
        } else {
            None
        };
        if field.initvar {
            if init.has_post_init {
                if field.init {
                    initvar_args.push(value.unwrap_or_else(Value::none));
                } else {
                    return Err(PyError::named(
                        "NameError",
                        format!("name '{}' is not defined", field.name),
                    ));
                }
            }
            continue;
        }
        let Some(value) = value else {
            continue;
        };
        if needs_recheck {
            if let Some((instance, writes)) = &writes {
                plan_valid = writes.holds_for(&instance.borrow().class);
            }
            needs_recheck = false;
        }
        let store = match (plan_valid, &writes) {
            (true, Some((_, writes))) => writes.stores[index],
            _ => FieldStore::Generic,
        };
        match (store, &writes) {
            (FieldStore::Dict, Some((instance, writes))) => {
                // The displaced value is dropped after the borrow ends.
                let key_info = &writes.keys[index];
                let old = store_dict_keyed(
                    &mut instance.borrow_mut().attrs,
                    &key_info.key,
                    key_info.key_interned,
                    &key_info.hint,
                    value,
                    writes.dict_field_count,
                    &writes.reserve_hint,
                );
                drop(old);
            }
            (FieldStore::Slot(slot), Some((instance, _))) => {
                let old = instance.borrow_mut().attrs.insert_member_slot(slot, value);
                drop(old);
            }
            _ if init.frozen => {
                object_setattr(interp, this, &field.name, value)?;
                needs_recheck = true;
            }
            _ => {
                set_attr(interp, this, &field.name, value)?;
                needs_recheck = true;
            }
        }
    }
    if init.has_post_init {
        // The method-call cache of `self.__post_init__(...)`: a plain Python
        // function on the class, no instance attribute shadowing it.
        let cached = writes.as_ref().and_then(|(instance, writes)| {
            let inst = instance.borrow();
            let valid = if needs_recheck {
                writes.holds_for(&inst.class)
            } else {
                plan_valid
            };
            (valid && !inst.attrs.contains_key("__post_init__"))
                .then(|| writes.post_init.as_ref()?.upgrade())
                .flatten()
        });
        match cached {
            Some(function) => {
                let args: Vec<ExpandedCallArg> = initvar_args
                    .into_iter()
                    .map(|value| ExpandedCallArg { name: None, value })
                    .collect();
                interp.call_user_function_expanded(function, &args, std::slice::from_ref(this))?;
            }
            None => {
                call_method(interp, this, "__post_init__", &initvar_args)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// __repr__
// ---------------------------------------------------------------------------

/// Format an `i64` directly into `out` without allocating a temporary `String`.
#[inline]
fn push_i64(out: &mut String, n: i64) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut u = n.unsigned_abs();
    if u == 0 {
        out.push('0');
        return;
    }
    while u > 0 {
        pos -= 1;
        buf[pos] = b'0' + (u % 10) as u8;
        u /= 10;
    }
    if n < 0 {
        pos -= 1;
        buf[pos] = b'-';
    }
    // SAFETY: `buf[pos..]` holds only ASCII digits and an optional leading '-'.
    let s = unsafe { std::str::from_utf8_unchecked(&buf[pos..]) };
    out.push_str(s);
}

/// Append `repr(value)` directly into `out` when `value` is an exact built-in
/// primitive whose `repr` cannot execute Python code (#4159).
///
/// Returns `true` if formatted (zero Python code executed, so active class
/// stamps stay valid), or `false` if `value` may run user `__repr__`
/// (`PyInstance` including `int`/`str`/`float` subclasses, containers, etc.).
#[inline]
fn push_primitive_repr(out: &mut String, value: &Value) -> bool {
    match value.kind() {
        ValueKind::Int(n) => {
            push_i64(out, n);
            true
        }
        ValueKind::Bool(b) => {
            out.push_str(if b { "True" } else { "False" });
            true
        }
        ValueKind::None => {
            out.push_str("None");
            true
        }
        ValueKind::Float(f) => {
            if f.is_nan() {
                out.push_str("nan");
            } else if f.is_infinite() {
                out.push_str(if f > 0.0 { "inf" } else { "-inf" });
            } else if f == 0.0 {
                out.push_str(if f.is_sign_negative() { "-0.0" } else { "0.0" });
            } else if f.fract() == 0.0 && f.abs() < 1e12 {
                push_i64(out, f as i64);
                out.push_str(".0");
            } else {
                out.push_str(&value.repr_raw());
            }
            true
        }
        ValueKind::Str(s) => {
            let bytes = s.as_bytes();
            let mut has_single = false;
            let mut has_double = false;
            let mut simple = true;
            for &b in bytes {
                if !(0x20..=0x7E).contains(&b) || b == b'\\' {
                    simple = false;
                    break;
                }
                if b == b'\'' {
                    has_single = true;
                } else if b == b'"' {
                    has_double = true;
                }
            }
            if simple && (!has_single || !has_double) {
                let quote = if has_single { '"' } else { '\'' };
                out.push(quote);
                out.push_str(s);
                out.push(quote);
            } else {
                out.push_str(&value.repr_raw());
            }
            true
        }
        ValueKind::BigInt(_)
        | ValueKind::Bytes(_)
        | ValueKind::Complex(_, _)
        | ValueKind::Ellipsis
        | ValueKind::NotImplemented => {
            out.push_str(&value.repr_raw());
            true
        }
        _ => false,
    }
}

/// Outcome of a borrow-held plain-read run of `repr_body` (#4159).
enum ReprRunStep {
    /// All remaining fields were pure primitives and have been written.
    Done,
    /// `", "` (if `idx > 0`) and `"{name}="` have been written; `value` needs
    /// `repr_of` after releasing borrows.
    NeedRepr(usize, Value),
    /// Field `idx` was absent from inline/slot storage or the class stamp
    /// became invalid; needs `interp.get_attr` after releasing borrows.
    NeedGetAttr(usize),
}

#[inline]
fn format_plain_repr_run(
    text: &mut String,
    inst: &PyInstance,
    stamp: &PlainStamp,
    spec: &ClassSpec,
    start: usize,
) -> ReprRunStep {
    for (idx, name) in spec.repr_fields.iter().enumerate().skip(start) {
        let Some(read) = stamp.repr_fields.get(idx) else {
            return ReprRunStep::NeedGetAttr(idx);
        };
        let Some(val) = read_eq_field_ref(&inst.attrs, name, read) else {
            return ReprRunStep::NeedGetAttr(idx);
        };
        if idx > 0 {
            text.push_str(", ");
        }
        text.push_str(name);
        text.push('=');
        if !push_primitive_repr(text, val) {
            return ReprRunStep::NeedRepr(idx, val.clone());
        }
    }
    ReprRunStep::Done
}

fn repr_body(interp: &mut Interpreter, this: &Value, spec: &ClassSpec) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = this.kind() {
        enum StartPlain {
            Run(ReprRunStep),
            NeedRefresh,
            Generic,
        }

        let mut text = String::new();
        let mut start = {
            let stamp_borrow = spec.plain_reads.borrow();
            let inst = instance.borrow();
            let class = inst.class.borrow();
            let class_ptr = Rc::as_ptr(&inst.class);
            let version = class.mutation_version.get();
            match stamp_borrow.as_ref() {
                Some(stamp) if stamp.holds_for_ptr_version(class_ptr, version) => {
                    // A metaclass may define `__qualname__` (or `__getattribute__`
                    // for the class object) itself: only `type`'s own getset is
                    // a plain read.
                    if stamp.repr_plain && class.metatype.is_none() {
                        text.reserve(class.qualname.len() + 2 + spec.repr_fields.len() * 16);
                        text.push_str(&class.qualname);
                        text.push('(');
                        drop(class);
                        StartPlain::Run(format_plain_repr_run(&mut text, &inst, stamp, spec, 0))
                    } else {
                        StartPlain::Generic
                    }
                }
                _ => StartPlain::NeedRefresh,
            }
        };
        if matches!(start, StartPlain::NeedRefresh) {
            let class = Rc::clone(&instance.borrow().class);
            refresh_plain_stamp(&class, spec);
            let stamp_borrow = spec.plain_reads.borrow();
            let inst = instance.borrow();
            let class = inst.class.borrow();
            start = if let Some(stamp) = stamp_borrow.as_ref()
                && stamp.repr_plain
                && stamp
                    .holds_for_ptr_version(Rc::as_ptr(&inst.class), class.mutation_version.get())
                && class.metatype.is_none()
            {
                text.reserve(class.qualname.len() + 2 + spec.repr_fields.len() * 16);
                text.push_str(&class.qualname);
                text.push('(');
                drop(class);
                StartPlain::Run(format_plain_repr_run(&mut text, &inst, stamp, spec, 0))
            } else {
                StartPlain::Generic
            };
        }

        if let StartPlain::Run(mut step) = start {
            loop {
                let next_idx = match step {
                    ReprRunStep::Done => {
                        text.push(')');
                        return Ok(Value::string(text));
                    }
                    ReprRunStep::NeedRepr(idx, value) => {
                        text.push_str(&repr_of(interp, &value)?);
                        idx + 1
                    }
                    ReprRunStep::NeedGetAttr(idx) => {
                        if idx > 0 {
                            text.push_str(", ");
                        }
                        let name = &spec.repr_fields[idx];
                        let value = interp.get_attr(this, name)?;
                        text.push_str(name);
                        text.push('=');
                        if !push_primitive_repr(&mut text, &value) {
                            text.push_str(&repr_of(interp, &value)?);
                        }
                        idx + 1
                    }
                };
                if next_idx >= spec.repr_fields.len() {
                    text.push(')');
                    return Ok(Value::string(text));
                }
                // Re-validate the class stamp after any Python code (`__repr__`
                // or `get_attr`) could have mutated the instance or class.
                step = {
                    let stamp_borrow = spec.plain_reads.borrow();
                    let inst = instance.borrow();
                    let version = inst.class.borrow().mutation_version.get();
                    if let Some(stamp) = stamp_borrow.as_ref()
                        && stamp.repr_plain
                        && stamp.holds_for_ptr_version(Rc::as_ptr(&inst.class), version)
                    {
                        format_plain_repr_run(&mut text, &inst, stamp, spec, next_idx)
                    } else {
                        ReprRunStep::NeedGetAttr(next_idx)
                    }
                };
            }
        }
    }
    repr_body_generic(interp, this, spec)
}

#[cold]
#[inline(never)]
fn repr_body_generic(interp: &mut Interpreter, this: &Value, spec: &ClassSpec) -> Result<Value> {
    let class = interp.get_attr(this, "__class__")?;
    let qualname = interp.get_attr(&class, "__qualname__")?;
    let mut text = String::from("(");
    for (i, name) in spec.repr_fields.iter().enumerate() {
        if i > 0 {
            text.push_str(", ");
        }
        let value = interp.get_attr(this, name)?;
        text.push_str(name);
        text.push('=');
        text.push_str(&repr_of(interp, &value)?);
    }
    text.push(')');
    match qualname.as_str() {
        Some(prefix) => Ok(Value::string(format!("{prefix}{text}"))),
        None => binary(interp, &qualname, BinaryOp::Add, &Value::string(text)),
    }
}

/// The `_recursive_repr` wrapper installed as `__repr__`.
pub(super) fn repr_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // One positional `self`: no binding diagnostics are possible, and the
    // spec of a plain class stamp is cached (#4078).
    if let [arg] = args
        && arg.name.is_none()
        && let ValueKind::PyInstance(instance) = arg.value.kind()
    {
        let this = &arg.value;
        let (class_ptr, version) = {
            let inst = instance.borrow();
            (
                Rc::as_ptr(&inst.class),
                inst.class.borrow().mutation_version.get(),
            )
        };
        let spec = match cached_repr_spec(class_ptr, version) {
            Some(spec) => spec,
            None => {
                let (_, spec) = resolve(interp, this, Method::Repr)?;
                let class = Rc::clone(&instance.borrow().class);
                // `resolve` may have consulted a metaclass `__mro__`.
                if class.borrow().metatype.is_none() {
                    store_repr_spec_cache(&class, &spec);
                }
                spec
            }
        };
        let key = Rc::as_ptr(&spec) as usize;
        return recursive_repr(interp, key, this, |interp| repr_body(interp, this, &spec));
    }
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::Repr)?;
    let mut bound = bind_plain(&function, &["self"], args)?;
    let this = bound.or_none(0);
    let key = Rc::as_ptr(&spec) as usize;
    recursive_repr(interp, key, &this.clone(), |interp| {
        repr_body(interp, &this, &spec)
    })
}

/// The function the `__repr__` wrapper wraps (`__repr__.__wrapped__`).
pub(super) fn repr_inner_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args);
    let (_, spec) = resolve(interp, &this, Method::ReprInner)?;
    let sig = Sig {
        qualname: "__create_fn__.<locals>.__repr__",
        params: &["self"],
        posonly: 0,
        defaults: 0,
        var_pos: false,
        kwonly: &[],
        kwonly_required: &[],
        var_kw: false,
    };
    let mut bound = bind(&sig, args)?;
    let this = bound.or_none(0);
    repr_body(interp, &this, &spec)
}

// ---------------------------------------------------------------------------
// __eq__ and the ordering methods
// ---------------------------------------------------------------------------

/// Inline scalar/identity fast check matching `PyObject_RichCompareBool(a, b, Py_EQ)`.
///
/// Returns `Some(true)` for identical values (including shared NaNs and
/// identical instances) or equal pure scalars, `Some(false)` for unequal pure
/// scalars (including distinct NaNs), and `None` when Python equality dispatch
/// may be required.
#[inline(always)]
fn try_eq_field_inline(a: &Value, b: &Value) -> Option<bool> {
    if a.scalar_bits_equal(b) {
        return Some(true);
    }
    if a.cannot_user_eq() {
        if a == b {
            return Some(true);
        }
        if b.cannot_user_eq() {
            return Some(false);
        }
        return None;
    }
    if a.is_identical_to(b) {
        return Some(true);
    }
    None
}

#[inline(always)]
fn read_eq_field_ref<'a>(
    attrs: &'a pyrust_core::InstanceAttrs,
    name: &str,
    read: &EqFieldRead,
) -> Option<&'a Value> {
    match read {
        EqFieldRead::Dict(hint) => attrs.get_hinted(name, hint),
        EqFieldRead::Slot(slot_id) => attrs.get_member_slot(*slot_id),
    }
}

enum EqFastOutcome {
    /// Decided purely on the borrow-only fast path (`bool` or `NotImplemented`).
    Done(Value),
    /// Both sides are plain instances of the same class; every remaining
    /// compare field from the first non-scalar pair onward was snapshotted
    /// in `(self.f_k, ...)` then `(other.f_k, ...)` order before dropping all
    /// borrows.
    CompareSnapshots(
        smallvec::SmallVec<[Value; 8]>,
        smallvec::SmallVec<[Value; 8]>,
    ),
    /// Same class already proven without side effects, but at least one field
    /// was absent from inline/slot storage (e.g., deleted attribute, class
    /// default, or dict-backed instance).
    FallbackSameClass,
    /// Non-plain class, cross-class `PyInstance`/`PyClass`/`BuiltinObject`,
    /// or saturated class epoch.
    FallbackFull,
}

/// Borrow-only plain probe and snapshot builder for generated `@dataclass.__eq__` (#4063).
///
/// All `RefCell` borrows on `self_inst`, `other`, and `spec.plain_reads` are
/// released before this function returns, so downstream Python `__eq__` calls
/// or fallback `get_attr` lookups never observe active borrows.
fn eq_plain_probe(
    self_inst: &Rc<RefCell<PyInstance>>,
    other: &Value,
    spec: &ClassSpec,
    self_class_ptr: *const RefCell<crate::value::PyClass>,
    self_version: u64,
) -> EqFastOutcome {
    let stamp_ref = spec.plain_reads.borrow();
    let Some(stamp) = stamp_ref.as_ref() else {
        return EqFastOutcome::FallbackFull;
    };
    if !stamp.holds_for_ptr_version(self_class_ptr, self_version) || !stamp.eq_plain {
        return EqFastOutcome::FallbackFull;
    }
    let ValueKind::PyInstance(other_inst) = other.kind() else {
        return if !matches!(
            other.kind(),
            ValueKind::PyClass(_) | ValueKind::BuiltinObject { .. }
        ) {
            EqFastOutcome::Done(Value::not_implemented())
        } else {
            EqFastOutcome::FallbackFull
        };
    };

    let names = &spec.compare_fields;
    let reads = &stamp.eq_fields;

    // Fast path for `a == a` (same instance): still verify every field exists
    // so deleted attributes raise `AttributeError` identically to CPython.
    if Rc::ptr_eq(self_inst, other_inst) {
        if names.is_empty() {
            return EqFastOutcome::Done(Value::bool_(true));
        }
        let a_inst = self_inst.borrow();
        for (name, read) in names.iter().zip(reads.iter()) {
            if read_eq_field_ref(&a_inst.attrs, name, read).is_none() {
                return EqFastOutcome::FallbackSameClass;
            }
        }
        return EqFastOutcome::Done(Value::bool_(true));
    }

    let a_inst = self_inst.borrow();
    let b_inst = other_inst.borrow();
    if !Rc::ptr_eq(&a_inst.class, &b_inst.class) {
        return EqFastOutcome::FallbackFull;
    }
    if names.is_empty() {
        return EqFastOutcome::Done(Value::bool_(true));
    }

    // Borrow-only pass: verify EVERY field exists on both sides (preserving
    // CPython's tuple-construction AttributeError semantics even when an
    // earlier field is unequal) while resolving pure-scalar / identical pairs
    // with zero Value clones.
    let mut scalar_unequal = false;
    let mut first_dispatch_idx: Option<usize> = None;
    for (idx, (name, read)) in names.iter().zip(reads.iter()).enumerate() {
        let Some(av) = read_eq_field_ref(&a_inst.attrs, name, read) else {
            return EqFastOutcome::FallbackSameClass;
        };
        let Some(bv) = read_eq_field_ref(&b_inst.attrs, name, read) else {
            return EqFastOutcome::FallbackSameClass;
        };
        if !scalar_unequal && first_dispatch_idx.is_none() {
            match try_eq_field_inline(av, bv) {
                Some(true) => {}
                Some(false) => scalar_unequal = true,
                None => first_dispatch_idx = Some(idx),
            }
        }
    }

    if scalar_unequal {
        return EqFastOutcome::Done(Value::bool_(false));
    }
    let Some(start) = first_dispatch_idx else {
        return EqFastOutcome::Done(Value::bool_(true));
    };

    // Snapshot all remaining fields of `self`, then all remaining fields of
    // `other`, into stack-allocated `SmallVec<[Value; 8]>` buffers before
    // dropping borrows and invoking any field `__eq__`.
    let rem = names.len() - start;
    let mut mine = smallvec::SmallVec::<[Value; 8]>::with_capacity(rem);
    let mut theirs = smallvec::SmallVec::<[Value; 8]>::with_capacity(rem);
    for (name, read) in names[start..].iter().zip(reads[start..].iter()) {
        let Some(av) = read_eq_field_ref(&a_inst.attrs, name, read) else {
            return EqFastOutcome::FallbackSameClass;
        };
        mine.push(av.clone());
    }
    for (name, read) in names[start..].iter().zip(reads[start..].iter()) {
        let Some(bv) = read_eq_field_ref(&b_inst.attrs, name, read) else {
            return EqFastOutcome::FallbackSameClass;
        };
        theirs.push(bv.clone());
    }
    EqFastOutcome::CompareSnapshots(mine, theirs)
}

#[cold]
#[inline(never)]
fn eq_fallback_same_class(
    interp: &mut Interpreter,
    this: &Value,
    other: &Value,
    spec: &ClassSpec,
) -> Result<Value> {
    let mine = field_tuple(interp, this, &spec.compare_fields, spec)?;
    let theirs = field_tuple(interp, other, &spec.compare_fields, spec)?;
    binary(interp, &mine, BinaryOp::Eq, &theirs)
}

#[cold]
#[inline(never)]
fn eq_fallback_full(
    interp: &mut Interpreter,
    this: &Value,
    other: &Value,
    spec: &ClassSpec,
) -> Result<Value> {
    if !same_class(interp, this, other, spec)? {
        return Ok(Value::not_implemented());
    }
    eq_fallback_same_class(interp, this, other, spec)
}

fn eq_fast_instance(
    interp: &mut Interpreter,
    this: &Value,
    self_inst: &Rc<RefCell<PyInstance>>,
    other: &Value,
    spec: &ClassSpec,
    self_class_ptr: *const RefCell<crate::value::PyClass>,
    self_version: u64,
) -> Result<Value> {
    let needs_refresh = !spec
        .plain_reads
        .borrow()
        .as_ref()
        .is_some_and(|stamp| stamp.holds_for_ptr_version(self_class_ptr, self_version));
    if needs_refresh {
        let class = Rc::clone(&self_inst.borrow().class);
        refresh_plain_stamp(&class, spec);
    }

    match eq_plain_probe(self_inst, other, spec, self_class_ptr, self_version) {
        EqFastOutcome::Done(value) => Ok(value),
        EqFastOutcome::CompareSnapshots(mine, theirs) => {
            interp.with_comparison_pair(this, other, |interp| {
                for (a, b) in mine.iter().zip(theirs.iter()) {
                    if let Some(equal) = try_eq_field_inline(a, b) {
                        if !equal {
                            return Ok(Value::bool_(false));
                        }
                        continue;
                    }
                    if !interp.values_richcompare_eq(a, b)? {
                        return Ok(Value::bool_(false));
                    }
                }
                Ok(Value::bool_(true))
            })
        }
        EqFastOutcome::FallbackSameClass => eq_fallback_same_class(interp, this, other, spec),
        EqFastOutcome::FallbackFull => eq_fallback_full(interp, this, other, spec),
    }
}

/// Fast path for generated `@dataclass.__eq__` (#4063): 2-positional binder,
/// ABA-safe class-stamp spec cache, single plain-read check, and tuple-free
/// `SmallVec<[Value; 8]>` snapshot compare.
fn eq_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.len() == 2 && args[0].name.is_none() && args[1].name.is_none() {
        let this = &args[0].value;
        let other = &args[1].value;
        if let ValueKind::PyInstance(self_inst) = this.kind() {
            let (class_ptr, version, cached_spec) = {
                let inst = self_inst.borrow();
                let class_ptr = Rc::as_ptr(&inst.class);
                let version = inst.class.borrow().mutation_version.get();
                let cached = cached_eq_spec(class_ptr, version);
                (class_ptr, version, cached)
            };
            let (class_ptr, version, spec) = match cached_spec {
                Some(spec) => (class_ptr, version, spec),
                None => {
                    let (_, spec) = resolve(interp, this, Method::Eq)?;
                    let (class, class_ptr, version) = {
                        let inst = self_inst.borrow();
                        let ptr = Rc::as_ptr(&inst.class);
                        let ver = inst.class.borrow().mutation_version.get();
                        (Rc::clone(&inst.class), ptr, ver)
                    };
                    store_eq_spec_cache(&class, &spec);
                    (class_ptr, version, spec)
                }
            };
            return eq_fast_instance(interp, this, self_inst, other, &spec, class_ptr, version);
        }
        let (_, spec) = resolve(interp, this, Method::Eq)?;
        return eq_fallback_full(interp, this, other, &spec);
    }

    // Arity mismatch or keyword arguments: delegate to `bind_plain` so every
    // error type and diagnostic wording matches the generic path verbatim.
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::Eq)?;
    let mut bound = bind_plain(&function, &["self", "other"], args)?;
    let this = bound.or_none(0);
    let other = bound.or_none(1);
    if let ValueKind::PyInstance(self_inst) = this.kind() {
        let (class_ptr, version) = {
            let inst = self_inst.borrow();
            (
                Rc::as_ptr(&inst.class),
                inst.class.borrow().mutation_version.get(),
            )
        };
        return eq_fast_instance(interp, &this, self_inst, &other, &spec, class_ptr, version);
    }
    eq_fallback_full(interp, &this, &other, &spec)
}

/// `if other.__class__ is self.__class__: return self_tuple <op> other_tuple`
/// / `return NotImplemented`.
pub(super) fn compare_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    method: Method,
) -> Result<Value> {
    if method == Method::Eq {
        return eq_method(interp, args);
    }
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, method)?;
    let mut bound = bind_plain(&function, &["self", "other"], args)?;
    let this = bound.or_none(0);
    let other = bound.or_none(1);
    if !same_class(interp, &this, &other, &spec)? {
        return Ok(Value::not_implemented());
    }
    let mine = field_tuple(interp, &this, &spec.compare_fields, &spec)?;
    let theirs = field_tuple(interp, &other, &spec.compare_fields, &spec)?;
    let op = method.operator().unwrap_or(BinaryOp::Eq);
    binary(interp, &mine, op, &theirs)
}

// ---------------------------------------------------------------------------
// __hash__
// ---------------------------------------------------------------------------

pub(super) fn hash_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::Hash)?;
    let mut bound = bind_plain(&function, &["self"], args)?;
    let this = bound.or_none(0);
    let items = field_tuple(interp, &this, &spec.hash_fields, &spec)?;
    call_builtin(interp, "hash", &[items])
}

// ---------------------------------------------------------------------------
// Frozen __setattr__ / __delattr__
// ---------------------------------------------------------------------------

/// `type(self) is cls or name in {<field names>}`.
fn frozen_guard(spec: &ClassSpec, this: &Value, name: &Value) -> bool {
    let is_cls = match (spec.class.upgrade(), type_of(this).kind()) {
        (Some(cls), ValueKind::PyClass(own)) => Rc::ptr_eq(&cls, own),
        _ => false,
    };
    is_cls || text_of(name).is_some_and(|name| spec.frozen_fields.contains(&name))
}

/// `super(cls, self)`.
fn super_of(spec: &ClassSpec, this: &Value) -> Result<Value> {
    let not_subtype = || type_error("super(type, obj): obj must be an instance or subtype of type");
    let cls: ClassRc = spec.class.upgrade().ok_or_else(not_subtype)?;
    let ValueKind::PyInstance(instance) = this.kind() else {
        return Err(not_subtype());
    };
    let instance = Rc::clone(instance);
    let own = Rc::clone(&instance.borrow().class);
    if !crate::interpreter::class_is_subclass_of(&own, &cls) {
        return Err(not_subtype());
    }
    Ok(Value::super_proxy(cls, instance))
}

fn frozen_error(interp: &mut Interpreter, verb: &str, name: &Value) -> Result<PyError> {
    let text = repr_of(interp, name)?;
    let class = generation()?.frozen_error.clone();
    Ok(PyError::class(class, format!("cannot {verb} field {text}")))
}

pub(super) fn setattr_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::SetAttr)?;
    let mut bound = bind_plain(&function, &["self", "name", "value"], args)?;
    let this = bound.or_none(0);
    let name = bound.or_none(1);
    let value = bound.or_none(2);
    if frozen_guard(&spec, &this, &name) {
        return Err(frozen_error(interp, "assign to", &name)?);
    }
    let proxy = super_of(&spec, &this)?;
    call_method(interp, &proxy, "__setattr__", &[name, value])?;
    Ok(Value::none())
}

pub(super) fn delattr_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let (function, spec) = resolve(interp, &this, Method::DelAttr)?;
    let mut bound = bind_plain(&function, &["self", "name"], args)?;
    let this = bound.or_none(0);
    let name = bound.or_none(1);
    if frozen_guard(&spec, &this, &name) {
        return Err(frozen_error(interp, "delete", &name)?);
    }
    let proxy = super_of(&spec, &this)?;
    call_method(interp, &proxy, "__delattr__", &[name])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// __getstate__ / __setstate__ of frozen slotted classes
// ---------------------------------------------------------------------------

/// `_dataclass_getstate(self)`: `[getattr(self, f.name) for f in fields(self)]`.
pub(super) fn getstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&super::args::GETSTATE, args)?;
    let this = bound.or_none(0);
    let mut state = Vec::new();
    for field in super::convert::fields_of(interp, &this)? {
        let name = interp.get_attr(&field, "name")?;
        let name = super::support::str_of(interp, &name)?;
        state.push(interp.get_attr(&this, &name)?);
    }
    Ok(Value::list(state))
}

/// `_dataclass_setstate(self, state)`: `object.__setattr__` each field.
pub(super) fn setstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&super::args::SETSTATE, args)?;
    let this = bound.or_none(0);
    let state = bound.or_none(1);
    let fields = super::convert::fields_of(interp, &this)?;
    let values = interp.collect_iterable(&state)?;
    for (field, value) in fields.iter().zip(values) {
        let name = interp.get_attr(field, "name")?;
        let name = super::support::str_of(interp, &name)?;
        object_setattr(interp, &this, &name, value)?;
    }
    Ok(Value::none())
}

/// A per-class `_dataclass_getstate` / `_dataclass_setstate` function
/// object that binds as a method.
pub(super) fn state_function(registry_name: &'static str, name: &str) -> Value {
    let function = Value::fresh_builtin_function(registry_name);
    if let Some(rc) = function.as_function_rc() {
        rc.set_user_name(name.to_string());
        rc.set_user_qualname(name.to_string());
    }
    function
}

/// Store function attributes CPython's generated function carries (the
/// `__wrapped__` that `functools.wraps` sets on the `__repr__` wrapper, the
/// `__defaults__` / `__kwdefaults__` / `__annotations__` of `__init__`) on
/// the native function object.
pub(super) fn add_function_attrs(function: &Value, attrs: Vec<(&str, Value)>) -> Result<()> {
    let Some(function) = function.as_function_rc() else {
        return Ok(());
    };
    let dict = function
        .attrs
        .borrow_mut()
        .get_or_insert_with(|| Rc::new(RefCell::new(super::support::new_dict())))
        .borrow()
        .clone();
    for (name, value) in attrs {
        dict.dict_insert(crate::value::PyKey::str_from(name), value)?;
    }
    Ok(())
}
