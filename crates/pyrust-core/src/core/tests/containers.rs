#[test]
fn collection_mutation_state_is_shared_and_unobserved_after_last_iterator() {
    let dict = Value::dict(PyDict::default());
    let first = dict.dict_iteration_mutation_state().unwrap();
    let second = dict.dict_iteration_mutation_state().unwrap();
    assert!(first.same_backing(&second));
    assert_eq!(observed_collection_count(), 1);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));

    dict.dict_insert(PyKey::str_from("key"), Value::int(1))
        .unwrap();
    assert_eq!(first.version(), 1);
    assert_eq!(second.version(), 1);

    drop(first);
    assert_eq!(observed_collection_count(), 1);
    drop(second);
    // The registration is retained for the next iterator over the same
    // backing store, but it is no longer observed: writes must stop paying
    // for generation tracking exactly as they did when it was dropped.
    assert_eq!(observed_collection_count(), 0);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));

    dict.dict_insert(PyKey::str_from("unobserved"), Value::int(2))
        .unwrap();

    let reused = dict.dict_iteration_mutation_state().unwrap();
    assert_eq!(reused.version(), 1);
    assert_eq!(observed_collection_count(), 1);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));

    dict.dict_insert(PyKey::str_from("observed"), Value::int(3))
        .unwrap();
    assert_eq!(reused.version(), 2);
}

#[test]
fn retained_collection_mutation_state_restarts_with_fresh_dict_layout() {
    // Moving from five to six entries while idle distinguishes the retained
    // pre-resize layout from one seeded from the current dictionary.
    let dict_with_len = |len| {
        Value::dict(
            (0..len)
                .map(|value| (PyKey::Int(value), Value::int(value)))
                .collect(),
        )
    };
    let idle_len = 5;
    let watched = PyKey::Int(idle_len);
    let retained_dict = dict_with_len(idle_len);

    let initial = retained_dict.dict_iteration_mutation_state().unwrap();
    drop(initial);
    assert_eq!(observed_collection_count(), 0);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));

    retained_dict
        .dict_insert(watched.clone(), Value::int(idle_len))
        .unwrap();
    let restarted = retained_dict.dict_iteration_mutation_state().unwrap();
    let concurrent = retained_dict.dict_iteration_mutation_state().unwrap();
    assert!(restarted.same_backing(&concurrent));

    let fresh_dict = dict_with_len(idle_len + 1);
    let fresh = fresh_dict.dict_iteration_mutation_state().unwrap();

    let restarted_cursor = restarted.watch_key_reinsertion(&watched);
    let concurrent_cursor = concurrent.watch_key_reinsertion(&watched);
    let fresh_cursor = fresh.watch_key_reinsertion(&watched);
    assert_eq!(restarted_cursor, fresh_cursor);
    assert_eq!(concurrent_cursor, fresh_cursor);

    let restarted_before = restarted.version();
    retained_dict.dict_shift_remove(&watched).unwrap();
    retained_dict
        .dict_insert(watched.clone(), Value::none())
        .unwrap();
    let fresh_before = fresh.version();
    fresh_dict.dict_shift_remove(&watched).unwrap();
    fresh_dict
        .dict_insert(watched.clone(), Value::none())
        .unwrap();

    let fresh_reinserted =
        fresh.key_reinserted_at_or_after_since(&watched, fresh_before, fresh_cursor);
    assert!(fresh_reinserted);
    assert_eq!(
        restarted.key_reinserted_at_or_after_since(&watched, restarted_before, restarted_cursor,),
        fresh_reinserted
    );
    assert_eq!(
        concurrent.key_reinserted_at_or_after_since(&watched, restarted_before, concurrent_cursor,),
        fresh_reinserted
    );

    restarted.unwatch_key_reinsertion(&watched);
    concurrent.unwatch_key_reinsertion(&watched);
    fresh.unwatch_key_reinsertion(&watched);
    drop(restarted);
    drop(concurrent);
    drop(fresh);
    assert_eq!(observed_collection_count(), 0);
}

#[test]
fn collection_mutation_state_tracks_dict_value_replacements() {
    let key = PyKey::str_from("key");
    let mut items = PyDict::default();
    items.insert(key.clone(), Value::int(1));
    let dict = Value::dict(items);
    let state = dict.dict_iteration_mutation_state().unwrap();
    let before = state.version();

    let replaced = dict.dict_insert(key.clone(), Value::int(2)).unwrap();

    assert_eq!(replaced.and_then(|value| value.as_int()), Some(1));
    assert_eq!(state.version(), before.wrapping_add(1));
    assert_eq!(
        dict.dict_with(|items| items.get(&key).and_then(Value::as_int)),
        Some(Some(2))
    );
}

#[test]
fn dict_move_index_relinks_exact_entry_and_tracks_only_real_moves() {
    let first = PyKey::str_from("first");
    let middle = PyKey::str_from("middle");
    let last = PyKey::str_from("last");
    let mut items = PyDict::default();
    items.insert(first.clone(), Value::int(1));
    items.insert(middle.clone(), Value::int(2));
    items.insert(last.clone(), Value::int(3));
    let dict = Value::dict(items);
    let state = dict.dict_iteration_mutation_state().unwrap();
    let terminal_cursor = state.watch_key_reinsertion(&first);

    let before_version = state.version();
    let before_order = state.entry_order_version();
    assert!(dict.dict_move_index(0, 2).unwrap());
    assert_eq!(state.version(), before_version.wrapping_add(1));
    assert_eq!(state.entry_order_version(), before_order.wrapping_add(1));
    assert_eq!(
        dict.dict_with(|items| items.keys().cloned().collect::<Vec<_>>()),
        Some(vec![middle.clone(), last.clone(), first.clone()])
    );
    assert_eq!(
        dict.dict_with(|items| items.get(&first).and_then(Value::as_int)),
        Some(Some(1))
    );
    assert!(!state.key_reinserted_at_or_after_since(&first, before_version, terminal_cursor));

    let before_noop_version = state.version();
    let before_noop_order = state.entry_order_version();
    assert!(!dict.dict_move_index(2, 2).unwrap());
    assert_eq!(state.version(), before_noop_version);
    assert_eq!(state.entry_order_version(), before_noop_order);

    assert!(dict.dict_move_index(2, 0).unwrap());
    assert_eq!(
        dict.dict_with(|items| items.keys().cloned().collect::<Vec<_>>()),
        Some(vec![first, middle, last])
    );
    assert_eq!(
        state.entry_order_version(),
        before_noop_order.wrapping_add(1)
    );
}

#[test]
fn set_mutation_state_advances_only_for_structural_changes() {
    let existing = PyKey::str_from("existing");
    let inserted = PyKey::str_from("inserted");
    let extended = PyKey::str_from("extended");
    let missing = PyKey::str_from("missing");
    let mut items = PySet::default();
    items.insert(existing.clone());
    let set = Value::set(items);
    let state = set.set_iteration_mutation_state().unwrap();
    let initial = state.version();

    assert!(!set.set_add(existing.clone()).unwrap());
    assert!(!set.set_discard(&missing).unwrap());
    set.set_extend(vec![existing.clone(), existing.clone()])
        .unwrap();
    assert_eq!(state.version(), initial);

    assert!(set.set_add(inserted.clone()).unwrap());
    assert_eq!(state.version(), initial.wrapping_add(1));

    set.set_extend(vec![inserted, extended]).unwrap();
    assert_eq!(state.version(), initial.wrapping_add(2));

    assert!(set.set_discard(&existing).unwrap());
    assert_eq!(state.version(), initial.wrapping_add(3));

    set.set_clear().unwrap();
    assert_eq!(state.version(), initial.wrapping_add(4));
    set.set_clear().unwrap();
    assert_eq!(state.version(), initial.wrapping_add(4));
}

#[test]
fn collection_mutation_state_tracks_only_watched_key_removals() {
    let watched = PyKey::str_from("watched");
    let temporary = PyKey::str_from("temporary");
    let mut items = PyDict::default();
    items.insert(watched.clone(), Value::int(1));
    let dict = Value::dict(items);
    let state = dict.dict_iteration_mutation_state().unwrap();

    let cursor = state.watch_key_reinsertion(&watched);
    let before_temporary = state.version();
    dict.dict_insert(temporary.clone(), Value::int(2)).unwrap();
    dict.dict_shift_remove(&temporary).unwrap();
    assert!(!state.key_reinserted_at_or_after_since(&watched, before_temporary, cursor));

    let before_watched = state.version();
    dict.dict_shift_remove(&watched).unwrap();
    dict.dict_insert(watched.clone(), Value::int(3)).unwrap();
    assert!(state.key_reinserted_at_or_after_since(&watched, before_watched, cursor));

    state.unwatch_key_reinsertion(&watched);
    assert!(!state.key_reinserted_at_or_after_since(&watched, before_watched, cursor));
}

#[test]
fn collection_mutation_state_models_compact_dict_resize_boundaries() {
    for (len, visible_after_cursor) in [
        (1, true),
        (5, false),
        (6, true),
        (10, false),
        (11, true),
        (21, false),
        (22, true),
    ] {
        let mut items = PyDict::default();
        for value in 0..len {
            items.insert(PyKey::Int(value), Value::int(value));
        }
        let final_key = PyKey::Int(len - 1);
        let dict = Value::dict(items);
        let state = dict.dict_iteration_mutation_state().unwrap();
        let cursor = state.watch_key_reinsertion(&final_key);
        let before = state.version();
        dict.dict_shift_remove(&final_key).unwrap();
        dict.dict_insert(final_key.clone(), Value::none()).unwrap();
        assert_eq!(
            state.key_reinserted_at_or_after_since(&final_key, before, cursor),
            visible_after_cursor,
            "len={len}"
        );
    }
}

#[test]
fn dict_shift_remove_many_preserves_order_and_tracks_one_bulk_mutation() {
    let keys = [
        PyKey::str_from("first"),
        PyKey::str_from("remove-a"),
        PyKey::str_from("middle"),
        PyKey::str_from("remove-b"),
        PyKey::str_from("last"),
        PyKey::str_from("tail"),
    ];
    let mut items = PyDict::default();
    for (index, key) in keys.iter().cloned().enumerate() {
        items.insert(key, Value::int(index as i64));
    }
    let dict = Value::dict(items);
    let state = dict.dict_iteration_mutation_state().unwrap();
    let watched = keys[3].clone();
    let terminal_cursor = state.watch_key_reinsertion(&watched);
    let before = state.version();

    let removed = dict
        .dict_shift_remove_many(vec![keys[1].clone(), watched.clone()])
        .unwrap();
    assert_eq!(removed, 2);
    assert_eq!(state.version(), before.wrapping_add(1));
    let survivors = dict
        .dict_with(|items| items.keys().cloned().collect::<Vec<_>>())
        .unwrap();
    assert_eq!(
        survivors,
        vec![
            keys[0].clone(),
            keys[2].clone(),
            keys[4].clone(),
            keys[5].clone(),
        ]
    );

    dict.dict_insert(watched.clone(), Value::none()).unwrap();
    assert!(state.key_reinserted_at_or_after_since(&watched, before, terminal_cursor));

    let after_reinsert = state.version();
    assert_eq!(dict.dict_shift_remove_many(Vec::new()).unwrap(), 0);
    assert_eq!(state.version(), after_reinsert);
}

#[test]
fn list_clone_shares_storage_for_bound_method_mutation() {
    // Regression test for #305.  `Value::clone` on a list must produce an
    // alias of the same backing storage, so that captured bound methods
    // (`m = lst.append; m(4)`) and simple aliasing (`b = a; b.append(x)`)
    // mutate the original list — matching CPython's reference semantics.
    let a = Value::list(vec![Value::int(1)]);
    let b = a.clone();
    b.list_push(Value::int(2))
        .expect("clone must still be a list");
    let items = a.as_list().expect("original must still be a list");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].as_int(), Some(1));
    assert_eq!(items[1].as_int(), Some(2));
}

#[test]
#[should_panic(expected = "already borrowed")]
fn as_list_holds_read_guard_across_aliases() {
    let list = Value::list(vec![Value::int(1)]);
    let alias = list.clone();
    let _read = list.as_list().expect("list");
    alias.list_push(Value::int(2)).expect("list");
}

#[test]
#[should_panic(expected = "already borrowed")]
fn as_dict_holds_read_guard_across_aliases() {
    let dict = Value::dict(PyDict::default());
    let alias = dict.clone();
    let _read = dict.as_dict().expect("dict");
    alias
        .dict_insert(PyKey::str_from("key"), Value::int(1))
        .expect("dict");
}

#[test]
#[should_panic(expected = "already borrowed")]
fn as_set_holds_read_guard_across_aliases() {
    let set = Value::set(PySet::default());
    let alias = set.clone();
    let _read = set.as_set().expect("set");
    alias.set_add(PyKey::Int(1)).expect("set");
}

#[test]
fn list_clone_preserves_identity() {
    // `id(b) == id(a)` after `b = a` for list, matching CPython.
    let a = Value::list(vec![Value::int(1), Value::int(2)]);
    let b = a.clone();
    assert_eq!(a.value_id(), b.value_id());

    // Distinct list literals must NOT share identity.
    let c = Value::list(vec![Value::int(1), Value::int(2)]);
    assert_ne!(a.value_id(), c.value_id());
}

#[test]
fn opaque_clone_reuses_refcounted_slot() {
    let original = Value::complex(1.25, -2.5);
    let slot = unsafe { &*original.opaque_slot_ptr() };
    assert_eq!(slot.strong.get(), 1);

    let alias = original.clone();
    assert_eq!(original.0, alias.0, "clone must reuse the opaque slab");
    assert_eq!(slot.strong.get(), 2);

    drop(original);
    assert_eq!(
        unsafe { &*alias.opaque_slot_ptr() }.strong.get(),
        1,
        "dropping one alias must keep the shared payload alive"
    );
    assert!(matches!(
        alias.kind(),
        ValueKind::Complex(re, im) if re == 1.25 && im == -2.5
    ));
}

#[test]
fn set_clone_shares_storage() {
    // Same Rc-sharing invariant as list, exercised through set's mutating
    // accessor.
    let a = Value::set({
        let mut s = PySet::default();
        s.insert(PyKey::Int(1));
        s
    });
    let b = a.clone();
    b.set_add(PyKey::Int(2)).expect("clone must still be a set");
    let items = a.as_set().expect("original must still be a set");
    assert!(items.contains(&PyKey::Int(1)));
    assert!(items.contains(&PyKey::Int(2)));
    assert_eq!(items.len(), 2);
}

#[test]
fn set_mutation_through_original_visible_in_clone() {
    // Symmetric counterpart to `set_clone_shares_storage`: mutate via
    // the original Value, the clone (alias) sees it.  This pins both
    // directions of the Rc-shared backing post-#305.
    let a = Value::set({
        let mut s = PySet::default();
        s.insert(PyKey::Int(1));
        s
    });
    let b = a.clone();
    a.set_add(PyKey::Int(2))
        .expect("original must still be a set");
    let items = b.as_set().expect("clone must still be a set");
    assert!(items.contains(&PyKey::Int(1)));
    assert!(items.contains(&PyKey::Int(2)));
    assert_eq!(items.len(), 2);
}

#[test]
fn set_clone_preserves_identity() {
    let a = Value::set({
        let mut s = PySet::default();
        s.insert(PyKey::Int(1));
        s
    });
    let b = a.clone();
    assert_eq!(a.value_id(), b.value_id());

    let c = Value::set({
        let mut s = PySet::default();
        s.insert(PyKey::Int(1));
        s
    });
    assert_ne!(a.value_id(), c.value_id());
}

#[test]
fn dict_clone_preserves_identity() {
    // Dict already used `Rc<RefCell<...>>` shared storage; #305 added an
    // `id()` surface for it via `value_id()`.  Pin the invariant.
    let a = Value::dict({
        let mut m = PyDict::default();
        m.insert(PyKey::str_from("k"), Value::int(1));
        m
    });
    let b = a.clone();
    assert_eq!(a.value_id(), b.value_id());

    let c = Value::dict({
        let mut m = PyDict::default();
        m.insert(PyKey::str_from("k"), Value::int(1));
        m
    });
    assert_ne!(a.value_id(), c.value_id());
}

/// A set's live Object/dynamic key counters and its lazy Python-hash side
/// index stay exact across every mutation path (#3714): the runtime trusts
/// them to skip Python equality on homogeneous sets and to find the
/// primitive entries an Object probe must compare against.
#[test]
fn set_cross_representation_metadata_tracks_mutations() {
    let class = Rc::new(RefCell::new(PyClass::new(
        "Key",
        "Key",
        None,
        IndexMap::new(),
    )));
    let object_key = |hash: u64| PyKey::Object {
        hash,
        value: plain_instance(Rc::clone(&class)),
    };
    let nested_key = |hash: u64| PyKey::Tuple(vec![object_key(hash)].into_boxed_slice());

    let mut set = PySet::default();
    for i in 0..4 {
        set.insert(PyKey::Int(i));
    }
    set.insert(PyKey::str_from("x"));
    assert!(!set.may_have_object_key());
    assert!(!set.may_have_dynamic_key());
    assert!(!set.probe_may_cross_representation(&PyKey::Int(1)));
    assert!(
        !set.probe_may_cross_representation(&PyKey::Tuple(vec![PyKey::Int(1)].into_boxed_slice()))
    );
    assert!(set.probe_may_cross_representation(&object_key(1)));
    assert!(!PySet::default().probe_may_cross_representation(&object_key(1)));

    // Materialize the side index, then keep mutating: it must follow.
    assert_eq!(set.python_hash_candidates(2), [PyKey::Int(2)]);
    let one = object_key(1);
    set.insert(one.clone());
    let nested = nested_key(7);
    set.insert(nested.clone());
    assert!(set.may_have_object_key());
    assert!(set.may_have_nested_object_key());
    assert!(set.may_have_non_object_key());
    assert!(set.probe_may_cross_representation(&PyKey::Int(9)));
    assert_eq!(set.python_hash_candidates(1), [PyKey::Int(1), one.clone()]);
    let nested_hash = py_hash_pykey(&nested) as u64;
    assert_eq!(
        set.python_hash_candidates(nested_hash),
        std::slice::from_ref(&nested)
    );

    // Middle removal renumbers later positions.
    assert!(set.shift_remove(&PyKey::Int(1)));
    assert_eq!(set.python_hash_candidates(1), std::slice::from_ref(&one));
    assert_eq!(set.python_hash_candidates(3), [PyKey::Int(3)]);
    assert_eq!(
        set.python_hash_candidates(nested_hash),
        std::slice::from_ref(&nested)
    );

    // `pop` removes the last entry (the nested tuple).
    assert_eq!(set.pop(), Some(nested));
    assert!(!set.may_have_nested_object_key());
    assert!(set.python_hash_candidates(nested_hash).is_empty());

    // A clone starts without the side index and rebuilds it on demand.
    let copy = set.clone();
    assert_eq!(copy.python_hash_candidates(1), std::slice::from_ref(&one));
    assert!(copy.may_have_object_key());

    // Bulk retain drops the index and the removed Object from the counters.
    set.retain(|key| !matches!(key, PyKey::Object { .. }));
    assert!(!set.may_have_object_key());
    assert!(!set.may_have_dynamic_key());
    assert!(set.python_hash_candidates(1).is_empty());
    assert_eq!(set.python_hash_candidates(0), [PyKey::Int(0)]);

    set.insert(object_key(5));
    set.clear();
    assert!(set.is_empty());
    assert!(!set.may_have_object_key());
    assert!(set.python_hash_candidates(5).is_empty());

    // A homogeneous Object set never needs the side index.
    let mut objects = PySet::default();
    objects.insert(object_key(1));
    objects.insert(object_key(2));
    assert!(!objects.may_have_non_object_key());
    assert!(!objects.may_have_non_dynamic_key());
    // ...but a primitive probe must still be compared against its Objects.
    assert!(objects.probe_may_cross_representation(&PyKey::Int(1)));
}

#[test]
fn dict_store_pure_key_replaces_in_place_and_inserts_new_keys() {
    let mut items = PyDict::default();
    items.insert(PyKey::Int(1), Value::int(10));
    items.insert(PyKey::str_from("name"), Value::int(20));
    let dict = Value::dict(items);

    // `d[True] = v` updates the existing `1` entry and keeps its key object.
    assert!(dict.dict_store_pure_key(&Value::bool_(true), &Value::int(11)));
    // `d[1.0] = v` likewise reaches the int key through numeric equality.
    assert!(dict.dict_store_pure_key(&Value::float(1.0), &Value::int(12)));
    assert!(dict.dict_store_pure_key(&Value::string("name"), &Value::int(21)));
    // New scalar and aggregate keys are appended in insertion order.
    assert!(dict.dict_store_pure_key(&Value::string("fresh"), &Value::int(30)));
    let tuple_key = Value::tuple(vec![Value::int(1), Value::string("t")]);
    assert!(dict.dict_store_pure_key(&tuple_key, &Value::int(40)));
    // An equal tuple built separately updates that entry in place.
    let equal_tuple = Value::tuple(vec![Value::int(1), Value::string("t")]);
    assert!(dict.dict_store_pure_key(&equal_tuple, &Value::int(41)));
    assert!(dict.dict_store_pure_key(&Value::none(), &Value::int(50)));

    let entries = dict
        .dict_with(|items| {
            items
                .iter()
                .map(|(key, value)| (key.clone(), value.as_int()))
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(
        entries,
        vec![
            (PyKey::Int(1), Some(12)),
            (PyKey::str_from("name"), Some(21)),
            (PyKey::str_from("fresh"), Some(30)),
            (tuple_key.to_key().unwrap(), Some(41)),
            (PyKey::None, Some(50)),
        ]
    );
    assert!(matches!(
        dict.dict_with(|items| items.get_index(0).map(|(key, _)| key.clone())),
        Some(Some(PyKey::Int(1)))
    ));

    // Shapes the fast store does not own leave every receiver untouched.
    let list = Value::list(vec![Value::int(0)]);
    assert!(!list.dict_store_pure_key(&Value::int(0), &Value::int(1)));
    let unhashable = Value::list(Vec::new());
    assert!(!dict.dict_store_pure_key(&unhashable, &Value::int(1)));
    let class = Rc::new(RefCell::new(PyClass::new("K", "K", None, IndexMap::new())));
    assert!(!dict.dict_store_pure_key(&plain_instance(class), &Value::int(1)));
    assert_eq!(dict.dict_len(), Some(5));
}

#[test]
fn dict_store_pure_key_declines_dicts_with_dynamic_keys() {
    let class = Rc::new(RefCell::new(PyClass::new("K", "K", None, IndexMap::new())));
    let object = PyKey::Object {
        hash: 1,
        value: plain_instance(Rc::clone(&class)),
    };
    let nested = PyKey::Tuple(
        vec![PyKey::Object {
            hash: 2,
            value: plain_instance(Rc::clone(&class)),
        }]
        .into_boxed_slice(),
    );
    for dynamic in [object, nested] {
        let mut items = PyDict::default();
        items.insert(PyKey::Int(7), Value::int(70));
        items.insert(dynamic.clone(), Value::int(80));
        let dict = Value::dict(items);
        // An Object (or a tuple nesting one) may be Python-equal to the
        // probe, so even a native hit must take the `__eq__` path.
        assert!(!dict.dict_store_pure_key(&Value::int(7), &Value::int(71)));
        assert!(!dict.dict_store_pure_key(&Value::int(1), &Value::int(1)));
        assert_eq!(dict.dict_len(), Some(2));
        assert_eq!(
            dict.dict_with(|items| items.get(&PyKey::Int(7)).and_then(Value::as_int)),
            Some(Some(70))
        );

        // Once the dynamic key is gone the dict is homogeneous again.
        dict.dict_shift_remove(&dynamic).unwrap();
        assert!(dict.dict_store_pure_key(&Value::int(7), &Value::int(72)));
        assert_eq!(
            dict.dict_with(|items| items.get(&PyKey::Int(7)).and_then(Value::as_int)),
            Some(Some(72))
        );
    }
}

#[test]
fn dict_store_pure_key_reports_live_iterator_mutations() {
    let mut items = PyDict::default();
    for value in 0..6 {
        items.insert(PyKey::Int(value), Value::int(value));
    }
    let dict = Value::dict(items);
    let state = dict.dict_iteration_mutation_state().unwrap();

    // A value-only replacement advances the version but not the entry order.
    let before = state.version();
    let order = state.entry_order_version();
    assert!(dict.dict_store_pure_key(&Value::int(3), &Value::int(30)));
    assert_eq!(state.version(), before.wrapping_add(1));
    assert_eq!(state.entry_order_version(), order);

    // An insertion is a structural change the iterator must observe.
    let before = state.version();
    assert!(dict.dict_store_pure_key(&Value::int(6), &Value::int(60)));
    assert_eq!(state.version(), before.wrapping_add(1));
    assert_eq!(state.entry_order_version(), order.wrapping_add(1));

    // Remove-then-reinsert through the fast store models the compact-layout
    // reinsertion exactly as `dict_insert` does, at every resize boundary.
    for len in [1, 5, 6, 10, 11, 21, 22] {
        let reinsertion_seen = |fast: bool| {
            let mut items = PyDict::default();
            for value in 0..len {
                items.insert(PyKey::Int(value), Value::int(value));
            }
            let final_key = PyKey::Int(len - 1);
            let dict = Value::dict(items);
            let state = dict.dict_iteration_mutation_state().unwrap();
            let cursor = state.watch_key_reinsertion(&final_key);
            let before = state.version();
            dict.dict_shift_remove(&final_key).unwrap();
            if fast {
                assert!(dict.dict_store_pure_key(&Value::int(len - 1), &Value::none()));
            } else {
                dict.dict_insert(final_key.clone(), Value::none()).unwrap();
            }
            assert_eq!(state.version(), before.wrapping_add(2), "len={len}");
            state.key_reinserted_at_or_after_since(&final_key, before, cursor)
        };
        assert_eq!(reinsertion_seen(true), reinsertion_seen(false), "len={len}");
    }

    // A dict nobody iterates is unaffected by the other dict's watch.
    let other = Value::dict(PyDict::default());
    let before = state.version();
    assert!(other.dict_store_pure_key(&Value::int(1), &Value::int(1)));
    assert_eq!(state.version(), before);
}

/// Whether `memo` currently names a registration (dead or alive).
fn memo_is_set(memo: &super::MutationStateMemo) -> bool {
    let weak = memo.0.take();
    let set = weak.is_some();
    memo.0.set(weak);
    set
}

#[test]
fn dict_registration_memo_reuses_the_registry_entry() {
    let dict = Value::dict(PyDict::default());
    let rc = dict.get_dict_rc().unwrap();
    assert!(!memo_is_set(&rc.borrow().mutation_state_memo));

    let first = dict.dict_iteration_mutation_state().unwrap();
    assert!(memo_is_set(&rc.borrow().mutation_state_memo));
    drop(first);
    assert_eq!(observed_collection_count(), 0);

    // A memo hit attaches to the very registration the registry holds, keeps
    // the registry at one entry, and restarts it exactly like a registry hit.
    dict.dict_insert(PyKey::Int(1), Value::int(1)).unwrap();
    let second = dict.dict_iteration_mutation_state().unwrap();
    let third = dict.dict_iteration_mutation_state().unwrap();
    assert!(second.same_backing(&third));
    assert_eq!(observed_collection_count(), 1);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));
    let registered = COLLECTION_MUTATION_STATES.with(|states| {
        states
            .borrow()
            .values()
            .next()
            .and_then(std::rc::Weak::upgrade)
            .unwrap()
    });
    assert!(Rc::ptr_eq(&registered, &second.0));
    drop(registered);

    let before = second.version();
    dict.dict_insert(PyKey::Int(2), Value::int(2)).unwrap();
    assert_eq!(second.version(), before.wrapping_add(1));
    drop(second);
    drop(third);
    assert_eq!(observed_collection_count(), 0);
}

#[test]
fn dict_registration_memo_is_not_copied_by_clone() {
    let mut items = PyDict::default();
    items.insert(PyKey::Int(1), Value::int(1));
    let original = Value::dict(items);
    let state = original.dict_iteration_mutation_state().unwrap();

    let copied_items = original.get_dict_rc().unwrap().borrow().clone();
    assert!(!memo_is_set(&copied_items.mutation_state_memo));
    let copy = Value::dict(copied_items);
    let copy_state = copy.dict_iteration_mutation_state().unwrap();
    assert!(!state.same_backing(&copy_state));

    // Each registration observes only its own backing store.
    let before = state.version();
    let copy_before = copy_state.version();
    copy.dict_insert(PyKey::Int(2), Value::int(2)).unwrap();
    assert_eq!(state.version(), before);
    assert_eq!(copy_state.version(), copy_before.wrapping_add(1));
    original.dict_insert(PyKey::Int(3), Value::int(3)).unwrap();
    assert_eq!(state.version(), before.wrapping_add(1));
    assert_eq!(copy_state.version(), copy_before.wrapping_add(1));
}

#[test]
fn dict_registration_memo_revalidates_a_moved_dict_value() {
    let source = Value::dict(PyDict::default());
    let source_rc = Rc::clone(source.get_dict_rc().unwrap());
    let source_state = source.dict_iteration_mutation_state().unwrap();

    // Moving the `PyDict` value carries its memo into another backing store;
    // that store must register on its own rather than adopt the source's
    // registration.
    let moved = std::mem::take(&mut *source_rc.borrow_mut());
    assert!(memo_is_set(&moved.mutation_state_memo));
    let destination = Value::dict(moved);
    let destination_state = destination.dict_iteration_mutation_state().unwrap();
    assert!(!source_state.same_backing(&destination_state));

    let before = source_state.version();
    destination
        .dict_insert(PyKey::Int(1), Value::int(1))
        .unwrap();
    assert_eq!(source_state.version(), before);
    source.dict_insert(PyKey::Int(1), Value::int(1)).unwrap();
    assert_eq!(source_state.version(), before.wrapping_add(1));

    // The source store found its live registration through the registry and
    // attaches to it again.
    let again = source.dict_iteration_mutation_state().unwrap();
    assert!(again.same_backing(&source_state));
}

#[test]
fn dropped_registration_clears_its_memo() {
    let dict = Value::dict(PyDict::default());
    let set = Value::set(PySet::default());
    drop(dict.dict_iteration_mutation_state().unwrap());
    drop(set.set_iteration_mutation_state().unwrap());
    assert!(memo_is_set(
        &dict.get_dict_rc().unwrap().borrow().mutation_state_memo
    ));

    // Rotating enough other registrations through the retained slots evicts
    // both; each dropped registration releases the memo that named it, so a
    // weak handle never pins a dead registration's allocation.
    let others: Vec<Value> = (0..2 * super::IDLE_MUTATION_STATE_SLOTS)
        .map(|_| Value::dict(PyDict::default()))
        .collect();
    for other in &others {
        drop(other.dict_iteration_mutation_state().unwrap());
    }
    assert!(!memo_is_set(
        &dict.get_dict_rc().unwrap().borrow().mutation_state_memo
    ));
    assert!(!memo_is_set(&set.set_rc().unwrap().mutation_state_memo));

    // Re-registering starts a fresh generation, as before the memo existed.
    let state = dict.dict_iteration_mutation_state().unwrap();
    assert_eq!(state.version(), 0);
    assert!(memo_is_set(
        &dict.get_dict_rc().unwrap().borrow().mutation_state_memo
    ));
}

#[test]
fn set_registration_memo_reuses_the_registry_entry() {
    let set = Value::set(PySet::default());
    let first = set.set_iteration_mutation_state().unwrap();
    assert!(memo_is_set(&set.set_rc().unwrap().mutation_state_memo));
    drop(first);
    assert_eq!(observed_collection_count(), 0);

    set.set_add(PyKey::Int(1)).unwrap();
    let second = set.set_iteration_mutation_state().unwrap();
    let third = set.set_iteration_mutation_state().unwrap();
    assert!(second.same_backing(&third));
    assert_eq!(observed_collection_count(), 1);
    COLLECTION_MUTATION_STATES.with(|states| assert_eq!(states.borrow().len(), 1));

    let before = second.version();
    set.set_add(PyKey::Int(2)).unwrap();
    assert_eq!(second.version(), before.wrapping_add(1));
}

#[test]
fn recycled_dict_body_starts_without_a_memo() {
    let mut body = PyDict::default();
    body.mutation_state_memo.remember(&{
        let dict = Value::dict(PyDict::default());
        let state = dict.dict_iteration_mutation_state().unwrap();
        Rc::clone(&state.0)
    });
    assert!(memo_is_set(&body.mutation_state_memo));
    assert!(body.reset_for_recycle());
    assert!(!memo_is_set(&body.mutation_state_memo));
}

#[test]
fn memo_attached_nested_registrations_observe_every_mutation_kind() {
    let dict = Value::dict((0..4).map(|i| (PyKey::Int(i), Value::int(i))).collect());
    // Warm the memo, then attach two nested observers through it.
    drop(dict.dict_iteration_mutation_state().unwrap());
    let outer = dict.dict_iteration_mutation_state().unwrap();
    let inner = dict.dict_iteration_mutation_state().unwrap();
    assert!(outer.same_backing(&inner));

    let mut expected = outer.version();
    let mut check = |label: &str| {
        expected = expected.wrapping_add(1);
        assert_eq!(outer.version(), expected, "{label}");
        assert_eq!(inner.version(), expected, "{label}");
    };
    dict.dict_insert(PyKey::Int(10), Value::int(10)).unwrap();
    check("add");
    dict.dict_shift_remove(&PyKey::Int(10)).unwrap();
    check("delete");
    dict.dict_shift_remove(&PyKey::Int(3)).unwrap();
    check("pop");
    dict.dict_extend(vec![(PyKey::Int(20), Value::int(20))])
        .unwrap();
    check("update");
    dict.dict_clear().unwrap();
    check("clear");

    // Releasing one nested observer keeps the other tracking.
    drop(inner);
    assert_eq!(observed_collection_count(), 1);
    dict.dict_insert(PyKey::Int(30), Value::int(30)).unwrap();
    assert_eq!(outer.version(), expected.wrapping_add(1));
    drop(outer);
    assert_eq!(observed_collection_count(), 0);

    // Unobserved writes do not advance the retained registration; the next
    // memo hit resumes from where the last observer left it.
    let before = expected.wrapping_add(1);
    dict.dict_insert(PyKey::Int(31), Value::int(31)).unwrap();
    let again = dict.dict_iteration_mutation_state().unwrap();
    assert_eq!(again.version(), before);
}

/// A chain far deeper than the stack could recurse through drops iteratively
/// via the trashcan instead of overflowing (#4325).
#[test]
fn deeply_nested_containers_drop_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut list = Value::list(vec![]);
            let mut tuple1 = Value::tuple(vec![]);
            let mut tuple4 = Value::tuple(vec![]);
            for _ in 0..100_000 {
                list = Value::list(vec![list]);
                tuple1 = Value::tuple(vec![tuple1]);
                tuple4 = Value::tuple(vec![tuple4, Value::int(1), Value::int(2), Value::int(3)]);
            }
            drop(list);
            drop(tuple1);
            drop(tuple4);
        })
        .unwrap()
        .join()
        .unwrap();
}
