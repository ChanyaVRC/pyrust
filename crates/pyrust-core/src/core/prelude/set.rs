/// Insertion-ordered backing store for a Python `set` / `frozenset`.
///
/// `entries` remains the compact PyRust representation used by ordinary set
/// operations. The two provenance fields retain enough construction/mutation
/// history to reconstruct CPython's slot table only when frozenset equality
/// can make its probe order observable through user `__eq__`.
///
/// `PyKey` hashes each representation into its own native bucket, so a
/// `PyKey::Object` (a `Fraction`, a `Decimal`, an `int` subclass with
/// `__eq__`, or any user `__hash__`/`__eq__` class) never meets an equal
/// primitive key such as `0.5` or `1` through an ordinary probe. The live key
/// counters make the cross-representation checks O(1), so homogeneous sets
/// never pay for them, and [`Self::python_hash_candidates`] lazily builds a
/// Python-hash side index only once a probe actually crosses representations
/// (#3714).
#[derive(Debug)]
pub struct PySet {
    entries: IndexSet<PyKey, PyKeyHasher>,
    python_hash_initial_table_size: usize,
    python_hash_mutation_journal: Option<Box<SetMutationJournal>>,
    /// Live top-level `PyKey::Object` entries.
    live_object_key_count: usize,
    /// Live entries that are, or transitively nest, a `PyKey::Object`.
    live_dynamic_key_count: usize,
    /// Python hash -> live entry positions, built on first use by
    /// [`Self::python_hash_candidates`] and maintained by every mutation
    /// afterwards. Clones start without it.
    python_hash_index: std::cell::OnceCell<Box<SetPythonHashIndex>>,
}

/// Representation class of a set key, deciding which counters it feeds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetKeyClass {
    /// Compared structurally by `PyKey` equality; never runs Python code.
    Plain,
    /// A top-level `PyKey::Object`.
    Object,
    /// A tuple/frozenset that nests a `PyKey::Object`.
    Nested,
}

impl SetKeyClass {
    #[inline(always)]
    fn of(key: &PyKey) -> Self {
        match key {
            PyKey::Object { .. } => Self::Object,
            PyKey::Tuple(_) | PyKey::FrozenSet(_) if pykey_contains_object(key) => Self::Nested,
            _ => Self::Plain,
        }
    }
}

/// Whether `key` can be a non-[`SetKeyClass::Plain`] key: an Object, or an
/// aggregate that might nest one. A single discriminant test.
#[inline(always)]
fn may_be_dynamic_key(key: &PyKey) -> bool {
    matches!(
        key,
        PyKey::Object { .. } | PyKey::Tuple(_) | PyKey::FrozenSet(_)
    )
}

/// Python-hash side index over a set's live keys (#3714).
///
/// Every key is indexed under `py_hash_pykey`, so the keys Python would
/// compare against a probe, whatever their `PyKey` representation, are found
/// in one map lookup instead of a whole-set scan. Keys sharing one hash stay
/// in insertion order. Buckets hold key clones rather than entry positions so
/// a removal touches only its own bucket instead of renumbering every later
/// position.
#[derive(Debug, Default)]
struct SetPythonHashIndex {
    buckets: HashMap<u64, smallvec::SmallVec<[PyKey; 1]>, FxBuildHasher>,
}

impl SetPythonHashIndex {
    fn from_entries(entries: &IndexSet<PyKey, PyKeyHasher>) -> Self {
        let mut index = Self {
            buckets: HashMap::with_capacity_and_hasher(entries.len(), FxBuildHasher),
        };
        for key in entries {
            index.record_inserted(key);
        }
        index
    }

    #[inline]
    fn record_inserted(&mut self, key: &PyKey) {
        self.buckets
            .entry(py_hash_pykey(key) as u64)
            .or_default()
            .push(key.clone());
    }

    /// Forget `removed`. Live set keys are pairwise unequal under `PyKey`
    /// equality, so the first equal bucket entry is the removed one.
    fn record_removed(&mut self, removed: &PyKey) {
        let python_hash = py_hash_pykey(removed) as u64;
        if let Some(bucket) = self.buckets.get_mut(&python_hash) {
            if let Some(slot) = bucket.iter().position(|stored| stored == removed) {
                bucket.remove(slot);
            }
            if bucket.is_empty() {
                self.buckets.remove(&python_hash);
            }
        }
    }

    #[inline]
    fn candidates(&self, python_hash: u64) -> &[PyKey] {
        self.buckets
            .get(&python_hash)
            .map_or(&[], |bucket| bucket.as_slice())
    }
}

impl Clone for PySet {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            python_hash_initial_table_size: self.python_hash_initial_table_size,
            python_hash_mutation_journal: self.python_hash_mutation_journal.clone(),
            live_object_key_count: self.live_object_key_count,
            live_dynamic_key_count: self.live_dynamic_key_count,
            // Rebuilt lazily if the copy ever needs a cross-representation
            // probe; most snapshots never do.
            python_hash_index: std::cell::OnceCell::new(),
        }
    }
}

impl PartialEq for PySet {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Eq for PySet {}

impl PySet {
    pub fn with_capacity_and_hasher(capacity: usize, hasher: PyKeyHasher) -> Self {
        Self {
            entries: IndexSet::with_capacity_and_hasher(capacity, hasher),
            python_hash_initial_table_size: SET_PROBE_MINSIZE,
            python_hash_mutation_journal: None,
            live_object_key_count: 0,
            live_dynamic_key_count: 0,
            python_hash_index: std::cell::OnceCell::new(),
        }
    }

    fn with_python_table_size(capacity: usize, table_size: usize) -> Self {
        Self {
            entries: IndexSet::with_capacity_and_hasher(capacity, PyKeyHasher),
            python_hash_initial_table_size: table_size.max(SET_PROBE_MINSIZE),
            python_hash_mutation_journal: None,
            live_object_key_count: 0,
            live_dynamic_key_count: 0,
            python_hash_index: std::cell::OnceCell::new(),
        }
    }

    /// Destination layout used by CPython's exact-dict set constructor path.
    pub fn with_cpython_dict_capacity(capacity: usize) -> Self {
        let table_size = if capacity.saturating_mul(5) >= (SET_PROBE_MINSIZE - 1).saturating_mul(3)
        {
            PySetProbeSnapshot::table_size_for_minused(capacity.saturating_mul(2))
        } else {
            SET_PROBE_MINSIZE
        };
        Self::with_python_table_size(capacity, table_size)
    }

    /// Copy an exact set/frozenset through CPython 3.12's `set_merge` rules.
    /// A same-sized dummy-free source copies its slots exactly; otherwise the
    /// destination reinserts active source slots into one presized table.
    pub fn cpython_merged_copy(source: &Self) -> Self {
        if source.is_empty() {
            return Self::default();
        }
        let table_size =
            if source.len().saturating_mul(5) >= (SET_PROBE_MINSIZE - 1).saturating_mul(3) {
                PySetProbeSnapshot::table_size_for_minused(source.len().saturating_mul(2))
            } else {
                SET_PROBE_MINSIZE
            };
        if let Some(journal) = source.python_hash_mutation_journal.as_deref()
            && journal.has_only_tail_removals(source.len())
        {
            let source_table = journal
                .materialize_tail_removals(&source.entries, source.python_hash_initial_table_size);
            let mut copied = Self::with_python_table_size(source.len(), table_size);
            for key in source_table.active_keys(source) {
                copied.insert(key.clone());
            }
            return copied;
        }

        let source_table = source.python_hash_snapshot();
        if table_size == source_table.table_size() && !source_table.has_dummies() {
            return source.clone();
        }

        let mut copied = Self::with_python_table_size(source.len(), table_size);
        for key in source_table.active_keys(source) {
            copied.insert(key.clone());
        }
        copied
    }

    pub fn python_hash_snapshot(&self) -> PySetProbeSnapshot {
        if let Some(journal) = self.python_hash_mutation_journal.as_deref() {
            return journal.materialize(&self.entries, self.python_hash_initial_table_size);
        }
        let mut table = PySetProbeSnapshot::with_table_size(self.python_hash_initial_table_size);
        for (replay_id, key) in self.entries.iter().enumerate() {
            table.insert(SetProbeEntry {
                python_hash: py_hash_pykey(key) as u64,
                replay_id: replay_id as u64,
            });
        }
        table
    }

    #[inline]
    pub fn insert_full(&mut self, key: PyKey) -> (usize, bool) {
        // Scalar keys never change the key counters, so a homogeneous
        // int/str set pays one discriminant test plus one pointer check.
        let needs_bookkeeping = may_be_dynamic_key(&key) || self.python_hash_index.get().is_some();
        let (index, inserted) = self.entries.insert_full(key);
        if inserted {
            if let Some(journal) = self.python_hash_mutation_journal.as_mut() {
                journal.record_inserted();
            }
            if needs_bookkeeping {
                self.note_inserted(index);
            }
        }
        (index, inserted)
    }

    /// Insert a key already proven to be scalar/plain (neither `Object`,
    /// `Tuple`, nor `FrozenSet`) when no Python-hash side index is active
    /// (#4206). Bypasses `may_be_dynamic_key` and `python_hash_index` checks
    /// on the hot `s.add(...)` path.
    #[inline(always)]
    pub(crate) fn insert_plain_unchecked(&mut self, key: PyKey) -> bool {
        debug_assert!(!may_be_dynamic_key(&key));
        debug_assert!(self.python_hash_index.get().is_none());
        let inserted = self.entries.insert(key);
        if inserted && let Some(journal) = self.python_hash_mutation_journal.as_mut() {
            journal.record_inserted();
        }
        inserted
    }

    /// Populate this empty (fresh or `POOL_SET`-recycled) [`PySet`] from the
    /// leading contiguous run of pure primitive values (`int`, `str`, `bool`,
    /// `None`) without per-element dynamic-key, side-index, or mutation-journal
    /// checks (#4206).
    ///
    /// Preserves CPython 3.12's `SET_PROBE_MINSIZE` initial probe-table model
    /// for non-dict/non-set iterables while reusing any parked `IndexSet`
    /// capacity. Returns `Some(idx)` at the first non-primitive element so the
    /// caller can release source borrows before running Python `__hash__`/`__eq__`.
    #[inline]
    pub fn fill_primitive_prefix(&mut self, items: &[Value]) -> Option<usize> {
        debug_assert!(self.entries.is_empty());
        debug_assert!(self.python_hash_mutation_journal.is_none());
        debug_assert!(self.python_hash_index.get().is_none());
        if items.is_empty() {
            return None;
        }
        if self.entries.capacity() < items.len() {
            self.entries.reserve(items.len());
        }
        // Pure inline-int prefix fast loop (#4233): when `items` starts with
        // inline `int`s (e.g. `set(list(range(n)))`), passing `PyKey::Int(v)`
        // directly lets LLVM constant-fold `PyKey::hash` to
        // `int_key_bucket_hash(v)`, drop per-element `PyKey` Drop glue, and
        // avoid str/bool/None tag checks. Any non-inline-int (`bool`, `str`,
        // `float`, `BigInt`, custom `__hash__`/`__eq__`, etc.) bails seamlessly
        // into the general primitive loop below.
        let mut idx = 0usize;
        if items[0].as_inline_int().is_some() {
            for item in items {
                let Some(v) = item.as_inline_int() else {
                    break;
                };
                self.entries.insert(PyKey::Int(v));
                idx += 1;
            }
            if idx == items.len() {
                return None;
            }
        }
        for (offset, item) in items[idx..].iter().enumerate() {
            let key = if let Some(v) = item.as_inline_int() {
                PyKey::Int(v)
            } else if item.is_str() {
                PyKey::Str(item.clone())
            } else if item.is_bool() {
                PyKey::Bool(item.as_bool())
            } else if item.is_none() {
                PyKey::None
            } else {
                return Some(idx + offset);
            };
            self.entries.insert(key);
        }
        None
    }

    /// Key-kind accounting for an aggregate/Object insertion or an active
    /// side index. Kept out of line so the scalar insert path stays compact.
    #[cold]
    #[inline(never)]
    fn note_inserted(&mut self, position: usize) {
        match SetKeyClass::of(&self.entries[position]) {
            SetKeyClass::Plain => {}
            SetKeyClass::Object => {
                self.live_object_key_count += 1;
                self.live_dynamic_key_count += 1;
            }
            SetKeyClass::Nested => self.live_dynamic_key_count += 1,
        }
        if let Some(index) = self.python_hash_index.get_mut() {
            index.record_inserted(&self.entries[position]);
        }
    }

    /// Undo [`Self::note_inserted`] for a key just removed from the set.
    #[inline]
    fn note_removed(&mut self, removed: &PyKey) {
        if may_be_dynamic_key(removed) || self.python_hash_index.get().is_some() {
            self.note_removed_slow(removed);
        }
    }

    #[cold]
    #[inline(never)]
    fn note_removed_slow(&mut self, removed: &PyKey) {
        match SetKeyClass::of(removed) {
            SetKeyClass::Plain => {}
            SetKeyClass::Object => {
                self.live_object_key_count -= 1;
                self.live_dynamic_key_count -= 1;
            }
            SetKeyClass::Nested => self.live_dynamic_key_count -= 1,
        }
        if let Some(index) = self.python_hash_index.get_mut() {
            index.record_removed(removed);
        }
    }

    /// Whether a top-level `PyKey::Object` entry is live. Primitive probes
    /// need Python equality only against such entries.
    #[inline]
    pub fn may_have_object_key(&self) -> bool {
        self.live_object_key_count != 0
    }

    /// Whether any entry is not a top-level `PyKey::Object`. An Object probe
    /// can reach those only through [`Self::python_hash_candidates`].
    #[inline]
    pub fn may_have_non_object_key(&self) -> bool {
        self.entries.len() > self.live_object_key_count
    }

    /// Whether a tuple/frozenset entry nests a `PyKey::Object`.
    #[inline]
    pub fn may_have_nested_object_key(&self) -> bool {
        self.live_dynamic_key_count > self.live_object_key_count
    }

    /// Whether any entry is, or nests, a `PyKey::Object`.
    #[inline]
    pub fn may_have_dynamic_key(&self) -> bool {
        self.live_dynamic_key_count != 0
    }

    /// Whether any entry neither is nor nests a `PyKey::Object`.
    #[inline]
    pub fn may_have_non_dynamic_key(&self) -> bool {
        self.entries.len() > self.live_dynamic_key_count
    }

    /// Whether looking `key` up may need Python equality against a live entry
    /// of another `PyKey` representation, i.e. one that the native probe
    /// cannot reach. Homogeneous primitive sets answer `false` from the
    /// counters alone.
    #[inline]
    pub fn probe_may_cross_representation(&self, key: &PyKey) -> bool {
        match key {
            PyKey::Object { .. } => !self.entries.is_empty(),
            PyKey::Tuple(_) | PyKey::FrozenSet(_) => {
                self.may_have_dynamic_key()
                    || (!self.entries.is_empty() && pykey_contains_object(key))
            }
            _ => self.may_have_object_key(),
        }
    }

    /// Every live key whose Python hash is `python_hash`, in insertion order,
    /// whatever its `PyKey` representation (#3714).
    ///
    /// Builds the side index on first use (O(n) once); every later mutation
    /// keeps it current, so repeated cross-representation probes stay
    /// O(bucket). Keys are cloned so callers can drop the set borrow before
    /// dispatching Python `__eq__`.
    pub fn python_hash_candidates(&self, python_hash: u64) -> Vec<PyKey> {
        let index = self
            .python_hash_index
            .get_or_init(|| Box::new(SetPythonHashIndex::from_entries(&self.entries)));
        index.candidates(python_hash).to_vec()
    }

    #[inline]
    pub fn insert(&mut self, key: PyKey) -> bool {
        self.insert_full(key).1
    }

    pub fn extend(&mut self, keys: impl IntoIterator<Item = PyKey>) {
        let keys = keys.into_iter();
        self.entries.reserve(keys.size_hint().0);
        for key in keys {
            self.insert(key);
        }
    }

    #[inline]
    fn prepare_removal_history(&mut self) {
        if self.python_hash_mutation_journal.is_none() {
            self.python_hash_mutation_journal = Some(Box::default());
        }
    }

    /// Record CPython's one-shot pre-resize before merging an exact set or
    /// exact dict. The actual decision is replayed against the then-current
    /// fill/mask, keeping this hot mutation path O(1).
    pub fn prepare_cpython_merge(&mut self, additional_used: usize) {
        if additional_used == 0 {
            return;
        }
        if self.python_hash_mutation_journal.is_none() {
            self.python_hash_mutation_journal = Some(Box::default());
        }
        self.python_hash_mutation_journal
            .as_mut()
            .expect("set merge must retain probe history")
            .record_merge(additional_used);
    }

    /// Record CPython's post-`difference_update` dummy compaction decision.
    /// It runs once per operand, after all removals for that operand.
    pub fn finish_cpython_difference_update(&mut self) {
        if self.python_hash_mutation_journal.is_none() {
            self.python_hash_mutation_journal = Some(Box::default());
        }
        self.python_hash_mutation_journal
            .as_mut()
            .expect("set difference must retain probe history")
            .record_difference_cleanup();
    }

    pub fn shift_remove<Q>(&mut self, key: &Q) -> bool
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        let Some(index) = self.entries.get_index_of(key) else {
            return false;
        };
        self.shift_remove_index(index).is_some()
    }

    pub fn shift_remove_index(&mut self, index: usize) -> Option<PyKey> {
        self.entries.get_index(index)?;
        self.prepare_removal_history();
        let removed = self.entries.shift_remove_index(index)?;
        self.python_hash_mutation_journal
            .as_mut()
            .expect("set removal must retain probe history")
            .record_removed(index, &removed);
        self.note_removed(&removed);
        Some(removed)
    }

    pub fn pop(&mut self) -> Option<PyKey> {
        let index = self.entries.len().checked_sub(1)?;
        self.shift_remove_index(index)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&PyKey) -> bool) {
        let mut removed_objects = 0usize;
        let mut removed_dynamic = 0usize;
        let removals: Vec<(usize, u64)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, key)| {
                if keep(key) {
                    None
                } else {
                    match SetKeyClass::of(key) {
                        SetKeyClass::Plain => {}
                        SetKeyClass::Object => {
                            removed_objects += 1;
                            removed_dynamic += 1;
                        }
                        SetKeyClass::Nested => removed_dynamic += 1,
                    }
                    Some((index, py_hash_pykey(key) as u64))
                }
            })
            .collect();
        if removals.is_empty() {
            return;
        }
        self.live_object_key_count -= removed_objects;
        self.live_dynamic_key_count -= removed_dynamic;
        // Bulk removal renumbers most positions; rebuild lazily on demand.
        self.python_hash_index = std::cell::OnceCell::new();

        // Preserve the existing descending-removal replay order, but compact
        // the live IndexSet in one linear pass. Repeated shift_remove_index()
        // shifts the tail once per removed key and turns bulk set difference
        // into quadratic work.
        self.prepare_removal_history();
        let journal = self
            .python_hash_mutation_journal
            .as_mut()
            .expect("set retain must retain probe history");
        for &(position, python_hash) in removals.iter().rev() {
            journal.record_removed_hash(position, python_hash);
        }

        let mut removals = removals.into_iter().peekable();
        let mut index = 0usize;
        self.entries.retain(|_| {
            let remove = removals
                .peek()
                .is_some_and(|(position, _)| *position == index);
            if remove {
                removals.next();
            }
            index += 1;
            !remove
        });
        debug_assert!(removals.next().is_none());
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.python_hash_initial_table_size = SET_PROBE_MINSIZE;
        self.python_hash_mutation_journal = None;
        self.live_object_key_count = 0;
        self.live_dynamic_key_count = 0;
        self.python_hash_index = std::cell::OnceCell::new();
    }

    /// Clear all entries and reset metadata for `POOL_SET` reuse (#4206).
    /// Retains `IndexSet` storage when `capacity() <= max_cap`; drops larger
    /// tables so huge sets never pin memory in the thread-local pool.
    pub(crate) fn reset_for_recycle(&mut self, max_cap: usize) {
        if self.entries.capacity() <= max_cap {
            self.entries.clear();
        } else {
            let old = std::mem::replace(&mut self.entries, IndexSet::with_hasher(PyKeyHasher));
            drop(old);
        }
        self.python_hash_initial_table_size = SET_PROBE_MINSIZE;
        self.python_hash_mutation_journal = None;
        self.live_object_key_count = 0;
        self.live_dynamic_key_count = 0;
        self.python_hash_index = std::cell::OnceCell::new();
    }

    /// Clear all entries and reset metadata like [`Self::clear`], detaching the
    /// owned storage so the caller can drop keys after releasing its
    /// `RefCell<PySet>` borrow (used by cyclic GC clearing).
    fn clear_detached(
        &mut self,
    ) -> (
        bool,
        IndexSet<PyKey, PyKeyHasher>,
        std::cell::OnceCell<Box<SetPythonHashIndex>>,
    ) {
        let changed = !self.entries.is_empty();
        let entries = std::mem::take(&mut self.entries);
        let hash_index = std::mem::take(&mut self.python_hash_index);
        self.python_hash_initial_table_size = SET_PROBE_MINSIZE;
        self.python_hash_mutation_journal = None;
        self.live_object_key_count = 0;
        self.live_dynamic_key_count = 0;
        (changed, entries, hash_index)
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }

    #[inline]
    pub fn shrink_to_fit(&mut self) {
        self.entries.shrink_to_fit();
    }
}

impl Default for PySet {
    fn default() -> Self {
        Self::with_capacity_and_hasher(0, PyKeyHasher)
    }
}

impl std::ops::Deref for PySet {
    type Target = IndexSet<PyKey, PyKeyHasher>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl Extend<PyKey> for PySet {
    fn extend<T: IntoIterator<Item = PyKey>>(&mut self, iter: T) {
        PySet::extend(self, iter);
    }
}

impl FromIterator<PyKey> for PySet {
    fn from_iter<T: IntoIterator<Item = PyKey>>(iter: T) -> Self {
        let mut set = Self::default();
        set.extend(iter);
        set
    }
}

impl IntoIterator for PySet {
    type Item = PyKey;
    type IntoIter = indexmap::set::IntoIter<PyKey>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl<'a> IntoIterator for &'a PySet {
    type Item = &'a PyKey;
    type IntoIter = indexmap::set::Iter<'a, PyKey>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}
