impl NativeIterFrame {
    /// Construct an unguarded iterator over an owned element snapshot.
    pub(crate) fn new(items: Vec<Value>, type_name: &'static str) -> Self {
        NativeIterFrame {
            source: NativeIterSource::Materialized(items),
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a native frame for an API that exposes a real generator.
    pub(crate) fn generator(items: Vec<Value>) -> Self {
        NativeIterFrame {
            source: NativeIterSource::Materialized(items),
            pos: 0,
            type_name: "generator",
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Generator,
        }
    }

    /// Construct a live dict/set cursor. `kind` is 0/1/2 for dict
    /// keys/values/items and 3 for set keys.
    pub(crate) fn live_keys(container: Value, kind: u8, type_name: &'static str) -> Self {
        let len = live_collection_len(&container).unwrap_or(0);
        let cursor = if kind == 3 {
            LiveKeyCursor::set(&container)
        } else {
            LiveKeyCursor::dict(&container, kind, len)
        };
        NativeIterFrame {
            source: NativeIterSource::LiveKeys {
                container,
                cursor: Box::new(cursor),
            },
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct an independent live iterator over an `instance_dict` proxy.
    pub(crate) fn instance_dict(proxy: Value) -> Self {
        let recorded_len = pyrust_builtins::instance_dict::iter_visible_len(&proxy)
            .expect("instance_dict iterator requires an instance_dict proxy");
        NativeIterFrame {
            source: NativeIterSource::InstanceDict {
                proxy,
                recorded_len,
                size_changed: false,
                reverse: false,
            },
            pos: 0,
            type_name: "dict_keyiterator",
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct an independent live reverse iterator over an `instance_dict`
    /// proxy (`reversed(obj.__dict__)`, `reversed(vars(obj))`, issue #2957).
    pub(crate) fn reverse_instance_dict(proxy: Value) -> Self {
        let recorded_len = pyrust_builtins::instance_dict::iter_visible_len(&proxy)
            .expect("instance_dict reverse iterator requires an instance_dict proxy");
        NativeIterFrame {
            source: NativeIterSource::InstanceDict {
                proxy,
                recorded_len,
                size_changed: false,
                reverse: true,
            },
            pos: 0,
            type_name: "dict_reversekeyiterator",
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct an O(1) live iterator over a list or tuple.
    pub(crate) fn indexed(source: Value, type_name: &'static str) -> Self {
        debug_assert!(matches!(
            source.kind(),
            ValueKind::List(_) | ValueKind::Tuple(_)
        ));
        NativeIterFrame {
            source: NativeIterSource::Indexed(source),
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a reverse iterator with a fixed initial length and live
    /// per-index reads.
    pub(crate) fn reverse_indexed(source: Value, len: usize, type_name: &'static str) -> Self {
        NativeIterFrame {
            source: NativeIterSource::ReverseIndexed {
                value: source,
                next_index: len,
            },
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct the generic `reversed` cursor used by tuple, str, bytes and
    /// bytearray. Its typed class provenance is distinct from specialised
    /// reverse-indexed frames such as `list_reverseiterator`; `type_name`
    /// remains presentation metadata only.
    pub(crate) fn generic_reversed(source: Value, len: usize) -> Self {
        NativeIterFrame {
            source: NativeIterSource::ReverseIndexed {
                value: source,
                next_index: len,
            },
            pos: 0,
            type_name: "reversed",
            class: Some(NativeIteratorClass::Reversed),
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a descending walk over a live mapping's entries.
    pub(crate) fn reverse_dict(container: Value, kind: u8, type_name: &'static str) -> Self {
        NativeIterFrame {
            source: NativeIterSource::ReverseDict(Box::new(ReverseDictCursor::new(
                container, kind,
            ))),
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// The recorded length of a freshly built reverse-dict frame.
    fn reverse_dict_recorded_len(&self) -> usize {
        match &self.source {
            NativeIterSource::ReverseDict(cursor) => cursor.recorded_len(),
            _ => 0,
        }
    }

    /// Construct a dict-view iterator that keeps key order stable while
    /// resolving values from the live mapping at each step.
    pub(crate) fn dict_view(
        dict: pyrust_builtins::dict_views::DictRc,
        keys: Vec<PyKey>,
        kind: pyrust_builtins::dict_views::DictViewKind,
        type_name: &'static str,
    ) -> Self {
        NativeIterFrame {
            source: NativeIterSource::DictView { dict, keys, kind },
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a live, allocation-free iterator over deque storage.
    pub(crate) fn deque(
        data: pyrust_builtins::deque_storage::DequeData,
        replacement: DequeIteratorReplacement,
        reverse: bool,
        consumed: usize,
    ) -> Self {
        let len = data.borrow().len();
        let pos = consumed.min(len);
        let remaining = len - pos;
        let class = if reverse {
            NativeIteratorClass::DequeReverse
        } else {
            NativeIteratorClass::Deque
        };
        NativeIterFrame {
            source: NativeIterSource::Deque {
                data,
                remaining,
                reverse,
                replacement,
            },
            pos,
            type_name: class.full_type_name(),
            class: Some(class),
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a guarded deque iterator from provider-validated storage.
    pub(crate) fn guarded_deque(
        data: pyrust_builtins::deque_storage::DequeData,
        counter: pyrust_builtins::deque_storage::DequeMutationState,
        container: Value,
        replacement: DequeIteratorReplacement,
        reverse: bool,
        consumed: usize,
    ) -> Self {
        let version = counter.get();
        let mut frame = Self::deque(data, replacement, reverse, consumed);
        frame.guard = Some(Box::new(NativeIterGuard {
            container,
            version,
            kind: GuardVersion::DequeState {
                counter,
                exhaust_after_raise: reverse,
            },
            msg: "deque mutated during iteration",
            exhaust_first: false,
            failed: false,
            ordered_watch: None,
        }));
        frame
    }

    /// Construct a lazy iterator over immutable bytes.
    pub(crate) fn bytes(value: Value, type_name: &'static str) -> Self {
        debug_assert!(matches!(value.kind(), ValueKind::Bytes(_)));
        NativeIterFrame {
            source: NativeIterSource::Bytes(value),
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Construct a live indexed walk over a `bytearray`'s buffer.
    ///
    /// `None` when `value` is not a `bytearray`, so callers can use this as the
    /// classification test as well as the constructor.
    pub(crate) fn bytearray(value: Value, type_name: &'static str) -> Option<Self> {
        let data = pyrust_builtins::bytearray::as_bytearray_rc(&value)?;
        Some(NativeIterFrame {
            source: NativeIterSource::Bytearray {
                carrier: value,
                data,
            },
            pos: 0,
            type_name,
            class: Some(NativeIteratorClass::Bytearray),
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        })
    }

    /// Construct a bytearray iterator whose Python reduction owner differs
    /// from the primitive buffer used by the indexed hot path (a subclass).
    pub(crate) fn bytearray_with_carrier(
        carrier: Value,
        backing: &Value,
        type_name: &'static str,
    ) -> Option<Self> {
        let data = pyrust_builtins::bytearray::as_bytearray_rc(backing)?;
        Some(NativeIterFrame {
            source: NativeIterSource::Bytearray { carrier, data },
            pos: 0,
            type_name,
            class: Some(NativeIteratorClass::Bytearray),
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        })
    }

    /// Construct a lazy UTF-8/CESU-8 codepoint iterator.
    pub(crate) fn string(value: Value, type_name: &'static str) -> Self {
        debug_assert!(matches!(value.kind(), ValueKind::Str(_)));
        NativeIterFrame {
            source: NativeIterSource::String { value, byte_pos: 0 },
            pos: 0,
            type_name,
            class: None,
            guard: None,
            exhausted: false,
            copy_policy: NativeIterCopyPolicy::Reducible,
        }
    }

    /// Whether this frame is an unguarded element walk: no mutation guard, and
    /// a source that produces one element per position from its own storage
    /// with no Python protocol step and no failure mode.
    ///
    /// `guard` is only ever installed at construction and `source` only ever
    /// transitions to `Exhausted`, so a frame that answers `true` keeps
    /// answering `true`. A loop may therefore classify the cell once and reuse
    /// [`advance_element`](Self::advance_element) for the rest of the walk.
    #[inline]
    pub(crate) fn is_unguarded_element_source(&self) -> bool {
        self.guard.is_none()
            && matches!(
                self.source,
                NativeIterSource::Materialized(_)
                    | NativeIterSource::Indexed(_)
                    | NativeIterSource::ReverseIndexed { .. }
                    | NativeIterSource::Bytes(_)
                    | NativeIterSource::Bytearray { .. }
                    | NativeIterSource::String { .. }
                    | NativeIterSource::Exhausted { .. }
            )
    }

    /// Advance a frame classified by
    /// [`is_unguarded_element_source`](Self::is_unguarded_element_source).
    ///
    /// Produces exactly what [`advance`](Self::advance) would for those
    /// sources, minus the guard, live-cursor, and fallible protocol arms that
    /// classification ruled out. Live `Indexed` and `ReverseIndexed` sources
    /// are still read at the current position, so a list or bytearray mutated
    /// mid-iteration is observed by the same index walk.
    #[inline]
    pub(crate) fn advance_element(&mut self) -> Option<Value> {
        debug_assert!(self.is_unguarded_element_source());
        if self.exhausted {
            return None;
        }
        let pos = self.pos;
        let item = match &mut self.source {
            NativeIterSource::Indexed(value) => indexed_sequence_item(value, pos),
            NativeIterSource::ReverseIndexed { value, next_index } => {
                reverse_indexed_item(value, next_index)
            }
            NativeIterSource::Materialized(items) => items.get(pos).cloned(),
            NativeIterSource::Bytes(value) => match value.kind() {
                ValueKind::Bytes(bytes) => bytes.get(pos).map(|byte| Value::int(*byte as i64)),
                _ => None,
            },
            NativeIterSource::Bytearray { data, .. } => {
                data.borrow().get(pos).map(|byte| Value::int(*byte as i64))
            }
            NativeIterSource::String { value, byte_pos } => {
                match value
                    .as_str()
                    .and_then(|text| pyrust_core::cesu8_next_codepoint(text, *byte_pos))
                {
                    Some((codepoint, next_pos)) => {
                        *byte_pos = next_pos;
                        Some(Value::string(pyrust_core::cesu8_encode_codepoint(
                            codepoint,
                        )))
                    }
                    None => None,
                }
            }
            _ => None,
        };
        match item {
            Some(item) => {
                self.pos = pos + 1;
                Some(item)
            }
            None => {
                self.latch_exhausted();
                None
            }
        }
    }

    #[inline]
    pub(crate) fn source_len(&self) -> usize {
        match &self.source {
            NativeIterSource::Materialized(items) => items.len(),
            NativeIterSource::LiveKeys { container, cursor } => live_collection_len(container)
                .unwrap_or_else(|| cursor.yielded_len())
                .max(cursor.yielded_len()),
            NativeIterSource::InstanceDict { recorded_len, .. } => *recorded_len,
            NativeIterSource::Indexed(value) => match value.kind() {
                ValueKind::List(items) => items.len(),
                ValueKind::Tuple(items) => items.len(),
                _ => 0,
            },
            NativeIterSource::ReverseIndexed { next_index, .. } => {
                self.pos.saturating_add(*next_index)
            }
            NativeIterSource::ReverseDict(cursor) => self.pos.saturating_add(cursor.next_index),
            NativeIterSource::DictView { keys, .. } => keys.len(),
            NativeIterSource::Deque { remaining, .. } => self.pos.saturating_add(*remaining),
            NativeIterSource::Bytes(value) => match value.kind() {
                ValueKind::Bytes(bytes) => bytes.len(),
                _ => 0,
            },
            NativeIterSource::Bytearray { data, .. } => data.borrow().len(),
            NativeIterSource::String { value, .. } => value.as_str().map_or(0, str::len),
            NativeIterSource::Exhausted { .. } => 0,
        }
    }

    #[inline]
    fn source_item(&mut self, index: usize) -> Result<Option<Value>> {
        match &mut self.source {
            NativeIterSource::Materialized(items) => Ok(items.get(index).cloned()),
            NativeIterSource::LiveKeys { container, cursor } => {
                let item = advance_live_key_cursor(container, cursor)?;
                Ok(item.map(|item| match item {
                    LiveDictViewItem::Item(value) => value,
                    LiveDictViewItem::Pair(key, value) => Value::tuple_pair(key, value),
                }))
            }
            NativeIterSource::InstanceDict {
                proxy,
                recorded_len,
                size_changed,
                reverse,
            } => {
                let live_len =
                    pyrust_builtins::instance_dict::iter_visible_len(proxy).ok_or_else(|| {
                        PyError::runtime("instance_dict iterator lost its proxy".into())
                    })?;
                if *size_changed || live_len != *recorded_len {
                    *size_changed = true;
                    return Err(PyError::runtime(
                        "dictionary changed size during iteration".to_string(),
                    ));
                }
                let target_index = if *reverse {
                    let Some(rev_idx) = (*recorded_len).checked_sub(index + 1) else {
                        return Ok(None);
                    };
                    rev_idx
                } else {
                    index
                };
                Ok(pyrust_builtins::instance_dict::iter_visible_key_at(
                    proxy,
                    target_index,
                ))
            }
            NativeIterSource::Indexed(value) => match value.kind() {
                ValueKind::List(items) => Ok(items.get(index).cloned()),
                ValueKind::Tuple(items) => Ok(items.get(index).cloned()),
                _ => Ok(None),
            },
            NativeIterSource::ReverseIndexed { value, next_index } => {
                Ok(reverse_indexed_item(value, next_index))
            }
            NativeIterSource::ReverseDict(cursor) => {
                Ok(advance_reverse_dict_cursor(cursor)?.map(|item| match item {
                    LiveDictViewItem::Item(value) => value,
                    LiveDictViewItem::Pair(key, value) => Value::tuple(vec![key, value]),
                }))
            }
            NativeIterSource::DictView { dict, keys, kind } => {
                let Some(key) = keys.get(index) else {
                    return Ok(None);
                };
                let map = dict.borrow();
                let value = match kind {
                    pyrust_builtins::dict_views::DictViewKind::Keys => key_to_value(key.clone()),
                    pyrust_builtins::dict_views::DictViewKind::Values => {
                        map.get(key).cloned().ok_or_else(|| {
                            PyError::runtime("dictionary keys changed during iteration".to_string())
                        })?
                    }
                    pyrust_builtins::dict_views::DictViewKind::Items => {
                        let value = map.get(key).cloned().ok_or_else(|| {
                            PyError::runtime("dictionary keys changed during iteration".to_string())
                        })?;
                        Value::tuple(vec![key_to_value(key.clone()), value])
                    }
                };
                Ok(Some(value))
            }
            NativeIterSource::Deque {
                data,
                remaining,
                reverse,
                ..
            } => {
                if *remaining == 0 {
                    return Ok(None);
                }
                let item_index = if *reverse { *remaining - 1 } else { index };
                let item = data.borrow().get(item_index).cloned();
                if item.is_some() {
                    *remaining -= 1;
                }
                Ok(item)
            }
            NativeIterSource::Bytes(value) => Ok(match value.kind() {
                ValueKind::Bytes(bytes) => bytes.get(index).map(|byte| Value::int(*byte as i64)),
                _ => None,
            }),
            NativeIterSource::Bytearray { data, .. } => Ok(data
                .borrow()
                .get(index)
                .map(|byte| Value::int(*byte as i64))),
            NativeIterSource::String { value, byte_pos } => {
                let Some(text) = value.as_str() else {
                    return Ok(None);
                };
                let Some((codepoint, next_pos)) =
                    pyrust_core::cesu8_next_codepoint(text, *byte_pos)
                else {
                    return Ok(None);
                };
                *byte_pos = next_pos;
                Ok(Some(Value::string(pyrust_core::cesu8_encode_codepoint(
                    codepoint,
                ))))
            }
            NativeIterSource::Exhausted { .. } => Ok(None),
        }
    }

    /// Drain all remaining elements and permanently exhaust the iterator.
    pub(crate) fn drain_remaining(&mut self) -> Result<Vec<Value>> {
        if self.exhausted {
            return Ok(Vec::new());
        }
        // Match `advance`: a reverse deque cursor with no creation quota left
        // is terminal before mutation is diagnosed. Forward deque iterators
        // deliberately retain mutation-first ordering at the same boundary.
        if matches!(
            self.source,
            NativeIterSource::Deque {
                remaining: 0,
                reverse: true,
                ..
            }
        ) {
            self.latch_exhausted();
            return Ok(Vec::new());
        }
        // Same ordering `advance` uses: a provider that asks for
        // exhaustion-first never reports a mutation to a cursor already at its
        // end, so draining one yields nothing instead of raising.
        if self.guard.as_ref().is_some_and(|guard| guard.exhaust_first)
            && self.pos >= self.source_len()
        {
            self.latch_exhausted();
            return Ok(Vec::new());
        }
        self.guard_check()?;
        let len = self.source_len();
        let mut remaining = Vec::with_capacity(len.saturating_sub(self.pos));
        loop {
            let index = self.pos;
            let Some(value) = self.source_item(index)? else {
                break;
            };
            remaining.push(value);
            self.pos += 1;
        }
        self.exhausted = true;
        if !matches!(self.source, NativeIterSource::Deque { .. }) {
            self.source = NativeIterSource::Exhausted {
                copy_kind: self.source.exhausted_copy_kind(),
            };
        }
        Ok(remaining)
    }

    fn latch_exhausted(&mut self) {
        self.exhausted = true;
        if matches!(
            self.source,
            NativeIterSource::Indexed(_)
                | NativeIterSource::ReverseIndexed { .. }
                | NativeIterSource::ReverseDict(_)
                | NativeIterSource::LiveKeys { .. }
                | NativeIterSource::InstanceDict { .. }
                | NativeIterSource::DictView { .. }
                | NativeIterSource::Bytes(_)
                | NativeIterSource::Bytearray { .. }
                | NativeIterSource::String { .. }
        ) {
            self.source = NativeIterSource::Exhausted {
                copy_kind: self.source.exhausted_copy_kind(),
            };
        }
    }

    /// Check a dict/set/deque/provider-tagged mapping mutation guard.
    #[inline]
    fn guard_check(&mut self) -> Result<()> {
        // Live-key cursors own a shared mutation generation and perform their
        // size read only when that generation changes.
        if matches!(&self.source, NativeIterSource::LiveKeys { .. }) {
            return Ok(());
        }
        // A reverse dict cursor owns the same generation, and its guard reads
        // the mapping's length only once that generation moves.
        if let NativeIterSource::ReverseDict(cursor) = &mut self.source
            && !reverse_dict_needs_guard(cursor)
        {
            return Ok(());
        }
        let Some(guard) = &mut self.guard else {
            return Ok(());
        };
        let live = match &guard.kind {
            GuardVersion::Size => live_collection_len(&guard.container).map(|len| len as i64),
            GuardVersion::DequeState { counter, .. } => Some(counter.get()),
        };
        // An ordered mapping is diagnosed on two independent facts, so either
        // one reaching the provider is enough: a relink that restores the
        // length before the next step leaves `live` matching (#2931).
        let relinked = guard
            .ordered_watch
            .as_ref()
            .is_some_and(|watch| watch.relinked());
        if relinked || live != Some(guard.version) {
            guard.failed = true;
            let (message, exhaust_after_raise) = if let Some(watch) = &guard.ordered_watch {
                let outcome =
                    ordered_mapping_guard_outcome(&guard.container, guard.version as usize, watch);
                (outcome.message, outcome.exhaust_after_raise)
            } else {
                // CPython stamps `di_used` / `si_used` with -1 on the first
                // size report, so no later length can match and the error is
                // re-raised for the rest of the iterator's life — including
                // after the container is restored to its original size
                // (#2915). A provider guard keeps its own recorded length,
                // which its outcome logic still needs.
                guard.version = -1;
                (
                    guard.msg,
                    matches!(
                        &guard.kind,
                        GuardVersion::DequeState {
                            exhaust_after_raise: true,
                            ..
                        }
                    ),
                )
            };
            // A provider whose guard reports once leaves the iterator
            // permanently exhausted, so every later step is plain
            // StopIteration instead of a re-raise. Latching before returning
            // keeps that true for `next()` and for native consumers alike.
            if exhaust_after_raise {
                self.latch_exhausted();
            } else if let NativeIterSource::ReverseDict(cursor) = &mut self.source {
                // Keep the stamped guard reachable: a reverse cursor otherwise
                // skips it while its mutation generation stays put.
                cursor.size_changed = true;
            }
            return Err(PyError::runtime(message.to_string()));
        }
        Ok(())
    }

    /// Advance one element while preserving permanent exhaustion and mutation
    /// guard ordering.
    #[inline]
    pub(crate) fn advance(&mut self) -> Result<Option<Value>> {
        if self.exhausted {
            return Ok(None);
        }
        // A reverse deque cursor whose creation quota is already consumed is
        // terminal before mutation is diagnosed. Forward deque iterators keep
        // CPython's mutation-first ordering at the same boundary.
        if matches!(
            self.source,
            NativeIterSource::Deque {
                remaining: 0,
                reverse: true,
                ..
            }
        ) {
            self.latch_exhausted();
            return Ok(None);
        }
        if let NativeIterSource::LiveKeys { container, cursor } = &mut self.source {
            if cursor.frozen_keys.is_some() {
                match next_frozen_key_step(cursor) {
                    FrozenKeyStep::Item(value) => {
                        self.pos += 1;
                        return Ok(Some(value));
                    }
                    FrozenKeyStep::Exhausted => {
                        self.exhausted = true;
                        self.source = NativeIterSource::Exhausted {
                            copy_kind: self.source.exhausted_copy_kind(),
                        };
                        return Ok(None);
                    }
                    FrozenKeyStep::Slow => {}
                }
            } else if cursor.pre_mutation_watch.is_some() {
                match next_positional_dict_step(cursor) {
                    PositionalDictStep::Item(value) => {
                        self.pos += 1;
                        return Ok(Some(value));
                    }
                    PositionalDictStep::Pair(key, value) => {
                        self.pos += 1;
                        return Ok(Some(Value::tuple_pair(key, value)));
                    }
                    PositionalDictStep::Exhausted => {
                        self.exhausted = true;
                        self.source = NativeIterSource::Exhausted {
                            copy_kind: self.source.exhausted_copy_kind(),
                        };
                        return Ok(None);
                    }
                    PositionalDictStep::Slow => {}
                }
            } else if cursor.snapshot.is_some() {
                match advance_stable_snapshot_cursor(container, cursor)? {
                    StableSnapshotAdvance::Item(item) => {
                        self.pos += 1;
                        return Ok(Some(match item {
                            LiveDictViewItem::Item(value) => value,
                            LiveDictViewItem::Pair(key, value) => Value::tuple_pair(key, value),
                        }));
                    }
                    StableSnapshotAdvance::Exhausted => {
                        self.exhausted = true;
                        self.source = NativeIterSource::Exhausted {
                            copy_kind: self.source.exhausted_copy_kind(),
                        };
                        return Ok(None);
                    }
                    StableSnapshotAdvance::Changed => {}
                }
            }
        }
        // Most guarded iterators report structural mutation before touching a
        // key/value that may no longer exist. A provider can request
        // exhaustion-first behavior for its snapshotted cursor.
        if self.guard.as_ref().is_some_and(|guard| guard.exhaust_first)
            && self.pos >= self.source_len()
        {
            self.latch_exhausted();
            return Ok(None);
        }
        self.guard_check()?;
        let pos = self.pos;
        if let Some(item) = self.source_item(pos)? {
            self.pos += 1;
            return Ok(Some(item));
        }
        self.latch_exhausted();
        Ok(None)
    }
}

/// Read the next descending item from a `ReverseIndexed` source without
/// escaping a list/bytearray `RefCell` borrow.
///
/// The initial length is captured in `next_index` at construction; each step
/// decrements `next_index` and reads the live container at that index, so
/// element replacement is visible, later appends are ignored, and shrinking
/// below `next_index` ends the walk (matching CPython's `listreviter_next` /
/// `reversed_next`).
#[inline]
fn reverse_indexed_item(value: &Value, next_index: &mut usize) -> Option<Value> {
    let index = next_index.checked_sub(1)?;
    *next_index = index;
    if let Some(items) = value.as_list() {
        return items.get(index).cloned();
    }
    if let Some(items) = value.as_tuple() {
        return items.get(index).cloned();
    }
    reverse_indexed_item_other(value, index)
}

#[cold]
#[inline(never)]
fn reverse_indexed_item_other(value: &Value, index: usize) -> Option<Value> {
    match value.kind() {
        ValueKind::Bytes(bytes) => bytes.get(index).map(|byte| Value::int(*byte as i64)),
        ValueKind::Str(_) => {
            let len = value.str_codepoint_len_for_index();
            if index >= len {
                None
            } else {
                let (start, end) = value.str_codepoint_byte_range(index);
                Some(value.string_slice(start, end))
            }
        }
        _ => pyrust_builtins::bytearray::as_bytearray_rc(value).and_then(|data| {
            data.borrow()
                .get(index)
                .map(|byte| Value::int(*byte as i64))
        }),
    }
}

impl Interpreter {
    /// Invoke a class-owned protocol descriptor for a concrete native iterator.
    pub(crate) fn call_native_iterator_unbound(
        &mut self,
        args: &[ExpandedCallArg],
        expected: NativeIteratorClass,
        method: &str,
    ) -> Result<Value> {
        let owner = expected.full_type_name();
        let method_descriptor = matches!(method, "__length_hint__" | "__reduce__" | "__setstate__");
        let receiver = args
            .first()
            .filter(|arg| arg.name.is_none())
            .map(|arg| arg.value.clone())
            .ok_or_else(|| {
                if method_descriptor {
                    pyrust_core::descriptor_needs_arg!(method, owner, method)
                } else {
                    pyrust_core::descriptor_needs_arg!(method, owner)
                }
            })?;
        if native_iterator_class(&receiver) != Some(expected) {
            let actual = full_type_name_str(&receiver);
            return Err(if method_descriptor {
                pyrust_core::descriptor_requires!(method, owner, actual, method)
            } else {
                pyrust_core::descriptor_requires!(method, owner, actual)
            });
        }
        let rest = args.get(1..).unwrap_or_default();
        if rest.iter().any(|arg| arg.name.is_some()) {
            // A slot wrapper (`__next__`) and a method descriptor
            // (`__length_hint__`) word the keyword refusal differently.
            return Err(if method_descriptor {
                pyrust_core::type_err!("{owner}.{method}() takes no keyword arguments")
            } else {
                pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
            });
        }
        let expected_args = usize::from(matches!(method, "__setstate__" | "__getattribute__"));
        if rest.len() != expected_args {
            return Err(match method {
                "__setstate__" => pyrust_core::type_err!(
                    "{owner}.{method}() takes exactly one argument ({} given)",
                    rest.len()
                ),
                "__length_hint__" | "__reduce__" => pyrust_core::type_err!(
                    "{owner}.{method}() takes no arguments ({} given)",
                    rest.len()
                ),
                _ => wrapper_arity_error(expected_args, rest.len()),
            });
        }
        match method {
            "__iter__" => Ok(receiver),
            "__next__" => self.call_next(&receiver, None),
            // A legacy `__getitem__` cursor over an object without `__len__`
            // reports `NotImplemented`, as CPython's `seqiter` does.
            "__length_hint__" => self
                .builtin_iterator_length_hint_value(&receiver)
                .map(|hint| hint.unwrap_or_else(Value::not_implemented)),
            "__reduce__" => native_iterator_reduce(&receiver, expected),
            "__getattribute__" => {
                let name = rest[0].value.as_str().ok_or_else(|| {
                    pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        full_type_name_str(&rest[0].value)
                    )
                })?;
                self.get_attr(&receiver, name)
            }
            "__setstate__" => {
                self.call_generator_method(receiver, method, vec![rest[0].value.clone()])
            }
            _ => unreachable!("unknown native iterator protocol method"),
        }
    }
}

#[cfg(test)]
mod bytearray_frame_tests {
    use pyrust_core::Value;

    use super::{NativeIterFrame, NativeIterSource};

    fn frame(bytes: &[u8]) -> (Value, NativeIterFrame) {
        let value = pyrust_builtins::bytearray::bytearray(bytes.to_vec());
        let frame = NativeIterFrame::bytearray(value.clone(), "bytearray_iterator")
            .expect("a bytearray must classify as a live indexed walk");
        (value, frame)
    }

    /// Dropping `Bytearray` from the unguarded classification is invisible to
    /// the parity fixtures — the generic adapter yields exactly the same live
    /// elements — but costs ~2.9x on `enumerate(bytearray)`, because the loop
    /// then steps the pair through the protocol instead of the shared cursor.
    /// Only a direct assertion pins it (#2921).
    #[test]
    fn bytearray_frame_is_an_unguarded_element_source() {
        let (_value, frame) = frame(b"ab");
        assert!(frame.guard.is_none());
        assert!(frame.is_unguarded_element_source());
    }

    /// The element walk re-reads the buffer's size on every step, and the
    /// exhaustion it reaches is permanent — CPython's `bytearray_iterator`
    /// drops its buffer reference on the first `StopIteration`.
    #[test]
    fn bytearray_element_walk_reads_the_live_buffer_then_latches() {
        let (value, mut frame) = frame(b"ab");
        let data = pyrust_builtins::bytearray::as_bytearray_rc(&value).expect("bytearray storage");

        assert_eq!(frame.advance_element().and_then(|v| v.as_int()), Some(97));
        data.borrow_mut().push(99);
        assert_eq!(frame.advance_element().and_then(|v| v.as_int()), Some(98));
        assert_eq!(frame.advance_element().and_then(|v| v.as_int()), Some(99));
        assert!(frame.advance_element().is_none());

        data.borrow_mut().push(100);
        assert!(frame.advance_element().is_none());
        assert!(matches!(frame.source, NativeIterSource::Exhausted { .. }));
    }

    #[test]
    fn reverse_indexed_frame_is_an_unguarded_element_source() {
        let list = Value::list(vec![Value::int(10), Value::int(20), Value::int(30)]);
        let frame = NativeIterFrame::reverse_indexed(list, 3, "list_reverseiterator");
        assert!(frame.guard.is_none());
        assert!(frame.is_unguarded_element_source());
    }

    #[test]
    fn reverse_indexed_element_walk_observes_live_mutation_then_latches() {
        let list = Value::list(vec![
            Value::int(10),
            Value::int(20),
            Value::int(30),
            Value::int(40),
        ]);
        let mut frame = NativeIterFrame::reverse_indexed(list.clone(), 4, "list_reverseiterator");

        // Append after construction is ignored; in-place replacement is observed.
        list.list_push(Value::int(50)).expect("list push");
        assert_eq!(frame.advance_element().and_then(|v| v.as_int()), Some(40));
        list.list_with_mut(|items| items[2] = Value::int(300))
            .expect("list");
        assert_eq!(frame.advance_element().and_then(|v| v.as_int()), Some(300));

        // Shrink below next_index (1) ends the walk and latches exhaustion.
        list.list_with_mut(|items| items.truncate(1)).expect("list");
        assert!(frame.advance_element().is_none());
        assert!(matches!(frame.source, NativeIterSource::Exhausted { .. }));

        // Growing back does not resurrect the exhausted reverse iterator.
        list.list_push(Value::int(999)).expect("list push");
        assert!(frame.advance_element().is_none());
    }
}
