#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use super::{Environment, namespace_alias_tracking_active};
    use crate::ModuleAttrs;
    use crate::object_model::{PyDict, PyKey, PyModule, Value};

    #[test]
    fn root_namespace_ids_are_distinct_and_children_inherit() {
        let first_root = Environment::new(None);
        let second_root = Environment::new(None);
        let child = Environment::new(Some(first_root.clone()));

        let first_id = first_root.borrow().namespace_id();
        assert_ne!(first_id, second_root.borrow().namespace_id());
        assert_eq!(child.borrow().namespace_id(), first_id);
    }

    #[test]
    fn root_namespace_generations_and_exposure_are_shared_by_children() {
        let root = Environment::new(None);
        let child = Environment::new(Some(root.clone()));

        child.borrow().bump_namespace_environment_version();
        assert_eq!(root.borrow().namespace_cache_snapshot().1, 1);

        root.borrow().bump_namespace_structure_version();
        assert_eq!(child.borrow().namespace_cache_snapshot().1, 2);
        assert_eq!(child.borrow().namespace_cache_snapshot().2, 1);

        let globals = child.borrow().expose_namespace_globals();
        assert!(
            !root.borrow().namespace_cache_disabled(),
            "exposure keeps the root global caches enabled (#3425)"
        );
        assert!(root.borrow().namespace_globals_exposed());
        assert!(root.borrow().namespace_mapping_authoritative());
        assert!(globals.is_dict());
        assert_eq!(
            root.borrow().namespace_cache_snapshot().2,
            2,
            "the first exposure advances the structure generation once"
        );
        let _ = child.borrow().expose_namespace_globals();
        assert_eq!(
            root.borrow().namespace_cache_snapshot().2,
            2,
            "a repeated read-only exposure must leave every cache entry valid"
        );
    }

    #[test]
    fn namespace_module_write_does_not_materialize_unexposed_globals() {
        let root = Environment::new(None);

        assert!(
            root.borrow()
                .root_namespace
                .globals_provider
                .borrow()
                .is_none()
        );
        assert!(
            root.borrow().prepare_namespace_module_write(0b11).is_none(),
            "ordinary script writes have no dictionary mirror before exposure"
        );
        assert!(
            root.borrow()
                .root_namespace
                .globals_provider
                .borrow()
                .is_none(),
            "the hot write path must preserve lazy globals allocation"
        );
        assert_eq!(
            root.borrow().namespace_cache_snapshot().1,
            0,
            "a write with no published cache interest needs no generation bump"
        );

        root.borrow()
            .register_namespace_fallback_cache_interest(0b11);
        assert!(
            root.borrow().prepare_namespace_module_write(0b11).is_none(),
            "cache invalidation still must not materialize a globals provider"
        );
        let snapshot = root.borrow().namespace_cache_snapshot();
        assert_eq!(
            snapshot.1, 1,
            "the structure bump advances the environment generation once"
        );
        assert_eq!(snapshot.2, 1, "an interested fallback cache is invalidated");
    }

    #[test]
    fn namespace_module_write_advances_environment_only_for_interested_names() {
        let root = Environment::new(None);

        root.borrow()
            .register_namespace_value_cache_interest(0b0011);
        assert!(
            root.borrow()
                .prepare_namespace_module_write(0b1100)
                .is_none()
        );
        assert_eq!(
            root.borrow().namespace_cache_snapshot().1,
            0,
            "an unrelated module write must preserve value-cache generations"
        );

        assert!(
            root.borrow()
                .prepare_namespace_module_write(0b0011)
                .is_none()
        );
        let snapshot = root.borrow().namespace_cache_snapshot();
        assert_eq!(snapshot.1, 1);
        assert_eq!(
            snapshot.2, 0,
            "environment-backed entries do not depend on structure generation"
        );
    }

    #[test]
    fn namespace_module_write_advances_fallback_generations_once() {
        let root = Environment::new(None);
        root.borrow()
            .register_namespace_value_cache_interest(0b0011);
        root.borrow()
            .register_namespace_fallback_cache_interest(0b0011);

        for expected in 1..=2 {
            assert!(
                root.borrow()
                    .prepare_namespace_module_write(0b0011)
                    .is_none()
            );
            let snapshot = root.borrow().namespace_cache_snapshot();
            assert_eq!(
                snapshot.1, expected,
                "the structure bump must not be preceded by a second environment bump"
            );
            assert_eq!(snapshot.2, expected);
        }
    }

    #[test]
    fn exposed_namespace_storage_updates_and_releases_fastlocal_mirror() {
        let root = Environment::new(None);
        let globals = root.borrow().expose_namespace_globals();
        let local_index = Rc::new(HashMap::from([("value".to_string(), 0_u32)]));
        let mut regs = vec![Value::int(1)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };

        // First-exposure population is intentionally silent until the caller
        // has snapshotted every register into the dictionary.
        globals
            .dict_insert(PyKey::str_from("value"), Value::int(2))
            .unwrap();
        assert_eq!(regs[0].as_int(), Some(1));

        root.borrow().activate_namespace_globals_alias(&globals);
        globals
            .dict_insert(PyKey::str_from("value"), Value::int(3))
            .unwrap();
        assert_eq!(regs[0].as_int(), Some(3));
        globals
            .dict_shift_remove(&PyKey::str_from("value"))
            .unwrap();
        assert!(regs[0].is_unset());

        drop(guard);
        globals
            .dict_insert(PyKey::str_from("value"), Value::int(4))
            .unwrap();
        assert!(regs[0].is_unset(), "a dead mirror must not be written");
    }

    #[test]
    fn nested_fastlocal_snapshot_prefers_inner_and_controlled_writes_reach_siblings() {
        let root = Environment::new(None);
        let local_index = Rc::new(HashMap::from([("value".to_string(), 0_u32)]));
        let mut outer = vec![Value::int(1)];
        let outer_ptr = NonNull::new(outer.as_mut_ptr()).expect("Vec storage is non-null");
        let _outer_guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(outer_ptr, outer.len(), &local_index)
        };
        let outer_source = root
            .borrow()
            .namespace_fastlocal_cache_source("value")
            .expect("outer locator");
        assert_eq!(outer_source.value.as_int(), Some(1));
        assert_eq!(
            root.borrow()
                .namespace_fastlocal_cached_value(
                    outer_source.mirror_epoch,
                    &outer_source.local_index,
                    outer_source.register,
                )
                .and_then(|value| value.as_int()),
            Some(1)
        );

        let mut inner = vec![Value::unset()];
        let inner_ptr = NonNull::new(inner.as_mut_ptr()).expect("Vec storage is non-null");
        let inner_guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(inner_ptr, inner.len(), &local_index)
        };
        assert!(
            root.borrow()
                .namespace_fastlocal_cached_value(
                    outer_source.mirror_epoch,
                    &outer_source.local_index,
                    outer_source.register,
                )
                .is_none(),
            "pushing a mirror invalidates the old locator epoch"
        );
        let nested_source = root
            .borrow()
            .namespace_fastlocal_cache_source("value")
            .expect("an unset inner mirror falls through to the outer binding");
        assert_eq!(
            root.borrow()
                .namespace_fastlocal_cached_value(
                    nested_source.mirror_epoch,
                    &nested_source.local_index,
                    nested_source.register,
                )
                .and_then(|value| value.as_int()),
            Some(1),
            "a same-layout unset inner slot must not hide the bound outer slot"
        );
        inner[0] = Value::int(2);

        let snapshot: HashMap<_, _> = root
            .borrow()
            .namespace_fastlocals_snapshot()
            .into_iter()
            .collect();
        assert_eq!(snapshot["value"].as_int(), Some(2));
        assert_eq!(
            root.borrow()
                .namespace_fastlocal_value("value")
                .and_then(|value| value.as_int()),
            Some(2)
        );

        root.borrow().synchronize_namespace_fastlocal_binding(
            "value",
            &Value::int(3),
            Some(inner_ptr),
        );
        assert_eq!(outer[0].as_int(), Some(3));
        assert_eq!(
            inner[0].as_int(),
            Some(2),
            "the originating register file is not redundantly overwritten"
        );
        drop(inner_guard);
        assert!(
            root.borrow()
                .namespace_fastlocal_cached_value(
                    nested_source.mirror_epoch,
                    &nested_source.local_index,
                    nested_source.register,
                )
                .is_none(),
            "dropping a mirror invalidates every locator from that stack epoch"
        );
    }

    #[test]
    fn keyed_alias_mutation_updates_only_the_named_fastlocal() {
        let root = Environment::new(None);
        let globals = root.borrow().expose_namespace_globals();
        let local_index = Rc::new(HashMap::from([
            ("changed".to_string(), 0_u32),
            ("untouched".to_string(), 1_u32),
        ]));
        let mut regs = vec![Value::int(1), Value::int(9)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };
        root.borrow().activate_namespace_globals_alias(&globals);

        globals
            .dict_insert(PyKey::str_from("changed"), Value::int(2))
            .unwrap();
        assert_eq!(regs[0].as_int(), Some(2));
        assert_eq!(
            regs[1].as_int(),
            Some(9),
            "a single-key write must not scan or clear unrelated locals"
        );
    }

    #[test]
    fn filesystem_module_writes_advance_the_provider_generation() {
        let root = Environment::new(None);
        let module = PyModule::new("source_module".to_string(), ModuleAttrs::default());
        let mutation = module.mutation_state();
        let _globals = root.borrow().namespace_globals();
        root.borrow()
            .configure_filesystem_module_namespace(mutation.clone());

        assert_eq!(mutation.version(), 0);
        assert!(
            root.borrow().prepare_namespace_module_write(0b11).is_some(),
            "source-backed module writes mirror into the module dictionary"
        );
        assert_eq!(mutation.version(), 1);
        root.borrow().bump_filesystem_module_mutation();
        assert_eq!(mutation.version(), 2);
    }

    #[test]
    fn dropping_an_alias_owner_removes_the_thread_local_fast_gate() {
        assert!(!namespace_alias_tracking_active());
        let globals = Value::dict(PyDict::default());
        {
            let root = Environment::new(None);
            root.borrow()
                .configure_explicit_namespace(globals.clone(), None);
            assert!(namespace_alias_tracking_active());
        }
        assert!(
            !namespace_alias_tracking_active(),
            "dead explicit roots must not tax unrelated future dict mutations"
        );
    }

    #[test]
    fn explicit_separate_locals_are_the_authoritative_fastlocal_provider() {
        let root = Environment::new(None);
        let globals = Value::dict(PyDict::default());
        let locals = Value::dict(PyDict::default());
        root.borrow()
            .configure_explicit_namespace(globals.clone(), Some(locals.clone()));

        let local_index = Rc::new(HashMap::from([("value".to_string(), 0_u32)]));
        let mut regs = vec![Value::int(1)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };

        globals
            .dict_insert(PyKey::str_from("value"), Value::int(2))
            .unwrap();
        assert_eq!(
            regs[0].as_int(),
            Some(1),
            "separate globals do not replace ordinary module-code locals"
        );
        locals
            .dict_insert(PyKey::str_from("value"), Value::int(3))
            .unwrap();
        assert_eq!(regs[0].as_int(), Some(3));
    }

    #[test]
    fn pooled_environment_rebinds_to_the_new_parent_namespace() {
        let first_root = Environment::new(None);
        let second_root = Environment::new(None);
        let pooled = Environment::new(Some(first_root.clone()));
        let first_id = pooled.borrow().namespace_id();

        pooled
            .borrow_mut()
            .reset_for_reuse(Some(second_root.clone()));

        assert_ne!(pooled.borrow().namespace_id(), first_id);
        assert_eq!(
            pooled.borrow().namespace_id(),
            second_root.borrow().namespace_id()
        );
    }

    #[test]
    fn materialization_snapshot_follows_binding_order() {
        // Issue #2903: the namespace dictionary this snapshot fills is a
        // Python dict, so its order is the module's binding order.
        let root = Environment::new(None);
        {
            let mut root = root.borrow_mut();
            root.namespace_values_mut()
                .insert("__name__", Value::string("__main__"));
            root.namespace_values_mut()
                .insert("captured", Value::int(1));
            root.namespace_values_mut()
                .insert("from_function", Value::int(2));
        }
        // Registers are allocated in source binding order; `captured` is a
        // module-level cell variable whose value lives in the env instead.
        let local_index = Rc::new(HashMap::from([
            ("imported".to_string(), 0_u32),
            ("captured".to_string(), 1_u32),
            ("later".to_string(), 2_u32),
            ("never_bound".to_string(), 3_u32),
        ]));
        let mut regs = vec![
            Value::int(10),
            Value::unset(),
            Value::int(30),
            Value::unset(),
        ];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };

        let names: Vec<String> = root
            .borrow()
            .namespace_materialization_snapshot()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(
            names,
            vec![
                // env-only bindings keep their own insertion order,
                "__name__",
                "from_function",
                // then every declared name in register order; an unset
                // register with an env binding keeps its declared position,
                // and a never-bound register contributes no key.
                "imported",
                "captured",
                "later",
            ]
        );
    }

    #[test]
    fn env_values_keep_insertion_order_across_promotion() {
        let mut values = super::EnvValues::new();
        values.insert("first", Value::int(1));
        values.insert("second", Value::int(2));
        // Past ENV_INLINE_CAP the store promotes to its hashed form, which
        // must stay insertion ordered (issue #2903).
        values.insert("third", Value::int(3));
        values.insert("fourth", Value::int(4));
        // Rebinding does not move a key; removing and re-inserting appends.
        values.insert("first", Value::int(11));
        values.remove("second");
        values.insert("second", Value::int(22));

        let names: Vec<&str> = values.keys().collect();
        assert_eq!(names, vec!["first", "third", "fourth", "second"]);
        assert_eq!(values.get("first").and_then(Value::as_int), Some(11));
        assert_eq!(values.get("second").and_then(Value::as_int), Some(22));
    }

    #[test]
    fn env_values_update_if_present_never_inserts_or_reorders() {
        // Issue #2925: inline and promoted EnvValues must update existing keys
        // in place without inserting absent keys or perturbing insertion order.
        let mut values = super::EnvValues::new();
        assert!(!values.update_if_present("missing", Value::int(0)));
        assert!(values.is_empty());

        values.insert("first", Value::int(1));
        values.insert("second", Value::int(2));
        assert!(!values.update_if_present("absent_inline", Value::int(99)));
        assert!(values.update_if_present("first", Value::int(11)));
        assert_eq!(values.keys().collect::<Vec<_>>(), vec!["first", "second"]);
        assert_eq!(values.get("first").and_then(Value::as_int), Some(11));

        // Promote to hashed IndexMap storage past ENV_INLINE_CAP.
        values.insert("third", Value::int(3));
        assert!(!values.update_if_present("absent_map", Value::int(100)));
        assert!(values.get("absent_map").is_none());
        assert!(values.update_if_present("second", Value::int(22)));
        assert_eq!(
            values.keys().collect::<Vec<_>>(),
            vec!["first", "second", "third"]
        );
        assert_eq!(values.get("second").and_then(Value::as_int), Some(22));
    }

    #[test]
    fn interest_mask_false_positive_does_not_insert_or_perturb_snapshot_order() {
        // Issue #2925: `delta` collides with the combined Bloom interest mask
        // of the seeded module dunders (`__loader__` and `__spec__`).
        let root = Environment::new(None);
        {
            let mut root = root.borrow_mut();
            for dunder in [
                "__name__",
                "__doc__",
                "__package__",
                "__loader__",
                "__spec__",
                "__annotations__",
                "__builtins__",
                "__cached__",
            ] {
                root.record_namespace_env_binding(dunder);
                root.namespace_values_mut().insert(dunder, Value::none());
            }
        }
        let delta_mask = super::namespace_name_interest_mask("delta");
        let alpha_mask = super::namespace_name_interest_mask("alpha");
        assert!(
            root.borrow().namespace_env_binding_may_overlap(delta_mask),
            "test relies on `delta` colliding with the seeded dunder mask"
        );
        assert!(
            !root.borrow().namespace_env_binding_may_overlap(alpha_mask),
            "test relies on `alpha` not colliding with the seeded dunder mask"
        );
        assert!(
            root.borrow()
                .prepare_namespace_module_write_flags(delta_mask)
                & Environment::MODULE_WRITE_SYNC_ENV
                != 0
        );

        // Simulating SyncModuleGlobal on `delta` via `update_if_present` must
        // not insert `delta` into `root.values`.
        assert!(
            !root
                .borrow_mut()
                .namespace_values_mut()
                .update_if_present("delta", Value::int(2))
        );
        assert!(root.borrow().namespace_values().get("delta").is_none());

        // Subsequent write-back in slot order preserves `alpha` before `delta`.
        root.borrow_mut()
            .namespace_values_mut()
            .insert("alpha", Value::int(1));
        root.borrow_mut()
            .namespace_values_mut()
            .insert("delta", Value::int(2));
        root.borrow_mut()
            .namespace_values_mut()
            .insert("gamma", Value::int(3));
        let user_names: Vec<String> = root
            .borrow()
            .namespace_materialization_snapshot()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| !name.starts_with("__"))
            .collect();
        assert_eq!(user_names, vec!["alpha", "delta", "gamma"]);
    }

    #[test]
    fn binding_order_journal_tracks_del_rebind_and_global_only_writes() {
        // Issue #2919: deleting and re-binding a declared fast-local moves it
        // to the end, live re-binding keeps its position, and an out-of-slot
        // global write lands at its runtime binding point.
        let root = Environment::new(None);
        {
            let mut root = root.borrow_mut();
            root.namespace_values_mut()
                .insert("__name__", Value::string("__main__"));
        }
        let local_index = Rc::new(HashMap::from([
            ("a".to_string(), 0_u32),
            ("b".to_string(), 1_u32),
            ("c".to_string(), 2_u32),
            ("e".to_string(), 3_u32),
        ]));
        let mut regs = vec![Value::int(1), Value::int(2), Value::int(3), Value::unset()];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };
        assert!(!root.borrow().namespace_has_binding_order());

        // `del a` activates the journal and removes `a`.
        root.borrow().record_namespace_binding_order_delete("a");
        assert!(root.borrow().namespace_has_binding_order());
        regs[0] = Value::unset();

        // Re-binding `a` appends it after `c`; re-binding live `b` does not move `b`.
        regs[0] = Value::int(10);
        root.borrow().record_namespace_binding_order_insert("a");
        regs[1] = Value::int(20);
        root.borrow().record_namespace_binding_order_insert("b");

        // Out-of-slot `global g_only = 42` lands before `e = 5`.
        root.borrow()
            .record_namespace_binding_order_insert("g_only");
        root.borrow_mut()
            .namespace_values_mut()
            .insert("g_only", Value::int(42));
        regs[3] = Value::int(5);
        root.borrow().record_namespace_binding_order_insert("e");

        let names: Vec<String> = root
            .borrow()
            .namespace_materialization_snapshot()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["__name__", "b", "c", "a", "g_only", "e"]);
    }

    #[test]
    fn binding_order_journal_initializes_for_global_only_write() {
        let root = Environment::new(None);
        root.borrow_mut()
            .namespace_values_mut()
            .insert("__name__", Value::string("__main__"));
        let local_index = Rc::new(HashMap::from([
            ("d".to_string(), 0_u32),
            ("e".to_string(), 1_u32),
        ]));
        let mut regs = vec![Value::int(4), Value::unset()];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };
        assert!(!root.borrow().namespace_has_binding_order());

        // Binding `g_only` while `d` is live and `e` is still unset must place
        // `g_only` between `d` and `e`.
        root.borrow().record_namespace_out_of_order_insert("g_only");
        root.borrow_mut()
            .namespace_values_mut()
            .insert("g_only", Value::int(42));
        regs[1] = Value::int(5);
        root.borrow().record_namespace_binding_order_insert("e");

        let names: Vec<String> = root
            .borrow()
            .namespace_materialization_snapshot()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["__name__", "d", "g_only", "e"]);
    }

    #[test]
    fn root_namespace_generations_saturate() {
        let root = Environment::new(None);
        {
            let root = root.borrow();
            root.root_namespace.environment_version.set(u64::MAX - 1);
            root.root_namespace.structure_version.set(u64::MAX - 1);
            root.bump_namespace_structure_version();
            root.bump_namespace_structure_version();
        }
        let (_, environment, structure, _, _) = root.borrow().namespace_cache_snapshot();
        assert_eq!(environment, u64::MAX);
        assert_eq!(structure, u64::MAX);
    }

    #[test]
    fn needs_namespace_module_write_sync_tracks_all_invalidation_sources() {
        let root = Environment::new(None);
        assert!(!root.borrow().needs_namespace_module_write_sync(0b0011));

        // Interest masks activate sync only for overlapping name masks.
        root.borrow()
            .register_namespace_value_cache_interest(0b0011);
        assert!(root.borrow().needs_namespace_module_write_sync(0b0011));
        assert!(!root.borrow().needs_namespace_module_write_sync(0b1100));

        // Single mirror keeps fast check selective; a second sibling mirror
        // forces sync for all masks until dropped.
        let mut regs_a = [Value::unset(); 1];
        let mut regs_b = [Value::unset(); 1];
        let layout = Rc::new(HashMap::from([("x".to_string(), 0u32)]));
        let guard_a = unsafe {
            root.borrow().register_namespace_fastlocals(
                NonNull::new(regs_a.as_mut_ptr()).unwrap(),
                regs_a.len(),
                &layout,
            )
        };
        assert!(!root.borrow().needs_namespace_module_write_sync(0b1100));
        let guard_b = unsafe {
            root.borrow().register_namespace_fastlocals(
                NonNull::new(regs_b.as_mut_ptr()).unwrap(),
                regs_b.len(),
                &layout,
            )
        };
        assert!(root.borrow().needs_namespace_module_write_sync(0b1100));
        drop(guard_b);
        assert!(!root.borrow().needs_namespace_module_write_sync(0b1100));
        drop(guard_a);

        // Exposing globals forces sync unconditionally.
        let _globals = root.borrow().expose_namespace_globals();
        assert!(root.borrow().needs_namespace_module_write_sync(0b1100));
    }

    /// Issue #3423: an in-place overwrite reproduces a full global assignment
    /// to an already-bound name — the root binding and the mirroring Script
    /// register both change. The first overwrite of a name invalidates once
    /// and moves its readers to the locator lane; a repeated one advances
    /// neither cache generation.
    #[test]
    fn store_slot_overwrites_binding_and_register_and_invalidates_only_once() {
        let root = Environment::new(None);
        let mask = super::namespace_name_interest_mask("counter");
        let local_index = Rc::new(HashMap::from([
            ("other".to_string(), 0_u32),
            ("counter".to_string(), 1_u32),
        ]));
        let mut regs = vec![Value::int(10), Value::int(0)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &local_index)
        };
        assert!(
            root.borrow().namespace_store_slot("counter").is_none(),
            "a name without a root binding has no overwrite locator"
        );
        assert!(
            !root.borrow().namespace_store_slot_interested(mask),
            "a declined locator must not move reads off the value lane"
        );
        root.borrow_mut()
            .namespace_values_mut()
            .insert("counter", Value::int(0));
        let slot = root
            .borrow()
            .namespace_store_slot("counter")
            .expect("a bound name in a private namespace is cacheable");
        assert!(
            !root.borrow().namespace_store_slot_interested(mask),
            "a name assigned once keeps its readers on the value lane"
        );
        let before = root.borrow().namespace_cache_snapshot();

        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(7))
            .expect("an unchanged namespace accepts the overwrite");
        assert_eq!(outcome.displaced.as_int(), Some(0));
        assert_eq!(
            outcome.displaced_register.as_ref().and_then(Value::as_int),
            Some(0)
        );
        assert!(
            outcome.globals.is_none(),
            "an ordinary script has no dictionary mirror"
        );
        assert_eq!(
            root.borrow()
                .namespace_values()
                .get("counter")
                .and_then(Value::as_int),
            Some(7)
        );
        let read = |index: usize| unsafe { regs_ptr.add(index).as_ref() }.as_int();
        assert_eq!(read(1), Some(7), "the mirroring register must follow");
        assert_eq!(read(0), Some(10), "an unrelated register is untouched");
        let first = root.borrow().namespace_cache_snapshot();
        assert!(
            first.1 > before.1 && first.2 > before.2,
            "the first in-place overwrite must invalidate value-backed readers"
        );
        assert!(
            root.borrow().namespace_store_slot_interested(mask),
            "reads of an in-place overwritten name must take the locator lane"
        );
        assert!(
            root.borrow().namespace_env_binding_may_overlap(mask),
            "module fast-local writes must keep the overwritten binding current"
        );
        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(6))
            .expect("a repeated overwrite is accepted");
        assert_eq!(outcome.displaced.as_int(), Some(7));
        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(7))
            .expect("a repeated overwrite is accepted");
        assert_eq!(outcome.displaced.as_int(), Some(6));
        assert_eq!(read(1), Some(7));
        assert_eq!(
            root.borrow().namespace_cache_snapshot(),
            first,
            "a repeated overwrite needs no generation bump"
        );

        // Ending the Script frame changes which registers mirror the name.
        drop(guard);
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(8))
                .is_none(),
            "a locator built under another mirror epoch must miss"
        );
        assert_eq!(
            root.borrow()
                .namespace_values()
                .get("counter")
                .and_then(Value::as_int),
            Some(7),
            "a miss must leave the namespace untouched"
        );
        assert_eq!(read(1), Some(7), "a dead mirror must not be written");

        // Without a live mirror the locator carries no register.
        let slot = root
            .borrow()
            .namespace_store_slot("counter")
            .expect("still cacheable after the frame ended");
        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(9))
            .expect("the refreshed locator accepts the overwrite");
        assert!(outcome.displaced_register.is_none());
        assert_eq!(read(1), Some(7));
    }

    /// Issue #3423: every way the located binding can stop being the
    /// assignment target is a miss that changes nothing.
    #[test]
    fn store_slot_misses_after_delete_rebind_explicit_provider_or_namespace_change() {
        let mask = super::namespace_name_interest_mask("counter");
        let bind = |root: &super::EnvRef| {
            for name in ["first", "counter"] {
                root.borrow_mut()
                    .namespace_values_mut()
                    .insert(name, Value::int(1));
            }
            root.borrow()
                .namespace_store_slot("counter")
                .expect("a bound name is cacheable")
        };
        let value_of = |root: &super::EnvRef| {
            root.borrow()
                .namespace_values()
                .get("counter")
                .and_then(Value::as_int)
        };

        // `del counter; counter = 1` re-inserts under a fresh key.
        let root = Environment::new(None);
        let slot = bind(&root);
        root.borrow_mut().namespace_values_mut().remove("counter");
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(2))
                .is_none()
        );
        root.borrow_mut()
            .namespace_values_mut()
            .insert("counter", Value::int(3));
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(4))
                .is_none(),
            "a re-inserted binding has a new key"
        );
        assert_eq!(value_of(&root), Some(3));

        // Deleting an earlier name shifts the slot under the cached index.
        let root = Environment::new(None);
        let slot = bind(&root);
        root.borrow_mut().namespace_values_mut().remove("first");
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(2))
                .is_none()
        );
        assert_eq!(value_of(&root), Some(1));

        // An explicit provider's caller-owned dictionaries are its only
        // storage: nothing is overwritten in place.
        let root = Environment::new(None);
        let slot = bind(&root);
        root.borrow()
            .configure_explicit_namespace(Value::dict(PyDict::default()), None);
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(2))
                .is_none()
        );
        assert!(root.borrow().namespace_store_slot("counter").is_none());
        assert_eq!(value_of(&root), Some(1));

        // Compiled code is shared between namespaces; a locator is not.
        let root = Environment::new(None);
        let other = Environment::new(None);
        let slot = bind(&root);
        bind(&other);
        assert!(
            other
                .borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(2))
                .is_none()
        );
        assert_eq!(value_of(&other), Some(1));

        // A second live Script frame may also mirror the name.
        let root = Environment::new(None);
        bind(&root);
        let layout = Rc::new(HashMap::from([("counter".to_string(), 0_u32)]));
        let mut outer = vec![Value::int(1)];
        let mut inner = vec![Value::int(1)];
        let _outer_guard = unsafe {
            root.borrow().register_namespace_fastlocals(
                NonNull::new(outer.as_mut_ptr()).unwrap(),
                outer.len(),
                &layout,
            )
        };
        let slot = root
            .borrow()
            .namespace_store_slot("counter")
            .expect("one live mirror is cacheable");
        let _inner_guard = unsafe {
            root.borrow().register_namespace_fastlocals(
                NonNull::new(inner.as_mut_ptr()).unwrap(),
                inner.len(),
                &layout,
            )
        };
        assert!(root.borrow().namespace_store_slot("counter").is_none());
        assert!(
            root.borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(2))
                .is_none()
        );
        assert_eq!(value_of(&root), Some(1));
    }

    /// Issue #3423: the store-slot interest set is a two-bit Bloom mask, so a
    /// name can find both of its bits set by two *other* names. Its first
    /// in-place overwrite then advances no generation, which is sound only
    /// because the registration that completed its coverage already did.
    #[test]
    fn store_slot_interest_invalidates_on_every_mask_change() {
        let mask_of = super::namespace_name_interest_mask;
        let (first, second) = ("cover_0", "cover_10");
        let union = mask_of(first) | mask_of(second);
        assert_eq!(union.count_ones(), 4, "the two names must not share a bit");
        let covered = (0..10_000)
            .map(|index| format!("cover_{index}"))
            .find(|name| {
                let mask = mask_of(name);
                mask & !union == 0 && mask != mask_of(first) && mask != mask_of(second)
            })
            .expect("some name takes one bit from each of the two masks");

        let root = Environment::new(None);
        for name in [first, second, covered.as_str()] {
            root.borrow_mut()
                .namespace_values_mut()
                .insert(name, Value::int(0));
        }
        let overwrite = |name: &str| {
            let slot = root
                .borrow()
                .namespace_store_slot(name)
                .expect("a bound name is cacheable");
            let before = root.borrow().namespace_cache_snapshot();
            let _displaced = root
                .borrow_mut()
                .overwrite_namespace_store_slot(&slot, name, mask_of(name), &Value::int(1))
                .expect("the overwrite is accepted");
            let after = root.borrow().namespace_cache_snapshot();
            (after.1 > before.1, after.2 > before.2)
        };

        assert!(
            !root
                .borrow()
                .namespace_store_slot_interested(mask_of(&covered))
        );
        assert_eq!(overwrite(first), (true, true));
        assert!(
            !root
                .borrow()
                .namespace_store_slot_interested(mask_of(&covered)),
            "one shared bit is not coverage: a value-backed read stays legal"
        );
        assert_eq!(
            overwrite(second),
            (true, true),
            "completing another name's coverage must invalidate its cached values"
        );
        assert!(
            root.borrow()
                .namespace_store_slot_interested(mask_of(&covered)),
            "a covered name must be read through a slot locator from now on"
        );
        assert_eq!(
            overwrite(&covered),
            (false, false),
            "a covered name has no value-backed reader left to invalidate"
        );
        assert_eq!(overwrite(first), (false, false));
    }

    /// Issue #3423: a filesystem module's attribute surface reads the shared
    /// globals dictionary, so an in-place overwrite still reports that
    /// dictionary and advances the module's provider generation.
    #[test]
    fn store_slot_reports_filesystem_module_dictionary_and_bumps_its_generation() {
        let root = Environment::new(None);
        let mask = super::namespace_name_interest_mask("counter");
        let module = PyModule::new("source_module".to_string(), ModuleAttrs::default());
        let mutation = module.mutation_state();
        let globals = root.borrow().namespace_globals();
        root.borrow()
            .configure_filesystem_module_namespace(mutation.clone());
        root.borrow_mut()
            .namespace_values_mut()
            .insert("counter", Value::int(0));
        let slot = root
            .borrow()
            .namespace_store_slot("counter")
            .expect("a filesystem module namespace is cacheable before exposure");

        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(5))
            .expect("the overwrite is accepted");
        assert_eq!(mutation.version(), 1);
        let target = outcome
            .globals
            .expect("the module dictionary must be mirrored");
        assert!(target.is_identical_to(&globals));
    }

    fn generations(root: &super::EnvRef) -> (u64, u64) {
        let snapshot = root.borrow().namespace_cache_snapshot();
        (snapshot.1, snapshot.2)
    }

    fn mapping_int(mapping: &Value, name: &str) -> Option<i64> {
        mapping
            .dict_with(|dict| dict.get(&crate::object_model::StrKey(name)).cloned())
            .flatten()
            .and_then(|value| value.as_int())
    }

    /// Issue #3425: exposing the globals mapping keeps the root's caches
    /// enabled. Reading the mapping and the root's own controlled writes
    /// advance no generation; every mutation through the mapping does.
    #[test]
    fn exposed_namespace_invalidates_only_on_alias_mutation() {
        let root = Environment::new(None);
        let mask = super::namespace_name_interest_mask("value");
        let globals = root.borrow().expose_namespace_globals();
        let layout = Rc::new(HashMap::from([("value".to_string(), 0_u32)]));
        let mut regs = vec![Value::int(1)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            root.borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &layout)
        };
        globals
            .dict_insert(PyKey::str_from("value"), Value::int(1))
            .unwrap();
        root.borrow().activate_namespace_globals_alias(&globals);
        assert!(!root.borrow().namespace_cache_disabled());
        assert!(!root.borrow().namespace_cache_snapshot().4);
        let exposed = generations(&root);

        // Read-only use of the mapping, including exposing it again.
        assert_eq!(mapping_int(&globals, "value"), Some(1));
        assert!(
            root.borrow()
                .expose_namespace_globals()
                .is_identical_to(&globals)
        );
        assert_eq!(generations(&root), exposed);

        // A controlled write of a name no cache is interested in: the mapping
        // is mirrored through an owner write and nothing is invalidated.
        let target = root
            .borrow()
            .prepare_namespace_module_write(mask)
            .expect("an exposed namespace mirrors controlled writes");
        assert!(target.is_identical_to(&globals));
        let displaced =
            root.borrow()
                .write_namespace_mapping_binding(&target, "value", Value::int(2));
        assert_eq!(displaced.and_then(|value| value.as_int()), Some(1));
        assert_eq!(mapping_int(&globals, "value"), Some(2));
        assert_eq!(
            regs[0].as_int(),
            Some(1),
            "the owner keeps its own registers current; the notification must skip it"
        );
        assert!(
            root.borrow()
                .write_namespace_mapping_binding(&target, "fresh", Value::int(7))
                .is_none(),
            "a new key has nothing to displace"
        );
        assert_eq!(mapping_int(&globals, "fresh"), Some(7));
        assert_eq!(
            generations(&root),
            exposed,
            "an owner write must not invalidate its own root"
        );

        // Once a cache registered interest, the controlled write invalidates
        // exactly as it does before exposure.
        root.borrow().register_namespace_value_cache_interest(mask);
        assert!(root.borrow().prepare_namespace_module_write(mask).is_some());
        assert_eq!(generations(&root), (exposed.0 + 1, exposed.1));

        // Every mutation through the mapping itself advances the structure
        // generation and refreshes the live register.
        let mut expected = generations(&root);
        let mut alias_mutation = |mutate: &dyn Fn(), register: Option<i64>| {
            mutate();
            expected = (expected.0 + 1, expected.1 + 1);
            assert_eq!(generations(&root), expected);
            let seen = (!regs[0].is_unset()).then(|| regs[0].as_int()).flatten();
            assert_eq!(seen, register);
        };
        alias_mutation(
            &|| {
                globals
                    .dict_insert(PyKey::str_from("value"), Value::int(3))
                    .unwrap();
            },
            Some(3),
        );
        alias_mutation(
            &|| {
                globals
                    .dict_replace_existing(
                        &crate::object_model::StrKey("value"),
                        true,
                        Some("value"),
                        Value::int(4),
                    )
                    .unwrap()
                    .unwrap();
            },
            Some(4),
        );
        alias_mutation(
            &|| {
                globals
                    .dict_shift_remove(&PyKey::str_from("value"))
                    .unwrap();
            },
            None,
        );
        alias_mutation(
            &|| {
                globals
                    .dict_extend(vec![(PyKey::str_from("value"), Value::int(5))])
                    .unwrap();
            },
            Some(5),
        );
        alias_mutation(
            &|| {
                globals.dict_with_mut(|dict| {
                    dict.insert(PyKey::str_from("value"), Value::int(6));
                });
            },
            Some(6),
        );
        alias_mutation(&|| globals.dict_clear().unwrap(), None);
    }

    /// Issue #3425: an owner write skips only the writing root. A second root
    /// that aliases the same mapping (`exec(code, globals())`) is still
    /// notified, and that root's own writes are reported to the owner.
    #[test]
    fn owner_write_still_notifies_other_roots_sharing_the_mapping() {
        let owner = Environment::new(None);
        let globals = owner.borrow().expose_namespace_globals();
        globals
            .dict_insert(PyKey::str_from("value"), Value::int(1))
            .unwrap();
        owner.borrow().activate_namespace_globals_alias(&globals);

        let explicit = Environment::new(None);
        explicit
            .borrow()
            .configure_explicit_namespace(globals.clone(), None);
        let layout = Rc::new(HashMap::from([("value".to_string(), 0_u32)]));
        let mut regs = vec![Value::int(1)];
        let regs_ptr = NonNull::new(regs.as_mut_ptr()).expect("Vec storage is non-null");
        let _guard = unsafe {
            explicit
                .borrow()
                .register_namespace_fastlocals(regs_ptr, regs.len(), &layout)
        };

        let owner_before = generations(&owner);
        let explicit_before = generations(&explicit);
        let _ = owner
            .borrow()
            .write_namespace_mapping_binding(&globals, "value", Value::int(2));
        assert_eq!(mapping_int(&globals, "value"), Some(2));
        assert_eq!(generations(&owner), owner_before);
        assert_eq!(
            regs[0].as_int(),
            Some(2),
            "the sharing root's live Script register must follow the owner write"
        );
        assert!(generations(&explicit).1 > explicit_before.1);

        let _ = explicit
            .borrow()
            .write_namespace_mapping_binding(&globals, "value", Value::int(3));
        assert_eq!(mapping_int(&globals, "value"), Some(3));
        assert_eq!(regs[0].as_int(), Some(3));
        assert!(
            generations(&owner).1 > owner_before.1,
            "a write by another root is an alias mutation for the owner"
        );
    }

    /// Issue #3425: an exposed normal namespace keeps its in-place global
    /// store. The overwrite reports the exposed mapping, and mirroring into it
    /// is an owner write that advances no generation.
    #[test]
    fn store_slot_stays_cacheable_after_exposure_and_reports_the_mapping() {
        let root = Environment::new(None);
        let mask = super::namespace_name_interest_mask("counter");
        root.borrow_mut()
            .namespace_values_mut()
            .insert("counter", Value::int(0));
        let globals = root.borrow().expose_namespace_globals();
        globals
            .dict_insert(PyKey::str_from("counter"), Value::int(0))
            .unwrap();
        root.borrow().activate_namespace_globals_alias(&globals);

        let slot = root
            .borrow()
            .namespace_store_slot("counter")
            .expect("an exposed normal namespace stays cacheable");
        let store = |value: i64| {
            let outcome = root
                .borrow_mut()
                .overwrite_namespace_store_slot(&slot, "counter", mask, &Value::int(value))
                .expect("the overwrite is accepted");
            let target = outcome
                .globals
                .expect("the exposed mapping must be mirrored");
            assert!(target.is_identical_to(&globals));
            let before = generations(&root);
            let _ = root.borrow().write_namespace_mapping_binding(
                &target,
                "counter",
                Value::int(value),
            );
            assert_eq!(generations(&root), before);
            assert_eq!(mapping_int(&globals, "counter"), Some(value));
        };

        let before = generations(&root);
        store(1);
        assert_eq!(
            generations(&root),
            (before.0 + 1, before.1 + 1),
            "the first overwrite moves the name's readers to the locator lane"
        );
        store(2);
        store(3);
        assert_eq!(generations(&root), (before.0 + 1, before.1 + 1));

        // An alias delete leaves the stale root binding behind; the next
        // overwrite re-creates the key at the end of the mapping.
        globals
            .dict_shift_remove(&PyKey::str_from("counter"))
            .unwrap();
        globals
            .dict_insert(PyKey::str_from("later"), Value::int(0))
            .unwrap();
        store(4);
        let last_key = globals
            .dict_with(|dict| dict.keys().last().cloned())
            .flatten();
        assert_eq!(last_key, Some(PyKey::str_from("counter")));
    }

    #[test]
    fn cell_slot_shares_mutable_state_and_tracks_identity() {
        let cell = super::CellSlot::new_empty();
        let alias = cell.clone();
        let distinct = super::CellSlot::new_empty();
        assert!(!cell.is_bound());
        assert!(cell.get().is_none());
        assert!(cell.ptr_eq(&alias));
        assert!(!cell.ptr_eq(&distinct));
        assert_eq!(cell.as_ptr(), alias.as_ptr());

        cell.set(Value::int(42));
        assert!(alias.is_bound());
        assert_eq!(alias.get().and_then(|v| v.as_int()), Some(42));

        let taken = alias.take();
        assert_eq!(taken.and_then(|v| v.as_int()), Some(42));
        assert!(!cell.is_bound());
        assert!(cell.take().is_none());
    }

    #[test]
    fn environment_storage_is_namespace_only_with_zero_enum_overhead() {
        let root = Environment::new(None);
        assert!(root.borrow().namespace_values().is_empty());
        assert_eq!(
            std::mem::size_of::<super::EnvironmentStorage>(),
            std::mem::size_of::<super::EnvValues>()
        );
    }

    #[test]
    fn builtins_capture_cache_invalidates_across_all_mutation_paths() {
        let root = Environment::new(None);
        let child = Environment::new(Some(Rc::clone(&root)));
        assert!(matches!(
            child.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // Caching canonical on root is immediately visible from child without walking parent.
        root.borrow().cache_builtins_capture(None);
        assert!(matches!(
            child.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Canonical
        ));
        // SyncModuleGlobal pre-check must overlap `__builtins__` while cached.
        let builtins_mask = super::namespace_name_interest_mask("__builtins__");
        assert!(
            root.borrow()
                .needs_namespace_module_write_sync(builtins_mask)
        );

        // 1. SyncModuleGlobal write of `__builtins__` invalidates cache and bumps epoch.
        let epoch0 = root.borrow().namespace_builtins_key_epoch();
        let _ = root
            .borrow()
            .prepare_namespace_module_write_flags(builtins_mask);
        assert!(root.borrow().namespace_builtins_key_epoch() > epoch0);
        assert!(matches!(
            child.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 2. Caching custom value + invalidation via record_namespace_env_binding("__builtins__").
        let custom1 = Value::dict(PyDict::default());
        root.borrow().cache_builtins_capture(Some(custom1.clone()));
        match child.borrow().cached_builtins_capture() {
            super::BuiltinsCaptureCache::Custom(val) => assert!(val.is_identical_to(&custom1)),
            other => panic!("expected Custom, got {other:?}"),
        }
        let epoch1 = root.borrow().namespace_builtins_key_epoch();
        root.borrow().record_namespace_env_binding("unrelated");
        assert_eq!(root.borrow().namespace_builtins_key_epoch(), epoch1);
        root.borrow().record_namespace_env_binding("__builtins__");
        assert!(root.borrow().namespace_builtins_key_epoch() > epoch1);
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 3. Cached StoreGlobal in-place overwrite of `__builtins__` invalidates cache.
        root.borrow_mut()
            .namespace_values_mut()
            .insert("__builtins__", custom1.clone());
        let slot = root
            .borrow()
            .namespace_store_slot("__builtins__")
            .expect("slot for __builtins__");
        root.borrow().cache_builtins_capture(Some(custom1.clone()));
        let custom2 = Value::dict(PyDict::default());
        let _outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "__builtins__", builtins_mask, &custom2)
            .expect("overwrite accepted");
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 4. Authoritative exposed namespace: un-aliased stays uncached; aliased caches and invalidates on dict ops.
        let globals = root.borrow().expose_namespace_globals();
        root.borrow().cache_builtins_capture(None);
        assert!(
            matches!(
                root.borrow().cached_builtins_capture(),
                super::BuiltinsCaptureCache::Miss
            ),
            "authoritative namespace must stay uncached before alias activation"
        );
        root.borrow().activate_namespace_globals_alias(&globals);
        root.borrow().cache_builtins_capture(None);
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Canonical
        ));
        // Unrelated dict key mutation keeps cache warm.
        globals
            .dict_insert(PyKey::str_from("other"), Value::int(1))
            .unwrap();
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Canonical
        ));
        // `__builtins__` dict key mutation invalidates immediately.
        globals
            .dict_insert(PyKey::str_from("__builtins__"), custom2.clone())
            .unwrap();
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 5. Explicit exec(src, g, l) with separate globals and locals: mutating g['__builtins__']
        //    and g.clear() must invalidate even though candidate_is_authoritative_locals(g) is false.
        let explicit_root = Environment::new(None);
        let exp_g = Value::dict(PyDict::default());
        let exp_l = Value::dict(PyDict::default());
        explicit_root
            .borrow()
            .configure_explicit_namespace(exp_g.clone(), Some(exp_l.clone()));
        explicit_root
            .borrow()
            .cache_builtins_capture(Some(custom1.clone()));
        assert!(matches!(
            explicit_root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Custom(_)
        ));
        exp_g
            .dict_insert(PyKey::str_from("__builtins__"), custom2.clone())
            .unwrap();
        assert!(matches!(
            explicit_root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));
        explicit_root
            .borrow()
            .cache_builtins_capture(Some(custom2.clone()));
        exp_g.dict_clear().unwrap();
        assert!(matches!(
            explicit_root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 6. Non-dict authoritative globals falls back to uncached.
        let non_dict_root = Environment::new(None);
        non_dict_root
            .borrow()
            .configure_explicit_namespace(Value::int(0), None);
        non_dict_root.borrow().cache_builtins_capture(None);
        assert!(matches!(
            non_dict_root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 7. GC clear detaches cached custom builtins cleanly.
        let gc_root = Environment::new(None);
        gc_root.borrow().cache_builtins_capture(Some(custom1));
        let _detached = gc_root.borrow_mut().gc_clear_detached();
        assert!(matches!(
            gc_root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));
    }

    #[test]
    fn module_name_capture_cache_invalidates_across_all_mutation_paths() {
        assert!(super::is_function_capture_key("__name__"));
        assert!(super::is_function_capture_key("__builtins__"));
        assert!(!super::is_function_capture_key("__module__"));

        let root = Environment::new(None);
        let child = Environment::new(Some(Rc::clone(&root)));
        assert!(child.borrow().cached_module_name_capture().is_none());

        // An absent key is memoized as `unset` and is visible from the child.
        root.borrow().cache_module_name_capture(Value::unset());
        assert!(
            child
                .borrow()
                .cached_module_name_capture()
                .is_some_and(|v| v.is_unset())
        );
        let name_mask = super::namespace_name_interest_mask("__name__");
        // The SyncModuleGlobal pre-check must overlap `__name__` while cached.
        assert!(root.borrow().needs_namespace_module_write_sync(name_mask));

        // 1. SyncModuleGlobal write of `__name__` invalidates the memo.
        let epoch0 = root.borrow().namespace_builtins_key_epoch();
        let _ = root
            .borrow()
            .prepare_namespace_module_write_flags(name_mask);
        assert!(root.borrow().namespace_builtins_key_epoch() > epoch0);
        assert!(child.borrow().cached_module_name_capture().is_none());

        // 2. Env-binding records: unrelated names keep it, `__name__` drops it.
        let name1 = Value::string("mod_one");
        root.borrow().cache_module_name_capture(name1.clone());
        assert!(
            child
                .borrow()
                .cached_module_name_capture()
                .is_some_and(|v| v.is_identical_to(&name1))
        );
        root.borrow().record_namespace_env_binding("unrelated");
        assert!(root.borrow().cached_module_name_capture().is_some());
        root.borrow().record_namespace_env_binding("__name__");
        assert!(root.borrow().cached_module_name_capture().is_none());

        // 3. A `__builtins__` invalidation drops the `__name__` memo too (one
        //    shared invalidation surface), and vice versa.
        root.borrow().cache_module_name_capture(name1.clone());
        root.borrow().cache_builtins_capture(None);
        root.borrow().record_namespace_env_binding("__builtins__");
        assert!(root.borrow().cached_module_name_capture().is_none());
        root.borrow().cache_module_name_capture(name1.clone());
        root.borrow().cache_builtins_capture(None);
        root.borrow().record_namespace_env_binding("__name__");
        assert!(matches!(
            root.borrow().cached_builtins_capture(),
            super::BuiltinsCaptureCache::Miss
        ));

        // 4. Cached StoreGlobal in-place overwrite of `__name__` invalidates.
        root.borrow_mut()
            .namespace_values_mut()
            .insert("__name__", name1.clone());
        let slot = root
            .borrow()
            .namespace_store_slot("__name__")
            .expect("slot for __name__");
        root.borrow().cache_module_name_capture(name1.clone());
        let name2 = Value::string("mod_two");
        let _outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "__name__", name_mask, &name2)
            .expect("overwrite accepted");
        assert!(root.borrow().cached_module_name_capture().is_none());

        // 5. Exposed namespace: caches only once aliased; dict key writes of
        //    `__name__` invalidate, unrelated keys keep the memo.
        let globals = root.borrow().expose_namespace_globals();
        root.borrow().cache_module_name_capture(name2.clone());
        assert!(root.borrow().cached_module_name_capture().is_none());
        root.borrow().activate_namespace_globals_alias(&globals);
        root.borrow().cache_module_name_capture(name2.clone());
        assert!(root.borrow().cached_module_name_capture().is_some());
        globals
            .dict_insert(PyKey::str_from("other"), Value::int(1))
            .unwrap();
        assert!(root.borrow().cached_module_name_capture().is_some());
        globals
            .dict_insert(PyKey::str_from("__name__"), name1.clone())
            .unwrap();
        assert!(root.borrow().cached_module_name_capture().is_none());

        // 6. Explicit exec(src, g, l): `g["__name__"]` writes and `g.clear()`
        //    invalidate even though `g` is not the authoritative locals.
        let explicit_root = Environment::new(None);
        let exp_g = Value::dict(PyDict::default());
        let exp_l = Value::dict(PyDict::default());
        explicit_root
            .borrow()
            .configure_explicit_namespace(exp_g.clone(), Some(exp_l.clone()));
        explicit_root
            .borrow()
            .cache_module_name_capture(name1.clone());
        assert!(
            explicit_root
                .borrow()
                .cached_module_name_capture()
                .is_some()
        );
        exp_g
            .dict_insert(PyKey::str_from("__name__"), name2.clone())
            .unwrap();
        assert!(
            explicit_root
                .borrow()
                .cached_module_name_capture()
                .is_none()
        );
        explicit_root
            .borrow()
            .cache_module_name_capture(name2.clone());
        exp_g.dict_clear().unwrap();
        assert!(
            explicit_root
                .borrow()
                .cached_module_name_capture()
                .is_none()
        );

        // 7. Non-dict authoritative globals stay uncached.
        let non_dict_root = Environment::new(None);
        non_dict_root
            .borrow()
            .configure_explicit_namespace(Value::int(0), None);
        non_dict_root
            .borrow()
            .cache_module_name_capture(name1.clone());
        assert!(
            non_dict_root
                .borrow()
                .cached_module_name_capture()
                .is_none()
        );

        // 8. GC clear detaches the memoized value.
        let gc_root = Environment::new(None);
        gc_root.borrow().cache_module_name_capture(name1);
        let _detached = gc_root.borrow_mut().gc_clear_detached();
        assert!(gc_root.borrow().cached_module_name_capture().is_none());
    }
}
