impl Value {
    /// Scoped read access to the dict.
    #[inline(always)]
    pub fn dict_with<R>(&self, f: impl FnOnce(&PyDict) -> R) -> Option<R> {
        let rc = self.dict_rc()?;
        Some(f(&rc.borrow()))
    }

    /// Install the dict's lazy Python-hash probe cache without reporting a
    /// Python-visible mutation. The cache changes neither keys nor values and
    /// therefore must not invalidate namespace or collection observers.
    pub fn dict_ensure_python_hash_index(&self) -> Option<()> {
        let rc = self.dict_rc()?;
        rc.borrow_mut().ensure_python_hash_index();
        Some(())
    }

    /// Apply insertion-only key-table preparation without reporting a logical
    /// dict mutation. The following insertion/replacement owns that observer
    /// notification.
    pub fn dict_prepare_python_insert(&self, key: &PyKey) -> Option<()> {
        let rc = self.dict_rc()?;
        rc.borrow_mut().prepare_python_insert(key);
        Some(())
    }

    /// Scoped mutable access to the dict.
    pub fn dict_with_mut<R>(&self, f: impl FnOnce(&mut PyDict) -> R) -> Option<R> {
        let rc = self.dict_rc()?;
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let (result, module) = mutate_dict(rc, f);
            notify_module_namespace_if(rc, module);
            crate::environment::notify_namespace_dict_mutation(rc);
            return Some(result);
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let (result, module) = mutate_dict(rc, f);
        finish_tracked_dict_mutation(mutation_state, before, rc, false);
        notify_module_namespace_if(rc, module);
        crate::environment::notify_namespace_dict_mutation(rc);
        Some(result)
    }

    /// Move one exact dict entry to another insertion-order index.
    ///
    /// This is the storage primitive for operations such as
    /// `OrderedDict.move_to_end`: unlike remove + insert, it preserves the
    /// stored key and value objects.  A real move advances both the ordinary
    /// mutation version and the entry-order generation observed by ordered
    /// iterators.  It does not touch removal/reinsertion watches or compact
    /// dict layout bookkeeping because the entry set and length are unchanged.
    /// Moving an entry to its current index is a true no-op.
    pub fn dict_move_index(&self, from: usize, to: usize) -> Result<bool> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_move_index receiver is not a dict".to_string(),
            )
        })?;
        let len = rc.borrow().len();
        if from >= len || to >= len {
            return Err(PyError::runtime(format!(
                "internal: dict_move_index index out of bounds ({from} -> {to}, len {len})"
            )));
        }
        if from == to {
            return Ok(false);
        }

        let mutation_state = active_collection_mutation_state(dict_container_key(rc));
        if let Some(state) = &mutation_state {
            capture_pre_mutation_dict_keys_rc(state, rc);
        }
        let ((), module) = mutate_dict(rc, |dict| dict.move_index(from, to));
        notify_module_namespace_if(rc, module);
        if let Some(state) = mutation_state {
            state
                .entry_order
                .set(state.entry_order.get().wrapping_add(1));
            bump_active_collection_mutation_state(Some(state), None);
        }
        crate::environment::notify_namespace_dict_mutation(rc);
        Ok(true)
    }

    /// `dict[key] = value`.
    pub fn dict_insert(&self, key: PyKey, value: Value) -> Result<Option<Value>> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_insert receiver is not a dict".to_string(),
            )
        })?;
        let namespace_key = if crate::environment::namespace_alias_tracking_active()
            && matches!(&key, PyKey::Str(_))
        {
            Some(key.clone())
        } else {
            None
        };
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let (replaced, module) = mutate_dict(rc, |dict| dict.insert(key, value));
            notify_module_namespace_if(rc, module);
            if let Some(PyKey::Str(key)) = namespace_key.as_ref()
                && let Some(name) = key.as_str()
            {
                crate::environment::notify_namespace_dict_key_mutation(rc, name);
            }
            return Ok(replaced);
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let (replaced, module) = mutate_dict(rc, |dict| dict.insert(key, value));
        finish_tracked_dict_mutation(mutation_state, before, rc, false);
        notify_module_namespace_if(rc, module);
        if let Some(PyKey::Str(key)) = namespace_key.as_ref()
            && let Some(name) = key.as_str()
        {
            crate::environment::notify_namespace_dict_key_mutation(rc, name);
        }
        Ok(replaced)
    }

    /// Replace the value of an existing dict entry using a borrowed probe key
    /// (e.g. [`ValueKeyRef`] or [`StrKey`]) without allocating a `PyKey` (#454).
    ///
    /// Returns `Ok(Ok(old_value))` on a hit (having updated `PyDict` table
    /// kind, `CollectionMutationState` version, and namespace-alias mirrors
    /// identically to [`Self::dict_insert`]), or `Ok(Err(value))` on a miss so
    /// the caller can construct the owned `PyKey` and insert.
    pub fn dict_replace_existing<Q>(
        &self,
        key: &Q,
        key_is_str: bool,
        str_name: Option<&str>,
        value: Value,
    ) -> Result<std::result::Result<Value, Value>>
    where
        Q: ?Sized + Hash + indexmap::Equivalent<PyKey>,
    {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_replace_existing receiver is not a dict".to_string(),
            )
        })?;
        let value_may_track = value.may_hold_references();
        let (old, module, needs_track) = {
            let mut dict = rc.borrow_mut();
            dict.prepare_python_insert_is_str(key_is_str);
            let module = dict.is_module_namespace();
            let track_value =
                value_may_track && dict.gc.needs_atomic_check() && value_gc_may_be_tracked(&value);
            match dict.replace_existing_value_unchecked(key, value) {
                Ok(old) => (old, module, track_value),
                Err(value) => return Ok(Err(value)),
            }
        };
        if needs_track {
            gc_track_dict_lazy(rc);
        }
        if let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) {
            capture_pre_mutation_dict_keys_rc(&mutation_state, rc);
            bump_active_collection_mutation_state(Some(mutation_state), None);
        }
        notify_module_namespace_if(rc, module);
        if crate::environment::namespace_alias_tracking_active()
            && let Some(name) = str_name
        {
            crate::environment::notify_namespace_dict_key_mutation(rc, name);
        }
        Ok(Ok(old))
    }

    /// `dict[key] = value` for a key accepted by [`ValueKeyRef::try_new`]
    /// into a dict whose key table holds no dynamic key (#3722).
    ///
    /// No stored key then is, or nests, a `PyKey::Object`, so native key
    /// equality is Python equality: the replace-or-insert decision, CPython's
    /// unicode-to-general table preparation and the store share one mutable
    /// borrow. An `int`, `str` or other unboxed scalar key is stored with a
    /// single table probe; an existing boxed key (tuple, frozenset, big int,
    /// bytes, complex) is updated without building a `PyKey`.
    /// Observers are notified exactly as [`Self::dict_replace_existing`] and
    /// [`Self::dict_insert`] notify them: live-iterator mutation state, the
    /// escaped native-module namespace token, and namespace-alias mirrors of
    /// a string key. A replaced value is dropped after the borrow ends.
    ///
    /// `key` and `value` may be borrowed straight from interpreter registers:
    /// neither is read through that borrow once an observer that can rewrite
    /// registers (a namespace-alias mirror) has run.
    ///
    /// Returns `false`, having changed nothing, when `self` is not a dict, the
    /// key is not pure, the dict may hold a dynamic key (poisoned metadata
    /// included), or the dict is already borrowed. The caller then takes its
    /// Python-equality path.
    #[inline]
    pub fn dict_store_pure_key(&self, key: &Value, value: &Value) -> bool {
        let Some(rc) = self.dict_rc() else {
            return false;
        };
        match top16(key.0) {
            TAG_INT => {
                let int_val = ((key.0 << 16) as i64) >> 16;
                let may_track = value.may_hold_references();
                let (replaced, module, needs_gc_check) = {
                    let Ok(mut dict) = rc.try_borrow_mut() else {
                        return false;
                    };
                    if dict.may_have_dynamic_key() {
                        return false;
                    }
                    if active_collection_mutation_state(dict_container_key(rc)).is_some() {
                        drop(dict);
                        return self.dict_store_pure_key_tracked(rc, key, value);
                    }
                    dict.prepare_python_insert_is_str(false);
                    let replaced = dict
                        .insert_primitive_prepared_unchecked(PyKey::Int(int_val), value.clone());
                    let needs_gc_check = may_track && dict.gc.needs_atomic_check();
                    (replaced, dict.is_module_namespace(), needs_gc_check)
                };
                if needs_gc_check {
                    maybe_track_dict_for_value(rc, value);
                }
                drop(replaced);
                notify_module_namespace_if(rc, module);
                true
            }
            TAG_STR => {
                use indexmap::map::raw_entry_v1::{RawEntryApiV1, RawEntryMut};

                let may_track = value.may_hold_references();
                let (replaced, module, needs_gc_check) = {
                    let Ok(mut dict) = rc.try_borrow_mut() else {
                        return false;
                    };
                    if dict.may_have_dynamic_key() {
                        return false;
                    }
                    if active_collection_mutation_state(dict_container_key(rc)).is_some() {
                        drop(dict);
                        return self.dict_store_pure_key_tracked(rc, key, value);
                    }
                    dict.prepare_python_insert_is_str(true);
                    let hash = hash_str_value_one(key);
                    let next_index = dict.entries.len();
                    // Single hash + single probe: update existing entries in
                    // place without cloning & dropping `PyKey::Str` (preserving
                    // Python existing-key identity and eliminating heap `str`
                    // refcount churn on updates, #4206).
                    let replaced = match dict.entries.raw_entry_mut_v1().from_hash(
                        hash,
                        |existing| matches!(existing, PyKey::Str(s) if str_values_eq(key, s)),
                    ) {
                        RawEntryMut::Occupied(mut occ) => Some(occ.insert(value.clone())),
                        RawEntryMut::Vacant(vac) => {
                            vac.insert_hashed_nocheck(hash, PyKey::Str(key.clone()), value.clone());
                            dict.record_inserted_index(next_index, false, false);
                            None
                        }
                    };
                    let needs_gc_check = may_track && dict.gc.needs_atomic_check();
                    (replaced, dict.is_module_namespace(), needs_gc_check)
                };
                if needs_gc_check {
                    maybe_track_dict_for_value(rc, value);
                }
                drop(replaced);
                notify_module_namespace_if(rc, module);
                if crate::environment::namespace_alias_tracking_active() {
                    // The alias mirror writes interpreter registers, which may
                    // hold `key` itself, and a short string's bytes live inside
                    // its Value: name the key from an owned copy.
                    let key = key.clone();
                    if let Some(name) = key.as_str() {
                        crate::environment::notify_namespace_dict_key_mutation(rc, name);
                    }
                }
                true
            }
            _ => self.dict_store_pure_key_other(rc, key, value),
        }
    }

    /// Single-borrow, single-hash, single-probe fast path for the fused
    /// `d[k] = d.get(k, default) + delta` counter-increment idiom (#4210).
    ///
    /// Handles exact `dict` receivers with pure inline/heap `str` or inline
    /// `int` keys, inline `int`/`bool` defaults, and `i64` deltas when no
    /// dynamic keys or live iterators/watches are active on `self`.
    ///
    /// - Existing entry with an inline `int` or `bool` value whose sum with
    ///   `delta_i64` fits in `i64`: updates the value slot in place with zero
    ///   key clones, zero allocations, one hash, and one table probe.
    /// - Vacant entry (when `default_i64 + delta_i64` fits in `i64`): inserts
    ///   the new entry directly in the same probe.
    /// - Any other case (non-dict, non-`str`/non-inline-`int` key, dynamic
    ///   keys, live iterator/watch, non-inline-int/bool existing value, `i64`
    ///   overflow, or already-borrowed dict): returns `false` leaving `self`
    ///   untouched so the VM runs exact 3-step Python semantics.
    #[inline]
    pub fn dict_get_add_store_inline_int(
        &self,
        key: &Value,
        default_i64: i64,
        delta_i64: i64,
    ) -> bool {
        use indexmap::map::raw_entry_v1::{RawEntryApiV1, RawEntryMut};

        let Some(default_sum) = default_i64.checked_add(delta_i64) else {
            return false;
        };
        let Some(rc) = self.dict_rc() else {
            return false;
        };
        match top16(key.0) {
            TAG_STR => {
                let module = {
                    let Ok(mut dict) = rc.try_borrow_mut() else {
                        return false;
                    };
                    if dict.may_have_dynamic_key()
                        || active_collection_mutation_state(dict_container_key(rc)).is_some()
                    {
                        return false;
                    }
                    // Safe before probing: if `dict` is non-empty, precise
                    // metadata already has `Unicode` or `General` (so this is a
                    // no-op even if `Occupied` later bails); if empty, the probe
                    // is guaranteed `Vacant` and `default_sum` is pre-validated.
                    dict.prepare_python_insert_is_str(true);
                    let hash = hash_str_value_one(key);
                    let next_index = dict.entries.len();
                    match dict.entries.raw_entry_mut_v1().from_hash(
                        hash,
                        |existing| matches!(existing, PyKey::Str(s) if str_values_eq(key, s)),
                    ) {
                        RawEntryMut::Occupied(mut occ) => {
                            let cur = occ.get();
                            let existing_i64 = if let Some(n) = cur.as_inline_int() {
                                n
                            } else if cur.is_bool() {
                                i64::from(cur.as_bool())
                            } else {
                                return false;
                            };
                            let Some(sum) = existing_i64.checked_add(delta_i64) else {
                                return false;
                            };
                            *occ.get_mut() = Value::int(sum);
                        }
                        RawEntryMut::Vacant(vac) => {
                            vac.insert_hashed_nocheck(
                                hash,
                                PyKey::Str(key.clone()),
                                Value::int(default_sum),
                            );
                            dict.record_inserted_index(next_index, false, false);
                        }
                    }
                    dict.is_module_namespace()
                };
                notify_module_namespace_if(rc, module);
                if crate::environment::namespace_alias_tracking_active() {
                    let key = key.clone();
                    if let Some(name) = key.as_str() {
                        crate::environment::notify_namespace_dict_key_mutation(rc, name);
                    }
                }
                true
            }
            TAG_INT => {
                let int_val = ((key.0 << 16) as i64) >> 16;
                let probe_key = PyKey::Int(int_val);
                let module = {
                    let Ok(mut dict) = rc.try_borrow_mut() else {
                        return false;
                    };
                    if dict.may_have_dynamic_key()
                        || active_collection_mutation_state(dict_container_key(rc)).is_some()
                    {
                        return false;
                    }
                    // Safe before probing: if `dict` is `Unicode` or `Unknown`,
                    // an `int` key cannot match any existing entry, so the probe
                    // is guaranteed `Vacant` and `default_sum` is pre-validated.
                    // If `General`, `prepare_python_insert_is_str(false)` is a no-op.
                    dict.prepare_python_insert_is_str(false);
                    let hash = int_key_bucket_hash(int_val);
                    let next_index = dict.entries.len();
                    match dict
                        .entries
                        .raw_entry_mut_v1()
                        .from_hash(hash, |existing| *existing == probe_key)
                    {
                        RawEntryMut::Occupied(mut occ) => {
                            let cur = occ.get();
                            let existing_i64 = if let Some(n) = cur.as_inline_int() {
                                n
                            } else if cur.is_bool() {
                                i64::from(cur.as_bool())
                            } else {
                                return false;
                            };
                            let Some(sum) = existing_i64.checked_add(delta_i64) else {
                                return false;
                            };
                            *occ.get_mut() = Value::int(sum);
                        }
                        RawEntryMut::Vacant(vac) => {
                            vac.insert_hashed_nocheck(hash, probe_key, Value::int(default_sum));
                            dict.record_inserted_index(next_index, false, false);
                        }
                    }
                    dict.is_module_namespace()
                };
                notify_module_namespace_if(rc, module);
                true
            }
            _ => false,
        }
    }

    /// Out-of-line tail of [`Self::dict_store_pure_key`] for non-inline-int /
    /// non-str pure keys (`bool`, `float`, `None`, `BigInt`, `bytes`, `tuple`,
    /// `complex`, `frozenset`, boxed `PyInt64`).
    #[cold]
    #[inline(never)]
    fn dict_store_pure_key_other(
        &self,
        rc: &Rc<RefCell<PyDict>>,
        key: &Value,
        value: &Value,
    ) -> bool {
        let Some(probe) = ValueKeyRef::try_new(key) else {
            return false;
        };
        let may_track = key.may_hold_references() || value.may_hold_references();
        let (replaced, module, needs_gc_check) = {
            let Ok(mut dict) = rc.try_borrow_mut() else {
                return false;
            };
            if dict.may_have_dynamic_key() {
                return false;
            }
            if active_collection_mutation_state(dict_container_key(rc)).is_some() {
                drop(dict);
                return self.dict_store_pure_key_tracked(rc, key, value);
            }
            dict.prepare_python_insert_is_str(false);
            let replaced = if let Some(owned) = cheap_owned_key(key, false) {
                dict.insert_primitive_prepared_unchecked(owned, value.clone())
            } else {
                match dict.replace_existing_value_unchecked(&probe, value.clone()) {
                    Ok(old) => Some(old),
                    Err(value) => {
                        let owned = key
                            .to_key()
                            .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
                        dict.insert_primitive_prepared_unchecked(owned, value);
                        None
                    }
                }
            };
            let needs_gc_check = may_track && dict.gc.needs_atomic_check();
            (replaced, dict.is_module_namespace(), needs_gc_check)
        };
        if needs_gc_check {
            maybe_track_dict_for_values(rc, key, value);
        }
        drop(replaced);
        notify_module_namespace_if(rc, module);
        true
    }

    /// [`Self::dict_store_pure_key`] while a live iterator or watch observes
    /// this dict: the replace and insert halves keep their own tracked
    /// mutation bookkeeping.
    #[cold]
    #[inline(never)]
    fn dict_store_pure_key_tracked(
        &self,
        rc: &Rc<RefCell<PyDict>>,
        key: &Value,
        value: &Value,
    ) -> bool {
        match rc.try_borrow() {
            Ok(dict) if !dict.may_have_dynamic_key() => {}
            _ => return false,
        }
        // Owned for the same register-aliasing reason as the untracked
        // namespace notification above.
        let key = key.clone();
        let Some(probe) = ValueKeyRef::try_new(&key) else {
            return false;
        };
        match self.dict_replace_existing(&probe, key.is_str(), key.as_str(), value.clone()) {
            Ok(Ok(_replaced)) => true,
            Ok(Err(value)) => {
                let owned = key
                    .to_key()
                    .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
                self.dict_insert(owned, value).is_ok()
            }
            Err(_) => false,
        }
    }

    /// `dict.shift_remove(key)`.
    pub fn dict_shift_remove(&self, key: &PyKey) -> Result<Option<Value>> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_shift_remove receiver is not a dict".to_string(),
            )
        })?;
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let (removed, module) = mutate_dict(rc, |dict| dict.shift_remove(key));
            notify_module_namespace_if(rc, module && removed.is_some());
            if removed.is_some()
                && let PyKey::Str(key) = key
                && let Some(name) = key.as_str()
            {
                crate::environment::notify_namespace_dict_key_mutation(rc, name);
            }
            return Ok(removed);
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let (removed, module) = mutate_dict(rc, |dict| dict.shift_remove(key));
        finish_tracked_dict_mutation(mutation_state, before, rc, false);
        notify_module_namespace_if(rc, module && removed.is_some());
        if removed.is_some()
            && let PyKey::Str(key) = key
            && let Some(name) = key.as_str()
        {
            crate::environment::notify_namespace_dict_key_mutation(rc, name);
        }
        Ok(removed)
    }

    /// Remove several exact stored keys in one stable, linear pass.
    ///
    /// The caller must supply keys obtained from this dictionary (or otherwise
    /// already resolve Python-level equality).  This core layer deliberately
    /// performs no user `__eq__` dispatch.  [`IndexMap::retain`] preserves the
    /// relative insertion order of every surviving entry.
    ///
    /// Active iterator bookkeeping observes this as one mutation transaction:
    /// the tracker receives the total removal count and every watched key that
    /// disappeared, so size-change and terminal-reinsertion diagnostics remain
    /// equivalent to repeated [`Self::dict_shift_remove`] calls without their
    /// repeated O(n) compaction.  An empty key list is a true no-op and does not
    /// advance the mutation version.
    pub fn dict_shift_remove_many(&self, keys: Vec<PyKey>) -> Result<usize> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_shift_remove_many receiver is not a dict".to_string(),
            )
        })?;
        if keys.is_empty() {
            return Ok(0);
        }

        let keys: IndexSet<PyKey, FxBuildHasher> = keys.into_iter().collect();
        let remove = |dict: &mut PyDict| {
            let old_len = dict.len();
            dict.retain(|key, _| !keys.contains(key));
            old_len - dict.len()
        };
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let (removed, module) = mutate_dict(rc, remove);
            if removed != 0 {
                notify_module_namespace_if(rc, module);
                crate::environment::notify_namespace_dict_mutation(rc);
            }
            return Ok(removed);
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let (removed, module) = mutate_dict(rc, remove);
        finish_tracked_dict_mutation(mutation_state, before, rc, false);
        if removed != 0 {
            notify_module_namespace_if(rc, module);
            crate::environment::notify_namespace_dict_mutation(rc);
        }
        Ok(removed)
    }

    /// `dict.clear()`.
    pub fn dict_clear(&self) -> Result<()> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named("TypeError", "dict_clear receiver is not a dict".to_string())
        })?;
        let clear = |dict: &mut PyDict| {
            let changed = !dict.is_empty();
            dict.clear();
            changed
        };
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let (changed, module) = mutate_dict(rc, clear);
            if changed {
                notify_module_namespace_if(rc, module);
                crate::environment::notify_namespace_dict_mutation(rc);
            }
            return Ok(());
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let (changed, module) = mutate_dict(rc, clear);
        finish_tracked_dict_mutation(mutation_state, before, rc, true);
        if changed {
            notify_module_namespace_if(rc, module);
            crate::environment::notify_namespace_dict_mutation(rc);
        }
        Ok(())
    }

    /// `dict.update(snapshot)`.
    pub fn dict_extend(&self, snapshot: Vec<(PyKey, Value)>) -> Result<()> {
        let rc = self.dict_rc().ok_or_else(|| {
            PyError::named(
                "TypeError",
                "dict_extend receiver is not a dict".to_string(),
            )
        })?;
        let changed = !snapshot.is_empty();
        // A bulk update still has exact storage keys. Preserve that information
        // for namespace aliases instead of degrading to an opaque full-mirror
        // refresh. The thread-local gate keeps ordinary dictionaries on the
        // allocation-free path.
        let namespace_names = if crate::environment::namespace_alias_tracking_active() {
            snapshot
                .iter()
                .filter_map(|(key, _)| match key {
                    PyKey::Str(key) => key.as_str().map(str::to_owned),
                    _ => None,
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let Some(mutation_state) = active_collection_mutation_state(dict_container_key(rc)) else {
            let ((), module) = mutate_dict(rc, |dict| dict.extend(snapshot));
            if changed {
                notify_module_namespace_if(rc, module);
                for name in &namespace_names {
                    crate::environment::notify_namespace_dict_key_mutation(rc, name);
                }
            }
            return Ok(());
        };
        let mutation_state = Some(mutation_state);
        let before = begin_tracked_dict_mutation(&mutation_state, rc);
        let ((), module) = mutate_dict(rc, |dict| dict.extend(snapshot));
        finish_tracked_dict_mutation(mutation_state, before, rc, false);
        if changed {
            notify_module_namespace_if(rc, module);
            for name in &namespace_names {
                crate::environment::notify_namespace_dict_key_mutation(rc, name);
            }
        }
        Ok(())
    }
}

/// Run one storage mutation under the dict's mutable borrow, synchronously
/// register the dict with the cyclic GC if the mutation introduced its first
/// non-atomic entry (#3922), and report from the same borrow whether the dict
/// is an escaped native-module namespace (#3593).
#[inline(always)]
fn mutate_dict<R>(rc: &Rc<RefCell<PyDict>>, f: impl FnOnce(&mut PyDict) -> R) -> (R, bool) {
    let (result, module, needs_track) = {
        let mut dict = rc.borrow_mut();
        let result = f(&mut dict);
        (
            result,
            dict.is_module_namespace(),
            dict.gc.is_pending_track(),
        )
    };
    if needs_track {
        gc_track_dict_lazy(rc);
    }
    (result, module)
}

/// Synchronously register a previously atomic-only dict with the cyclic GC
/// immediately after its mutable borrow ends (#3922). Kept out-of-line so the
/// common already-tracked / atomic-only mutation paths stay compact.
#[cold]
#[inline(never)]
fn gc_track_dict_lazy(rc: &Rc<RefCell<PyDict>>) {
    gc_track(rc);
}

#[cold]
#[inline(never)]
fn maybe_track_dict_for_value(rc: &Rc<RefCell<PyDict>>, value: &Value) {
    if value_gc_may_be_tracked(value) {
        gc_track(rc);
    }
}

/// Out-of-line `MAINTAIN_TRACKING` check for `dict_store_pure_key` when either
/// `key` or `value` is heap-tagged (`may_hold_references()`) and the dict is
/// still atomic-untracked. Keeps `dict_store_pure_key` zero-overhead on
/// unboxed-scalar / string stores (e.g., `dictcomp_range`, `dictcomp_items`).
#[cold]
#[inline(never)]
fn maybe_track_dict_for_values(rc: &Rc<RefCell<PyDict>>, key: &Value, value: &Value) {
    if value_gc_may_be_tracked(key) || value_gc_may_be_tracked(value) {
        gc_track(rc);
    }
}

/// The owned `PyKey` of a key accepted by [`ValueKeyRef::try_new`] when
/// building it costs at most a refcount bump: `int` and `str` straight from
/// the NaN-box tag (what `Value::to_key` returns for them), other unboxed
/// scalars through `to_key`. `None` for boxed keys (tuple, frozenset, big
/// int, bytes, complex), which are updated in place and converted only on a
/// miss.
#[inline(always)]
fn cheap_owned_key(key: &Value, key_is_str: bool) -> Option<PyKey> {
    if let Some(int) = key.as_int() {
        return Some(PyKey::Int(int));
    }
    if key_is_str {
        return Some(PyKey::Str(key.clone()));
    }
    if key.may_hold_references() {
        return None;
    }
    key.to_key()
}

/// Advance the owning module's mutation token after a mutation of an escaped
/// native-module namespace dict. Must run after the dict borrow is released.
#[inline(always)]
fn notify_module_namespace_if(rc: &Rc<RefCell<PyDict>>, module: bool) {
    if module {
        crate::environment::notify_module_namespace_dict_mutation(rc);
    }
}
