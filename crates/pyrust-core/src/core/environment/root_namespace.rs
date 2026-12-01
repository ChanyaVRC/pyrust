// Thread-local justification:
// (a) Why `thread_local!`: Tracks `!Send` `Weak<RootNamespaceState>` owners,
//     `!Send` weak native-module namespace dictionaries, and a non-atomic
//     `Cell<u8>` fast-path gate for escaped namespace dicts on this thread.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread share monotonic namespace ids and an address-keyed weak alias map
//     (no cross-interpreter state bleed); separate threads are fully isolated.
crate::gil_local! {
    /// Stable identities for root/global namespaces on this GIL group.
    /// `u64::MAX` is a saturated, uncacheable sentinel.
    static NEXT_ROOT_NAMESPACE_ID: Cell<u64> = const { Cell::new(1) };
    /// Weak owners of Python-visible namespace dictionaries, keyed by the
    /// identity of their shared `Rc<RefCell<PyDict>>` backing.
    static NAMESPACE_ALIAS_OWNERS: RefCell<HashMap<usize, Vec<Weak<RootNamespaceState>>>> =
        RefCell::new(HashMap::new());
    /// Live namespace dictionaries of native modules (`builtins`, `sys`,
    /// `types.ModuleType` instances, ...) whose `__dict__` escaped to Python
    /// code, each paired with its module's mutation token (#3593). Every
    /// mutation of such a dictionary advances the token at the storage
    /// boundary, so module-backed caches stay enabled instead of saturating.
    /// Only a handful of modules are ever exposed, so a linear scan beats a
    /// hashed lookup here.
    static MODULE_NAMESPACE_ALIASES: RefCell<Vec<ModuleNamespaceAlias>> =
        RefCell::new(Vec::new());
    /// Ordinary dictionaries pay only this branch until a namespace mapping
    /// has actually escaped on the current GIL group. Bit
    /// [`ROOT_NAMESPACE_ALIASES`] tracks root namespace aliases, bit
    /// [`MODULE_NAMESPACE_ALIAS_BIT`] native module namespace aliases.
    static HAS_NAMESPACE_ALIASES: Cell<u8> = const { Cell::new(0) };
}

/// [`HAS_NAMESPACE_ALIASES`] bit: some root namespace dict is aliased.
const ROOT_NAMESPACE_ALIASES: u8 = 1;
/// [`HAS_NAMESPACE_ALIASES`] bit: some native module namespace dict escaped.
const MODULE_NAMESPACE_ALIAS_BIT: u8 = 2;

/// One escaped native-module namespace dictionary (#3593).
///
/// The weak handle pins the dictionary's allocation, so its address cannot be
/// reused by another dictionary while this entry exists: pointer equality is
/// an exact identity test.
struct ModuleNamespaceAlias {
    dict: Weak<RefCell<PyDict>>,
    state: ModuleMutationState,
}

#[inline]
fn set_namespace_alias_bit(bit: u8) {
    HAS_NAMESPACE_ALIASES.with(|active| active.set(active.get() | bit));
}

#[inline]
fn clear_namespace_alias_bit(active: &Cell<u8>, bit: u8) {
    active.set(active.get() & !bit);
}

fn fresh_root_namespace_id() -> u64 {
    NEXT_ROOT_NAMESPACE_ID.with(|next| {
        let id = next.get();
        next.set(id.saturating_add(1));
        id
    })
}

/// Compact two-bit Bloom mask shared by namespace cache-interest sets.
///
/// False positives cause only an extra cold-map synchronization; the two bits
/// ensure that a recorded name can never be missed by a later precomputed
/// module-write mask.
pub fn namespace_name_interest_mask(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in name.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let first = hash & 63;
    let second = hash.rotate_right(29) & 63;
    (1_u64 << first) | (1_u64 << second)
}

#[derive(Debug)]
enum NamespaceGlobalsProvider {
    Normal(Value),
    Explicit {
        globals: Value,
        locals: Option<Value>,
    },
}

#[derive(Debug)]
struct ActiveNamespaceMirror {
    id: u64,
    regs_ptr: NonNull<Value>,
    regs_len: usize,
    local_index: Weak<HashMap<String, u32>>,
    lifetime: Weak<()>,
}

struct LiveNamespaceMirror {
    regs_ptr: NonNull<Value>,
    regs_len: usize,
    local_index: Rc<HashMap<String, u32>>,
    _lifetime: Rc<()>,
}

/// Non-owning, pointer-free description of one live Script fastlocal.
pub struct NamespaceFastLocalCacheSource {
    pub value: Value,
    pub local_index: Weak<HashMap<String, u32>>,
    pub register: u32,
    pub mirror_epoch: u64,
}

/// RAII proof that one Script register file remains alive for namespace-dict
/// mutation synchronization.
///
/// The guard is created immediately before the VM starts and dropped before
/// its register buffer. The root keeps only weak lifetime/layout handles plus a
/// raw pointer, so neither compiled layouts nor register storage are retained
/// after the Script frame ends.
#[derive(Debug)]
pub struct NamespaceMirrorGuard {
    root_namespace: Weak<RootNamespaceState>,
    id: u64,
    _lifetime: Rc<()>,
}

impl Drop for NamespaceMirrorGuard {
    fn drop(&mut self) {
        let Some(root) = self.root_namespace.upgrade() else {
            return;
        };
        let mut active = root.active_mirrors.borrow_mut();
        let old_len = active.len();
        active.retain(|mirror| mirror.id != self.id);
        if active.len() != old_len {
            root.active_mirror_count
                .set(root.active_mirror_count.get().saturating_sub(1));
            root.recompute_sync_fast_check_mask();
            root.fastlocal_mirror_epoch
                .set(root.fastlocal_mirror_epoch.get().saturating_add(1));
        }
    }
}

/// State owned by one root/module namespace and shared by every lexical child.
///
/// A function can outlive the [`Interpreter`](crate::Environment) that created
/// it and can later be invoked through a different interpreter object (imported
/// Python modules do exactly that).  Cache generations and the globals backing
/// therefore belong to the namespace captured by the function, not to whichever
/// interpreter happens to execute it.
#[derive(Debug)]
struct RootNamespaceState {
    id: u64,
    environment_version: Cell<u64>,
    structure_version: Cell<u64>,
    /// Bloom-style interest mask for values that may be held by Environment or
    /// ScriptFastLocal `LoadGlobal` caches in this namespace. Module writes
    /// only need to advance `environment_version` when their precomputed name
    /// mask intersects this root-lifetime set.
    value_cache_interest: Cell<u64>,
    /// Bloom-style interest mask for canonical fallback values that may be
    /// held by a `LoadGlobal` cache in this namespace. A module assignment only
    /// needs to advance `structure_version` when its precomputed name mask
    /// intersects this root-lifetime set. False positives are harmless extra
    /// invalidations; false negatives are impossible because cache
    /// installation registers its mask before publishing the entry.
    fallback_cache_interest: Cell<u64>,
    /// Names that have ever gained a slow EnvValues binding in this root.
    /// Fastlocal writes consult the same Bloom mask and synchronize the map
    /// only on a possible overlap, avoiding a HashMap probe on ordinary module
    /// assignments while preventing stale slow bindings from winning lookup.
    env_binding_interest: Cell<u64>,
    /// Names some `StoreGlobal` cache overwrites in place without advancing a
    /// generation (#3423). A `LoadGlobal` cache for such a name must hold a
    /// slot locator, never the value. The first in-place overwrite of a name
    /// registers its Bloom mask here and then advances the generations once,
    /// which invalidates every value-backed entry filled before; none can be
    /// filled afterwards, so no stale value can be observed. False positives
    /// only select the locator lane for an unrelated name.
    store_slot_interest: Cell<u64>,
    /// Live Script fast-local mirrors for this root. Mutations through any
    /// alias of an exposed namespace dictionary update every matching mirror
    /// at the storage boundary, including mutations performed by a child
    /// Interpreter during an import.
    active_mirrors: RefCell<Vec<ActiveNamespaceMirror>>,
    active_mirror_count: Cell<usize>,
    /// Changes whenever a Script mirror enters or leaves this root. Locator
    /// caches include it so nested or later frames cannot reuse a stale slot.
    fastlocal_mirror_epoch: Cell<u64>,
    next_mirror_id: Cell<u64>,
    /// Dictionary identities registered in the thread-local alias index.
    /// Keeping this reverse index lets `Drop` remove dead roots immediately
    /// instead of leaving every later ordinary dict mutation to probe stale
    /// entries forever.
    alias_identities: RefCell<Vec<usize>>,
    /// Set for an explicit `exec`/`eval` provider: its caller-owned
    /// dictionaries are the whole namespace, and no `LoadGlobal` cache entry
    /// is ever filled or probed for this root.
    cache_disabled: Cell<bool>,
    /// Set once a normal provider's globals mapping has escaped to Python
    /// (`globals()`, `module.__dict__`, `function.__globals__`, ...). From then
    /// on that dictionary is the authoritative namespace and every controlled
    /// write mirrors into it.
    ///
    /// Exposure does not disable the `LoadGlobal` caches (#3425): the mapping
    /// is registered as a namespace alias, so each mutation performed through
    /// any alias reports to this root at the dictionary-storage boundary and
    /// advances the structure generation. A namespace that is only read
    /// through its mapping therefore keeps every cache entry valid.
    globals_exposed: Cell<bool>,
    /// True only while this root itself writes one binding into its exposed
    /// mapping. The resulting storage notification then skips this root: the
    /// owner has already advanced the generations its cache-interest masks
    /// require and updates its own Script mirrors, exactly as it does before
    /// exposure. Other roots aliasing the same dictionary are still notified.
    owner_write: Cell<bool>,
    /// Set, and never cleared, once a dictionary this root registered as a
    /// namespace alias is also registered by another root: an
    /// `exec(code, globals())` namespace sharing a module's globals mapping.
    /// While it is false this root is the only one to notify, so its owner
    /// writes skip the alias-owner lookup altogether.
    alias_shared: Cell<bool>,
    /// Lazily allocated so placeholder environments used by interned builtin
    /// callables do not each pay for an otherwise-unused dictionary.
    globals_provider: RefCell<Option<NamespaceGlobalsProvider>>,
    /// Filesystem modules expose the root globals backing through a separate
    /// `PyModule` object. Controlled module/script writes therefore mirror into
    /// that backing even before Python obtains a `__dict__` alias.
    filesystem_module_backing: Cell<bool>,
    /// Precomputed conservative mask for `Insn::SyncModuleGlobal` (#2924).
    ///
    /// Equal to `u64::MAX` whenever `cache_disabled`, `globals_exposed`,
    /// `filesystem_module_backing`,
    /// `active_mirror_count > 1`, or `has_binding_order` is active; otherwise
    /// the bitwise OR of `fallback_cache_interest`, `value_cache_interest`, and
    /// `env_binding_interest`. When `(mask & name_mask) != name_mask`, a module
    /// fast-local sync is guaranteed to be a no-op.
    sync_fast_check_mask: Cell<u64>,
    /// The filesystem module's provider generation. Once the globals mapping
    /// escapes through `module.__dict__`, `vars(module)`, or
    /// `function.__globals__`, arbitrary dict mutations can bypass
    /// `PyModule::insert_attr`; saturating this token disables module-backed
    /// equality caches at the same boundary as the root LoadGlobal cache.
    filesystem_module_mutation: RefCell<Option<ModuleMutationState>>,
    /// Fast-path flag: true once a module-scope deletion or out-of-slot global
    /// insertion has diverged live binding order from static register order
    /// (issue #2919). Ordinary scripts never set this flag and pay only a
    /// single `Cell::get()` on `SyncModuleGlobal`.
    has_binding_order: Cell<bool>,
    /// Lazily allocated live binding-order journal, populated only when
    /// `has_binding_order` is true and cleared once the globals dict escapes.
    binding_order: RefCell<Option<Box<IndexSet<String, FxBuildHasher>>>>,
}

impl RootNamespaceState {
    fn new() -> Self {
        Self {
            id: fresh_root_namespace_id(),
            environment_version: Cell::new(0),
            structure_version: Cell::new(0),
            value_cache_interest: Cell::new(0),
            fallback_cache_interest: Cell::new(0),
            env_binding_interest: Cell::new(0),
            store_slot_interest: Cell::new(0),
            active_mirrors: RefCell::new(Vec::new()),
            active_mirror_count: Cell::new(0),
            fastlocal_mirror_epoch: Cell::new(0),
            next_mirror_id: Cell::new(1),
            alias_identities: RefCell::new(Vec::new()),
            cache_disabled: Cell::new(false),
            globals_exposed: Cell::new(false),
            owner_write: Cell::new(false),
            alias_shared: Cell::new(false),
            globals_provider: RefCell::new(None),
            filesystem_module_backing: Cell::new(false),
            sync_fast_check_mask: Cell::new(0),
            filesystem_module_mutation: RefCell::new(None),
            has_binding_order: Cell::new(false),
            binding_order: RefCell::new(None),
        }
    }

    /// Whether a Python-visible dictionary, rather than the register files
    /// and `EnvValues`, is the authoritative namespace: an explicit provider,
    /// or a normal provider whose globals mapping has escaped.
    #[inline]
    fn mapping_authoritative(&self) -> bool {
        self.cache_disabled.get() || self.globals_exposed.get()
    }

    #[inline]
    fn recompute_sync_fast_check_mask(&self) {
        let mask = if self.mapping_authoritative()
            || self.filesystem_module_backing.get()
            || self.active_mirror_count.get() > 1
            || self.has_binding_order.get()
        {
            u64::MAX
        } else {
            self.fallback_cache_interest.get()
                | self.value_cache_interest.get()
                | self.env_binding_interest.get()
        };
        self.sync_fast_check_mask.set(mask);
    }

    #[inline]
    fn next_generation(generation: u64) -> u64 {
        generation.saturating_add(1)
    }

    #[inline]
    fn bump_environment_version(&self) {
        self.environment_version
            .set(Self::next_generation(self.environment_version.get()));
    }

    #[inline]
    fn bump_structure_version(&self) {
        self.structure_version
            .set(Self::next_generation(self.structure_version.get()));
        self.bump_environment_version();
    }

    fn globals_provider_snapshot(&self) -> (Value, Option<Value>, bool) {
        let mut provider = self.globals_provider.borrow_mut();
        if provider.is_none() {
            *provider = Some(NamespaceGlobalsProvider::Normal(Value::dict(
                PyDict::default(),
            )));
        }
        match provider.as_ref().expect("provider initialized above") {
            NamespaceGlobalsProvider::Normal(globals) => (globals.clone(), None, false),
            NamespaceGlobalsProvider::Explicit { globals, locals } => {
                (globals.clone(), locals.clone(), true)
            }
        }
    }

    fn candidate_is_authoritative_locals(&self, candidate: &Rc<RefCell<PyDict>>) -> bool {
        {
            let provider = self.globals_provider.borrow();
            match provider.as_ref() {
                Some(NamespaceGlobalsProvider::Normal(globals)) => globals
                    .get_dict_rc()
                    .is_some_and(|globals| Rc::ptr_eq(globals, candidate)),
                Some(NamespaceGlobalsProvider::Explicit { globals, locals }) => locals
                    .as_ref()
                    .unwrap_or(globals)
                    .get_dict_rc()
                    .is_some_and(|locals| Rc::ptr_eq(locals, candidate)),
                None => false,
            }
        }
    }

    fn live_mirrors(&self) -> Vec<LiveNamespaceMirror> {
        let mut active = self.active_mirrors.borrow_mut();
        let old_len = active.len();
        active.retain(|mirror| {
            mirror.lifetime.upgrade().is_some() && mirror.local_index.upgrade().is_some()
        });
        self.active_mirror_count.set(active.len());
        self.recompute_sync_fast_check_mask();
        if active.len() != old_len {
            self.fastlocal_mirror_epoch
                .set(self.fastlocal_mirror_epoch.get().saturating_add(1));
        }
        active
            .iter()
            .filter_map(|mirror| {
                Some(LiveNamespaceMirror {
                    regs_ptr: mirror.regs_ptr,
                    regs_len: mirror.regs_len,
                    local_index: mirror.local_index.upgrade()?,
                    _lifetime: mirror.lifetime.upgrade()?,
                })
            })
            .collect()
    }

    fn synchronize_alias_key_mutation(&self, candidate: &Rc<RefCell<PyDict>>, name: &str) {
        if self.owner_write.get() || !self.candidate_is_authoritative_locals(candidate) {
            return;
        }

        self.bump_structure_version();
        let value = {
            let dict = candidate.borrow();
            dict.get(&crate::object_model::StrKey(name))
                .cloned()
                .unwrap_or_else(Value::unset)
        };
        for mirror in self.live_mirrors() {
            let Some(&slot) = mirror.local_index.get(name) else {
                continue;
            };
            let slot = slot as usize;
            if slot >= mirror.regs_len {
                continue;
            }
            // SAFETY: the live mirror retains the guard lifetime, and the
            // bounds check above covers this slot.
            unsafe {
                *mirror.regs_ptr.add(slot).as_mut() = value.clone();
            }
        }
    }

    fn synchronize_alias_full_mutation(&self, candidate: &Rc<RefCell<PyDict>>) {
        if !self.candidate_is_authoritative_locals(candidate) {
            return;
        }

        self.bump_structure_version();
        for mirror in self.live_mirrors() {
            // Clone every replacement while the dict is immutably borrowed,
            // then drop that borrow before overwriting registers. This keeps a
            // replaced Value's destruction outside the provider borrow.
            let updates: Vec<(usize, Value)> = {
                let dict = candidate.borrow();
                mirror
                    .local_index
                    .iter()
                    .filter_map(|(name, &slot)| {
                        let slot = slot as usize;
                        (slot < mirror.regs_len).then(|| {
                            let value = dict
                                .get(&crate::object_model::StrKey(name))
                                .cloned()
                                .unwrap_or_else(Value::unset);
                            (slot, value)
                        })
                    })
                    .collect()
            };
            for (slot, value) in updates {
                // SAFETY: `NamespaceMirrorGuard` proves the register allocation
                // outlives this entry; `slot < regs_len` was checked above.
                // Script execution uses RegSlice/raw-pointer access exclusively,
                // so no competing `&mut [Value]` noalias reference exists.
                unsafe {
                    *mirror.regs_ptr.add(slot).as_mut() = value;
                }
            }
        }
    }
}

impl Drop for RootNamespaceState {
    fn drop(&mut self) {
        let root_ptr = self as *const Self;
        let identities = self.alias_identities.get_mut();
        if identities.is_empty() {
            return;
        }
        let _ = NAMESPACE_ALIAS_OWNERS.try_with(|owners| {
            let mut owners = owners.borrow_mut();
            for identity in identities.drain(..) {
                let remove_entry = if let Some(providers) = owners.get_mut(&identity) {
                    providers.retain(|provider| provider.as_ptr() != root_ptr);
                    providers.is_empty()
                } else {
                    false
                };
                if remove_entry {
                    owners.remove(&identity);
                }
            }
            if owners.is_empty() {
                let _ = HAS_NAMESPACE_ALIASES
                    .try_with(|active| clear_namespace_alias_bit(active, ROOT_NAMESPACE_ALIASES));
            }
        });
    }
}

#[inline]
fn namespace_dict_identity(dict: &Rc<RefCell<PyDict>>) -> usize {
    Rc::as_ptr(dict) as usize
}

fn register_namespace_alias(root: &Rc<RootNamespaceState>, value: &Value) {
    let Some(dict) = value.get_dict_rc() else {
        return;
    };
    let identity = namespace_dict_identity(dict);
    NAMESPACE_ALIAS_OWNERS.with(|owners| {
        let mut owners = owners.borrow_mut();
        let providers = owners.entry(identity).or_default();
        providers.retain(|provider| provider.upgrade().is_some());
        if !providers.iter().any(|provider| {
            provider
                .upgrade()
                .is_some_and(|provider| Rc::ptr_eq(&provider, root))
        }) {
            providers.push(Rc::downgrade(root));
        }
        if providers.len() > 1 {
            for provider in providers.iter().filter_map(Weak::upgrade) {
                provider.alias_shared.set(true);
            }
        }
    });
    {
        let mut identities = root.alias_identities.borrow_mut();
        if !identities.contains(&identity) {
            identities.push(identity);
        }
    }
    set_namespace_alias_bit(ROOT_NAMESPACE_ALIASES);
}

/// Track mutations of a native module's escaped live namespace dictionary
/// (#3593).
///
/// From now on every mutation of `namespace` through any alias —
/// `d[k] = v`, `del d[k]`, `update`, `clear`, `pop`, `popitem`,
/// `setdefault`, `|=`, ... — advances `state` at the dictionary storage
/// boundary, exactly as an exposed root namespace advances its structure
/// generation (#3425). Module-backed caches such as the builtin `LoadGlobal`
/// cache therefore stay enabled while the dictionary is only read, and miss
/// immediately after it changes. Registering the same dictionary again is a
/// no-op.
pub(crate) fn register_module_namespace_alias(namespace: &Value, state: &ModuleMutationState) {
    let Some(dict) = namespace.get_dict_rc() else {
        return;
    };
    MODULE_NAMESPACE_ALIASES.with(|aliases| {
        let mut aliases = aliases.borrow_mut();
        if aliases
            .iter()
            .any(|alias| std::ptr::eq(alias.dict.as_ptr(), Rc::as_ptr(dict)))
        {
            return;
        }
        aliases.retain(|alias| alias.dict.strong_count() != 0);
        aliases.push(ModuleNamespaceAlias {
            dict: Rc::downgrade(dict),
            state: state.clone(),
        });
    });
    set_namespace_alias_bit(MODULE_NAMESPACE_ALIAS_BIT);
}

/// Advance the mutation token of every native module whose escaped namespace
/// is `dict`. Dead entries found on the way are pruned.
fn bump_module_namespace_aliases(dict: &Rc<RefCell<PyDict>>) {
    let _ = MODULE_NAMESPACE_ALIASES.try_with(|aliases| {
        let mut saw_dead = false;
        {
            let aliases = aliases.borrow();
            for alias in aliases.iter() {
                if std::ptr::eq(alias.dict.as_ptr(), Rc::as_ptr(dict)) {
                    alias.state.bump();
                } else if alias.dict.strong_count() == 0 {
                    saw_dead = true;
                }
            }
        }
        if saw_dead {
            let mut aliases = aliases.borrow_mut();
            aliases.retain(|alias| alias.dict.strong_count() != 0);
            if aliases.is_empty() {
                HAS_NAMESPACE_ALIASES
                    .with(|active| clear_namespace_alias_bit(active, MODULE_NAMESPACE_ALIAS_BIT));
            }
        }
    });
}

#[inline]
pub(crate) fn namespace_alias_tracking_active() -> bool {
    HAS_NAMESPACE_ALIASES.with(Cell::get) != 0
}

fn namespace_alias_roots(dict: &Rc<RefCell<PyDict>>) -> Vec<Rc<RootNamespaceState>> {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) & ROOT_NAMESPACE_ALIASES == 0 {
        return Vec::new();
    }
    let identity = namespace_dict_identity(dict);
    NAMESPACE_ALIAS_OWNERS.with(|owners| {
        let mut owners = owners.borrow_mut();
        let Some(providers) = owners.get_mut(&identity) else {
            return Vec::new();
        };
        let roots: Vec<_> = providers.iter().filter_map(Weak::upgrade).collect();
        providers.retain(|provider| provider.upgrade().is_some());
        if providers.is_empty() {
            owners.remove(&identity);
        }
        if owners.is_empty() {
            HAS_NAMESPACE_ALIASES
                .with(|active| clear_namespace_alias_bit(active, ROOT_NAMESPACE_ALIASES));
        }
        roots
    })
}

#[cold]
#[inline(never)]
fn notify_namespace_dict_key_mutation_slow(dict: &Rc<RefCell<PyDict>>, name: &str) {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) & MODULE_NAMESPACE_ALIAS_BIT != 0 {
        bump_module_namespace_aliases(dict);
    }
    for root in namespace_alias_roots(dict) {
        root.synchronize_alias_key_mutation(dict, name);
    }
}

/// Notify every live root whose Python-visible namespace uses this dictionary
/// backing that one exact string key changed. Called only after the mutable
/// dictionary borrow has been dropped.
#[inline]
pub(crate) fn notify_namespace_dict_key_mutation(dict: &Rc<RefCell<PyDict>>, name: &str) {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) == 0 {
        return;
    }
    notify_namespace_dict_key_mutation_slow(dict, name);
}

#[cold]
#[inline(never)]
fn notify_namespace_dict_mutation_slow(dict: &Rc<RefCell<PyDict>>) {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) & MODULE_NAMESPACE_ALIAS_BIT != 0 {
        bump_module_namespace_aliases(dict);
    }
    for root in namespace_alias_roots(dict) {
        root.synchronize_alias_full_mutation(dict);
    }
}

/// Notify namespace owners after an opaque or batched dictionary mutation.
/// This is intentionally the cold full-refresh path; single-key operations
/// use [`notify_namespace_dict_key_mutation`] to avoid O(locals) work.
#[inline]
pub(crate) fn notify_namespace_dict_mutation(dict: &Rc<RefCell<PyDict>>) {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) == 0 {
        return;
    }
    notify_namespace_dict_mutation_slow(dict);
}

#[cold]
#[inline(never)]
fn notify_module_namespace_dict_mutation_slow(dict: &Rc<RefCell<PyDict>>) {
    bump_module_namespace_aliases(dict);
}

/// Notify native-module namespace owners only, after a mutation that root
/// namespaces need not observe: a non-string key, or an owner write that
/// already synchronized its root (#3593). A module token is advanced on every
/// mutation of its escaped dictionary, whatever the key, because an object key
/// with `str`-equal hashing can rebind an attribute.
#[inline]
pub(crate) fn notify_module_namespace_dict_mutation(dict: &Rc<RefCell<PyDict>>) {
    if HAS_NAMESPACE_ALIASES.with(Cell::get) & MODULE_NAMESPACE_ALIAS_BIT == 0 {
        return;
    }
    notify_module_namespace_dict_mutation_slow(dict);
}
