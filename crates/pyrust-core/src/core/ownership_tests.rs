//! Compile-time-adjacent guards for the crate's ownership boundaries.

#[test]
fn crate_root_is_an_explicit_facade() {
    let root = include_str!("../lib.rs");
    assert!(
        !root.contains("include!("),
        "lib.rs must declare real Rust modules, not merge implementation files"
    );
    assert!(
        !root
            .lines()
            .any(|line| line.trim_start().starts_with("pub use ") && line.contains("::*")),
        "the public facade must enumerate exports explicitly"
    );
}

#[test]
fn production_domains_do_not_erase_module_boundaries() {
    fn visit(path: &std::path::Path) {
        for entry in std::fs::read_dir(path).expect("read pyrust-core source directory") {
            let path = entry.expect("read pyrust-core source entry").path();
            if path.is_dir() {
                visit(&path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs")
                || path.file_name().and_then(|name| name.to_str()) == Some("ownership_tests.rs")
            {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read pyrust-core Rust source");
            assert!(
                !source.contains("use super::*"),
                "{} must declare its dependencies explicitly",
                path.display()
            );
        }
    }

    visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}

#[test]
fn non_value_responsibilities_are_not_folded_back_into_object_model() {
    let source = include_str!("object_model.rs");
    for forbidden in [
        "include!(\"arguments.rs\")",
        "include!(\"environment.rs\")",
        "include!(\"errors.rs\")",
        "include!(\"numeric_ops.rs\")",
        "include!(\"traceback.rs\")",
        "include!(\"class_epoch.rs\")",
        "include!(\"object_identity.rs\")",
        "include!(\"string_interning.rs\")",
        "include!(\"symbol.rs\")",
        "include!(\"cycle_guards.rs\")",
        "include!(\"pool.rs\")",
    ] {
        assert!(
            !source.contains(forbidden),
            "object_model must not absorb {forbidden}"
        );
    }
}

#[test]
fn filesystem_module_namespace_does_not_strongly_own_its_environment() {
    let modules = include_str!("instance_attrs/module.rs");
    assert!(
        modules.contains("environment: Weak<RefCell<Environment>>"),
        "filesystem PyModule state must keep a weak environment link"
    );
    assert!(
        !modules.contains("environment: EnvRef,"),
        "a strong PyModule -> Environment edge leaks circular imports"
    );
}

#[test]
fn core_does_not_classify_python_builtin_callable_names() {
    let source = include_str!("value_helpers/descriptors.rs");
    for forbidden in [
        "rsplit_once",
        "split_once",
        "\"list\"",
        "\"dict\"",
        "\"object\"",
        "\"__len__\"",
        "\"__getitem__\"",
    ] {
        assert!(
            !source.contains(forbidden),
            "builtin callable API knowledge belongs to the installed provider: {forbidden}"
        );
    }
}

#[test]
fn core_exception_display_uses_typed_builtin_identity() {
    let source = include_str!("value_helpers/exception_display.rs");
    for forbidden in ["\"bytearray\"", "\"frozenset\""] {
        assert!(
            !source.contains(forbidden),
            "exception display must not infer primitive identity from {forbidden}"
        );
    }
    assert!(
        source.contains("ops.canonical_class_tag()"),
        "exception display must consume BuiltinTypeOps::canonical_class_tag"
    );
}

#[test]
fn fresh_nanbox_allocations_use_the_checked_helper() {
    for (path, source) in [
        ("value_model.rs", include_str!("value_model.rs")),
        (
            "value_constructors.rs",
            include_str!("value_constructors.rs"),
        ),
        (
            "value_constructors/primitives.rs",
            include_str!("value_constructors/primitives.rs"),
        ),
        (
            "value_constructors/objects.rs",
            include_str!("value_constructors/objects.rs"),
        ),
    ] {
        for raw_allocation in ["unsafe { alloc(", "let ptr = alloc("] {
            assert!(
                !source.contains(raw_allocation),
                "{path} performs a fresh allocation without alloc_or_handle"
            );
        }
    }
}

#[test]
fn nanboxed_value_stays_thread_bound_without_growing() {
    let model = include_str!("value_model.rs");
    assert!(
        model.contains("type ThreadBoundValueMarker = std::marker::PhantomData<Rc<()>>;"),
        "Value must retain a zero-sized !Send/!Sync ownership marker"
    );
    assert!(
        model.contains("pub struct Value(u64, ThreadBoundValueMarker);"),
        "Value must carry the thread-bound marker in its transparent representation"
    );
    for required_compile_fail_guard in ["fn require_send<T: Send>()", "fn require_sync<T: Sync>()"]
    {
        assert!(
            model.contains(required_compile_fail_guard),
            "Value docs must retain the {required_compile_fail_guard} compile-fail guard"
        );
    }

    for (path, source) in [
        (
            "value_constructors.rs",
            include_str!("value_constructors.rs"),
        ),
        (
            "value_constructors/primitives.rs",
            include_str!("value_constructors/primitives.rs"),
        ),
        (
            "value_constructors/objects.rs",
            include_str!("value_constructors/objects.rs"),
        ),
        ("value_lifecycle.rs", include_str!("value_lifecycle.rs")),
        ("nanbox_strings.rs", include_str!("nanbox_strings.rs")),
    ] {
        assert!(
            !source.contains("Value("),
            "{path} bypasses Value::from_bits and can silently omit the thread-bound marker"
        );
    }
}

struct FirstTestOps;
struct SecondTestOps;

impl crate::BuiltinTypeOps for FirstTestOps {
    fn type_name(&self) -> &'static str {
        "same-presentation-name"
    }
}

impl crate::BuiltinTypeOps for SecondTestOps {
    fn type_name(&self) -> &'static str {
        "same-presentation-name"
    }
}

#[test]
fn builtin_ops_identity_is_concrete_type_based() {
    let first: &dyn crate::BuiltinTypeOps = &FirstTestOps;
    let second: &dyn crate::BuiltinTypeOps = &SecondTestOps;

    assert!(crate::builtin_ops_is::<FirstTestOps>(first));
    assert!(!crate::builtin_ops_is::<FirstTestOps>(second));
    assert!(crate::builtin_ops_is::<SecondTestOps>(second));
}

// ── GC tracking registry (U14b, #3874) ──────────────────────────────────────

use std::cell::RefCell;
use std::rc::Rc;

/// Run `body` on a fresh OS thread, which owns a fresh home `HotTlsState` and
/// therefore an empty GC registry.
fn on_fresh_registry(body: impl FnOnce() + Send + 'static) {
    std::thread::spawn(body)
        .join()
        .expect("gc registry test thread panicked");
}

fn payload_addr(value: &crate::Value) -> usize {
    crate::gc_value_payload_addr(value).expect("a GC-trackable value")
}

fn finalizable_class() -> Rc<RefCell<crate::PyClass>> {
    let mut attrs = indexmap::IndexMap::new();
    attrs.insert("__del__".to_string(), crate::Value::none());
    Rc::new(RefCell::new(crate::PyClass::new(
        "Finalizable",
        "Finalizable",
        None,
        attrs,
    )))
}

fn tracked_instance(class: &Rc<RefCell<crate::PyClass>>) -> Rc<RefCell<crate::PyInstance>> {
    let instance = Rc::new(RefCell::new(crate::PyInstance {
        class: Rc::clone(class),
        attrs: crate::InstanceAttrs::new(),
    }));
    crate::gc_track(&instance);
    instance
}

#[test]
fn gc_tracked_payload_footprints_are_pinned() {
    use std::mem::size_of;
    // The link is 4 bytes: it fits in existing padding wherever possible.
    assert_eq!(size_of::<crate::GcLink>(), 4);
    // `dict_ref` became a `Value` with an unset sentinel (16 -> 8 B), which
    // makes room for the link without growing instances.
    assert_eq!(
        size_of::<crate::InstanceAttrs>(),
        48,
        "InstanceAttrs must stay at 48 B"
    );
    // The one deliberate growth: `RefCell<Vec>` + `obj_id` had no padding.
    assert_eq!(size_of::<crate::ListInner>(), 48);
    // The link sits in the tail padding next to the dict's flag fields.
    assert_eq!(size_of::<crate::PyDict>(), 120);
    // The link sits in the `repr(C)` padding after the two flag bytes.
    assert_eq!(size_of::<crate::GeneratorCell>(), 56);
}

#[test]
fn gc_tracked_bodies_are_not_moved_out_of_their_payloads() {
    // A tracked `PyDict` / `InstanceAttrs` lives inside a `RefCell` payload
    // and its link is validated against the payload's address. Moving such a
    // body out (`mem::take(&mut *rc.borrow_mut())`, `Rc::try_unwrap`) and
    // dropping it elsewhere would strand the registry entry, so every such
    // site must be reviewed and listed here: it either moves something that is
    // never tracked, or re-tracks the destination (which re-points the entry).
    const ALLOWED: &[(&str, &str)] = &[
        // Vec<Value> queue of pending finalizers.
        (
            "pyrust-core/src/core/finalizer_support.rs",
            "mem::take(&mut*q.borrow_mut())",
        ),
        // Instance revival: re-tracks the revived payload (re-points entry).
        (
            "pyrust-core/src/core/finalizer_support.rs",
            "mem::take(&mutinstance.attrs)",
        ),
        // Test: the moved dict body is re-tracked by `Value::dict`.
        (
            "pyrust-core/src/core/tests/containers.rs",
            "mem::take(&mut*source_rc.borrow_mut())",
        ),
        // Deliberate move in the link-validation test below.
        (
            "pyrust-core/src/core/ownership_tests.rs",
            "mem::take(&mut*source_rc.borrow_mut())",
        ),
        // `ModuleAttrs` (an IndexMap), not `InstanceAttrs`.
        (
            "pyrust-core/src/core/instance_attrs/module.rs",
            "mem::take(&mutself.attrs)",
        ),
        // JSON encoder recursion slot.
        (
            "pyrust/src/builtin_modules/bodies/json/encode.rs",
            "mem::replace(&mut*slot.borrow_mut(),Slot::Running)",
        ),
        // Deferred weakref-iteration guard queue.
        (
            "pyrust/src/builtin_modules/bodies/weakref/iteration.rs",
            "mem::take(&mut*queue.borrow_mut())",
        ),
        // LZMA compressor output buffer.
        (
            "pyrust/src/builtin_modules/bodies/_lzma/compressor.rs",
            "mem::take(&mut*self.0.borrow_mut())",
        ),
        // Optimizer code prototypes.
        (
            "pyrust/src/optimizer/tests/for_loop_rotation.rs",
            "Rc::try_unwrap(proto)",
        ),
        (
            "pyrust/src/optimizer/pipeline/driver.rs",
            "Rc::try_unwrap(proto.code)",
        ),
        // Native-module state box.
        (
            "pyrust/src/builtin_modules/macros.rs",
            "Rc::try_unwrap(state)",
        ),
    ];

    fn call_text(source: &str, start: usize) -> &str {
        let mut depth = 0usize;
        for (offset, ch) in source[start..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[start..=start + offset];
                    }
                }
                _ => {}
            }
        }
        &source[start..]
    }

    fn is_hazard(call: &str) -> bool {
        if call.starts_with("Rc::") {
            return true;
        }
        let args = &call[call.find('(').map_or(0, |i| i + 1)..];
        let first = args.split(',').next().unwrap_or("");
        (first.starts_with("&mut*") && first.contains(".borrow_mut()"))
            || first.trim_end_matches(')').ends_with(".attrs")
    }

    fn visit(dir: &std::path::Path, crates: &std::path::Path, hits: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("read source directory") {
            let path = entry.expect("read source entry").path();
            if path.is_dir() {
                visit(&path, crates, hits);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read Rust source");
            // Drop comment lines and all whitespace so formatting cannot hide
            // a call split over several lines.
            let compact: String = source
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .flat_map(str::chars)
                .filter(|ch| !ch.is_whitespace())
                .collect();
            let relative = path
                .strip_prefix(crates)
                .expect("path under crates/")
                .to_string_lossy()
                .replace('\\', "/");
            for needle in [
                "mem::take(",
                "mem::replace(",
                "mem::swap(",
                "Rc::try_unwrap(",
                "Rc::into_inner(",
                "Rc::unwrap_or_clone(",
            ] {
                for (start, _) in compact.match_indices(needle) {
                    // A needle inside a string literal (this test's own
                    // tables) is not a call.
                    if compact[..start].ends_with('"') {
                        continue;
                    }
                    let call = call_text(&compact, start);
                    if is_hazard(call) {
                        hits.push((relative.clone(), call.to_string()));
                    }
                }
            }
        }
    }

    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ directory");
    let mut hits = Vec::new();
    for krate in std::fs::read_dir(crates).expect("read crates/") {
        let src = krate.expect("read crate entry").path().join("src");
        if src.is_dir() {
            visit(&src, crates, &mut hits);
        }
    }

    for (file, call) in &hits {
        assert!(
            ALLOWED
                .iter()
                .any(|(allowed_file, allowed_call)| file == allowed_file && call == allowed_call),
            "{file}: `{call}` may move a GC-tracked body out of its payload; untrack it first \
             or re-track the destination, then add the site to this allowlist"
        );
    }
    for (allowed_file, allowed_call) in ALLOWED {
        assert!(
            hits.iter()
                .any(|(file, call)| file == allowed_file && call == allowed_call),
            "stale allowlist entry {allowed_file}: `{allowed_call}`"
        );
    }
}

/// Build a `Value::dict` that is immediately tracked in the GC slab without
/// allocating a second tracked container: a non-empty tuple key `(1,)` is
/// non-atomic (`MAINTAIN_TRACKING`, #3922) while tuples stay outside the slab.
fn tracked_dict() -> crate::Value {
    let mut dict = crate::PyDict::default();
    dict.insert(
        crate::PyKey::Tuple(Box::new([crate::PyKey::Int(1)])),
        crate::Value::int(0),
    );
    crate::Value::dict(dict)
}

/// Build a `Value::set` that is immediately tracked in the GC slab without
/// allocating a second tracked container: a `PyKey::Object` key arms lazy
/// `SetInner` GC tracking (#4206) while `Value::none()` is untracked.
fn tracked_set() -> crate::Value {
    let mut set = crate::PySet::default();
    set.insert(crate::PyKey::Object {
        hash: 0,
        value: crate::Value::none(),
    });
    crate::Value::set(set)
}

#[test]
fn gc_track_untrack_lifecycle_leaves_no_entries() {
    on_fresh_registry(|| {
        use crate::{Value, gc_tracked_count, gc_young_count};
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);

        let list = Value::list(vec![Value::int(1)]);
        let dict = tracked_dict();
        let set = tracked_set();
        let class = finalizable_class();
        let instance = Value::py_instance(tracked_instance(&class));
        assert_eq!(gc_tracked_count(), 4);
        assert_eq!(gc_young_count(), 4);
        assert_eq!(
            crate::gc_generation_payload_addrs(0),
            vec![
                payload_addr(&list),
                payload_addr(&dict),
                payload_addr(&set),
                payload_addr(&instance),
            ],
            "new objects are appended to generation 0 in allocation order"
        );

        // Sharing a payload never registers it twice.
        let aliases = [list.clone(), dict.clone(), set.clone(), instance.clone()];
        assert_eq!(gc_tracked_count(), 4);
        drop(aliases);
        assert_eq!(gc_tracked_count(), 4);

        // Untracked kinds (including empty/primitive-only sets) stay out of the registry.
        let tuple = Value::tuple(vec![Value::int(1)]);
        let text = Value::string("not tracked");
        let empty_set = Value::set_empty();
        empty_set.set_add(crate::PyKey::Int(7)).unwrap();
        assert_eq!(gc_tracked_count(), 4);
        drop((tuple, text, empty_set));

        drop(list);
        drop(dict);
        drop(set);
        drop(instance);
        assert_eq!(gc_tracked_count(), 0);
        assert_eq!(gc_young_count(), 0);
        assert_eq!(crate::gc_registry::gc_invalid_link_count(), 0);
        assert!(!crate::gc_registry_poisoned());

        // Freed slab entries are reused.
        let again = Value::list(Vec::new());
        assert_eq!(gc_tracked_count(), 1);
        drop(again);
        assert_eq!(gc_tracked_count(), 0);
    });
}

#[test]
fn gc_generations_follow_collect_freeze_and_unfreeze() {
    on_fresh_registry(|| {
        use crate::gc_registry::gc_link_generation;
        use crate::{
            GC_PERMANENT_GENERATION, Value, gc_freeze, gc_freeze_count, gc_generation_len,
            gc_promote_survivors, gc_unfreeze, gc_young_count,
        };
        let generation_of = |value: &Value| {
            let rc = value.get_dict_rc().expect("a dict");
            gc_link_generation(&rc.borrow().gc)
        };

        let old = tracked_dict();
        assert_eq!(generation_of(&old), Some(0));
        gc_promote_survivors(0);
        assert_eq!(generation_of(&old), Some(1));
        assert_eq!(gc_young_count(), 0);

        let young = tracked_dict();
        assert_eq!(gc_young_count(), 1);
        assert_eq!((gc_generation_len(0), gc_generation_len(1)), (1, 1));
        gc_promote_survivors(1);
        assert_eq!(generation_of(&old), Some(2));
        assert_eq!(generation_of(&young), Some(2));
        gc_promote_survivors(2);
        assert_eq!(gc_generation_len(2), 2, "the oldest generation stays put");

        // Freeing an old object still decrements the young count, floored at 0.
        let extra = tracked_dict();
        assert_eq!(gc_young_count(), 1);
        gc_promote_survivors(0);
        drop(extra);
        assert_eq!(gc_young_count(), 0);

        let fresh = tracked_dict();
        gc_freeze();
        assert_eq!(gc_young_count(), 0);
        assert_eq!(gc_freeze_count(), 3);
        assert_eq!(generation_of(&fresh), Some(GC_PERMANENT_GENERATION));
        assert_eq!(
            gc_generation_len(0) + gc_generation_len(1) + gc_generation_len(2),
            0
        );

        drop(fresh);
        assert_eq!(
            gc_freeze_count(),
            2,
            "freeing a frozen object leaves the permanent generation"
        );

        gc_unfreeze();
        assert_eq!(gc_freeze_count(), 0);
        assert_eq!(generation_of(&old), Some(2));
        assert_eq!(generation_of(&young), Some(2));
        assert_eq!(crate::gc_registry::gc_invalid_link_count(), 0);
    });
}

#[test]
fn gc_dict_recycle_and_reuse_keep_a_single_entry() {
    on_fresh_registry(|| {
        use crate::{Value, gc_tracked_count};
        let build = || {
            Value::dict_presized_with(4, false, |dict| {
                dict.insert(
                    crate::PyKey::Tuple(Box::new([crate::PyKey::Int(1)])),
                    Value::int(1),
                );
                Ok::<(), ()>(())
            })
            .expect("fill cannot fail")
        };

        let first = build();
        let first_addr = payload_addr(&first);
        assert_eq!(gc_tracked_count(), 1);
        // The sole owner drops: the body is parked in the dict pool and must
        // leave the registry, since it is no Python object any more.
        drop(first);
        assert_eq!(gc_tracked_count(), 0);

        let second = build();
        assert_eq!(
            payload_addr(&second),
            first_addr,
            "the test relies on the body being recycled"
        );
        assert_eq!(gc_tracked_count(), 1);
        assert_eq!(crate::gc_generation_payload_addrs(0), vec![first_addr]);
        assert_eq!(crate::gc_registry::gc_invalid_link_count(), 0);
        drop(second);
        assert_eq!(gc_tracked_count(), 0);
    });
}

#[test]
fn gc_instance_revival_re_points_its_entry() {
    on_fresh_registry(|| {
        use crate::gc_registry::{gc_invalid_link_count, gc_link_generation};
        use crate::{gc_promote_survivors, gc_tracked_count};
        let class = finalizable_class();
        crate::arm_finalizers();

        let instance = tracked_instance(&class);
        gc_promote_survivors(0);
        assert_eq!(gc_link_generation(&instance.borrow().attrs.gc), Some(1));
        let dying_addr = Rc::as_ptr(&instance) as usize;

        // The last owner is a bare `Rc`: the allocation cannot be kept, so the
        // state moves to a fresh allocation queued for `__del__`.
        drop(instance);
        let pending = crate::take_pending_finalizers();
        assert_eq!(pending.len(), 1);
        let revived = pending[0].as_py_instance_rc().expect("revived instance");
        assert_ne!(Rc::as_ptr(revived) as usize, dying_addr);
        assert_eq!(
            gc_link_generation(&revived.borrow().attrs.gc),
            Some(1),
            "the entry follows the revived allocation and keeps its generation"
        );
        assert_eq!(gc_tracked_count(), 1);
        assert_eq!(
            crate::gc_generation_payload_addrs(1),
            vec![Rc::as_ptr(revived) as usize]
        );
        assert_eq!(gc_invalid_link_count(), 0);

        drop(pending);
        assert_eq!(gc_tracked_count(), 0);
        crate::disarm_finalizers();
    });
}

#[test]
fn gc_debug_link_validation_catches_a_moved_body() {
    on_fresh_registry(|| {
        use crate::gc_registry::gc_invalid_link_count;
        use crate::{Value, gc_tracked_count};
        let source = tracked_dict();
        let source_rc = Rc::clone(source.get_dict_rc().expect("a dict"));
        assert_eq!(gc_invalid_link_count(), 0);

        // Deliberately move the tracked body out of its payload.
        let moved = std::mem::take(&mut *source_rc.borrow_mut());
        assert_eq!(
            gc_invalid_link_count(),
            1,
            "the entry no longer round-trips"
        );

        // Tracking the destination re-points the existing entry.
        let destination = Value::dict(moved);
        assert_eq!(gc_invalid_link_count(), 0);
        assert_eq!(gc_tracked_count(), 1);
        assert_eq!(
            crate::gc_generation_payload_addrs(0),
            vec![payload_addr(&destination)]
        );
        drop((source, source_rc));
        assert_eq!(gc_tracked_count(), 1);
        drop(destination);
        assert_eq!(gc_tracked_count(), 0);
        assert!(!crate::gc_registry_poisoned());
    });
}

#[test]
fn gc_registry_poisons_instead_of_unlinking_a_foreign_entry() {
    on_fresh_registry(|| {
        use crate::gc_generation_values;
        let source = tracked_dict();
        let source_rc = Rc::clone(source.get_dict_rc().expect("a dict"));
        let moved = std::mem::take(&mut *source_rc.borrow_mut());
        // Dropping the moved body without re-tracking it: its link does not
        // round-trip to the entry, which must not be unlinked blindly.
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(moved)));
        assert_eq!(dropped.is_err(), cfg!(debug_assertions));
        assert!(crate::gc_registry_poisoned());
        assert!(
            gc_generation_values(0).is_empty(),
            "a poisoned registry no longer materializes entries"
        );
        // The stale entry is never dereferenced again; freeing the source is
        // still safe.
        drop((source, source_rc));
    });
}

thread_local! {
    // Initialized before the thread's home `HotTlsState`, so it is destroyed
    // after the registry is gone.
    static GC_TRACKED_VALUE_OUTLIVING_TLS: RefCell<Option<crate::Value>> =
        const { RefCell::new(None) };
}

#[test]
fn gc_tracked_values_outliving_the_registry_drop_safely() {
    on_fresh_registry(|| {
        GC_TRACKED_VALUE_OUTLIVING_TLS.with(|held| {
            let dict = crate::Value::dict(crate::PyDict::default());
            dict.dict_insert(crate::PyKey::Int(1), crate::Value::list(Vec::new()))
                .expect("insert");
            *held.borrow_mut() = Some(dict);
        });
        assert_eq!(crate::gc_tracked_count(), 2);
        // Thread exit destroys the home TLS (and its registry) first; the
        // held dict and list then untrack against no registry.
    });
}

#[test]
fn gc_untracks_from_a_worker_outside_the_gil_reach_the_owning_registry() {
    on_fresh_registry(|| {
        use crate::{Value, gc_generation_payload_addrs, gc_registry_poisoned, gc_tracked_count};

        /// Values for the worker. Sound because the owning thread stays
        /// blocked in `join` meanwhile, as a GIL holder hands off the GIL.
        struct Parcel {
            owner: std::sync::Arc<crate::HotTlsOwner>,
            without_state: Option<Value>,
            under_worker_home: Option<Value>,
        }
        unsafe impl Send for Parcel {}

        let owner = crate::home_tls_owner();
        let kept = Value::list(Vec::new());
        let parcel = Parcel {
            owner: std::sync::Arc::clone(&owner),
            without_state: Some(Value::list(Vec::new())),
            under_worker_home: Some(tracked_dict()),
        };
        assert_eq!(gc_tracked_count(), 3);

        std::thread::spawn(move || {
            let mut parcel = parcel;
            {
                // The worker runs under the group's GIL once ...
                // SAFETY: the owning thread is blocked in `join`.
                let _gil = unsafe { crate::GilTlsGuard::enter(&parcel.owner) };
            }
            // ... then frees group objects after releasing it, as its
            // thread-local destructors do at thread exit: first with no
            // active state, then with a home state of its own.
            drop(parcel.without_state.take());
            let _ = crate::try_active_tls();
            drop(parcel.under_worker_home.take());
            assert!(
                !gc_registry_poisoned(),
                "the worker's own registry is intact"
            );
        })
        .join()
        .expect("worker thread panicked");

        assert!(!gc_registry_poisoned());
        assert_eq!(gc_tracked_count(), 1, "both remote untracks were applied");
        assert_eq!(gc_generation_payload_addrs(0), vec![payload_addr(&kept)]);
        assert_eq!(crate::gc_registry::gc_invalid_link_count(), 0);
        assert_eq!(crate::gc_young_count(), 1);
    });
}

#[test]
fn gc_registries_of_different_threads_are_isolated() {
    use std::sync::{Arc, Barrier};
    let barrier = Arc::new(Barrier::new(2));
    let workers: Vec<_> = [3usize, 5]
        .into_iter()
        .map(|count| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let values: Vec<_> = (0..count).map(|_| crate::Value::list(Vec::new())).collect();
                // Both threads hold their objects while counting.
                barrier.wait();
                let while_both_live = crate::gc_tracked_count();
                barrier.wait();
                drop(values);
                (count, while_both_live, crate::gc_tracked_count())
            })
        })
        .collect();
    for worker in workers {
        let (count, while_both_live, after) = worker.join().expect("worker thread panicked");
        assert_eq!(
            while_both_live, count,
            "each thread sees only its own objects"
        );
        assert_eq!(after, 0);
    }
}

#[test]
fn gc_automatic_trigger_follows_threshold_and_enabled() {
    on_fresh_registry(|| {
        use crate::{
            Value, gc_collection_pending, gc_promote_survivors, gc_set_enabled, gc_set_threshold0,
            gc_take_collection_pending, gc_track_returns_pending,
        };
        let new_list = || Value::list(Vec::new());
        assert!(!gc_collection_pending());

        gc_set_threshold0(3);
        let mut held: Vec<Value> = (0..3).map(|_| new_list()).collect();
        assert!(!gc_collection_pending(), "a count equal to the threshold");
        held.push(new_list());
        assert!(gc_collection_pending(), "the fourth allocation passes 3");
        assert!(
            crate::has_pending_hook_work(),
            "the safepoint gate's word carries it"
        );

        // A collection resets the young count and withdraws the request.
        gc_promote_survivors(0);
        assert!(!gc_collection_pending());
        assert!(!crate::has_pending_hook_work());

        // `gc.disable()` withdraws a due collection and stops new ones;
        // re-enabling arms the next allocation past the threshold.
        held.extend((0..4).map(|_| new_list()));
        assert!(gc_collection_pending());
        gc_set_enabled(false);
        assert!(!gc_collection_pending());
        held.push(new_list());
        assert!(!gc_collection_pending());
        gc_set_enabled(true);
        assert!(
            !gc_collection_pending(),
            "nothing is requested retroactively"
        );
        held.push(new_list());
        assert!(gc_take_collection_pending());
        assert!(!gc_collection_pending(), "taking the request clears it");

        // Threshold 0 turns automatic collection off; a negative threshold is
        // passed by every allocation (CPython compares signed counts).
        gc_set_threshold0(0);
        held.push(new_list());
        assert!(!gc_collection_pending());
        gc_set_threshold0(-1);
        gc_promote_survivors(0);
        held.push(new_list());
        assert!(gc_collection_pending());
        gc_promote_survivors(0);

        // Instance construction learns of the request from the track call.
        gc_set_threshold0(1);
        let class = finalizable_class();
        let make_instance = || {
            Rc::new(RefCell::new(crate::PyInstance {
                class: Rc::clone(&class),
                attrs: crate::InstanceAttrs::new(),
            }))
        };
        let first = make_instance();
        assert!(!gc_track_returns_pending(&first));
        let second = make_instance();
        assert!(gc_track_returns_pending(&second));
        assert!(
            !gc_track_returns_pending(&second),
            "re-tracking the same payload is not an allocation"
        );
        drop((held, first, second));
    });
}

#[test]
fn gc_automatic_trigger_waits_for_a_running_collection() {
    on_fresh_registry(|| {
        use crate::{Value, gc_collection_pending, gc_enter_collecting, gc_set_threshold0};
        gc_set_threshold0(1);
        let guard = gc_enter_collecting().expect("no collection is running");
        let held: Vec<Value> = (0..4).map(|_| Value::list(Vec::new())).collect();
        assert!(
            !gc_collection_pending(),
            "CPython never schedules a collection while one runs"
        );
        drop(guard);
        let next = Value::list(Vec::new());
        assert!(
            gc_collection_pending(),
            "the first allocation after it does"
        );
        drop((held, next));
    });
}

#[test]
fn gc_long_lived_guard_counts_survivors_like_cpython() {
    on_fresh_registry(|| {
        use crate::gc_registry::gc_promote_collected;
        use crate::{GcCollectOptions, Value, gc_collect, gc_full_collection_allowed};
        assert!(
            gc_full_collection_allowed(),
            "no full collection yet: 0 >= 0 / 4"
        );

        gc_promote_collected(2, 100);
        assert!(!gc_full_collection_allowed(), "pending 0 < 100 / 4");
        gc_promote_collected(1, 24);
        assert!(!gc_full_collection_allowed(), "pending 24 < 25");
        gc_promote_collected(0, 1000);
        assert!(
            !gc_full_collection_allowed(),
            "generation-0 survivors stay young"
        );
        gc_promote_collected(1, 1);
        assert!(gc_full_collection_allowed(), "pending 25 >= 25");

        // Through the collector: only reachable tracked objects survive.
        let collect = |generation| {
            gc_collect(GcCollectOptions {
                generation,
                ..Default::default()
            })
        };
        let mut held: Vec<Value> = (0..12).map(|_| Value::list(Vec::new())).collect();
        collect(2);
        assert!(!gc_full_collection_allowed(), "total 12: needs 3 pending");
        held.extend((0..2).map(|_| Value::list(Vec::new())));
        let garbage = Value::list(Vec::new());
        garbage.list_push(garbage.clone()).expect("push");
        drop(garbage);
        let report = collect(1);
        assert_eq!(report.collected, 1);
        assert!(
            !gc_full_collection_allowed(),
            "2 survivors pending; the garbage list does not count"
        );
        held.push(Value::list(Vec::new()));
        collect(1);
        assert!(gc_full_collection_allowed(), "3 survivors pending");
        drop(held);
    });
}
