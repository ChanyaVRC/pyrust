#[inline]
fn dict_lookup_needs_python_hash_index(dict: &PyDict, probe_key: &PyKey) -> bool {
    if dict.has_python_hash_index() {
        return false;
    }

    match probe_key {
        // A top-level Object can compare equal to any non-Object key, whose
        // type-aware backing hash cannot be probed through the Object bucket.
        PyKey::Object { .. } => dict.may_have_non_object_key(),
        // Nested dynamic aggregates already share a native backing bucket
        // with one another. They need the unified shadow only when a plain
        // representation may be present as well.
        PyKey::Tuple(_) | PyKey::FrozenSet(_) if nested_object_tuple_key(probe_key) => {
            dict.may_have_non_dynamic_key()
        }
        // The inverse nested crossing, e.g. `(1,)` probing a stored `(K(),)`,
        // also needs the unified Python-hash probe sequence.
        PyKey::Tuple(_) | PyKey::FrozenSet(_) => dict.may_have_dynamic_key(),
        // Scalar primitive probes can reach top-level Objects through their
        // alternate native bucket. A nested aggregate cannot equal a scalar.
        _ => false,
    }
}

#[inline]
fn dict_lookup_requires_python_probe(dict: &PyDict, probe_key: &PyKey) -> bool {
    match probe_key {
        // These probes can dispatch equality against every representation in
        // their CPython chain. An exact native-map hit is not sufficient: an
        // earlier colliding key may run user `__eq__` first.
        PyKey::Object { .. } => dict.may_have_object_key(),
        // A precise homogeneous dict cannot need a cross-representation
        // probe here. If raw `DerefMut` access poisoned the metadata, however,
        // both conservative presence predicates are true; force lazy repair
        // before allowing an exact native-map hit to bypass earlier user
        // equality candidates.
        _ if !dict.has_python_hash_index() => dict_lookup_needs_python_hash_index(dict, probe_key),
        PyKey::Tuple(_) | PyKey::FrozenSet(_) if nested_object_tuple_key(probe_key) => true,
        // Plain aggregate keys can compare through nested user objects as well
        // as top-level Objects.
        PyKey::Tuple(_) | PyKey::FrozenSet(_) => {
            dict.python_hash_has_dynamic_candidate(pyrust_core::py_hash_pykey(probe_key) as u64)
        }
        // Scalar primitives can only cross to a top-level Object.
        _ => dict.python_hash_has_object_candidate(pyrust_core::py_hash_pykey(probe_key) as u64),
    }
}

/// Collect the set entries that need Python equality against `probe_key`
/// after its native `IndexSet` probe missed (#3714).
///
/// Each `PyKey` representation hashes into its own native bucket, so the
/// native probe only finds keys of the probe's own representation. Python
/// compares every same-hash key, so:
///
/// - a scalar primitive probe (`1`, `0.5`, `"x"`, `None`, `b"x"`, ...) can
///   only cross to a top-level Object, reached through one alternate bucket
///   probe on its Python hash;
/// - a plain tuple/frozenset probe can also cross to a tuple/frozenset that
///   nests an Object (side index) or to a top-level Object (alternate bucket);
/// - an Object probe (`Decimal(1)`, `Fraction(1, 2)`, user `__eq__`) and a
///   probe nesting one can equal any representation: they use the side index
///   whenever the set holds a key outside their own native bucket family, and
///   the plain Object/nested bucket walk for homogeneous sets.
///
/// The set's live key counters keep every homogeneous case free of side-index
/// construction.
fn collect_set_user_eq_candidates(set: &PySet, probe_key: &PyKey) -> Vec<PyKey> {
    match probe_key {
        PyKey::Object {
            hash: target_hash, ..
        } => {
            if set.may_have_non_object_key() {
                set.python_hash_candidates(*target_hash)
            } else if set.may_have_object_key() {
                collect_object_bucket_keys_set(
                    set,
                    probe_key,
                    |key| matches!(key, PyKey::Object { hash, .. } if hash == target_hash),
                )
            } else {
                Vec::new()
            }
        }
        PyKey::Tuple(_) | PyKey::FrozenSet(_) if key_contains_object(probe_key) => {
            if set.may_have_non_dynamic_key() || set.may_have_object_key() {
                set.python_hash_candidates(pyrust_core::py_hash_pykey(probe_key) as u64)
            } else {
                collect_object_bucket_keys_set(set, probe_key, nested_object_tuple_key)
            }
        }
        PyKey::Tuple(_) | PyKey::FrozenSet(_) if set.may_have_nested_object_key() => {
            // Plain aggregates of another shape were already decided by the
            // native probe; only dynamic entries can still compare equal.
            let mut candidates =
                set.python_hash_candidates(pyrust_core::py_hash_pykey(probe_key) as u64);
            candidates.retain(key_contains_object);
            candidates
        }
        _ if set.may_have_object_key() => {
            let python_hash = pyrust_core::py_hash_pykey(probe_key) as u64;
            collect_object_hash_bucket_keys_set(
                set,
                python_hash,
                |key| matches!(key, PyKey::Object { hash, .. } if *hash == python_hash),
            )
        }
        _ => Vec::new(),
    }
}

/// [`PySet::probe_may_cross_representation`] for a value accepted by
/// `ValueKeyRef::try_new`, which never is or nests a `PyKey::Object`: scalars
/// can only cross to a top-level Object, aggregates to any dynamic entry.
#[inline]
fn pure_value_probe_may_cross_representation(set: &PySet, key: &Value) -> bool {
    // A homogeneous set answers from one counter, before decoding the key.
    if !set.may_have_dynamic_key() {
        return false;
    }
    matches!(
        key.kind(),
        ValueKind::Tuple(_) | ValueKind::BuiltinObject { .. }
    ) || set.may_have_object_key()
}

/// Whether the native table answers a lookup of `key`, a value accepted by
/// `ValueKeyRef::try_new`, exactly as Python would: the dict holds no dynamic
/// key, or `key` is a scalar (which can only cross to a top-level Object) and
/// no Object key is live.
#[inline(always)]
fn pure_value_dict_probe_is_exact(dict: &PyDict, key: &Value) -> bool {
    !dict.may_have_dynamic_key()
        || (!matches!(
            key.kind(),
            ValueKind::Tuple(_) | ValueKind::BuiltinObject { .. }
        ) && !dict.may_have_object_key())
}

/// `receiver[key]` / `key in receiver` for an exact `dict` receiver, answered
/// by one native probe under one borrow, without cloning the receiver or
/// building a `PyKey` (#3722).
///
/// Applies when `key` is a pure value (`ValueKeyRef::try_new`) and
/// [`pure_value_dict_probe_is_exact`] holds; `found` then sees the stored
/// value or the definitive miss. `None` (not a dict, a key whose `__hash__` /
/// `__eq__` is Python code, or a dict that may hold an equal key of another
/// representation) sends the caller to [`Interpreter::dict_lookup_value`].
#[inline(always)]
pub(crate) fn exact_dict_pure_key_probe<R>(
    receiver: &Value,
    key: &Value,
    found: impl FnOnce(Option<&Value>) -> R,
) -> Option<R> {
    let dict = receiver.get_dict_rc()?.try_borrow().ok()?;
    let probe = pyrust_core::ValueKeyRef::try_new(key)?;
    if !pure_value_dict_probe_is_exact(&dict, key) {
        return None;
    }
    Some(found(dict.get(&probe)))
}

/// `key in receiver` for an exact `set` receiver under the same conditions as
/// [`Interpreter::set_lookup_value`]'s native answer (#3722): a hit, or a miss
/// that no entry of another representation can turn into a Python-equal hit.
/// `None` sends the caller to the Python-equality lookup.
#[inline(always)]
pub(crate) fn exact_set_pure_key_contains(receiver: &Value, key: &Value) -> Option<bool> {
    let set = receiver.as_set()?;
    let probe = pyrust_core::ValueKeyRef::try_new(key)?;
    if set.contains(&probe) {
        return Some(true);
    }
    (!pure_value_probe_may_cross_representation(&set, key)).then_some(false)
}

impl Interpreter {
    /// Look up a key in a dict using Python hash/equality semantics.
    ///
    /// IndexMap's `get` will find entries whose `PyKey` matches by
    /// pointer-identity (because `PyKey::Object`'s `PartialEq` defers to
    /// `Value::eq`, which uses `Rc::ptr_eq` for `PyInstance`).  When the
    /// fast path misses, same-Python-hash candidates whose backing-map hash
    /// differs are compared through user `__eq__`. Returns
    /// `Ok(Some((index, value)))` on a hit (index returned so callers can
    /// implement `pop`/`del`).
    ///
    /// Takes the receiver `&Value` (rather than `&IndexMap`) so the dict
    /// borrow can be scoped tightly: the fast path borrows for `get_full`
    /// only, and the `__eq__`-dispatching slow path borrows only long
    /// enough to extract the same-hash candidate list before dropping the
    /// borrow and running user code.  This avoids the O(N) whole-dict
    /// snapshot that callers used to have to make for soundness.
    #[inline]
    pub(crate) fn dict_lookup(
        &mut self,
        receiver: &Value,
        key: &PyKey,
    ) -> Result<Option<(usize, Value)>> {
        {
            let dict = receiver
                .as_dict()
                .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
            let exact = dict.get_full(key);
            if !dict.may_have_dynamic_key() && !key_contains_object(key) {
                return Ok(exact.map(|(idx, _, value)| (idx, value.clone())));
            }
        }
        self.dict_lookup_dynamic(receiver, key)
    }

    #[cold]
    #[inline(never)]
    fn dict_lookup_dynamic(
        &mut self,
        receiver: &Value,
        key: &PyKey,
    ) -> Result<Option<(usize, Value)>> {
        loop {
            // Fast path and slow-candidate snapshot share one narrow borrow.
            // The version is only observed once a user-equality candidate can
            // exist; ordinary homogeneous hits/misses do no restart work.
            let (candidate_keys, observed_version, activate_hash_index) = {
                let dict = receiver
                    .as_dict()
                    .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
                let exact = dict.get_full(key);
                if !dict.may_have_dynamic_key() && !key_contains_object(key) {
                    return Ok(exact.map(|(idx, _, value)| (idx, value.clone())));
                }
                if !dict_lookup_requires_python_probe(&dict, key)
                    && let Some((idx, _, value)) = exact
                {
                    return Ok(Some((idx, value.clone())));
                }
                if !dict_may_have_user_eq_candidate(&dict, key) {
                    return Ok(None);
                }
                if dict_lookup_needs_python_hash_index(&dict, key) {
                    (Vec::new(), 0, true)
                } else {
                    (
                        collect_dict_user_eq_candidates(&dict, key),
                        dict.structural_version(),
                        false,
                    )
                }
            };

            if activate_hash_index {
                receiver
                    .dict_ensure_python_hash_index()
                    .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
                continue;
            }

            let mut restart = false;
            for cand in candidate_keys {
                let equal = self.pykeys_user_eq(&cand, key)?;
                let changed = receiver
                    .dict_with(|dict| dict.structural_version() != observed_version)
                    .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
                if changed {
                    // `__eq__` changed the key table. The candidate snapshot
                    // and its probe order are stale, so restart from the live
                    // dict (which may now have an exact fast-path match).
                    restart = true;
                    break;
                }
                if equal && let Some(entry) = self.dict_entry_by_key(receiver, &cand)? {
                    // A value-only rewrite leaves the version stable. Re-fetch
                    // the exact key so the returned value is the live one.
                    return Ok(Some(entry));
                }
            }
            if !restart {
                return Ok(None);
            }
        }
    }

    /// Recover the `(index, value)` of an entry by its exact stored key.
    /// `key` must be a key cloned from the dict's own bucket (so `Object`
    /// matches by `Rc::ptr_eq` and `None` matches `None`), making this a
    /// single O(bucket) probe rather than a full scan.
    fn dict_entry_by_key(&self, receiver: &Value, key: &PyKey) -> Result<Option<(usize, Value)>> {
        let dict = receiver
            .as_dict()
            .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
        Ok(dict.get_full(key).map(|(idx, _, v)| (idx, v.clone())))
    }

    /// `dict_lookup` variant that takes the `PyDict` directly.  Used by
    /// callers that already hold a `&PyDict` (typically because they
    /// own/snapshotted the dict, so aliasing with mutable access is
    /// impossible).  Prefer [`Self::dict_lookup`] for new call sites — it
    /// scopes the dict borrow tightly without a whole-dict clone.
    pub(crate) fn dict_lookup_in(
        &mut self,
        dict: &PyDict,
        key: &PyKey,
    ) -> Result<Option<(usize, Value)>> {
        let exact = dict.get_full(key);
        if !dict.may_have_dynamic_key() && !key_contains_object(key) {
            return Ok(exact.map(|(idx, _, value)| (idx, value.clone())));
        }
        if !dict_lookup_requires_python_probe(dict, key)
            && let Some((idx, _, v)) = exact
        {
            return Ok(Some((idx, v.clone())));
        }
        if !dict_may_have_user_eq_candidate(dict, key) {
            return Ok(None);
        }
        for cand in collect_dict_user_eq_candidates(dict, key) {
            if self.pykeys_user_eq(&cand, key)?
                && let Some((idx, _, value)) = dict.get_full(&cand)
            {
                return Ok(Some((idx, value.clone())));
            }
        }
        Ok(None)
    }

    /// Zero-allocation dict lookup directly from a `&Value` key (#454).
    ///
    /// Probes with [`pyrust_core::ValueKeyRef`] when `key` is a pure non-dynamic
    /// hashable value and the dict has no dynamic key that could match it,
    /// avoiding `PyKey` construction (`Box<[PyKey]>`, `Box<BigInt>`, or RC
    /// bumps). Dynamic keys and mixed dicts fall back to `value_to_pykey` +
    /// `dict_lookup` so user `__hash__` runs at most once and CPython probe-order
    /// `__eq__` is preserved.
    #[inline]
    pub(crate) fn dict_lookup_value(
        &mut self,
        receiver: &Value,
        key: &Value,
    ) -> Result<Option<(usize, Value)>> {
        if let Some(probe) = pyrust_core::ValueKeyRef::try_new(key) {
            {
                let dict = receiver
                    .as_dict()
                    .ok_or_else(|| PyError::runtime("internal: expected dict".to_string()))?;
                if pure_value_dict_probe_is_exact(&dict, key) {
                    return Ok(dict.get_full(&probe).map(|(idx, _, v)| (idx, v.clone())));
                }
            }
            let py_key = key
                .to_key()
                .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
            return self.dict_lookup(receiver, &py_key);
        }
        let py_key = self.value_to_pykey(key)?;
        self.dict_lookup(receiver, &py_key)
    }

    /// Zero-allocation set lookup directly from a `&Value` key (#454).
    #[inline]
    pub(crate) fn set_lookup_value(
        &mut self,
        receiver: &Value,
        key: &Value,
    ) -> Result<Option<usize>> {
        if let Some(probe) = pyrust_core::ValueKeyRef::try_new(key) {
            {
                let set = receiver
                    .as_set()
                    .ok_or_else(|| PyError::runtime("internal: expected set".to_string()))?;
                let hit = set.get_index_of(&probe);
                if hit.is_some() || !pure_value_probe_may_cross_representation(&set, key) {
                    return Ok(hit);
                }
            }
            let py_key = key
                .to_key()
                .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
            return self.set_lookup(receiver, &py_key);
        }
        let py_key = self.value_to_pykey(key)?;
        self.set_lookup(receiver, &py_key)
    }

    /// Zero-allocation `&PySet` lookup directly from a `&Value` key (#454).
    /// Used by `frozenset` membership checks (`item in fs`).
    #[inline]
    pub(crate) fn set_lookup_in_value(
        &mut self,
        set: &PySet,
        key: &Value,
    ) -> Result<Option<usize>> {
        if let Some(probe) = pyrust_core::ValueKeyRef::try_new(key) {
            let hit = set.get_index_of(&probe);
            if hit.is_some() || !pure_value_probe_may_cross_representation(set, key) {
                return Ok(hit);
            }
            let py_key = key
                .to_key()
                .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
            return self.set_lookup_in(set, &py_key);
        }
        let py_key = self.value_to_pykey(key)?;
        self.set_lookup_in(set, &py_key)
    }

    /// Check whether a set contains `key`, dispatching user `__eq__` for
    /// `PyKey::Object` keys (issue #368).  Returns the entry index so
    /// callers can implement `discard`/`remove`.
    ///
    /// Takes the receiver `&Value` so the set borrow is scoped tightly —
    /// see [`Self::dict_lookup`] for the rationale.
    pub(crate) fn set_lookup(&mut self, receiver: &Value, key: &PyKey) -> Result<Option<usize>> {
        let candidate_keys = {
            let set = receiver
                .as_set()
                .ok_or_else(|| PyError::runtime("internal: expected set".to_string()))?;
            if let Some(idx) = set.get_index_of(key) {
                return Ok(Some(idx));
            }
            // Probe only the keys sharing the lookup key's Python hash
            // (issues #2060 / #3714), across every `PyKey` representation.
            collect_set_user_eq_candidates(&set, key)
        };
        // The set borrow is released: user `__eq__` may freely re-enter.
        for cand in candidate_keys {
            if self.pykeys_user_eq(&cand, key)? {
                return self.set_index_by_key(receiver, &cand);
            }
        }
        if let PyKey::Object { value: target, .. } = key
            && pyrust_builtins::memoryview::is_memoryview(target)
            && let Ok(bytes) = pyrust_builtins::memoryview::to_bytes_checked(target)
        {
            let probe = PyKey::Bytes(Value::bytes(bytes));
            let hit = {
                let set = receiver
                    .as_set()
                    .ok_or_else(|| PyError::runtime("internal: expected set".to_string()))?;
                set.get_index_of(&probe)
            };
            if let Some(idx) = hit {
                let bytes_val = crate::interpreter::key_to_value(probe);
                if self.values_user_eq(&bytes_val, target)? {
                    return Ok(Some(idx));
                }
            }
        }
        Ok(None)
    }

    /// Recover the index of a set entry by its exact stored key (a key cloned
    /// from the set's own bucket).  A single O(bucket) probe, not a full scan.
    fn set_index_by_key(&self, receiver: &Value, key: &PyKey) -> Result<Option<usize>> {
        let set = receiver
            .as_set()
            .ok_or_else(|| PyError::runtime("internal: expected set".to_string()))?;
        Ok(set.get_index_of(key))
    }

    /// `set_lookup` variant that takes the `IndexSet` directly — for
    /// callers that already hold a `&IndexSet`.  Prefer
    /// [`Self::set_lookup`] for new call sites.
    pub(crate) fn set_lookup_in(&mut self, set: &PySet, key: &PyKey) -> Result<Option<usize>> {
        if let Some(idx) = set.get_index_of(key) {
            return Ok(Some(idx));
        }
        // Probe only the keys sharing the lookup key's Python hash
        // (issues #2060 / #3714), across every `PyKey` representation.
        for cand in collect_set_user_eq_candidates(set, key) {
            if self.pykeys_user_eq(&cand, key)? {
                return Ok(set.get_index_of(&cand));
            }
        }
        if let PyKey::Object { value: target, .. } = key
            && pyrust_builtins::memoryview::is_memoryview(target)
            && let Ok(bytes) = pyrust_builtins::memoryview::to_bytes_checked(target)
        {
            let probe = PyKey::Bytes(Value::bytes(bytes));
            if let Some(idx) = set.get_index_of(&probe) {
                let bytes_val = crate::interpreter::key_to_value(probe);
                if self.values_user_eq(&bytes_val, target)? {
                    return Ok(Some(idx));
                }
            }
        }
        Ok(None)
    }

    /// Equality-only lookup for immutable set snapshots.
    ///
    /// Frozenset equality is part of recursive dict-key equality. Its elements
    /// can therefore cross the same `PyKey::Object`/primitive backing-hash
    /// boundary as the outer dict key. Scan the immutable snapshot in its
    /// retained candidate order and dispatch stored-left equality only for
    /// same-Python-hash candidates. The exact check stays inside that walk so
    /// an earlier user key cannot be skipped by a later native-map hit.
    pub(crate) fn set_lookup_candidates_in_python_eq(
        &mut self,
        key: &PyKey,
        candidates: &[&PyKey],
    ) -> Result<bool> {
        let key_is_dynamic = key_contains_object(key);
        for &candidate in candidates {
            if candidate == key {
                return Ok(true);
            }
            if (key_is_dynamic || key_contains_object(candidate))
                && self.pykeys_user_eq(candidate, key)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
