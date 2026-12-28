use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use indexmap::IndexMap;
use smallvec::smallvec;

use crate::ast::{AssignTarget, BinaryOp, Expr, Stmt, UnaryOp};
use crate::bytecode::{FnCode, GlobalCacheEntry, GlobalStoreCacheEntry};
use crate::error::{PyError, Result};
use crate::value::{
    EnvRef, Environment, GeneratorCell, GeneratorKind, InstanceAttrs, ModuleMutationState,
    PyBigInt, PyBigIntSign, PyClass, PyDict, PyInstance, PyKey, PyModule, PyPow, PySet,
    PyToPrimitive, PyZero, StrKey, UserFunction, UserFunctionKind, UserFunctionParam, Value,
    ValueKind, i64_range_native_cursor_safe, intern_string, range_len,
};
use pyrust_core::CollectionMutationState;

type ModuleCache = Rc<RefCell<HashMap<String, Value>>>;
type MemoKey = (u64, smallvec::SmallVec<[i64; 3]>);
type ComparisonPair = (i64, i64);
type ComparisonContext = (usize, u64);
type ComparisonFrame = (i64, i64, usize, u64);
type ActiveComparisonContexts = HashMap<ComparisonPair, smallvec::SmallVec<[ComparisonContext; 1]>>;

const DEFAULT_RECURSION_LIMIT: usize = 1000;
const ENV_POOL_MAX: usize = 64;
const MODULE_CLASS_CACHE_SLOT_COUNT: usize = 1;

/// Typed index into an Interpreter-owned module/class resolution cache.
///
/// Built-in module owners allocate a stable slot and provide the module and
/// attribute names only on a cache miss. The generic import layer validates
/// the `sys.modules` binding, its dictionary contents, and module-namespace
/// mutation generations, so the fast path never guesses from a Python-visible
/// class or module name.
#[derive(Clone, Copy)]
pub(crate) struct ModuleClassCacheSlot(usize);

impl ModuleClassCacheSlot {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }
}

struct CachedModuleClass {
    /// Mutation generation of the canonical `sys.__dict__` which owns the
    /// Python-visible `modules` binding. Attribute assignment, deletion, and
    /// direct namespace aliases must invalidate an entry even when the old
    /// registry dict itself was not mutated.
    registry_owner_state: CollectionMutationState,
    registry_owner_version: u64,
    registry_state: CollectionMutationState,
    registry_version: u64,
    module_state: ModuleMutationState,
    module_version: u64,
    /// Cache metadata must not become an additional Python-visible owner of a
    /// class from a replaceable module generation.
    class: Weak<RefCell<PyClass>>,
}

struct ModuleClassCache {
    entries: [Option<CachedModuleClass>; MODULE_CLASS_CACHE_SLOT_COUNT],
}

/// Per-active-class namespace and PEP 695 type-alias bookkeeping.
///
/// `slot_names` makes `RecordClassStore`/`RecordClassDel` an O(1) name lookup,
/// and `scopes` contains only weak references so an abandoned alias cannot be
/// kept alive by the interpreter while the class body runs.
pub(crate) struct ActiveClassAnnotationScopes {
    slot_names: Vec<Option<String>>,
    scopes: Vec<Weak<RefCell<Environment>>>,
    /// The seed is normally second in class-namespace order, but deleting it
    /// before first introspection means a later rebind must move to the tail.
    qualname_slot: Option<crate::bytecode::Reg>,
    qualname_was_deleted: bool,
    /// Immutable class body code-object identity (`co_name`, `co_filename`)
    /// surfaced by `sys._getframe()` and class-body tracebacks (issue #3029).
    pub(crate) class_name: std::sync::Arc<str>,
    pub(crate) filename: std::sync::Arc<str>,
    /// Lazily materialized class-frame namespace.  Keeping the Python dict in
    /// the class-state stack makes every inner/outer frame view return the same
    /// mapping without allocating anything for classes that are never
    /// introspected.
    live_namespace: RefCell<Option<LiveClassNamespace>>,
    /// Every class-body store (`Some(value)`) and deletion (`None`) in
    /// execution order, kept only when the body runs for a custom
    /// `__prepare__` mapping (`enum._EnumDict`): CPython calls that mapping's
    /// `__setitem__` / `__delitem__` once per statement, so a rebinding must
    /// reach it too (`A = 1; A = 2` raises in an `Enum` body).
    store_log: Option<Vec<(crate::bytecode::Reg, Option<Value>)>>,
    /// Live non-dict namespace returned by `metaclass.__prepare__`. When set,
    /// `RecordClassStore` / `RecordClassDel` dispatch directly to `__setitem__`
    /// / `__delitem__` as each class-body statement runs so side effects and
    /// errors interleave with the body in exact CPython order.
    prepared_namespace: Option<Value>,
}

pub(crate) struct LiveClassNamespace {
    value: Value,
    slot_names: Vec<Option<String>>,
}

/// Non-owning fast path for the Python-visible import registry.
///
/// Import lookup must observe both replacement of the canonical `sys` module
/// and every mutation route to its live namespace, but resolving the module
/// attribute on every cached import adds two unrelated hash lookups. Keep only
/// weak identities and the namespace generation so this cache cannot extend
/// the lifetime of a replaced dictionary or anything it owns.
struct CachedImportModuleRegistry {
    system_module: Weak<RefCell<PyModule>>,
    registry_owner_state: CollectionMutationState,
    registry_owner_version: u64,
    registry: pyrust_core::WeakValueCache,
}

impl Default for ModuleClassCache {
    fn default() -> Self {
        Self {
            entries: std::array::from_fn(|_| None),
        }
    }
}

/// Pre-resolved table of built-in exception classes.
///
/// Initialised lazily on the first call to `get` — the exception hierarchy is
/// built via the thread-local `EXC_CLASS_CACHE` only when actually needed.
/// Scripts that never raise or catch exceptions pay zero startup cost.
/// Lazily-built map from exception-class name to its resolved [`PyClass`].
/// Insertion ordered so publishing it into `builtins` yields a stable
/// `vars(builtins)` (issue #2918).
type ExcClassMap = indexmap::IndexMap<&'static str, Rc<RefCell<PyClass>>, pyrust_core::PyHasher>;

pub(crate) struct ExcClasses(RefCell<Option<ExcClassMap>>);

impl ExcClasses {
    fn uninitialized() -> Self {
        ExcClasses(RefCell::new(None))
    }

    /// Look up a built-in exception class by its `'static` name.
    /// Initialises the class table on the very first call.
    #[inline]
    pub(crate) fn get(&self, name: &'static str) -> Option<Rc<RefCell<PyClass>>> {
        let mut guard = self.0.borrow_mut();
        let map = guard.get_or_insert_with(build_exc_class_map);
        map.get(name).map(Rc::clone)
    }
}

/// One registered `atexit` callback entry: callable plus its bound positional
/// and keyword arguments (issue #3209).
pub(crate) struct AtexitCallback {
    pub(crate) func: Value,
    pub(crate) args: Vec<ExpandedCallArg>,
}

/// Per-interpreter runtime state for the `gc` module (issue #3246).
///
/// The young-generation count, the generation lists and the permanent
/// (frozen) generation live in the hot GC registry of `pyrust_core`
/// (`gc_young_count`, `gc_promote_survivors`, `gc_freeze`, U14b).
pub(crate) struct GcRuntimeState {
    pub(crate) enabled: bool,
    pub(crate) thresholds: (i64, i64, i64),
    /// CPython's `generations[1].count` and `generations[2].count`: the
    /// collections of the next younger generation since this one was last
    /// collected (`gc.get_count()[1:]`).
    pub(crate) older_counts: (i64, i64),
    pub(crate) debug: i64,
    pub(crate) stats: [(i64, i64, i64); 3],
    pub(crate) garbage: Value,
    pub(crate) callbacks: Value,
}

impl Default for GcRuntimeState {
    fn default() -> Self {
        Self {
            enabled: true,
            thresholds: (700, 10, 10),
            older_counts: (0, 0),
            debug: 0,
            stats: [(0, 0, 0); 3],
            garbage: Value::list(Vec::new()),
            callbacks: Value::list(Vec::new()),
        }
    }
}

/// Single traced allocation entry recorded by `_tracemalloc` (issue #3246).
#[derive(Clone, Debug)]
pub(crate) struct TracemallocRecord {
    pub(crate) domain: u64,
    pub(crate) size: usize,
    pub(crate) frames: Vec<(String, i64)>,
    pub(crate) total_nframe: usize,
}

/// Per-interpreter runtime state for `_tracemalloc` / `tracemalloc` (issue #3246).
pub(crate) struct TracemallocRuntimeState {
    pub(crate) tracing: bool,
    pub(crate) traceback_limit: usize,
    pub(crate) current_memory: usize,
    pub(crate) peak_memory: usize,
    pub(crate) tracked_objects: indexmap::IndexMap<i64, TracemallocRecord>,
    pub(crate) ignored_objects: std::collections::HashSet<i64>,
}

impl Default for TracemallocRuntimeState {
    fn default() -> Self {
        Self {
            tracing: false,
            traceback_limit: 1,
            current_memory: 0,
            peak_memory: 0,
            tracked_objects: indexmap::IndexMap::new(),
            ignored_objects: std::collections::HashSet::new(),
        }
    }
}

/// Per-interpreter runtime state for `faulthandler` (issue #3246).
pub(crate) struct FaulthandlerRuntimeState {
    pub(crate) enabled: bool,
    pub(crate) all_threads: bool,
    pub(crate) enabled_file: Option<Value>,
    pub(crate) later_cancel: Option<std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    #[cfg(unix)]
    pub(crate) registered_signals: std::collections::HashMap<i32, (bool, bool)>,
}

impl Default for FaulthandlerRuntimeState {
    fn default() -> Self {
        Self {
            enabled: false,
            all_threads: true,
            enabled_file: None,
            later_cancel: None,
            #[cfg(unix)]
            registered_signals: std::collections::HashMap::new(),
        }
    }
}

impl Drop for FaulthandlerRuntimeState {
    fn drop(&mut self) {
        if let Some(pair) = self.later_cancel.take() {
            let (lock, cvar) = &*pair;
            if let Ok(mut cancelled) = lock.lock() {
                *cancelled = true;
                cvar.notify_all();
            }
        }
    }
}

/// PEP 669 event numbers, in CPython 3.12's `sys.monitoring.events` order:
/// event `n` is the bit `1 << n` (issue #3859).
pub(crate) mod monitoring_event {
    pub(crate) const PY_START: u8 = 0;
    pub(crate) const PY_RESUME: u8 = 1;
    pub(crate) const PY_RETURN: u8 = 2;
    pub(crate) const PY_YIELD: u8 = 3;
    pub(crate) const CALL: u8 = 4;
    pub(crate) const LINE: u8 = 5;
    pub(crate) const INSTRUCTION: u8 = 6;
    pub(crate) const JUMP: u8 = 7;
    pub(crate) const BRANCH: u8 = 8;
    pub(crate) const STOP_ITERATION: u8 = 9;
    pub(crate) const RAISE: u8 = 10;
    pub(crate) const EXCEPTION_HANDLED: u8 = 11;
    pub(crate) const PY_UNWIND: u8 = 12;
    pub(crate) const PY_THROW: u8 = 13;
    pub(crate) const RERAISE: u8 = 14;
    pub(crate) const C_RETURN: u8 = 15;
    pub(crate) const C_RAISE: u8 = 16;
    /// Events below this number are tied to an instruction and can be
    /// switched off there by returning `DISABLE`.
    pub(crate) const LOCAL_COUNT: u8 = 10;
    /// Number of events.
    pub(crate) const COUNT: u8 = 17;
    /// `sys.monitoring.events` attribute names, indexed by event number.
    pub(crate) const NAMES: [&str; COUNT as usize] = [
        "PY_START",
        "PY_RESUME",
        "PY_RETURN",
        "PY_YIELD",
        "CALL",
        "LINE",
        "INSTRUCTION",
        "JUMP",
        "BRANCH",
        "STOP_ITERATION",
        "RAISE",
        "EXCEPTION_HANDLED",
        "PY_UNWIND",
        "PY_THROW",
        "RERAISE",
        "C_RETURN",
        "C_RAISE",
    ];
}

/// Number of `sys.monitoring` tool ids.
pub(crate) const MONITORING_TOOL_COUNT: usize = 6;

/// Per-interpreter runtime state for `sys.monitoring` (PEP 669, issue #3246).
pub(crate) struct MonitoringRuntimeState {
    pub(crate) tools: [Option<String>; MONITORING_TOOL_COUNT],
    pub(crate) global_events: [i64; MONITORING_TOOL_COUNT],
    /// Per-tool local event sets keyed by the compiled code's identity
    /// (the `FnCode` address a code object wraps).
    pub(crate) local_events: [std::collections::HashMap<i64, i64>; MONITORING_TOOL_COUNT],
    /// Per-tool callbacks keyed by event bit.
    pub(crate) callbacks: [std::collections::HashMap<i64, Value>; MONITORING_TOOL_COUNT],
    /// `(tool, code, event, pc)` sites a callback switched off by returning
    /// `sys.monitoring.DISABLE`, until `restart_events()` (issue #3859).
    pub(crate) disabled: HashSet<(u8, i64, u8, u32)>,
    /// The events some tool both enabled (globally or for some code object)
    /// and registered a callback for. The VM dispatches monitoring events only
    /// while this is non-zero (issue #3859).
    pub(crate) armed: i64,
    /// Code objects events reported for function code, keyed by their
    /// `FnCode` address, so every event of a code body reports one object
    /// (the entry keeps that `FnCode` alive). Cleared when nothing is armed.
    pub(crate) code_objects: std::collections::HashMap<i64, Value>,
}

impl Default for MonitoringRuntimeState {
    fn default() -> Self {
        Self {
            tools: std::array::from_fn(|_| None),
            global_events: [0; MONITORING_TOOL_COUNT],
            local_events: std::array::from_fn(|_| std::collections::HashMap::new()),
            callbacks: std::array::from_fn(|_| std::collections::HashMap::new()),
            disabled: HashSet::new(),
            armed: 0,
            code_objects: std::collections::HashMap::new(),
        }
    }
}

impl MonitoringRuntimeState {
    /// The event set a tool's `event` membership is decided by: `C_RETURN`
    /// and `C_RAISE` follow `CALL`.
    #[inline]
    fn controlling_bit(event: u8) -> i64 {
        match event {
            monitoring_event::C_RETURN | monitoring_event::C_RAISE => 1 << monitoring_event::CALL,
            _ => 1 << event,
        }
    }

    /// Recompute [`Self::armed`] after an event set or callback changed.
    pub(crate) fn refresh_armed(&mut self) {
        let mut armed = 0;
        for tool in 0..MONITORING_TOOL_COUNT {
            let mut events = self.global_events[tool];
            for mask in self.local_events[tool].values() {
                events |= *mask;
            }
            let mut with_callback = 0;
            for &bit in self.callbacks[tool].keys() {
                if bit > 0 && bit.count_ones() == 1 {
                    with_callback |= Self::controlling_bit(bit.trailing_zeros() as u8);
                }
            }
            armed |= events & with_callback;
        }
        self.armed = armed;
        if armed == 0 {
            self.code_objects.clear();
        }
    }

    /// The tools (bit `t` for tool `t`) that have `event` enabled for
    /// `code_id`, hold a callback for it, and did not switch it off at `pc`.
    pub(crate) fn tools_for(&self, code_id: i64, event: u8, pc: u32) -> u8 {
        let controlling = Self::controlling_bit(event);
        if self.armed & controlling == 0 {
            return 0;
        }
        let callback_bit = 1i64 << event;
        let mut tools = 0u8;
        for tool in 0..MONITORING_TOOL_COUNT {
            let mut mask = self.global_events[tool];
            if let Some(local) = self.local_events[tool].get(&code_id) {
                mask |= *local;
            }
            if mask & controlling != 0
                && self.callbacks[tool].contains_key(&callback_bit)
                && (event >= monitoring_event::LOCAL_COUNT
                    || !self.disabled.contains(&(tool as u8, code_id, event, pc)))
            {
                tools |= 1 << tool;
            }
        }
        tools
    }

    /// Union over all tools of the global and `code`-local event sets: what
    /// CPython instruments `code` for, callbacks or not.
    pub(crate) fn code_events(&self, code_id: i64) -> i64 {
        let mut mask = 0;
        for tool in 0..MONITORING_TOOL_COUNT {
            mask |= self.global_events[tool];
            if let Some(local) = self.local_events[tool].get(&code_id) {
                mask |= *local;
            }
        }
        mask
    }
}

// Thread-local justification:
// (a) Why `thread_local!`: `Value` is `!Send + !Sync`, so the
//     `sys.monitoring.MISSING` / `DISABLE` identity sentinels cannot live in a
//     process-global `OnceLock`.
// (b) Multi-interpreter / multi-threaded impact: both are immutable identity
//     sentinels shared by every interpreter on the thread, as in CPython where
//     they are process-wide singletons; mutable tool state lives in
//     `MonitoringRuntimeState`.
pyrust_core::gil_local! {
    static MONITORING_MISSING: Value = make_monitoring_sentinel();
    static MONITORING_DISABLE: Value = make_monitoring_sentinel();
}

fn make_monitoring_sentinel() -> Value {
    let class = crate::interpreter::object_class_singleton();
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })))
}

/// `sys.monitoring.MISSING`: the `arg0` of a `CALL` event without arguments.
pub(crate) fn monitoring_missing() -> Value {
    MONITORING_MISSING.with(Value::clone)
}

/// `sys.monitoring.DISABLE`: a callback result that switches its event off.
pub(crate) fn monitoring_disable() -> Value {
    MONITORING_DISABLE.with(Value::clone)
}

/// One lazily-initialized, boxed feature-state slot.
type LazySlot<T> = RefCell<Option<Box<T>>>;

/// Exclusive borrow of a lazy slot, initializing it to `T::default()` first.
#[inline]
fn lazy_slot_mut<T: Default>(slot: &LazySlot<T>) -> RefMut<'_, T> {
    RefMut::map(slot.borrow_mut(), |s| {
        &mut **s.get_or_insert_with(Box::default)
    })
}

/// Shared borrow of a lazy slot, initializing it to `T::default()` first.
#[inline]
fn lazy_slot_ref<T: Default>(slot: &LazySlot<T>) -> Ref<'_, T> {
    if slot.borrow().is_none() {
        drop(lazy_slot_mut(slot));
    }
    Ref::map(slot.borrow(), |s| {
        s.as_deref()
            .expect("lazy feature slot was initialized just above")
    })
}

/// Shared borrow of a lazy slot only when it is already initialized.
#[inline]
fn lazy_slot_peek<T>(slot: &LazySlot<T>) -> Option<Ref<'_, T>> {
    Ref::filter_map(slot.borrow(), |s| s.as_deref()).ok()
}

/// Exclusive borrow of a lazy slot only when it is already initialized.
#[inline]
fn lazy_slot_peek_mut<T>(slot: &LazySlot<T>) -> Option<RefMut<'_, T>> {
    RefMut::filter_map(slot.borrow_mut(), |s| s.as_deref_mut()).ok()
}

/// Optional interpreter feature states (`gc`, `tracemalloc`, `faulthandler`,
/// `sys.monitoring`, `warnings`, `atexit`, `sys` runtime hooks) behind one
/// shared handle (issue #3296).
///
/// `Interpreter::default()` allocates only this compact container; every slot
/// starts uninitialized and is materialized on the first mutating (or
/// module-level) access. Read-only hot checks (`atexit` shutdown, tracemalloc
/// tracing, `sys` trace/profile hooks, audit hooks) observe the uninitialized
/// slot as the CPython default without allocating it.
///
/// Entry recorded in [`SharedFeatureStates::pending_default_finders`] while
/// startup path hooks are still deferred and `sys.path_importer_cache` has not
/// yet been materialized (issue #4013).
///
/// Recording both directories (default `FileFinder`s) and non-directories
/// (`None`) preserves exact CPython insertion order in
/// `sys.path_importer_cache` when materialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingPathImporterEntry {
    DefaultFileFinder {
        cache_key: String,
        /// Absolute directory resolved at probe time when `cache_key` was
        /// relative or `"."`, so a later `os.chdir` before materialization
        /// cannot shift `FileFinder.path`. `None` when `cache_key` is already
        /// absolute.
        resolved_dir: Option<String>,
    },
    None(String),
}

impl PendingPathImporterEntry {
    pub(crate) fn cache_key(&self) -> &str {
        match self {
            Self::DefaultFileFinder { cache_key, .. } | Self::None(cache_key) => cache_key,
        }
    }
}

/// Boxed list of startup-deferred `sys.path_importer_cache` entries kept out
/// of line so [`SharedFeatureStates`] stays within its 128-byte budget.
#[derive(Default)]
struct PendingDefaultFinders(Vec<PendingPathImporterEntry>);

/// Process-wide optional runtime feature states (issue #3296).
///
/// Root interpreters own an independent container. Filesystem-import children
/// and spawned Python threads clone the `Rc`, so state that is lazily created
/// after they were spawned is still shared with the parent interpreter.
#[derive(Default)]
pub(crate) struct SharedFeatureStates {
    gc: LazySlot<GcRuntimeState>,
    tracemalloc: LazySlot<TracemallocRuntimeState>,
    faulthandler: LazySlot<FaulthandlerRuntimeState>,
    monitoring: LazySlot<MonitoringRuntimeState>,
    warnings: std::cell::OnceCell<Box<crate::builtin_modules::warnings::WarningsState>>,
    atexit: LazySlot<Vec<Option<AtexitCallback>>>,
    sys: LazySlot<SysRuntimeState>,
    /// Fast single-byte flag mirroring `!sys.audit_hooks.is_empty()` so normal
    /// execution with no audit hooks pays one byte load and zero allocations.
    has_audit_hooks: Cell<bool>,
    /// Ordered `sys.path_importer_cache` entries deferred during startup probes
    /// while `sys` still carries `has_deferred_init()` (issue #4013). Boxed so
    /// `SharedFeatureStates` stays within its 128-byte compactness budget.
    pending_default_finders: Cell<Option<Box<PendingDefaultFinders>>>,
    /// Set once pending startup finders have been materialized (or
    /// `sys.path_importer_cache` has been observed/rebound), making
    /// materialization one-shot and keeping any captured dict reference live.
    default_finders_materialized: Cell<bool>,
}

impl SharedFeatureStates {
    // ── gc ──────────────────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn gc(&self) -> Ref<'_, GcRuntimeState> {
        lazy_slot_ref(&self.gc)
    }

    #[inline]
    pub(crate) fn gc_mut(&self) -> RefMut<'_, GcRuntimeState> {
        lazy_slot_mut(&self.gc)
    }

    // ── tracemalloc ─────────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn tracemalloc(&self) -> Ref<'_, TracemallocRuntimeState> {
        lazy_slot_ref(&self.tracemalloc)
    }

    #[inline]
    pub(crate) fn tracemalloc_mut(&self) -> RefMut<'_, TracemallocRuntimeState> {
        lazy_slot_mut(&self.tracemalloc)
    }

    /// Already-initialized tracemalloc state, without materializing it.
    #[inline]
    pub(crate) fn tracemalloc_peek(&self) -> Option<Ref<'_, TracemallocRuntimeState>> {
        lazy_slot_peek(&self.tracemalloc)
    }

    /// Non-panicking exclusive borrow of already-initialized tracemalloc state.
    #[inline]
    pub(crate) fn try_tracemalloc_peek_mut(&self) -> Option<RefMut<'_, TracemallocRuntimeState>> {
        let guard = self.tracemalloc.try_borrow_mut().ok()?;
        RefMut::filter_map(guard, |s| s.as_deref_mut()).ok()
    }

    /// `true` only while `tracemalloc` is tracing; never allocates.
    #[inline]
    pub(crate) fn tracemalloc_tracing(&self) -> bool {
        self.tracemalloc_peek().is_some_and(|st| st.tracing)
    }

    // ── faulthandler ────────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn faulthandler_mut(&self) -> RefMut<'_, FaulthandlerRuntimeState> {
        lazy_slot_mut(&self.faulthandler)
    }

    /// Already-initialized faulthandler state, without materializing it.
    #[inline]
    pub(crate) fn faulthandler_peek_mut(&self) -> Option<RefMut<'_, FaulthandlerRuntimeState>> {
        lazy_slot_peek_mut(&self.faulthandler)
    }

    /// `true` only while `faulthandler` is enabled; never allocates.
    #[inline]
    pub(crate) fn faulthandler_enabled(&self) -> bool {
        lazy_slot_peek(&self.faulthandler).is_some_and(|st| st.enabled)
    }

    // ── sys.monitoring ──────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn monitoring(&self) -> Ref<'_, MonitoringRuntimeState> {
        lazy_slot_ref(&self.monitoring)
    }

    #[inline]
    pub(crate) fn monitoring_mut(&self) -> RefMut<'_, MonitoringRuntimeState> {
        lazy_slot_mut(&self.monitoring)
    }

    /// Already-initialized `sys.monitoring` state, without materializing it.
    #[inline]
    pub(crate) fn monitoring_peek(&self) -> Option<Ref<'_, MonitoringRuntimeState>> {
        lazy_slot_peek(&self.monitoring)
    }

    /// `true` while some `sys.monitoring` tool has an event enabled with a
    /// callback for it; never allocates.
    #[inline]
    pub(crate) fn monitoring_active(&self) -> bool {
        self.monitoring
            .try_borrow()
            .is_ok_and(|slot| slot.as_deref().is_some_and(|st| st.armed != 0))
    }

    // ── warnings ────────────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn warnings(&self) -> &crate::builtin_modules::warnings::WarningsState {
        self.warnings.get_or_init(Box::default)
    }

    // ── atexit ──────────────────────────────────────────────────────────────
    #[inline]
    pub(crate) fn atexit_mut(&self) -> RefMut<'_, Vec<Option<AtexitCallback>>> {
        lazy_slot_mut(&self.atexit)
    }

    /// Already-registered callback slots, without allocating the table.
    #[inline]
    pub(crate) fn atexit_peek(&self) -> Option<Ref<'_, Vec<Option<AtexitCallback>>>> {
        lazy_slot_peek(&self.atexit)
    }

    /// Number of registered callback slots; `0` without allocating.
    #[inline]
    pub(crate) fn atexit_len(&self) -> usize {
        self.atexit.borrow().as_deref().map_or(0, Vec::len)
    }

    /// Take the callback at `index` (leaving a tombstone), if any.
    #[inline]
    pub(crate) fn atexit_take(&self, index: usize) -> Option<AtexitCallback> {
        self.atexit
            .borrow_mut()
            .as_deref_mut()
            .and_then(|state| state.get_mut(index))
            .and_then(Option::take)
    }

    /// Drop every registered callback slot (no-op when none were registered).
    #[inline]
    pub(crate) fn atexit_clear(&self) {
        if let Some(state) = self.atexit.borrow_mut().as_deref_mut() {
            state.clear();
        }
    }

    // ── sys runtime state ───────────────────────────────────────────────────
    /// Read `sys` runtime state, observing CPython defaults when the slot is
    /// still uninitialized. Never allocates (`SysRuntimeState::default()` is
    /// allocation-free).
    #[inline]
    pub(crate) fn sys_with<R>(&self, f: impl FnOnce(&SysRuntimeState) -> R) -> R {
        match self.sys.borrow().as_deref() {
            Some(state) => f(state),
            None => f(&SysRuntimeState::default()),
        }
    }

    /// Fast-path read of `sys.get_coroutine_origin_tracking_depth()` without
    /// constructing `SysRuntimeState::default()` on every coroutine creation.
    #[inline]
    pub(crate) fn coroutine_origin_tracking_depth(&self) -> usize {
        self.sys
            .borrow()
            .as_deref()
            .map_or(0, |state| state.coroutine_origin_tracking_depth)
    }

    /// Fast single-byte check for whether any `sys.addaudithook` callback has
    /// been registered. Never touches or allocates the lazy `sys` slot.
    #[inline(always)]
    pub(crate) fn has_audit_hooks(&self) -> bool {
        self.has_audit_hooks.get()
    }

    /// Register a `sys.addaudithook` callback and arm the fast-path flag.
    pub(crate) fn add_audit_hook(&self, hook: Value) {
        self.sys_mut().audit_hooks.push(hook);
        self.has_audit_hooks.set(true);
    }

    #[inline]
    pub(crate) fn sys_mut(&self) -> RefMut<'_, SysRuntimeState> {
        lazy_slot_mut(&self.sys)
    }

    #[inline]
    pub(crate) fn sys_if_initialized_mut(&self, f: impl FnOnce(&mut SysRuntimeState)) {
        if let Some(state) = self.sys.borrow_mut().as_deref_mut() {
            f(state);
        }
    }

    // ── deferred startup FileFinder cache (issue #4013) ─────────────────────
    #[inline]
    pub(crate) fn default_finders_materialized(&self) -> bool {
        self.default_finders_materialized.get()
    }

    #[inline]
    pub(crate) fn set_default_finders_materialized(&self, value: bool) {
        self.default_finders_materialized.set(value);
    }

    pub(crate) fn pending_default_finder_lookup(
        &self,
        cache_key: &str,
    ) -> Option<PendingPathImporterEntry> {
        let entries = self.pending_default_finders.take()?;
        let found = entries
            .0
            .iter()
            .find(|entry| entry.cache_key() == cache_key)
            .cloned();
        self.pending_default_finders.set(Some(entries));
        found
    }

    pub(crate) fn record_pending_default_finder(&self, entry: PendingPathImporterEntry) {
        let mut entries = self.pending_default_finders.take().unwrap_or_default();
        if !entries
            .0
            .iter()
            .any(|existing| existing.cache_key() == entry.cache_key())
        {
            entries.0.push(entry);
        }
        self.pending_default_finders.set(Some(entries));
    }

    pub(crate) fn take_pending_default_finders(&self) -> Vec<PendingPathImporterEntry> {
        self.pending_default_finders
            .take()
            .map_or_else(Vec::new, |boxed| boxed.0)
    }

    /// Names of the feature slots that have been materialized (tests only).
    #[cfg(test)]
    pub(crate) fn initialized_slots(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.gc.borrow().is_some() {
            out.push("gc");
        }
        if self.tracemalloc.borrow().is_some() {
            out.push("tracemalloc");
        }
        if self.faulthandler.borrow().is_some() {
            out.push("faulthandler");
        }
        if self.monitoring.borrow().is_some() {
            out.push("monitoring");
        }
        if self.warnings.get().is_some() {
            out.push("warnings");
        }
        if self.atexit.borrow().is_some() {
            out.push("atexit");
        }
        if self.sys.borrow().is_some() {
            out.push("sys");
        }
        out
    }
}

/// Where a generator frame drained in one VM entry sends its plain `yield`
/// values (#3914; see `InterpreterColdState::collect_sink`).
#[derive(Clone, Copy)]
pub(crate) struct CollectSink {
    /// The drained frame's register file. It identifies the frame, so a yield
    /// from any other generator resumed natively inside the body still leaves
    /// the VM as usual.
    pub(crate) frame_regs: std::ptr::NonNull<Value>,
    /// What the drained frame's yields feed.
    pub(crate) target: CollectTarget,
}

/// What a [`CollectSink`] does with a value its drained frame yields.
#[derive(Clone, Copy)]
pub(crate) enum CollectTarget {
    /// Push it onto a native consumer's item buffer (`list()`, `tuple()`,
    /// unpacking, ...; #3914). Every value is taken.
    Items(std::ptr::NonNull<Vec<Value>>),
    /// Add it to `sum()`'s numeric accumulator when that runs no Python code
    /// (#4073). Any other value leaves the VM as an ordinary yield, so `sum()`
    /// adds it while the generator is suspended, as CPython does.
    NumericFold(std::ptr::NonNull<NumericFold>),
}

/// `sum()`'s accumulator while a generator frame's yields fold into it in
/// one VM entry (#4073; [`CollectTarget::NumericFold`]).
pub(crate) struct NumericFold(pub(crate) SumAccumulator);

impl NumericFold {
    /// Fold `value` in if `sum()` would add it without running Python code:
    /// an exact `int` or `bool` that keeps an int sum in `i64`, or an exact
    /// `int`, `bool` or `float` once the sum is in its float mode. Everything
    /// else returns `false` with the accumulator unchanged: an int subclass,
    /// a big int, an overflowing sum, any other object, and every value once
    /// `sum()` is in its generic mode. The caller then hands the value to
    /// [`SumAccumulator::add`], the same state machine, which performs those
    /// transitions.
    ///
    /// This is [`SumAccumulator::add_slice_fast`] on a single item, so the
    /// fold and the `list` / `tuple` fast paths agree bit for bit with
    /// `add`, Neumaier compensation included.
    ///
    /// Kept out of line so the VM's `Yield` arm only grows by a call.
    #[inline(never)]
    pub(crate) fn try_add_fast(&mut self, value: &Value) -> bool {
        self.0.add_slice_fast(std::slice::from_ref(value)).is_none()
    }
}

/// How one [`Interpreter::fold_generator_sum_step`] ended, short of an error
/// (#4073).
pub(crate) enum GenFoldStep {
    /// The iterator is not a plain generator frame the fold can drive (a
    /// built-in iterator, a coroutine, or a generator that is executing). The
    /// caller advances it with the ordinary iterator protocol.
    Unsupported,
    /// The generator suspended at a yield whose value the fold did not take.
    Yielded(Value),
    /// The generator is exhausted: it returned, or had already finished.
    Exhausted,
}

/// Cold, rarely-used interpreter metadata, caches, and diagnostic/guard tables
/// extracted behind a single `Box<InterpreterColdState>` (issue #3162).
///
/// Keeping these out of line shrinks `size_of::<Interpreter>()` from ~1008 B
/// to ~272 B so hot VM state (`env`, `active_exception`, `vm_frame_views`,
/// `tramp_arena`, `tramp_stack`, `gen_drive_stack`, call buffers) stays
/// densely packed in the first few cache lines.
pub(crate) struct InterpreterColdState {
    script_dir: Option<PathBuf>,
    /// When `true` (directory / `.zip` / `.pyz` execution via `pyrust <path>`),
    /// `initialize_cli_startup` always prepends `script_dir` to `sys.path[0]`
    /// even when `-P` / `-I` (`safe_path`) is active, matching CPython 3.12's
    /// `pymain_run_file_obj` -> `pymain_run_dir_or_zip`.
    script_force_sys_path: bool,
    /// Path to the top-level script being executed, used to populate the
    /// `filename` field of `FrameInfo` when formatting tracebacks.
    /// `None` in REPL mode (no persistent filename).
    /// Stored as `Arc<str>` so that each call frame can clone the filename
    /// with a reference-count bump rather than a heap allocation.
    pub(crate) script_filename: Option<Arc<str>>,
    /// Whether `seed_module_dunders` should expose `__file__` from
    /// `script_filename`. `false` for `-c` / `-` invocations where code
    /// objects carry `<string>` / `<stdin>` for tracebacks without defining a
    /// global `__file__`.
    script_define_file_dunder: bool,
    /// `-i` / `PYTHONINSPECT` is pending: an uncaught `SystemExit` from the
    /// script, `-c` command or module is reported but must not end the
    /// process, because CPython enters the interactive loop afterwards
    /// (`_Py_HandleSystemExit` returns early while `config->inspect` is set).
    defer_system_exit: bool,
    /// Optional `__package__` value for top-level `-m` module execution
    /// (`""` for a top-level `.py` module, `"pkg"` for `pkg.sub` or
    /// `pkg/__main__.py`). `None` seeds `__package__ = None`.
    script_package: Option<String>,
    /// `__main__`'s `__spec__` / `__loader__` / `__cached__` for top-level
    /// `-m` module execution (issue #3851). `None` (a script, `-c`, `-` or
    /// the REPL) seeds `None` for all three, as CPython does.
    script_main_spec: Option<namespaces::MainModuleSpec>,
    /// The process-level argument vector visible to a script as `sys.argv`.
    /// Empty when the interpreter has no script invocation context (for
    /// example, a library caller executing an in-memory program).
    script_argv: Vec<String>,
    /// Guards `initialize_script_argv` from overwriting `sys.argv` once it has
    /// already been populated for the current interpreter invocation.
    script_argv_initialized: bool,
    pub(crate) module_cache: ModuleCache,
    /// Bootstrap `sys.modules` dictionary for this interpreter.
    ///
    /// This is authoritative only until the canonical `sys` module exists.
    /// Thereafter import operations resolve its current Python-visible
    /// `modules` attribute, so rebinding or deleting that attribute is observed.
    /// Root interpreters own independent bootstrap registries; an imported-file
    /// child shares its parent's backing for the pre-`sys` case.
    bootstrap_module_registry: Value,
    /// Non-owning cache of the active Python-visible import registry.
    ///
    /// This is separate from `module_class_cache`: every import consumes it,
    /// while class resolution additionally guards registry contents and module
    /// namespace generations.
    import_module_registry_cache: RefCell<Option<CachedImportModuleRegistry>>,
    /// Lazily allocated cache for owner-requested module class lookups.
    ///
    /// Most interpreters never use this. `typing.Generic[...]` currently owns
    /// the first slot because its process-canonical receiver cannot itself
    /// identify the active Interpreter's reload generation.
    module_class_cache: Option<Box<ModuleClassCache>>,
    env_pool: Vec<EnvRef>,
    /// Automatic memoization of pure scalar functions (#2234): caches the result
    /// of a `CallMemo` (statically-pure callee) keyed by `(fn_id, integer
    /// args)`, when the result is a value-identity scalar (int/bool/None) so the
    /// cache is observably transparent.  `memo_stats` drives an adaptive gate:
    /// a function whose hit-rate stays low after a warmup is disabled, so the
    /// common varying-argument case pays nothing (the reason #1987 removed the
    /// previous always-on cache).
    memo_cache: std::collections::HashMap<MemoKey, Value>,
    memo_stats: std::collections::HashMap<u64, (u32, u32, bool)>,
    /// Memo keys whose cache miss is currently executing.
    ///
    /// A direct recursive call with the same key cannot produce a cache entry
    /// until its caller returns. Declining that nested miss lets the VM's
    /// explicit frame trampoline enforce the Python recursion limit without
    /// growing the native Rust stack.
    memo_in_flight: std::collections::HashSet<MemoKey>,
    /// The exception most recently re-raised by an explicit `raise e` while it
    /// already carried a traceback; consumed by the next catch site.
    ///
    /// CPython always adds a node for the frame executing such a `raise`, even
    /// when the exception is caught again in that same frame.  The catch
    /// site's "this frame already built this chain" reuse check cannot tell
    /// that apart from a carried chain of matching length, so a catch of this
    /// very exception skips the check (#3384).  Held weakly and compared by
    /// identity, so a re-raise that never reaches a handler (swallowed by an
    /// `__exit__`) cannot affect a later, unrelated exception.
    pub(crate) reraised_with_traceback: Option<Weak<RefCell<PyInstance>>>,
    /// The exception an explicit `raise` / `assert` just gave its implicit
    /// `__context__`, with the `handled_exc_stack` depth it was attached at;
    /// consumed by the next VM catch site (#3827).  A catch of that very
    /// exception at the same depth would attach the same context again — the
    /// attach never replaces a set `__context__` and never links an
    /// exception to itself — so it skips the second attach.  Held weakly and
    /// compared by identity, like `reraised_with_traceback`, so a raise that
    /// never reaches a handler cannot affect a later, unrelated exception.
    pub(crate) raise_context_attached: Option<(Weak<RefCell<PyInstance>>, usize)>,
    /// Set by the VM catch site (`handle_vm_error`) around recording the
    /// caught exception's traceback: it resets the captured unwind frames
    /// right afterwards, so the deferred traceback may take them instead
    /// of cloning them (#3590).
    pub(crate) catch_takes_captured_frames: bool,
    /// Set by the deferred-traceback builder when a VM catch parks unwound
    /// frames in the catching activation's reusable placeholder (issue #3828);
    /// transferred onto [`ExcSavedState::parked_catch_frames`] by
    /// `handle_vm_error`.
    pub(crate) catch_parked_frames: bool,
    /// Recently recorded traceback function names, handed out by
    /// [`Interpreter::traceback_funcname`] so an unwound frame bumps a
    /// refcount instead of allocating a fresh `Arc<str>` (#3590).  Kept
    /// here, not on `FnCode`, whose layout the call path is sensitive to.
    pub(crate) traceback_funcnames: [Option<std::sync::Arc<str>>; 4],
    /// Next `traceback_funcnames` slot to replace on a miss.
    pub(crate) traceback_funcname_next: u8,
    /// Reusable argument buffer for `invoke_class_method`'s `BuiltinFunction`
    /// path — avoids a per-invocation heap allocation on the dunder
    /// dispatch path (`__add__`, `__iter__`, `__next__`, `__len__`, …).
    /// Pattern: `std::mem::take`, clear, fill `self + args`, call dispatch,
    /// then restore so subsequent invocations reuse the grown capacity.
    /// On recursive entry the field is empty (already taken), so a fresh
    /// SmallVec is allocated only for the nested frame.
    pub(crate) invoke_arg_buf: ExpandedArgBuf,
    /// Stack of class-namespace store-order lists, pushed by `MakeClass` before
    /// running a class body and popped after.  Each entry tracks the slot numbers
    /// for class-body locals in the **order stores actually executed** at
    /// runtime — CPython's `__dict__` ordering rule.  A stack (not a single Vec)
    /// supports nested `class A: class B: ...` bodies cleanly.
    pub(crate) class_store_order: Vec<Vec<u32>>,
    /// Per-active-class state parallel to `class_store_order`: PEP 695 alias
    /// evaluators plus the lazily materialized live class-frame namespace.
    /// Class-store opcodes update only the state for their exact body.
    pub(crate) class_annotation_scopes: Vec<ActiveClassAnnotationScopes>,
    /// Active `(classcell_slot, class_env)` entries for class statements
    /// executing through a metaclass. When `type.__new__` populates the
    /// `__classcell__` slot (before `__set_name__` / `__init_subclass__` /
    /// `meta.__init__`), the matching `class_env` immediately receives
    /// `__class__` so zero-arg `super()` works inside those hooks.
    pub(crate) pending_class_cells: Vec<(pyrust_core::CellSlot, EnvRef)>,
    /// Legacy recursion stack for aggregate set/view comparisons. Direct
    /// list, dict, and deque comparisons use the exception-capable pair stack
    /// below so a structural back-edge raises `RecursionError`.
    pub(crate) eq_in_progress: Vec<(i64, i64)>,
    /// Ordered container pairs active under CPython's exception-capable rich
    /// comparison policy. Call depth plus a comparison-dispatch epoch lets a
    /// user callback make finite progress without hiding a pure structural
    /// cycle.
    pub(crate) comparison_pair_stack: Vec<ComparisonFrame>,
    pub(crate) comparison_active_contexts: ActiveComparisonContexts,
    pub(crate) comparison_dispatch_epoch: u64,
    /// Number of retained native container-comparison frames.
    pub(crate) comparison_recursion_cost: usize,
    /// Structural-only root cost not charged to Python callback entry.
    pub(crate) comparison_structural_cost_bias: usize,
    /// Pre-resolved table of built-in exception classes, populated once
    /// at interpreter startup by [`Interpreter::default`] after
    /// `install_exception_builtins` registers the classes into `env`.
    ///
    /// The table maps the class name (`"TypeError"`, `"ValueError"`, …)
    /// to the `Rc<RefCell<PyClass>>` stored in `env`.  Using this cache
    /// the VM dispatch loop can construct [`PyError::Class`] errors
    /// directly — no env-hierarchy name lookup at the raise site.
    ///
    /// [`ExcClasses`] is a newtype that exposes a `get(&str)` method so
    /// callers stay legible and the HashMap detail stays local.
    pub(crate) exc_classes: ExcClasses,
    /// Stack of `(handled_exc_stack_len, exc_saved_active_len)` marks recorded
    /// by `PushExcContext` and restored by `PopExcContext` (used for PEP 654
    /// `except*` handler scopes).  `PopExcContext` truncates back to its mark,
    /// so it stays correct after the handler-local catch already popped the
    /// pushed state.
    pub(crate) push_exc_ctx_marks: Vec<(usize, usize)>,
    /// Epoch of the weakref / `__del__` dead-temporary safepoint, bumped each
    /// time it is switched on. A VM-loop activation that last ran at an older
    /// epoch releases all dead temporaries of its frame once (issues #3341,
    /// #3380).
    pub(crate) safepoint_epoch: usize,
    /// Visits of the cold safepoint, used to pace the check that switches it off.
    pub(crate) safepoint_visits: u32,
    /// `sys.monitoring` (issue #3859): an error just escaped an inlined
    /// comprehension, whose `RAISE` event already fired for the enclosing
    /// code, so the enclosing frame's handling of it must not repeat it.
    pub(crate) monitor_skip_raise: bool,
    /// `sys.monitoring`: the value the plain generator a `for` loop is
    /// stepping returned with, for that loop's `STOP_ITERATION` event.
    pub(crate) monitor_gen_return: Option<Value>,
    /// When an inlined comprehension (`FnCode::is_inlined_comp`, PEP 709) exits
    /// with an error via a non-trampolined call or coroutine resume, it skips
    /// recording a `<listcomp>`/`<setcomp>`/`<dictcomp>` traceback frame and
    /// stashes its inner PEP 657 caret anchor here so the enclosing frame's
    /// `vm_try!` adopts that anchor instead of clobbering it (#2993).
    pub(crate) inlined_comp_escaped_span: Option<Option<(u32, u32, u32, u32)>>,
    /// The error a returning constructor frame (#3567) must raise in its
    /// restored caller, with the caller's resume pc. The dispatch loop picks
    /// it up in its cold out-of-range-`pc` branch (`VM_PC_PENDING_RAISE`), so
    /// the hot return path keeps its error-free signature.
    pub(crate) pending_caller_raise: Option<(PyError, usize)>,
    /// The resume pc of a caller whose cached binary-operator dunder frame
    /// (#3572) returned `NotImplemented`; picked up by the dispatch loop's
    /// out-of-range-`pc` branch (`VM_PC_PENDING_BINARY_RESUME`).
    pub(crate) pending_binary_resume: Option<usize>,
    /// The native consumer (`list()`, `tuple()`, unpacking, ...; #3914, or
    /// `sum()`'s numeric fold, #4073) draining a generator frame in one VM
    /// entry. Installed only by `run_generator_frame`'s `CollectSinkScope`
    /// (for `resume_generator_collect` / `resume_generator_fold`), which
    /// restores the previous value on every exit, unwind included.
    pub(crate) collect_sink: Option<CollectSink>,
    /// Side-stack of `(caller_regs_ptr, line)` for non-trampolined calls so
    /// cold frame inspection (`warnings.warn(stacklevel=...)`) can recover the
    /// exact caller line without changing `VmFrameView` or `Interpreter` size.
    pub(crate) call_site_lines: Vec<(*mut Value, u32)>,
    /// Lazily-initialized optional feature states (`gc`, `tracemalloc`,
    /// `faulthandler`, `sys.monitoring`, `warnings`, `atexit`, `sys` runtime
    /// hooks) shared via one `Rc` with filesystem-import children and spawned
    /// Python threads (issues #3209, #3246, #2970, #3296).
    pub(crate) feature_states: Rc<SharedFeatureStates>,
    /// Startup CLI flags and `PYTHON*` environment configuration (issue #3243).
    /// Shared via `Rc` with child filesystem-import interpreters.
    pub(crate) runtime_config: Rc<RuntimeConfig>,
    /// True when `initialize_cli_startup` manages `sys.path` ordering
    /// (`PYTHONPATH` -> `import site` -> prepend script/cwd unless `-P`/`-I`).
    pub(crate) cli_startup_managed: bool,
    /// True once `initialize_cli_startup` has run for this interpreter.
    pub(crate) cli_startup_initialized: bool,
    /// Cooperative GIL and OS-thread lifecycle state shared across this root
    /// interpreter, its filesystem-import children, and all spawned Python threads.
    pub(crate) gil_state: Arc<GilState>,
    /// True only on the root interpreter that owns the GIL group lifetime.
    pub(crate) is_gil_root: bool,
    /// Active `sys.settrace` callback context for `frame.f_lineno = n` jump
    /// validation and redirection (#3960).  `None` outside a trace callback.
    pub(crate) active_trace_context: Option<ActiveTraceContext>,
    /// Callers' loop-iterator slots parked by trampolined calls into
    /// loop-bearing callees (#3377, moved off TLS onto interpreter cold state
    /// in #4167 so `size_of::<Interpreter>()` stays `<= 256 B`), innermost last.
    pub(crate) parked_iter_slots: Vec<ItersBuf>,
}

/// Which `sys.settrace` event invoked the currently running trace callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTraceEvent {
    Call,
    Line,
    Return,
    Exception,
}

/// Validated PC jump requested by `frame.f_lineno = n` inside a `'line'` trace
/// callback (#3960).
#[derive(Clone, Debug)]
pub(crate) struct TraceLineJump {
    pub(crate) target_pc: usize,
    pub(crate) clear_iter_slots: smallvec::SmallVec<[u8; 4]>,
    pub(crate) end_except_pops: u16,
    pub(crate) exc_ctx_pops: u16,
}

/// Dynamic scope for an active `sys.settrace` callback on this interpreter.
pub(crate) struct ActiveTraceContext {
    pub(crate) frame: Value,
    pub(crate) event: ActiveTraceEvent,
    pub(crate) view_index: usize,
    pub(crate) code_ptr: *const crate::bytecode::FnCode,
    pub(crate) current_pc: usize,
    pub(crate) jump: Option<TraceLineJump>,
}

/// Startup configuration populated from CPython 3.12 CLI flags and `PYTHON*`
/// environment variables (issue #3243).
///
/// Stored behind `Rc` inside [`InterpreterColdState`] so hot VM state and
/// `size_of::<Interpreter>()` are completely unaffected.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub debug: i64,
    pub inspect: i64,
    pub interactive: i64,
    pub optimize: i64,
    pub dont_write_bytecode: i64,
    pub no_user_site: i64,
    pub no_site: i64,
    pub ignore_environment: i64,
    pub verbose: i64,
    pub bytes_warning: i64,
    pub quiet: i64,
    pub hash_randomization: i64,
    /// Explicit `PYTHONHASHSEED` (`config->hash_seed`); `None` selects a fresh
    /// random secret.  `Some(0)` disables randomization (all-zero secret).
    pub hash_seed: Option<u32>,
    pub isolated: i64,
    pub dev_mode: bool,
    pub utf8_mode: i64,
    pub warn_default_encoding: i64,
    pub safe_path: bool,
    pub perf_profiling: bool,
    pub faulthandler: bool,
    pub tracemalloc: u32,
    pub import_time: bool,
    pub no_debug_ranges: bool,
    pub int_max_str_digits: i64,
    pub unbuffered: bool,
    /// `PYTHONIOENCODING`'s encoding (`config->stdio_encoding`), resolved to a
    /// codec name when `sys` starts.
    pub stdio_encoding: Option<String>,
    /// `PYTHONIOENCODING`'s error handler for stdin and stdout
    /// (`config->stdio_errors`).
    pub stdio_errors: Option<String>,
    /// `PYTHONLEGACYWINDOWSSTDIO` (PEP 528): disable UTF-8 Windows console I/O
    /// and fall back to the Windows ANSI code page for console streams.
    pub legacy_windows_stdio: bool,
    pub skip_first_line: bool,
    pub check_hash_based_pycs: String,
    pub warnoptions: Vec<String>,
    pub xoptions: Vec<(String, Option<String>)>,
    pub pycache_prefix: Option<String>,
    pub platlibdir: Option<String>,
    pub python_path: Vec<String>,
    pub prefix_override: Option<String>,
    pub exec_prefix_override: Option<String>,
    pub venv_prefix: Option<String>,
    pub venv_base_prefix: Option<String>,
    pub venv_executable: Option<String>,
    pub venv_base_executable: Option<String>,
    pub venv_home: Option<String>,
    pub venv_include_system_site_packages: Option<bool>,
    pub orig_argv: Vec<String>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            debug: 0,
            inspect: 0,
            interactive: 0,
            optimize: 0,
            dont_write_bytecode: 0,
            no_user_site: 0,
            no_site: 0,
            ignore_environment: 0,
            verbose: 0,
            bytes_warning: 0,
            quiet: 0,
            hash_randomization: 1,
            hash_seed: None,
            isolated: 0,
            dev_mode: false,
            utf8_mode: 0,
            warn_default_encoding: 0,
            safe_path: false,
            perf_profiling: false,
            faulthandler: false,
            tracemalloc: 0,
            import_time: false,
            no_debug_ranges: false,
            int_max_str_digits: pyrust_core::INT_MAX_STR_DIGITS_DEFAULT as i64,
            unbuffered: false,
            stdio_encoding: None,
            stdio_errors: None,
            legacy_windows_stdio: false,
            skip_first_line: false,
            check_hash_based_pycs: "default".to_string(),
            warnoptions: Vec::new(),
            xoptions: Vec::new(),
            pycache_prefix: None,
            platlibdir: None,
            python_path: Vec::new(),
            prefix_override: None,
            exec_prefix_override: None,
            venv_prefix: None,
            venv_base_prefix: None,
            venv_executable: None,
            venv_base_executable: None,
            venv_home: None,
            venv_include_system_site_packages: None,
            orig_argv: Vec::new(),
        }
    }
}

impl InterpreterColdState {
    pub(crate) fn new_with_gil(gil_state: Arc<GilState>, is_gil_root: bool) -> Self {
        Self::new_shared(gil_state, is_gil_root, Rc::default())
    }

    /// Fresh cold state that shares `feature_states` with another interpreter
    /// of the same Python process (filesystem-import child or worker thread).
    pub(crate) fn new_shared(
        gil_state: Arc<GilState>,
        is_gil_root: bool,
        feature_states: Rc<SharedFeatureStates>,
    ) -> Self {
        Self {
            script_dir: None,
            script_force_sys_path: false,
            script_filename: None,
            script_define_file_dunder: true,
            defer_system_exit: false,
            script_package: None,
            script_main_spec: None,
            script_argv: Vec::new(),
            script_argv_initialized: false,
            module_cache: Rc::new(RefCell::new(HashMap::new())),
            bootstrap_module_registry: Value::dict(PyDict::default()),
            import_module_registry_cache: RefCell::new(None),
            module_class_cache: None,
            env_pool: Vec::new(),
            memo_cache: std::collections::HashMap::new(),
            memo_stats: std::collections::HashMap::new(),
            memo_in_flight: std::collections::HashSet::new(),
            reraised_with_traceback: None,
            raise_context_attached: None,
            catch_takes_captured_frames: false,
            catch_parked_frames: false,
            traceback_funcnames: Default::default(),
            traceback_funcname_next: 0,
            invoke_arg_buf: ExpandedArgBuf::new(),
            class_store_order: Vec::new(),
            class_annotation_scopes: Vec::new(),
            pending_class_cells: Vec::new(),
            eq_in_progress: Vec::new(),
            comparison_pair_stack: Vec::new(),
            comparison_active_contexts: HashMap::new(),
            comparison_dispatch_epoch: 0,
            comparison_recursion_cost: 0,
            comparison_structural_cost_bias: 0,
            exc_classes: ExcClasses::uninitialized(),
            push_exc_ctx_marks: Vec::new(),
            safepoint_epoch: 0,
            safepoint_visits: 0,
            monitor_skip_raise: false,
            monitor_gen_return: None,
            inlined_comp_escaped_span: None,
            pending_caller_raise: None,
            pending_binary_resume: None,
            collect_sink: None,
            call_site_lines: Vec::new(),
            feature_states,
            runtime_config: Rc::new(RuntimeConfig::default()),
            cli_startup_managed: false,
            cli_startup_initialized: false,
            gil_state,
            is_gil_root,
            active_trace_context: None,
            parked_iter_slots: Vec::new(),
        }
    }
}

impl Default for InterpreterColdState {
    fn default() -> Self {
        Self::new_with_gil(GilState::new_for_current_thread(), true)
    }
}

pub struct Interpreter {
    pub(crate) env: EnvRef,
    pub(crate) active_exception: Option<Value>,
    /// Stack of currently-handled exceptions (PEP 3134 `__context__`).
    /// An entry is pushed when an exception handler catches an exception
    /// (matching CPython's per-frame "exc_info" stack), and popped when
    /// the handler exits — either normally via `EndExcept`, or because
    /// a new exception propagates out of the handler body.
    ///
    /// The top of this stack is the exception whose handler we are
    /// currently inside, and it is the value attached as `__context__`
    /// to any *new* exception raised inside that handler body.
    ///
    /// Note: this differs from `active_exception`, which can be cleared
    /// transiently while the handler body is running (e.g. by an inner
    /// `EndExcept`).  The stack lets us restore the outer context.
    handled_exc_stack: Vec<Value>,
    /// Parallel save-stack for `active_exception` across nested `except`
    /// blocks.  Within a VM frame it moves in lockstep with the frame's
    /// `handled_exc_stack` entries: one [`ExcSavedState`] (recording the
    /// *previous* `active_exception`) is pushed each time `handle_vm_error`
    /// dispatches an exception to a handler or `PushExcContext` runs, and one
    /// is popped on `EndExcept` (normal exit), `RaiseReRaise` (re-raise) or
    /// `PopExcContext`.  The popped value is restored to `active_exception`,
    /// so the outer handler's exception is visible again after an inner
    /// handler exits.
    ///
    /// This mirrors CPython's per-frame `_PyErr_StackItem` chain.  An
    /// exception escaping an `except` / `finally` region instead pops the
    /// region's state when the frame's next handler catches it (see
    /// [`ExcSavedState::covering_handler`]), or when it leaves the frame.
    exc_saved_active: Vec<ExcSavedState>,
    /// Stack of active VM frame views (issue #389).  Pushed before each
    /// `run_bytecode` invocation and popped immediately afterwards by:
    ///   * `try_exec_vm_script_with_index` (kind = `Script`), and
    ///   * `call_user_function_expanded`'s register-VM tier (kind =
    ///     `Function`), and
    ///   * `run_class_body` (kind = `Class`).
    ///
    /// Each entry holds a raw pointer to the active frame's register
    /// file plus the name -> slot mapping the compiler emitted.
    /// Built-ins like `globals()` / `locals()` consult this stack to
    /// surface names that would otherwise live only in registers:
    ///   * `globals()` walks down to the BOTTOM-most `Script` entry to
    ///     find the module's fastlocals (e.g. top-level `x = 5`).
    ///   * `locals()` reads the TOP entry — the innermost function/class frame,
    ///     or the script frame at module scope.
    ///
    /// Safety: each raw pointer is only dereferenced while the frame
    /// is still on the VM stack, i.e. inside the same VM entry that
    /// pushed it.  The push/pop invariant is maintained by:
    ///   * `program_execution::try_exec_vm_script_with_index` (`Script`)
    ///   * `calls::call_user_function_expanded` — both the simple
    ///     and variadic user-function paths (`Function`)
    ///   * `execution::resume_generator_with_exc` — each generator resume
    ///     (`Function`; the regs pointer comes from the heap-allocated
    ///     `GeneratorFrame::regs`, stable across yields)
    ///
    /// Class bodies (`Insn::MakeClass`) publish a `FrameKind::Class` view
    /// so that `locals()` inside a class body returns the partially-built
    /// class attrs dict (issue #487).
    pub(crate) vm_frame_views: Vec<VmFrameView>,
    /// Reusable register arena for trampolined Python→Python calls (#2234 / #3159).
    /// Lazily reserved once to a fixed capacity on the first trampolined call and
    /// never reallocated while live `RegSlice` / `VmFrameView` pointers borrow it.
    pub(crate) tramp_arena: Vec<Value>,
    /// Reusable stack of active trampolined call frames across nested VM entries (#3159).
    pub(crate) tramp_stack: Vec<TrampFrame>,
    /// Reusable stack of active inline-driven generator frames across nested VM entries (#3159).
    pub(crate) gen_drive_stack: Vec<GenDriveFrame>,
    /// Reusable argument buffer for VM Call instructions — avoids a per-call
    /// heap allocation in the common (non-recursive) case.
    call_arg_buf: Vec<ExpandedCallArg>,
    /// Reusable positional-args buffer for the builtin bound-method dispatch
    /// path — avoids a per-call heap allocation on the hot path (issue #276).
    /// Pattern: `std::mem::take`, clear, fill, use (borrow or drain), then
    /// restore so subsequent calls reuse the grown capacity.
    bound_method_pos_buf: Vec<Value>,
    /// Lazily allocated frame-object caches parallel to `vm_frame_views` for
    /// non-generator activations that have actually been introspected. The
    /// vector ends at its highest materialized slot; generator activations own
    /// their persistent cache in `GeneratorFrame` instead and never add a slot.
    /// The extra box intentionally keeps this cold field to one word.
    #[allow(clippy::box_collection)]
    pub(crate) vm_frame_caches: Option<Box<Vec<Option<Box<VmFrameCache>>>>>,
    /// Decimal integer string-conversion limit configured through
    /// `sys.set_int_max_str_digits` (0 means unlimited).
    ///
    /// The core value layer consumes this through a scoped TLS adapter only
    /// while this interpreter is executing. Keeping the authoritative value
    /// here prevents independent roots on one host thread from leaking policy.
    int_max_str_digits: usize,
    /// Maximum Python call depth for this interpreter.
    ///
    /// The active depth remains thread-local because nested Interpreter calls
    /// share one host stack. The configurable limit is interpreter-owned so
    /// independent roots on the same thread cannot change one another's
    /// `sys.setrecursionlimit` setting.
    recursion_limit: usize,
    /// Boxed cold interpreter state: memo/comparison maps, `invoke_arg_buf`,
    /// class-only `env_pool`, script/import caches, and diagnostic tables (#3162).
    pub(crate) cold: Box<InterpreterColdState>,
    /// Set by a bare `raise` / implicit re-raise (`RaiseReRaise`) and consumed
    /// by the next catch site (issue #2367).  When set, the catch rebuilds the
    /// traceback from the captured unwind frames rather than *prepending* onto
    /// the exception's carried chain — bare re-raise keeps the original chain's
    /// head line, which pyrust's prepend path would otherwise double-count.
    /// An explicit `raise e` / `raise e.with_traceback(...)` clears it, so the
    /// prepend path (issue #2367's actual scope) runs for those.
    pub(crate) reraise_is_bare: bool,
    /// Compact hot-loop bitmask for active VM hooks (`VM_HOOK_TRACE`,
    /// `VM_HOOK_PROFILE`, `VM_HOOK_SAFEPOINT`, ...). Packed into existing struct
    /// padding next to `reraise_is_bare` so `size_of::<Interpreter>()` stays
    /// unchanged; normal execution with all hooks disabled pays one byte test.
    pub(crate) vm_hooks_flags: u8,
    /// Inline mirror of `cold.feature_states.has_audit_hooks()` packed into
    /// existing struct padding next to `vm_hooks_flags` so hot VM paths check
    /// one byte without dereferencing `self.cold`.
    pub(crate) audit_hooks_active: bool,
}

/// Per-interpreter mutable state backing `sys` runtime getters/setters and
/// hooks (issue #2970).
#[derive(Debug)]
pub(crate) struct SysRuntimeState {
    pub(crate) switch_interval: f64,
    pub(crate) coroutine_origin_tracking_depth: usize,
    /// Per-thread `sys.setprofile` callbacks keyed by `current_os_thread_ident()`.
    pub(crate) profile_funcs: HashMap<i64, Value>,
    /// Per-thread `sys.settrace` callbacks keyed by `current_os_thread_ident()`.
    pub(crate) trace_funcs: HashMap<i64, Value>,
    /// Per-thread re-entrancy guard: threads currently executing inside a trace,
    /// profile, or `sys.monitoring` callback (matching CPython's `tstate->tracing`).
    pub(crate) tracing_threads: Vec<i64>,
    pub(crate) asyncgen_firstiter: Value,
    pub(crate) asyncgen_finalizer: Value,
    pub(crate) audit_hooks: Vec<Value>,
    /// Whether the Linux `perf` stack profiler trampoline is active (issue #3954).
    #[cfg(target_os = "linux")]
    pub(crate) stack_trampoline_active: bool,
    /// Shared `-X importtime` / `PYTHONPROFILEIMPORTTIME` profiling state (issue #3955).
    pub(crate) import_time_header_printed: bool,
    pub(crate) import_time_level: usize,
    pub(crate) import_time_accumulated_us: u64,
    /// CPython's startup `sys.meta_path` finders (`BuiltinImporter`,
    /// `FrozenImporter`, `PathFinder`) once they have been installed on first
    /// observation (issue #4048).  The import statement resolves these
    /// natively instead of calling their `find_spec`.
    pub(crate) default_meta_path: Vec<Value>,
    /// Set when installing `default_meta_path` has started, so a re-entrant
    /// observation of `sys.meta_path` does not install it twice.
    pub(crate) default_meta_path_requested: bool,
}

impl Default for SysRuntimeState {
    fn default() -> Self {
        Self {
            switch_interval: 0.005,
            coroutine_origin_tracking_depth: 0,
            profile_funcs: HashMap::new(),
            trace_funcs: HashMap::new(),
            tracing_threads: Vec::new(),
            asyncgen_firstiter: Value::none(),
            asyncgen_finalizer: Value::none(),
            audit_hooks: Vec::new(),
            #[cfg(target_os = "linux")]
            stack_trampoline_active: false,
            import_time_header_printed: false,
            import_time_level: 0,
            import_time_accumulated_us: 0,
            default_meta_path: Vec::new(),
            default_meta_path_requested: false,
        }
    }
}

impl SysRuntimeState {
    #[inline]
    pub(crate) fn profile_func_for(&self, tid: i64) -> Value {
        self.profile_funcs
            .get(&tid)
            .cloned()
            .unwrap_or_else(Value::none)
    }

    #[inline]
    pub(crate) fn has_profile_func(&self, tid: i64) -> bool {
        self.profile_funcs.contains_key(&tid)
    }

    pub(crate) fn set_profile_func(&mut self, tid: i64, func: Value) {
        if func.is_none() {
            self.profile_funcs.remove(&tid);
        } else {
            self.profile_funcs.insert(tid, func);
        }
    }

    pub(crate) fn set_profile_func_all(&mut self, tids: &[i64], func: Value) {
        if func.is_none() {
            for &tid in tids {
                self.profile_funcs.remove(&tid);
            }
        } else {
            for &tid in tids {
                self.profile_funcs.insert(tid, func.clone());
            }
        }
    }

    #[inline]
    pub(crate) fn trace_func_for(&self, tid: i64) -> Value {
        self.trace_funcs
            .get(&tid)
            .cloned()
            .unwrap_or_else(Value::none)
    }

    #[inline]
    pub(crate) fn has_trace_func(&self, tid: i64) -> bool {
        self.trace_funcs.contains_key(&tid)
    }

    pub(crate) fn set_trace_func(&mut self, tid: i64, func: Value) {
        if func.is_none() {
            self.trace_funcs.remove(&tid);
        } else {
            self.trace_funcs.insert(tid, func);
        }
    }

    pub(crate) fn set_trace_func_all(&mut self, tids: &[i64], func: Value) {
        if func.is_none() {
            for &tid in tids {
                self.trace_funcs.remove(&tid);
            }
        } else {
            for &tid in tids {
                self.trace_funcs.insert(tid, func.clone());
            }
        }
    }

    #[inline]
    pub(crate) fn is_tracing_in_progress(&self, tid: i64) -> bool {
        !self.tracing_threads.is_empty() && self.tracing_threads.contains(&tid)
    }

    pub(crate) fn set_tracing_in_progress(&mut self, tid: i64, active: bool) -> bool {
        let prev = self.tracing_threads.contains(&tid);
        if active {
            if !prev {
                self.tracing_threads.push(tid);
            }
        } else if prev {
            self.tracing_threads.retain(|&id| id != tid);
        }
        prev
    }

    pub(crate) fn remove_thread_hooks(&mut self, tid: i64) {
        self.profile_funcs.remove(&tid);
        self.trace_funcs.remove(&tid);
        self.tracing_threads.retain(|&id| id != tid);
    }
}

/// Discriminator for `VmFrameView`: script-level (module-scope) vs.
/// function-level vs. class-body frames.  `globals()` and `locals()` need to
/// tell these apart — `globals()` always wants the script-level view,
/// `locals()` wants whichever is innermost.  `Class` frames expose the
/// in-progress class-body register file so `locals()` inside a class body
/// returns the partially-built attrs dict (issue #487).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameKind {
    Script,
    Function,
    /// Class-body evaluation frame.  The `regs_ptr`/`regs_len` point at the
    /// class body's fastlocal register file; `local_index` maps names to
    /// slots exactly as for `Function` frames.  `nonlocal_names` and `env`
    /// are always `None` (class bodies have no nonlocal semantics).
    Class,
}

/// Metadata for a script / module / `exec` / `eval` VM frame view (#3159).
/// Boxed inside [`FrameOwner::Script`] so hot function and generator frame views
/// stay compact (`size_of::<VmFrameView>() <= 56`).
pub(crate) struct ScriptFrameMeta {
    pub(crate) local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
    /// Root environment for this script frame so namespace-sensitive helpers
    /// distinguish an imported function's globals from the caller's script registers.
    pub(crate) env: EnvRef,
    /// Compiled `FnCode` for this script / `exec` / `eval` frame (also carries
    /// `co_filename`, G13 #4049, and backs `dis.Bytecode.from_traceback` /
    /// `dis.distb` on module frames, #4270).
    pub(crate) code: Rc<crate::bytecode::FnCode>,
}

/// Compact ownership tag for [`VmFrameView`] (#3159).
///
/// Replaces redundant `local_index` / `nonlocal_names` / `env` / `is_class_method`
/// / `function` / `gen_frame` fields so pushing a function or generator view does
/// zero extra `Rc::clone`s beyond its single owner handle (zero `Rc::clone`s at
/// all for generators and owned-`Rc` trampolined calls).
pub(crate) enum FrameOwner {
    /// Ordinary or trampolined Python function frame (not a direct class method).
    Function(Rc<UserFunction>),
    /// Direct class-body method frame (`FnCode::is_class_method == true`).
    ClassMethod(Rc<UserFunction>),
    /// Active generator, coroutine, or async-generator frame.
    ///
    /// # Soundness
    ///
    /// The `GeneratorFrame` is heap-stable for the lifetime of this view.  At
    /// both push sites it lives behind a stable address — the trampoline's
    /// `Box<GeneratorFrame>` (held in `GenDriveFrame::gframe`) or a
    /// `&mut GeneratorFrame` borrowed for the whole duration of
    /// `resume_generator_with_exc` — and the view is popped before that box /
    /// borrow can be used again. While the dispatch loop is running, cold-path
    /// consumers reconstruct shared references only; they never reconstruct a
    /// raw-derived mutable reference. The frame cache alone uses interior
    /// mutability, with each `RefCell` borrow confined to one cold helper call.
    Generator(std::ptr::NonNull<GeneratorFrame>),
    /// Module / script / `exec` / `eval` frame.
    Script(Box<ScriptFrameMeta>),
    /// Class-body evaluation frame.
    Class(Rc<HashMap<String, crate::bytecode::Reg>>),
}

/// Resolution result for a frame's leading positional parameter (`self`/`cls`)
/// during zero-argument `super()`.
pub(crate) enum ZeroArgSuperFirstArg {
    Found(Value),
    NoArguments,
    Deleted(String),
}

/// Snapshot of a VM frame's register file and owner metadata, used by
/// `globals()` / `locals()` / `vars()` / `sys._getframe()` / tracebacks to
/// surface names that live in registers rather than `env.values` (issue #389).
pub(crate) struct VmFrameView {
    /// Non-null raw pointer to the active frame's register file.  Valid only
    /// while the corresponding `run_bytecode` invocation is on the call stack
    /// — `Interpreter::vm_frame_views` is pushed/popped in lock-step with
    /// that lifetime by the caller.
    ///
    /// # Soundness (issue #547, fixed in PR #646)
    ///
    /// The key property: **no `&mut [Value]` covering this allocation is live
    /// while any code that dereferences `regs_ptr` is executing.**
    ///
    /// This is guaranteed by the dispatch-loop API change in PR #646: every
    /// `run_bytecode*` function now accepts `RegSlice` (raw pointer + len)
    /// instead of `&mut [Value]`.  `RegSlice` carries no LLVM `noalias`
    /// annotation, so dereferencing `regs_ptr` in any helper while the
    /// dispatch loop is blocked inside `call_function_expanded` is not aliasing
    /// UB — both accesses go through raw pointers.
    pub(crate) regs_ptr: std::ptr::NonNull<Value>,
    pub(crate) regs_len: usize,
    /// Borrowed slice of this frame's indexed [`CellSlot`](pyrust_core::CellSlot)s
    /// (empty for Script frames and cell-free functions). Valid for the
    /// lifetime of this `VmFrameView` (popped before the backing `CellsBuf` /
    /// `UserFunction::closure_cells` / `GeneratorFrame::cells` is dropped).
    pub(crate) cells: CellSlice,
    /// Compact frame owner holding the frame's kind and metadata (#3159).
    pub(crate) owner: FrameOwner,
}

impl VmFrameView {
    #[inline(always)]
    pub(crate) fn function_frame(
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        cells: CellSlice,
        function: Rc<UserFunction>,
        is_class_method: bool,
    ) -> Self {
        let owner = if is_class_method {
            FrameOwner::ClassMethod(function)
        } else {
            FrameOwner::Function(function)
        };
        Self {
            regs_ptr,
            regs_len,
            cells,
            owner,
        }
    }

    #[inline(always)]
    pub(crate) fn generator_frame(
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        cells: CellSlice,
        gen_frame: std::ptr::NonNull<GeneratorFrame>,
    ) -> Self {
        Self {
            regs_ptr,
            regs_len,
            cells,
            owner: FrameOwner::Generator(gen_frame),
        }
    }

    #[inline]
    pub(crate) fn script_frame(
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        env: EnvRef,
        code: Rc<crate::bytecode::FnCode>,
    ) -> Self {
        Self {
            regs_ptr,
            regs_len,
            cells: CellSlice::empty(),
            owner: FrameOwner::Script(Box::new(ScriptFrameMeta {
                local_index,
                env,
                code,
            })),
        }
    }

    #[inline]
    pub(crate) fn class_frame(
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        cells: CellSlice,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
    ) -> Self {
        Self {
            regs_ptr,
            regs_len,
            cells,
            owner: FrameOwner::Class(local_index),
        }
    }

    #[inline]
    pub(crate) fn kind(&self) -> FrameKind {
        match &self.owner {
            FrameOwner::Function(_) | FrameOwner::ClassMethod(_) | FrameOwner::Generator(_) => {
                FrameKind::Function
            }
            FrameOwner::Script(_) => FrameKind::Script,
            FrameOwner::Class(_) => FrameKind::Class,
        }
    }

    #[inline]
    pub(crate) fn function(&self) -> Option<&Rc<UserFunction>> {
        match &self.owner {
            FrameOwner::Function(f) | FrameOwner::ClassMethod(f) => Some(f),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn gen_frame(&self) -> Option<std::ptr::NonNull<GeneratorFrame>> {
        match self.owner {
            FrameOwner::Generator(ptr) => Some(ptr),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn script_filename(&self) -> Option<&std::sync::Arc<str>> {
        match &self.owner {
            FrameOwner::Script(meta) => Some(&meta.code.filename),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn script_code(&self) -> Option<&Rc<crate::bytecode::FnCode>> {
        match &self.owner {
            FrameOwner::Script(meta) => Some(&meta.code),
            _ => None,
        }
    }

    /// Current value of the frame's first positional parameter (`self` / `cls`),
    /// the object zero-argument `super()` binds to.
    ///
    /// `None` when the function declares no leading positional parameter (the
    /// CPython `co_argcount == 0` test: `*args`, `**kwargs` and keyword-only
    /// parameters do not count), the frame is not a function frame, or the
    /// parameter is currently unbound (`del self`). The value is read from its
    /// register, or from its cell when a nested scope captured the parameter.
    pub(crate) fn first_positional_arg(&self) -> Option<Value> {
        match self.first_positional_arg_status() {
            ZeroArgSuperFirstArg::Found(value) => Some(value),
            ZeroArgSuperFirstArg::NoArguments | ZeroArgSuperFirstArg::Deleted(_) => None,
        }
    }

    /// Distinguish between a frame that has no leading positional parameter
    /// (`super(): no arguments`) and one whose first parameter was deleted
    /// (`super(): arg[0] deleted` / `UnboundLocalError`).
    pub(crate) fn first_positional_arg_status(&self) -> ZeroArgSuperFirstArg {
        let function = match &self.owner {
            FrameOwner::Function(f) | FrameOwner::ClassMethod(f) => f,
            FrameOwner::Generator(ptr) => {
                // SAFETY: `ptr` points to the heap-stable `GeneratorFrame`
                // while this view is on `vm_frame_views`.
                &unsafe { ptr.as_ref() }.function
            }
            FrameOwner::Script(_) | FrameOwner::Class(_) => {
                return ZeroArgSuperFirstArg::NoArguments;
            }
        };
        let Some(first) = function.params.first() else {
            return ZeroArgSuperFirstArg::NoArguments;
        };
        if first.is_args || first.is_kwargs || first.is_keyword_only {
            return ZeroArgSuperFirstArg::NoArguments;
        }
        let Some(bind) = function.param_binds.first() else {
            return ZeroArgSuperFirstArg::NoArguments;
        };
        match bind {
            pyrust_core::ParamBind::Reg(reg) => {
                if (*reg as usize) >= self.regs_len {
                    return ZeroArgSuperFirstArg::NoArguments;
                }
                // SAFETY: `regs_ptr` points at the live register file of this
                // frame (the frame is suspended in a call that pushed the view)
                // and `reg < regs_len`; the single-element read does not alias
                // any `&mut [Value]` (PR #646 removed those).
                let value = unsafe { self.regs_ptr.add(*reg as usize).as_ref() }.clone();
                if value.is_unset() {
                    ZeroArgSuperFirstArg::Deleted(first.name.to_string())
                } else {
                    ZeroArgSuperFirstArg::Found(value)
                }
            }
            pyrust_core::ParamBind::Cell(idx) => {
                let Some(slot) = self.cells.as_slice().get(*idx as usize) else {
                    return ZeroArgSuperFirstArg::NoArguments;
                };
                match slot.get() {
                    Some(value) if !value.is_unset() => ZeroArgSuperFirstArg::Found(value),
                    _ => ZeroArgSuperFirstArg::Deleted(first.name.to_string()),
                }
            }
            pyrust_core::ParamBind::None => ZeroArgSuperFirstArg::NoArguments,
        }
    }

    #[inline]
    pub(crate) fn local_index(&self) -> &HashMap<String, crate::bytecode::Reg> {
        match &self.owner {
            FrameOwner::Function(f) | FrameOwner::ClassMethod(f) => &f.local_index,
            FrameOwner::Generator(ptr) => {
                // SAFETY: `ptr` points to the heap-stable `GeneratorFrame`
                // while this view is on `vm_frame_views`.
                &unsafe { ptr.as_ref() }.function.local_index
            }
            FrameOwner::Script(meta) => &meta.local_index,
            FrameOwner::Class(local_index) => local_index,
        }
    }

    #[inline]
    pub(crate) fn nonlocal_names(&self) -> Option<&HashSet<String>> {
        let names = match &self.owner {
            FrameOwner::Function(f) | FrameOwner::ClassMethod(f) => &f.nonlocal_names,
            FrameOwner::Generator(ptr) => {
                // SAFETY: `ptr` points to the heap-stable `GeneratorFrame`
                // while this view is on `vm_frame_views`.
                &unsafe { ptr.as_ref() }.function.nonlocal_names
            }
            FrameOwner::Script(_) | FrameOwner::Class(_) => return None,
        };
        (!names.is_empty()).then_some(names.as_ref())
    }

    #[inline]
    pub(crate) fn env(&self) -> Option<&EnvRef> {
        match &self.owner {
            FrameOwner::Script(meta) => Some(&meta.env),
            _ => None,
        }
    }
}

pub(crate) struct VmFrameCache {
    pub(crate) object: Option<pyrust_core::WeakValueCache>,
    /// Strong handle retaining a live frame object while it carries a local
    /// `f_trace` callback so `f_trace` / `f_trace_lines` survive between lines
    /// even when the trace callback does not store `frame` externally.
    pub(crate) traced_frame: Option<Value>,
    /// Last line number and bytecode PC emitted by `sys.settrace` for this
    /// activation (cold; zero stack footprint in the VM hot loop).
    pub(crate) trace_last_line: u32,
    pub(crate) trace_last_pc: usize,
    /// Weak handle to this activation's function-locals mapping. Retaining
    /// only `frame.f_locals` must make later frame lookups reuse and refresh
    /// that dict without making the activation cache a new owner itself.
    pub(crate) function_locals: Option<std::rc::Weak<RefCell<PyDict>>>,
    /// Strong owner installed when `locals()` or argument-omitted `exec()`
    /// exposes this activation's function-locals mapping. The activation drops
    /// this cold cache on exit; generator activations retain it with the
    /// suspended frame.
    pub(crate) persistent_function_locals: Option<Rc<RefCell<PyDict>>>,
    /// Compiler-owned function-local keys synchronized into the persistent
    /// `f_locals` dict. Mapping-only keys inserted through `f_locals` are not
    /// recorded here and therefore survive later fastlocals refreshes.
    pub(crate) function_local_names: Vec<PyKey>,
    /// Unique per-activation liveness token used by deferred tracebacks to
    /// prove ABA-safely that a catching frame is still live on `vm_frame_views`
    /// when `e.__traceback__` materializes (issue #3029).
    pub(crate) live_token: Rc<()>,
    /// The still-empty cell through which this activation hands its locals to
    /// the deferred tracebacks of exceptions it caught (issue #3426). The
    /// activation keeps one cell and lends it to every such traceback, so a
    /// traceback is waiting exactly while the cell has another owner; once
    /// filled it is dropped from here and the next catch starts a new one.
    pub(crate) pending_catch_locals: Option<Rc<PendingCatchLocals>>,
    /// The deferred-traceback placeholder this activation last handed to an
    /// exception it caught (issue #3426). Once that exception is gone the
    /// activation is the placeholder's only owner and the next catch reuses
    /// the object instead of allocating another one. Only a placeholder that
    /// retains no carried traceback and no locals mapping is ever parked
    /// here. One that also lists the frames its exception unwound through
    /// (issue #3828) is parked only while the handler that caught that
    /// exception runs: see [`Self::spare_lists_frames`].
    pub(crate) spare_deferred_traceback: Option<Value>,
    /// Typed access to the state of [`Self::spare_deferred_traceback`], so a
    /// catch that reuses the parked placeholder skips decoding the value and
    /// downcasting its state (issue #4099). It holds no reference count and is
    /// set and cleared together with the placeholder.
    pub(crate) spare_deferred_traceback_state: Option<introspection::ParkedTracebackHandle>,
    /// Set while [`Self::spare_deferred_traceback`] may list unwound frames
    /// (issue #3828). Those frames can hold the callees' locals, so the
    /// handler's `END_EXCEPT` drops them, or stops parking the placeholder
    /// while an exception still uses it, before the activation goes on.
    pub(crate) spare_lists_frames: std::cell::Cell<bool>,
    /// `sys.monitoring` step state of this activation (issue #3859); only
    /// allocated while instruction-level monitoring events are enabled.
    pub(crate) monitor: Option<Box<MonitorFrameState>>,
}

/// Per-activation `sys.monitoring` (PEP 669) state the cold step hook keeps
/// to derive `LINE`, `BRANCH`, `JUMP`, `C_RETURN` / `C_RAISE` and
/// `STOP_ITERATION` events from the sequence of executed instructions
/// (issue #3859). Lives in the activation's [`VmFrameCache`], so it dies with
/// a function frame; a generator resets it each time it is resumed.
#[derive(Default)]
pub(crate) struct MonitorFrameState {
    /// Address of the `FnCode` this state tracks (`0`: not set up yet).
    pub(crate) fncode: usize,
    /// The last instruction the step hook saw in this activation.
    pub(crate) last_pc: Option<u32>,
    /// `last_pc` raised (or propagated) an exception: the next step is its
    /// handler, not the control flow of `last_pc`.
    pub(crate) last_pc_raised: bool,
    /// The source line of the last instruction that had one (`0`: none).
    pub(crate) last_line: u32,
    /// The next instruction with a line reports it even when unchanged: the
    /// activation just started or resumed (CPython's `RESUME`).
    pub(crate) line_due: bool,
    /// A call to a non-Python callable whose `C_RETURN` / `C_RAISE` is due:
    /// `(offset pc, callable, arg0)`.
    pub(crate) pending_call: Option<(u32, Value, Value)>,
    /// What the `for` loop stepped by the last executed `ForIter*` iterates
    /// over: a plain generator.
    pub(crate) iterating_generator: bool,
    /// The `yield from` / `await` at `last_pc` delegates to a generator or
    /// coroutine, whose completion is a `STOP_ITERATION` event.
    pub(crate) delegates_to_generator: bool,
    /// The code object events of this activation report.
    pub(crate) code_value: Option<Value>,
    /// Identity the tools' local event sets are looked up by (the reported
    /// code's `FnCode` address).
    pub(crate) code_id: i64,
    /// PEP 709: this is an inlined comprehension, so its events are reported
    /// against the enclosing code (`code_value` / `code_id`) at the offset of
    /// the instruction that runs it.
    pub(crate) report_pc: Option<u32>,
}

/// The `f_locals` mapping a catching function frame owes to deferred
/// tracebacks that have not been materialised yet (issue #3426).
///
/// Catching an exception used to snapshot every local of the catching frame
/// into a dict, even though the mapping is read only when the exception
/// outlives that frame *and* its traceback is inspected afterwards. The
/// tracebacks now share this cell instead; the activation fills it the next
/// time its fast locals are synchronised, which is at the latest when the
/// frame exits or suspends. A cell no traceback holds any more is never
/// filled.
pub(crate) type PendingCatchLocals = std::cell::OnceCell<Value>;

/// Thin wrapper around `iter_values` matching pyrust-core's `IterValuesFn`
/// signature (`&Value -> Result<Vec<Value>>`).  Installed at interpreter
/// startup so `pyrust-builtins` iterator helpers can drain arbitrary
/// sources without depending on this crate.
fn iter_values_for_registry(value: &Value) -> Result<Vec<Value>> {
    iter_values(value)
}

/// Thin wrapper around `helpers::compare_values` matching pyrust-core's
/// `CompareValuesFn` signature (`(&Value, &Value) -> Result<Ordering>`).
/// Installed at interpreter startup so `pyrust-builtins` sort helpers
/// (`list.sort`, `sort_with_precomputed_keys`) can route through the
/// same canonical comparison the `<` / `>` operators use — covering
/// BigInt, nested List, etc.  See issue #428.
fn compare_values_for_registry(a: &Value, b: &Value) -> Result<std::cmp::Ordering> {
    compare_values(a, b)
}

/// RAII guard marking the current thread as "tracing in progress" so trace,
/// profile and monitoring callbacks are not dispatched while it is alive.
/// The previous flag is restored on drop; callers re-sync the VM hook flags.
struct TracingSuspension {
    features: Rc<SharedFeatureStates>,
    tid: i64,
    previous: bool,
}

impl TracingSuspension {
    fn enter(interp: &mut Interpreter) -> Self {
        let features = Rc::clone(&interp.cold.feature_states);
        let tid = current_os_thread_ident();
        let previous = features.sys_mut().set_tracing_in_progress(tid, true);
        interp.sync_vm_hooks_flags();
        Self {
            features,
            tid,
            previous,
        }
    }
}

impl Drop for TracingSuspension {
    fn drop(&mut self) {
        self.features
            .sys_mut()
            .set_tracing_in_progress(self.tid, self.previous);
    }
}

impl Interpreter {
    /// Lazily-initialized optional feature states shared across this Python
    /// interpreter's import children and threads (issue #3296).
    #[inline(always)]
    pub(crate) fn features(&self) -> &SharedFeatureStates {
        &self.cold.feature_states
    }

    /// Fast single-byte check for whether any PEP 578 audit hook is installed.
    #[inline(always)]
    pub(crate) fn has_audit_hooks(&self) -> bool {
        self.cold.feature_states.has_audit_hooks()
    }

    /// Notify all registered `sys.addaudithook` callbacks of an audit event.
    /// Zero overhead when no audit hooks are registered.
    #[inline(always)]
    pub(crate) fn emit_audit_event(&mut self, event: &str, event_args: &[Value]) -> Result<()> {
        if !self.has_audit_hooks() {
            return Ok(());
        }
        self.emit_audit_event_slow(event, event_args)
    }

    /// Lazily build audit event arguments and notify registered hooks ONLY when
    /// at least one audit hook is installed. When no hooks are installed,
    /// `build_args` is never called and zero `Value`s or tuples are constructed.
    #[inline(always)]
    pub(crate) fn emit_audit_event_with<const N: usize>(
        &mut self,
        event: &str,
        build_args: impl FnOnce(&mut Self) -> Result<[Value; N]>,
    ) -> Result<()> {
        if !self.has_audit_hooks() {
            return Ok(());
        }
        let args = build_args(self)?;
        self.emit_audit_event_slow(event, &args)
    }

    /// Out-of-line slow path for dispatching a PEP 578 audit event to all
    /// registered hooks.
    #[cold]
    #[inline(never)]
    pub(crate) fn emit_audit_event_slow(
        &mut self,
        event: &str,
        event_args: &[Value],
    ) -> Result<()> {
        let hooks: Vec<Value> = self.features().sys_with(|state| state.audit_hooks.clone());
        if hooks.is_empty() {
            return Ok(());
        }
        let call_args = [
            ExpandedCallArg {
                name: None,
                value: Value::string(event),
            },
            ExpandedCallArg {
                name: None,
                value: Value::tuple(event_args.to_vec()),
            },
        ];
        self.run_audit_hooks(hooks, &call_args)
    }

    /// Run registered Python audit hooks with `sys.settrace` / `sys.setprofile`
    /// (and `sys.monitoring`) callbacks suspended, as CPython's `sys_audit_tstate`
    /// does by entering tracing around hook calls. The suspension is lifted by an
    /// RAII guard, so it is restored even when a hook raises (G25, #4049).
    pub(crate) fn run_audit_hooks(
        &mut self,
        hooks: Vec<Value>,
        call_args: &[ExpandedCallArg],
    ) -> Result<()> {
        let suspension = TracingSuspension::enter(self);
        let mut result = Ok(());
        for hook in hooks {
            if let Err(err) = self.call_function_expanded(hook, call_args) {
                result = Err(err);
                break;
            }
        }
        drop(suspension);
        self.sync_vm_hooks_flags();
        result
    }

    pub(crate) fn new_worker(
        env: EnvRef,
        int_max_str_digits: usize,
        recursion_limit: usize,
        cold: Box<InterpreterColdState>,
    ) -> Self {
        let audit_hooks_active = cold.feature_states.has_audit_hooks();
        Self {
            env,
            active_exception: None,
            handled_exc_stack: Vec::new(),
            exc_saved_active: Vec::new(),
            vm_frame_views: Vec::new(),
            tramp_arena: Vec::new(),
            tramp_stack: Vec::new(),
            gen_drive_stack: Vec::new(),
            call_arg_buf: Vec::new(),
            bound_method_pos_buf: Vec::new(),
            vm_frame_caches: None,
            int_max_str_digits,
            recursion_limit,
            cold,
            reraise_is_bare: false,
            vm_hooks_flags: 0,
            audit_hooks_active,
        }
    }
}

impl Drop for Interpreter {
    fn drop(&mut self) {
        if self.cold.is_gil_root && self.cold.gil_state.is_multi_threaded() {
            self.shutdown_threads();
        }
    }
}

impl Default for Interpreter {
    fn default() -> Self {
        pyrust_builtins::install();
        pyrust_builtins::bytes::install_unicode_name_lookup(
            crate::builtin_modules::unicodedata::unicode15_lookup,
        );
        pyrust_core::install_builtin_callable_presentation_provider(builtin_callable_presentation);
        pyrust_core::install_iter_values(iter_values_for_registry);
        pyrust_core::install_compare_values(compare_values_for_registry);
        pyrust_core::install_generator_gc_hooks(generator_state_gc_hooks());
        let env = Environment::new(None);
        // Exception classes are not inserted into the module env at startup.
        // `LoadGlobal` falls through to the `builtins` provider, whose class
        // slots are deferred attributes resolved via `lookup_exc_class` on
        // first use.  `ExcClasses` is also lazy — the class hierarchy is built
        // from `EXC_CLASS_CACHE` on the first raise.
        // Scripts that never raise or name-check exceptions pay zero class-build cost.
        Self {
            env,
            active_exception: None,
            handled_exc_stack: Vec::new(),
            exc_saved_active: Vec::new(),
            vm_frame_views: Vec::new(),
            tramp_arena: Vec::new(),
            tramp_stack: Vec::new(),
            gen_drive_stack: Vec::new(),
            call_arg_buf: Vec::new(),
            bound_method_pos_buf: Vec::new(),
            vm_frame_caches: None,
            int_max_str_digits: pyrust_core::INT_MAX_STR_DIGITS_DEFAULT,
            recursion_limit: DEFAULT_RECURSION_LIMIT,
            cold: Box::default(),
            reraise_is_bare: false,
            vm_hooks_flags: 0,
            audit_hooks_active: false,
        }
    }
}

/// A raw-pointer view of a VM frame's register file, used by the dispatch loop
/// in place of `&mut [Value]` to eliminate the LLVM `noalias` UB described in
/// issues #547 and #648 and the Copilot review on PR #646.
///
/// # Why not `&mut [Value]`?
///
/// `&mut [Value]` carries LLVM's `noalias` attribute: the compiler may assume
/// no other pointer aliases the same allocation while that reference is live.
/// The invariant is violated when `VmFrameView` stores a `NonNull<Value>` into
/// the same allocation and the `globals()`/`locals()` helpers or
/// `StoreGlobal`/`DeleteGlobal` dereference it while the dispatch loop holds
/// `&mut [Value]` on the call stack.  `RegSlice` (raw pointer + len) replaces
/// `&mut [Value]` in every dispatch-loop signature. The raw pointer itself
/// carries no reference aliasing promise, so a `VmFrameView` may retain it
/// while the loop runs. References reconstructed from either pointer still
/// obey Rust's ordinary rules: a shared slot reference must end before that
/// slot is mutated, and an exclusive slot reference must not overlap any other
/// reference to the slot.
///
/// # Invariants the caller must uphold
///
/// - `ptr` is non-null, correctly aligned, and valid for `len` consecutive
///   `Value` reads/writes for the duration of the dispatch-loop call.
/// - No `&mut [Value]` covering the same allocation is held live (on the call
///   stack or otherwise) while the dispatch loop runs.
/// - A shared reference reconstructed by `Deref` or `Index` is not held across
///   a re-entrant operation that can mutate the same register allocation
///   through a `VmFrameView`.
/// - No two mutable references to the same slot obtained through `IndexMut`
///   are alive simultaneously (trivially satisfied by normal borrow rules on
///   the returned `&mut Value`).
///
/// These invariants hold at every call site:
/// - `calls`: the `RegsBuf` local is alive, not borrowed as `&mut [Value]`,
///   and the dispatch loop owns the only path to the allocation.
/// - `program_execution`: same pattern; `RegsBuf` is only accessed through
///   `regs[i]`
///   after `run_bytecode` returns (no concurrent access).
/// - `execution` generator resumes: `GeneratorFrame::regs` is on the heap
///   (stable address across yields) and is not borrowed as `&mut [Value]`.
pub(crate) struct RegSlice {
    ptr: *mut Value,
    len: usize,
}

// SAFETY: The interpreter is single-threaded (uses `Rc`, `RefCell`, and
// `thread_local!` throughout).  `RegSlice` is never moved across threads.
// `*mut Value` is not `Send`/`Sync` by default; we do not implement those
// traits, keeping `RegSlice` confined to its originating thread.

impl RegSlice {
    /// Construct a `RegSlice` from a raw pointer and length.
    ///
    /// # Safety
    ///
    /// `ptr` must be non-null, aligned, and valid for `len` `Value` slots for
    /// at least as long as the returned `RegSlice` is in use.  No `&mut [Value]`
    /// covering the same allocation may be alive concurrently.
    #[inline]
    pub(crate) unsafe fn from_raw(ptr: *mut Value, len: usize) -> Self {
        debug_assert!(!ptr.is_null());
        RegSlice { ptr, len }
    }

    /// Number of register slots.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(crate) fn non_null_ptr(&self) -> std::ptr::NonNull<Value> {
        // SAFETY: non-nullness is a construction invariant of `RegSlice`.
        unsafe { std::ptr::NonNull::new_unchecked(self.ptr) }
    }
}

/// Read-only view via `Deref` — reconstructs `&[Value]` from the raw pointer.
///
/// A raw `VmFrameView` pointer may coexist with this slice, but it must not be
/// used to mutate any covered slot until the returned shared reference is no
/// longer live.
impl std::ops::Deref for RegSlice {
    type Target = [Value];
    #[inline]
    fn deref(&self) -> &[Value] {
        // SAFETY: ptr/len satisfy the struct invariant. Callers must uphold the
        // reference-lifetime rule documented above before mutating through an
        // aliasing raw frame-view pointer.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

/// Indexed read: `regs[i]` — shared reference to slot `i`.
impl std::ops::Index<usize> for RegSlice {
    type Output = Value;
    #[inline]
    fn index(&self, i: usize) -> &Value {
        assert!(i < self.len, "RegSlice: index {i} >= len {}", self.len);
        // SAFETY: i < len, ptr is valid.
        unsafe { &*self.ptr.add(i) }
    }
}

/// Per-frame indexed cell-slot storage backing the VM (issues #452 / #2348).
/// Inline for 0–4 cells (zero heap allocation for virtually all closures).
pub(crate) type CellsBuf = smallvec::SmallVec<[pyrust_core::CellSlot; 4]>;

/// Non-owning slice view of a frame's [`CellSlot`](pyrust_core::CellSlot) array.
///
/// Mirrors [`RegSlice`]: allows the VM dispatch loop, `VmFrameView`,
/// `TrampFrame`, and `GenDriveFrame` to pass the active frame's cell slice
/// without lifetime gymnastics or cloning `SmallVec`s on every call/yield.
#[derive(Clone, Copy)]
pub(crate) struct CellSlice {
    ptr: *const pyrust_core::CellSlot,
    len: usize,
}

impl CellSlice {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Self {
            ptr: std::ptr::NonNull::dangling().as_ptr(),
            len: 0,
        }
    }

    #[inline]
    pub(crate) fn from_slice(slice: &[pyrust_core::CellSlot]) -> Self {
        Self {
            ptr: slice.as_ptr(),
            len: slice.len(),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[pyrust_core::CellSlot] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: caller upholds backing lifetime while this CellSlice is live.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

/// Allocate a function frame's cell array: fresh empty `CellSlot`s for
/// `0..code.own_cell_count`, followed by clones of `closure_cells`.
#[inline]
pub(crate) fn allocate_frame_cells(
    code: &crate::bytecode::FnCode,
    closure_cells: &[pyrust_core::CellSlot],
) -> CellsBuf {
    let total = code.cell_slots.len();
    if total == 0 {
        return CellsBuf::new();
    }
    let own = code.own_cell_count as usize;
    let mut cells = CellsBuf::with_capacity(total);
    for _ in 0..own {
        cells.push(pyrust_core::CellSlot::new_empty());
    }
    cells.extend(closure_cells.iter().cloned());
    cells
}

/// Indexed write: `regs[i] = val` — exclusive reference to slot `i`.
/// The returned `&mut Value` is scoped to the surrounding expression and does
/// not alias any simultaneously-held reference.
impl std::ops::IndexMut<usize> for RegSlice {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut Value {
        assert!(i < self.len, "RegSlice: index_mut {i} >= len {}", self.len);
        // SAFETY: i < len, ptr is valid; the &mut lifetime is bounded by &mut self,
        // preventing it from outliving the RegSlice or aliasing another &mut.
        unsafe { &mut *self.ptr.add(i) }
    }
}

// ─── Code object (result of compile()) ───────────────────────────────────────
//
// pyrust represents `compile()` results as `BuiltinObject` values whose state
// holds a `CodeState`.  `exec()` and `eval()` detect these by the type name
// `"code"` and extract the precompiled `FnCode` and mode.  This avoids adding
// a new `ValueKind` variant to `pyrust-core`.

/// The modes in which compiled code can be run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeMode {
    /// Run as a sequence of statements; return `None`.
    Exec,
    /// Run as a single expression; return the expression's value.
    Eval,
    /// Run as a single interactive statement; expression results pass through
    /// `sys.displayhook`, returning `None`.
    Single,
}

/// Execution metadata attached to a `compile()`-created `code` object.
pub(crate) struct CodeState {
    pub(crate) code: Rc<FnCode>,
    pub(crate) mode: CodeMode,
    /// Local-index table used when compiling/running the code.
    pub(crate) local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
    /// The parsed program `compile()` built `code` from, for the name-mode
    /// rebuild a non-dict `locals` mapping needs (issue #3897).
    pub(crate) name_mode: Option<Rc<NameModeProgram>>,
    /// What `compile()` built `code` from, so `marshal` can rebuild it in
    /// another process (#4345).  `None` once `code.replace()` changed it.
    pub(crate) origin: Option<Rc<compile_origin::CompileOrigin>>,
}

/// Construct a unified `code` object (`pyrust_builtins::code::CODE_OPS`)
/// wrapping a compiled [`FnCode`], so `compile()` results and `func.__code__`
/// share identical type, attributes, and methods (`co_lines`, `co_positions`,
/// `replace`, `dis`, etc.), with explicit `co_flags` bits (e.g.
/// `CO_FUTURE_ANNOTATIONS`, `CO_COROUTINE`).
pub(crate) fn value_code_object_with_flags(
    code: Rc<FnCode>,
    mode: CodeMode,
    local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
    extra_flags: i64,
    name_mode: Option<Rc<NameModeProgram>>,
    origin: Option<Rc<compile_origin::CompileOrigin>>,
) -> Value {
    let firstlineno = if code.first_lineno != 0 {
        code.first_lineno as i64
    } else {
        1
    };
    let (lines, positions) = build_code_lines_and_positions(&code, firstlineno);
    let linetable = pyrust_builtins::code::encode_linetable(&lines, firstlineno);
    let mut flags = extra_flags;
    if code.is_coroutine && !code.is_generator {
        flags |= pyrust_builtins::code::CO_COROUTINE;
    }
    let freevars: Vec<Value> = code
        .free_var_slots()
        .iter()
        .map(|slot| Value::string(slot.name.as_str()))
        .collect();
    let cellvars: Vec<Value> = code
        .own_cell_slots()
        .iter()
        .map(|slot| Value::string(slot.name.as_str()))
        .collect();
    let names: Vec<Value> = code
        .names
        .iter()
        .map(|sym| Value::string(sym.as_str()))
        .collect();
    let meta: Rc<dyn std::any::Any> = Rc::new(CodeState {
        code: Rc::clone(&code),
        mode,
        local_index,
        name_mode,
        origin,
    });
    let code_bytes = register_pyrust_co_code(&code, None, Some(&meta));
    pyrust_builtins::code::install_raw_code_body_eq(fncode_body_eq);
    pyrust_builtins::code::CodeBuild {
        name: code.qualname.to_string(),
        qualname: code.qualname.to_string(),
        argcount: 0,
        posonlyargcount: 0,
        kwonlyargcount: 0,
        nlocals: 0,
        stacksize: code.num_regs as i64,
        varnames: Vec::new(),
        flags,
        filename: code.filename.to_string(),
        firstlineno,
        consts: crate::bytecode::python_visible_consts(&code.consts)
            .cloned()
            .collect(),
        names,
        freevars,
        cellvars,
        code_bytes,
        linetable,
        exceptiontable: Vec::new(),
        lines,
        positions,
        raw_code: Some(Rc::clone(&code) as Rc<dyn std::any::Any>),
        exec_meta: Some(meta),
    }
    .build()
}

/// If `value` is a `compile()`-created code object, call `f` with its
/// `CodeState` and return the result.
pub(crate) fn with_code_state<R>(value: &Value, f: impl FnOnce(&CodeState) -> R) -> Option<R> {
    pyrust_builtins::code::with_exec_meta(value, |meta| meta.downcast_ref::<CodeState>().map(f))
        .flatten()
}

thread_local! {
    static SYNTAX_WARNINGS_MUTED: Cell<bool> = const { Cell::new(false) };
}

/// While alive, compile-time `SyntaxWarning`s are dropped (restores the prior
/// state on drop, so an error exit cannot leave them muted).
pub(crate) struct MuteSyntaxWarnings(bool);

impl MuteSyntaxWarnings {
    pub(crate) fn new() -> Self {
        Self(SYNTAX_WARNINGS_MUTED.replace(true))
    }
}

impl Drop for MuteSyntaxWarnings {
    fn drop(&mut self) {
        SYNTAX_WARNINGS_MUTED.set(self.0);
    }
}

/// Forward a compile-time `SyntaxWarning` to the `warnings` module.
pub(crate) fn emit_syntax_warning_via_module(
    interp: &mut Interpreter,
    msg: &str,
    filename: &str,
    lineno: i64,
) -> Result<()> {
    if SYNTAX_WARNINGS_MUTED.get() {
        return Ok(());
    }
    crate::builtin_modules::warnings::emit_syntax_warning(interp, msg, filename, lineno)
}

/// Forward a `-b` / `-bb` `BytesWarning` to the `warnings` module.
pub(crate) fn emit_bytes_warning_via_module(interp: &mut Interpreter, msg: &str) -> Result<()> {
    crate::builtin_modules::warnings::emit_bytes_warning(interp, msg)
}

/// Enable `faulthandler` at CLI startup (`-X faulthandler` / `PYTHONFAULTHANDLER`).
pub(crate) fn enable_faulthandler_at_startup(interp: &mut Interpreter) {
    crate::builtin_modules::faulthandler::enable_default(interp);
}

/// Start `tracemalloc` at CLI startup (`-X tracemalloc[=N]` / `PYTHONTRACEMALLOC`).
pub(crate) fn start_tracemalloc_at_startup(interp: &mut Interpreter, nframe: i64) -> Result<()> {
    crate::builtin_modules::_tracemalloc::start_tracing(interp, nframe)
}

include!("interpreter/runtime.rs");

include!("interpreter/helpers.rs");

pub(crate) mod builtin_args;
pub(crate) mod compile_origin;

include!("interpreter/tests.rs");
