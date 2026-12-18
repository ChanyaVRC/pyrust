/// Whether `value` could participate in or reach a reference cycle, mirroring
/// CPython 3.12's `_PyObject_GC_MAY_BE_TRACKED` for dict `MAINTAIN_TRACKING`
/// (#3922).
///
/// The fast path is a single NaN-box tag compare (`!may_hold_references()`)
/// covering floats, `None`, `bool`, inline `int`, `str`, `Ellipsis`,
/// `NotImplemented`, and `unset`. Heap-allocated atomic scalars (`BigInt`,
/// `PyInt64`, `bytes`, `complex`, `range`, `BigRange`, and the empty tuple)
/// also return `false`; containers (including untracked dicts), non-empty
/// tuples, instances, classes, functions, generators, modules, and builtin
/// objects return `true`.
#[inline(always)]
fn value_gc_may_be_tracked(value: &Value) -> bool {
    if !value.may_hold_references() {
        return false;
    }
    value_gc_may_be_tracked_heap(value)
}

#[cold]
#[inline(never)]
fn value_gc_may_be_tracked_heap(value: &Value) -> bool {
    match top16(value.0) {
        TAG_TUPLE => {
            // SAFETY: `top16 == TAG_TUPLE`.
            unsafe { !(*value.tuple_inner_ptr()).items.is_empty() }
        }
        TAG_LIST => true,
        TAG_OPAQUE => {
            // SAFETY: `top16 == TAG_OPAQUE`.
            match unsafe { &*value.opaque_ptr() } {
                Opaque::PyBigInt(_)
                | Opaque::PyInt64(_)
                | Opaque::Bytes(_)
                | Opaque::SmallBytes { .. }
                | Opaque::Complex(_, _)
                | Opaque::Range { .. }
                | Opaque::BigRange(_) => false,
                // Bare `object()` instances are not GC-tracked in CPython 3.12
                // (`PyBaseObject_Type` lacks `Py_TPFLAGS_HAVE_GC`), so storing
                // one in a dict does not arm dict GC tracking.
                Opaque::PyInstance(inst) => inst.try_borrow().is_ok_and(|instance| {
                    instance
                        .class
                        .try_borrow()
                        .is_ok_and(|cls| cls.canonical_tag != Some(CanonicalClassTag::Object))
                }),
                _ => true,
            }
        }
        _ => false,
    }
}

/// Whether `key` could participate in or reach a reference cycle, mirroring
/// CPython 3.12's `_PyObject_GC_MAY_BE_TRACKED` for dict keys (#3922).
#[inline(always)]
fn pykey_gc_may_be_tracked(key: &PyKey) -> bool {
    match key {
        PyKey::Int(_) | PyKey::Str(_) | PyKey::Bool(_) | PyKey::None | PyKey::Float(_) => false,
        _ => pykey_gc_may_be_tracked_cold(key),
    }
}

#[cold]
#[inline(never)]
fn pykey_gc_may_be_tracked_cold(key: &PyKey) -> bool {
    match key {
        PyKey::Int(_)
        | PyKey::BigInt(_)
        | PyKey::Float(_)
        | PyKey::Str(_)
        | PyKey::Bool(_)
        | PyKey::None
        | PyKey::Ellipsis
        | PyKey::NotImplemented
        | PyKey::Bytes(_)
        | PyKey::Complex(_, _) => false,
        PyKey::Tuple(items) => !items.is_empty(),
        PyKey::FrozenSet(_) => true,
        PyKey::Object { value, .. } => value_gc_may_be_tracked(value),
    }
}

impl PyDict {
    /// Arm lazy GC tracking if this dict is still atomic-untracked and either
    /// `key` or `value` is GC-trackable (CPython `MAINTAIN_TRACKING`).
    #[inline(always)]
    fn note_gc_entry(&self, key: &PyKey, value: &Value) {
        if self.gc.needs_atomic_check()
            && (pykey_gc_may_be_tracked(key) || value_gc_may_be_tracked(value))
        {
            self.gc.mark_needs_track();
        }
    }

    /// Perform CPython's unicode-only-to-general conversion before lookup of
    /// a non-exact-string insertion key. This must run before user equality:
    /// the conversion also happens when lookup finds an equal existing string.
    #[inline]
    pub fn prepare_python_insert(&mut self, key: &PyKey) {
        self.prepare_python_insert_is_str(matches!(key, PyKey::Str(_)));
    }

    /// Borrowed counterpart of [`Self::prepare_python_insert`] for callers
    /// probing with [`ValueKeyRef`] / [`StrKey`] before allocating a `PyKey`.
    #[inline]
    pub fn prepare_python_insert_is_str(&mut self, is_str: bool) {
        if self.metadata_is_precise() {
            match self.python_key_table_kind {
                DictKeyTableKind::General => return,
                DictKeyTableKind::Unicode if is_str => return,
                _ => {}
            }
        }
        self.prepare_python_insert_slow(is_str);
    }

    #[cold]
    #[inline(never)]
    fn prepare_python_insert_slow(&mut self, is_str: bool) {
        self.repair_poisoned_metadata();
        match self.python_key_table_kind {
            DictKeyTableKind::General => return,
            DictKeyTableKind::Unknown => {
                debug_assert!(self.entries.is_empty());
                self.python_key_table_kind = if is_str {
                    DictKeyTableKind::Unicode
                } else {
                    DictKeyTableKind::General
                };
                self.python_hash_initial_table_kind = self.python_key_table_kind;
                return;
            }
            DictKeyTableKind::Unicode if is_str => return,
            DictKeyTableKind::Unicode => {}
        }
        self.python_key_table_kind = DictKeyTableKind::General;
        if self.entries.is_empty() {
            // The shared empty unicode table converts to the minimum general
            // table. A presized empty table begins Unknown instead.
            self.python_hash_initial_table_size = 8;
            return;
        }
        self.ensure_python_hash_index();
        self.python_hash_index
            .as_mut()
            .expect("just-installed dict probe shadow")
            .prepare_general_insert();
        // A reentrant outer lookup must discard any snapshot taken against the
        // old key table even though no logical key changed.
        self.bump_structural_version();
    }

    /// Borrow an existing entry's value mutably without poisoning key metadata
    /// or bumping `structural_version` (keys are immutable through this borrow).
    /// Conservatively arms lazy GC tracking when an entry is returned because
    /// the caller may overwrite it with a non-atomic value.
    #[inline]
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Value>
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        let slot = self.entries.get_mut(key)?;
        self.gc.mark_needs_track();
        Some(slot)
    }

    /// Replace an existing entry's value in place without touching `self.gc`.
    /// Callers in `dict_ops.rs` handle lazy GC tracking on the value directly.
    #[inline]
    pub(crate) fn replace_existing_value_unchecked<Q>(
        &mut self,
        key: &Q,
        value: Value,
    ) -> std::result::Result<Value, Value>
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        match self.entries.get_mut(key) {
            Some(slot) => Ok(std::mem::replace(slot, value)),
            None => Err(value),
        }
    }

    #[inline]
    fn record_inserted_index(&mut self, entry_index: usize, is_object: bool, is_dynamic: bool) {
        self.bump_structural_version();
        if !is_object
            && !is_dynamic
            && self.python_hash_index.is_none()
            && self.python_hash_mutation_journal.is_none()
            && self.live_object_key_count == 0
        {
            return;
        }
        self.record_inserted_index_slow(entry_index, is_object, is_dynamic);
    }

    #[cold]
    #[inline(never)]
    fn record_inserted_index_slow(
        &mut self,
        entry_index: usize,
        is_object: bool,
        is_dynamic: bool,
    ) {
        if is_object {
            self.live_object_key_count = self.live_object_key_count.saturating_add(1);
        }
        if is_dynamic {
            self.live_dynamic_key_count = self.live_dynamic_key_count.saturating_add(1);
        }
        if let Some(index) = self.python_hash_index.as_mut() {
            let key = self
                .entries
                .get_index(entry_index)
                .expect("newly inserted dict entry must remain present")
                .0;
            index.record_inserted(key);
            return;
        }
        let rebased_table_size = self
            .python_hash_mutation_journal
            .as_mut()
            .and_then(|journal| journal.record_inserted(self.entries.len()));
        if let Some(table_size) = rebased_table_size {
            self.python_hash_initial_table_size = table_size;
            self.python_hash_initial_table_kind = self.python_key_table_kind;
        }
        if is_dynamic || self.live_object_key_count != 0 {
            // The overwhelmingly common primitive-only path cannot require a
            // shadow. Avoid the extra metadata predicates on every insertion.
            if !self.requires_python_hash_index() {
                return;
            }
            self.ensure_python_hash_index();
        }
    }

    fn prepare_removal_history(&mut self) {
        if self.python_hash_index.is_none() && self.python_hash_mutation_journal.is_none() {
            self.python_hash_mutation_journal =
                Some(Box::new(DictMutationJournal::from_current_entries(
                    self.python_hash_initial_table_size,
                    self.entries.len(),
                )));
        }
    }

    fn record_removed_key(&mut self, entry_index: usize, key: &PyKey, popped: bool) {
        if let Some(index) = self.python_hash_index.as_mut() {
            if popped {
                index.record_popped(key);
            } else {
                index.record_removed(key);
            }
        } else {
            let journal = self
                .python_hash_mutation_journal
                .as_mut()
                .expect("dict removal must retain probe history");
            journal.record_removed(entry_index, key, popped);
        }
        self.record_removed_metadata(key);
    }

    fn record_removed_metadata(&mut self, key: &PyKey) {
        if matches!(key, PyKey::Object { .. }) {
            self.live_object_key_count -= 1;
        }
        if pykey_contains_object(key) {
            self.live_dynamic_key_count -= 1;
        }
        self.bump_structural_version();
    }

    #[inline]
    pub fn insert(&mut self, key: PyKey, value: Value) -> Option<Value> {
        self.note_gc_entry(&key, &value);
        let is_object = matches!(key, PyKey::Object { .. });
        let is_dynamic = pykey_contains_object(&key);
        self.prepare_python_insert(&key);
        let (entry_index, replaced) = self.entries.insert_full(key, value);
        if replaced.is_none() {
            self.record_inserted_index(entry_index, is_object, is_dynamic);
        }
        replaced
    }

    /// Insert a primitive (non-`Object`, non-nested-object) key whose table
    /// kind has already been prepared by [`Self::prepare_python_insert`]
    /// (#2924). Avoids redundant `prepare_python_insert` and `pykey_contains_object`
    /// checks on the hot `d[k] = v` path.
    #[inline]
    pub fn insert_primitive_prepared(&mut self, key: PyKey, value: Value) -> Option<Value> {
        debug_assert!(!matches!(key, PyKey::Object { .. }) && !pykey_contains_object(&key));
        self.note_gc_entry(&key, &value);
        self.insert_primitive_prepared_unchecked(key, value)
    }

    /// [`Self::insert_primitive_prepared`] for callers (`dict_store_pure_key`)
    /// that already perform the `MAINTAIN_TRACKING` check on the original
    /// `&Value` operands outside the `IndexMap` insert.
    #[inline]
    pub(crate) fn insert_primitive_prepared_unchecked(
        &mut self,
        key: PyKey,
        value: Value,
    ) -> Option<Value> {
        debug_assert!(!matches!(key, PyKey::Object { .. }) && !pykey_contains_object(&key));
        let (entry_index, replaced) = self.entries.insert_full(key, value);
        if replaced.is_none() {
            self.record_inserted_index(entry_index, false, false);
        }
        replaced
    }

    /// Populate an empty, freshly-initialized or recycled `PyDict` from
    /// compile-time distinct constant string keys with precomputed
    /// [`PyKeyHasher`] hashes and parallel already-validated values.
    ///
    /// Returns whether any inserted value is GC-trackable (`str` keys are
    /// never GC-trackable). Skips runtime key hashing, key equality checks,
    /// `prepare_python_insert`, and per-key `structural_version` bumps.
    #[inline]
    pub(crate) fn fill_distinct_prehashed_str_keys(
        &mut self,
        keys: &[(Value, u64)],
        values: &[Value],
    ) -> bool {
        use indexmap::map::raw_entry_v1::{RawEntryApiV1, RawEntryMut};

        debug_assert!(self.entries.is_empty());
        debug_assert_eq!(keys.len(), values.len());
        debug_assert!(!keys.is_empty());
        debug_assert_eq!(self.live_object_key_count, 0);
        debug_assert_eq!(self.live_dynamic_key_count, 0);
        debug_assert!(self.python_hash_index.is_none());
        debug_assert!(self.python_hash_mutation_journal.is_none());

        let n = keys.len();
        if self.entries.capacity() < n {
            self.entries.reserve(n);
        }
        self.python_hash_initial_table_size = if n <= 5 {
            8
        } else {
            DictPythonHashIndex::table_size_for_capacity(n)
        };
        self.python_hash_initial_table_kind = DictKeyTableKind::Unicode;
        self.python_key_table_kind = DictKeyTableKind::Unicode;

        let mut needs_gc_track = false;
        for ((key, hash), value) in keys.iter().zip(values.iter()) {
            debug_assert!(key.is_str());
            debug_assert_eq!(
                *hash,
                PyKeyHasher::hash_str(key.as_str().unwrap_or("")),
                "precomputed const-key hash mismatch"
            );
            if !needs_gc_track && value.may_hold_references() && value_gc_may_be_tracked_heap(value)
            {
                needs_gc_track = true;
            }
            match self.entries.raw_entry_mut_v1().from_hash(*hash, |_| false) {
                RawEntryMut::Vacant(vac) => {
                    vac.insert_hashed_nocheck(*hash, PyKey::Str(key.clone()), value.clone());
                }
                RawEntryMut::Occupied(_) => {
                    unreachable!("from_hash with |_| false cannot match an occupied entry");
                }
            }
        }
        self.structural_version = n as u64;
        needs_gc_track
    }

    /// Populate an empty, freshly-initialized or recycled `PyDict` from
    /// compile-time constant string keys that may contain duplicates (e.g.
    /// `{"a": f(), "a": g()}`), preserving CPython's first-key-position and
    /// last-value semantics and GC-tracking semantics without runtime key
    /// hashing.
    #[cold]
    #[inline(never)]
    pub(crate) fn fill_prehashed_str_keys(
        &mut self,
        keys: &[(Value, u64)],
        values: &[Value],
    ) -> bool {
        use indexmap::map::raw_entry_v1::{RawEntryApiV1, RawEntryMut};

        debug_assert!(self.entries.is_empty());
        debug_assert_eq!(keys.len(), values.len());
        debug_assert!(!keys.is_empty());
        debug_assert_eq!(self.live_object_key_count, 0);
        debug_assert_eq!(self.live_dynamic_key_count, 0);
        debug_assert!(self.python_hash_index.is_none());
        debug_assert!(self.python_hash_mutation_journal.is_none());

        let n = keys.len();
        if self.entries.capacity() < n {
            self.entries.reserve(n);
        }
        self.python_hash_initial_table_size = if n <= 5 {
            8
        } else {
            DictPythonHashIndex::table_size_for_capacity(n)
        };
        self.python_hash_initial_table_kind = DictKeyTableKind::Unicode;
        self.python_key_table_kind = DictKeyTableKind::Unicode;

        let mut needs_gc_track = false;
        let mut inserted = 0u64;
        for ((key, hash), value) in keys.iter().zip(values.iter()) {
            debug_assert!(key.is_str());
            debug_assert_eq!(
                *hash,
                PyKeyHasher::hash_str(key.as_str().unwrap_or("")),
                "precomputed const-key hash mismatch"
            );
            if !needs_gc_track && value.may_hold_references() && value_gc_may_be_tracked_heap(value)
            {
                needs_gc_track = true;
            }
            let key_str = key.as_str().unwrap_or("");
            match self.entries.raw_entry_mut_v1().from_hash(
                *hash,
                |existing| matches!(existing, PyKey::Str(s) if s.as_str() == Some(key_str)),
            ) {
                RawEntryMut::Occupied(mut occ) => {
                    occ.insert(value.clone());
                }
                RawEntryMut::Vacant(vac) => {
                    vac.insert_hashed_nocheck(*hash, PyKey::Str(key.clone()), value.clone());
                    inserted += 1;
                }
            }
        }
        self.structural_version = inserted;
        needs_gc_track
    }

    /// Populate an empty, freshly-initialized or recycled `PyDict` from a
    /// flat `[k0, v0, k1, v1, ...]` slice where the caller has verified that
    /// every key is an inline exact `int` (`as_inline_int().is_some()`) and no
    /// value is unset.
    #[inline]
    pub(crate) fn fill_inline_int_pairs(&mut self, pairs: &[Value]) -> bool {
        debug_assert!(self.entries.is_empty());
        debug_assert!(pairs.len().is_multiple_of(2) && !pairs.is_empty());
        debug_assert_eq!(self.live_object_key_count, 0);
        debug_assert_eq!(self.live_dynamic_key_count, 0);
        debug_assert!(self.python_hash_index.is_none());
        debug_assert!(self.python_hash_mutation_journal.is_none());

        let n = pairs.len() / 2;
        if self.entries.capacity() < n {
            self.entries.reserve(n);
        }
        self.python_hash_initial_table_size = if n <= 5 {
            8
        } else {
            DictPythonHashIndex::table_size_for_capacity(n)
        };
        self.python_hash_initial_table_kind = DictKeyTableKind::General;
        self.python_key_table_kind = DictKeyTableKind::General;

        let mut needs_gc_track = false;
        let mut inserted = 0u64;
        for [key_val, val] in pairs.as_chunks::<2>().0 {
            let key = key_val
                .as_inline_int()
                .expect("caller verified inline int keys");
            if !needs_gc_track && val.may_hold_references() && value_gc_may_be_tracked_heap(val) {
                needs_gc_track = true;
            }
            let (_, replaced) = self.entries.insert_full(PyKey::Int(key), val.clone());
            if replaced.is_none() {
                inserted += 1;
            }
        }
        self.structural_version = inserted;
        needs_gc_track
    }

    /// Reserve entry storage for `additional` more keys without touching the
    /// CPython hash-table size/kind model (unlike
    /// [`Self::with_capacity_and_hasher`], which seeds the modelled initial
    /// table size). Used by dict comprehensions, which in CPython start from an
    /// empty dict and grow incrementally.
    #[inline]
    pub fn reserve_entry_storage(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }

    pub fn extend(&mut self, entries: impl IntoIterator<Item = (PyKey, Value)>) {
        let entries = entries.into_iter();
        self.entries.reserve(entries.size_hint().0);
        for (key, value) in entries {
            self.insert(key, value);
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        let changed = !self.entries.is_empty();
        self.entries.clear();
        self.live_object_key_count = 0;
        self.live_dynamic_key_count = 0;
        self.python_hash_index = None;
        self.python_hash_mutation_journal = None;
        self.python_hash_initial_table_size = 0;
        self.python_hash_initial_table_kind = DictKeyTableKind::Unicode;
        self.python_key_table_kind = DictKeyTableKind::Unicode;
        self.gc.clear_pending_track();
        if changed {
            self.bump_structural_version();
        }
    }

    /// Clear all entries and reset metadata like [`Self::clear`], detaching the
    /// owned storage so the caller can drop keys and values after releasing
    /// its `RefCell<PyDict>` borrow (used by cyclic GC clearing).
    fn clear_detached(
        &mut self,
    ) -> (
        bool,
        IndexMap<PyKey, Value, PyKeyHasher>,
        Option<Box<DictPythonHashIndex>>,
    ) {
        let changed = !self.entries.is_empty();
        let entries = std::mem::take(&mut self.entries);
        let hash_index = self.python_hash_index.take();
        self.live_object_key_count = 0;
        self.live_dynamic_key_count = 0;
        self.python_hash_mutation_journal = None;
        self.python_hash_initial_table_size = 0;
        self.python_hash_initial_table_kind = DictKeyTableKind::Unicode;
        self.python_key_table_kind = DictKeyTableKind::Unicode;
        self.gc.clear_pending_track();
        if changed {
            self.bump_structural_version();
        }
        (changed, entries, hash_index)
    }

    #[inline]
    pub fn shift_remove<Q>(&mut self, key: &Q) -> Option<Value>
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        self.repair_poisoned_metadata();
        let index = self.entries.get_index_of(key)?;
        self.prepare_removal_history();
        let (stored_key, value) = self.entries.shift_remove_index(index)?;
        self.record_removed_key(index, &stored_key, false);
        Some(value)
    }

    #[inline]
    pub fn shift_remove_index(&mut self, index: usize) -> Option<(PyKey, Value)> {
        self.repair_poisoned_metadata();
        self.entries.get_index(index)?;
        self.prepare_removal_history();
        let removed = self.entries.shift_remove_index(index)?;
        self.record_removed_key(index, &removed.0, false);
        Some(removed)
    }

    #[inline]
    pub fn swap_remove<Q>(&mut self, key: &Q) -> Option<Value>
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        self.repair_poisoned_metadata();
        let index = self.entries.get_index_of(key)?;
        // `swap_remove` also reorders the last IndexMap entry. Preserve the
        // independent CPython compact-entry order before that rare mutation.
        self.ensure_python_hash_index();
        let (stored_key, value) = self.entries.swap_remove_index(index)?;
        self.record_removed_key(index, &stored_key, false);
        Some(value)
    }

    /// Remove and return the last insertion-order entry with precise metadata.
    /// This shadows `IndexMap::pop` so `dict.popitem()` cannot poison the
    /// wrapper through `DerefMut`.
    #[inline]
    pub fn pop(&mut self) -> Option<(PyKey, Value)> {
        self.repair_poisoned_metadata();
        let index = self.entries.len().checked_sub(1)?;
        self.prepare_removal_history();
        let removed = self.entries.pop()?;
        self.record_removed_key(index, &removed.0, true);
        Some(removed)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&PyKey, &mut Value) -> bool) {
        self.repair_poisoned_metadata();
        let had_history =
            self.python_hash_index.is_some() || self.python_hash_mutation_journal.is_some();
        self.ensure_python_hash_index();
        let mut removed_keys = Vec::new();
        let mut removed_object_count = 0usize;
        let mut removed_dynamic_count = 0usize;
        let mut needs_track = false;
        let check_atomic = self.gc.needs_atomic_check();
        self.entries.retain(|key, value| {
            let retain = keep(key, value);
            if !retain {
                removed_object_count += usize::from(matches!(key, PyKey::Object { .. }));
                removed_dynamic_count += usize::from(pykey_contains_object(key));
                removed_keys.push(key.clone());
            } else if check_atomic && !needs_track && value_gc_may_be_tracked(value) {
                needs_track = true;
            }
            retain
        });
        if needs_track {
            self.gc.mark_needs_track();
        }
        if removed_keys.is_empty() {
            if !had_history {
                self.python_hash_index = None;
            }
            return;
        }
        let index = self
            .python_hash_index
            .as_mut()
            .expect("retain installs a dict probe shadow before deleting");
        for key in &removed_keys {
            index.record_removed(key);
        }
        self.live_object_key_count -= removed_object_count;
        self.live_dynamic_key_count -= removed_dynamic_count;
        self.bump_structural_version();
    }

    #[inline]
    pub fn move_index(&mut self, from: usize, to: usize) {
        // OrderedDict keeps display order separately from the underlying dict
        // key table. Capture that table before IndexMap's presentation order
        // moves, otherwise a later lazy activation would replay the wrong
        // insertion history.
        self.ensure_python_hash_index();
        self.entries.move_index(from, to);
    }
}
