fn on_fresh_gc_registry<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::spawn(f)
        .join()
        .expect("gc dict tracking test thread panicked")
}

fn dict_is_tracked(dict: &Value) -> bool {
    dict.dict_with(PyDict::is_gc_tracked)
        .expect("expected a dict Value")
}

#[test]
fn atomic_dicts_stay_untracked_while_accounting_young_count() {
    on_fresh_gc_registry(|| {
        use crate::{gc_tracked_count, gc_young_count};

        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);

        let empty = Value::dict(PyDict::default());
        assert!(!dict_is_tracked(&empty));
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 1);

        let atomic = Value::dict_presized_with::<()>(10, false, |d| {
            d.insert(PyKey::str_from("i"), Value::int(42));
            d.insert(PyKey::Int(1), Value::float(3.5));
            d.insert(PyKey::Bool(false), Value::bool_(true));
            d.insert(PyKey::None, Value::none());
            d.insert(PyKey::str_from("s"), Value::string("hello"));
            d.insert(
                PyKey::Bytes(Rc::new(b"bk".to_vec())),
                Value::bytes(b"bv".to_vec()),
            );
            d.insert(PyKey::Complex(1.0, 2.0), Value::complex(3.0, 4.0));
            d.insert(PyKey::Ellipsis, Value::ellipsis());
            d.insert(PyKey::NotImplemented, Value::not_implemented());
            d.insert(PyKey::Tuple(Box::new([])), Value::tuple(Vec::new()));
            d.insert(PyKey::str_from("r"), Value::range(0, 10, 1));
            Ok(())
        })
        .expect("fill succeeds");

        assert!(!dict_is_tracked(&atomic));
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 2);

        drop(empty);
        assert_eq!(gc_young_count(), 1);
        drop(atomic);
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);
        assert!(!crate::gc_registry_poisoned());
    });
}

#[test]
fn lazy_track_on_insert_covers_all_mutation_boundaries_without_double_counting() {
    on_fresh_gc_registry(|| {
        use crate::{gc_tracked_count, gc_young_count};

        // 1. dict_insert with non-atomic value.
        let d1 = Value::dict(PyDict::default());
        assert!(!dict_is_tracked(&d1));
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 1));
        d1.dict_insert(PyKey::str_from("a"), Value::int(1))
            .expect("atomic insert");
        assert!(!dict_is_tracked(&d1));
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 1));
        d1.dict_insert(
            PyKey::str_from("b"),
            Value::tuple(vec![Value::int(1), Value::int(2)]),
        )
        .expect("non-atomic insert");
        assert!(dict_is_tracked(&d1));
        assert_eq!(
            (gc_tracked_count(), gc_young_count()),
            (1, 1),
            "lazy tracking links without double-counting count0"
        );

        // 2. dict_store_pure_key (new key and overwrite existing key).
        let d2 = Value::dict(PyDict::default());
        assert!(d2.dict_store_pure_key(&Value::string("k"), &Value::int(7)));
        assert!(!dict_is_tracked(&d2));
        assert_eq!((gc_tracked_count(), gc_young_count()), (1, 2));
        let inner_dict = Value::dict(PyDict::default());
        assert!(!dict_is_tracked(&inner_dict));
        assert_eq!((gc_tracked_count(), gc_young_count()), (1, 3));
        // Inserting an untracked dict MUST track the outer dict for cycle soundness.
        assert!(d2.dict_store_pure_key(&Value::string("k"), &inner_dict));
        assert!(dict_is_tracked(&d2));
        assert!(!dict_is_tracked(&inner_dict));
        assert_eq!((gc_tracked_count(), gc_young_count()), (2, 3));

        // 3. dict_replace_existing with atomic then non-atomic value.
        let d3 = Value::dict(PyDict::default());
        d3.dict_insert(PyKey::str_from("x"), Value::int(1))
            .expect("insert");
        assert!(!dict_is_tracked(&d3));
        d3.dict_replace_existing(&PyKey::str_from("x"), true, Some("x"), Value::int(2))
            .expect("replace atomic")
            .expect("hit");
        assert!(!dict_is_tracked(&d3));
        d3.dict_replace_existing(
            &PyKey::str_from("x"),
            true,
            Some("x"),
            Value::tuple(vec![Value::int(9)]),
        )
        .expect("replace tuple")
        .expect("hit");
        assert!(dict_is_tracked(&d3));

        // 4. dict_extend with a non-atomic key (non-empty tuple).
        let d4 = Value::dict(PyDict::default());
        d4.dict_extend(vec![(
            PyKey::Tuple(Box::new([PyKey::Int(1)])),
            Value::int(0),
        )])
        .expect("extend");
        assert!(dict_is_tracked(&d4));

        // 5. dict_with_mut via get_mut and DerefMut.
        let d5 = Value::dict(PyDict::default());
        d5.dict_insert(PyKey::str_from("m"), Value::int(1))
            .expect("insert");
        assert!(!dict_is_tracked(&d5));
        d5.dict_with_mut(|d| {
            let slot = d.get_mut(&PyKey::str_from("m")).expect("present");
            *slot = Value::int(2);
        });
        assert!(dict_is_tracked(&d5));

        drop((d1, d2, inner_dict, d3, d4, d5));
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);
        assert!(!crate::gc_registry_poisoned());
    });
}

#[test]
fn gc_collect_reclaims_cycles_formed_from_once_atomic_dicts() {
    on_fresh_gc_registry(|| {
        use crate::{GcCollectOptions, gc_collect, gc_tracked_count, gc_young_count};

        // Case 1: atomic dict mutated via dict_store_pure_key into a self-cycle.
        let d_self = Value::dict_presized_with::<()>(2, true, |d| {
            d.insert(PyKey::str_from("a"), Value::int(1));
            Ok(())
        })
        .expect("build");
        assert!(!dict_is_tracked(&d_self));
        let weak_self = Rc::downgrade(d_self.get_dict_rc().expect("dict"));
        assert!(d_self.dict_store_pure_key(&Value::string("a"), &d_self));
        assert!(dict_is_tracked(&d_self));
        drop(d_self);
        assert!(weak_self.upgrade().is_some());

        // Case 2: two atomic dicts mutated into a mutual cycle.
        let a = Value::dict(PyDict::default());
        let b = Value::dict(PyDict::default());
        assert!(!dict_is_tracked(&a));
        assert!(!dict_is_tracked(&b));
        let weak_a = Rc::downgrade(a.get_dict_rc().expect("dict"));
        let weak_b = Rc::downgrade(b.get_dict_rc().expect("dict"));
        assert!(a.dict_store_pure_key(&Value::string("b"), &b));
        assert!(dict_is_tracked(&a));
        assert!(!dict_is_tracked(&b));
        assert!(b.dict_store_pure_key(&Value::string("a"), &a));
        assert!(dict_is_tracked(&b));
        drop((a, b));
        assert!(weak_a.upgrade().is_some());
        assert!(weak_b.upgrade().is_some());

        // Case 3: once-atomic dict referencing a list that points back to the dict.
        let d_list = Value::dict(PyDict::default());
        let xs = Value::list(Vec::new());
        let weak_d_list = Rc::downgrade(d_list.get_dict_rc().expect("dict"));
        d_list
            .dict_insert(PyKey::str_from("xs"), xs.clone())
            .expect("insert");
        xs.list_with_mut(|v| v.push(d_list.clone()));
        assert!(dict_is_tracked(&d_list));
        drop((d_list, xs));
        assert!(weak_d_list.upgrade().is_some());

        let report = gc_collect(GcCollectOptions::default());
        assert_eq!(report.collected, 5);
        assert!(weak_self.upgrade().is_none());
        assert!(weak_a.upgrade().is_none());
        assert!(weak_b.upgrade().is_none());
        assert!(weak_d_list.upgrade().is_none());
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);
        assert!(!crate::gc_registry_poisoned());
    });
}

#[test]
fn dict_presized_recycle_error_and_clone_preserve_gc_invariants() {
    on_fresh_gc_registry(|| {
        use crate::{gc_tracked_count, gc_young_count};

        // Failed fill after inserting a non-atomic entry must not touch count0 or poison.
        let err = Value::dict_presized_with::<&'static str>(2, true, |d| {
            d.insert(PyKey::str_from("t"), Value::tuple(vec![Value::int(1)]));
            Err("boom")
        });
        assert!(err.is_err());
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);

        // Recycle atomic -> reuse as tracked -> recycle -> reuse as atomic.
        let atomic = Value::dict_presized_with::<()>(2, true, |d| {
            d.insert(PyKey::str_from("k"), Value::int(1));
            Ok(())
        })
        .expect("atomic");
        let addr = Rc::as_ptr(atomic.get_dict_rc().expect("dict")) as usize;
        assert!(!dict_is_tracked(&atomic));
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 1));
        drop(atomic);
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 0));

        let tracked = Value::dict_presized_with::<()>(2, true, |d| {
            d.insert(PyKey::str_from("k"), Value::tuple(vec![Value::int(1)]));
            Ok(())
        })
        .expect("tracked");
        assert_eq!(
            Rc::as_ptr(tracked.get_dict_rc().expect("dict")) as usize,
            addr
        );
        assert!(dict_is_tracked(&tracked));
        assert_eq!((gc_tracked_count(), gc_young_count()), (1, 1));

        // Clone of a non-empty tracked dict stays tracked; clone of cleared dict is untracked.
        let cloned_tracked = Value::dict(tracked.dict_with(PyDict::clone).expect("dict"));
        assert!(dict_is_tracked(&cloned_tracked));
        assert_eq!((gc_tracked_count(), gc_young_count()), (2, 2));

        tracked.dict_clear().expect("clear");
        assert!(dict_is_tracked(&tracked));
        let cloned_empty = Value::dict(tracked.dict_with(PyDict::clone).expect("dict"));
        assert!(!dict_is_tracked(&cloned_empty));
        assert_eq!((gc_tracked_count(), gc_young_count()), (2, 3));

        drop((tracked, cloned_tracked, cloned_empty));
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 0));

        let atomic_again = Value::dict_presized_with::<()>(2, true, |d| {
            d.insert(PyKey::str_from("k"), Value::int(2));
            Ok(())
        })
        .expect("atomic again");
        assert!(!dict_is_tracked(&atomic_again));
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 1));
        drop(atomic_again);
        assert_eq!((gc_tracked_count(), gc_young_count()), (0, 0));
        assert!(!crate::gc_registry_poisoned());
    });
}
