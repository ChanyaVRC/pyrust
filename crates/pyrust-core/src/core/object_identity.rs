use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use rustc_hash::FxBuildHasher;

// Thread-local justification:
// (a) Why `thread_local!`: `Value` is `!Send + !Sync`, and `next_obj_id()`
//     runs on every list/tuple/set/bound-method allocation where an atomic
//     fetch-add would add unnecessary hot-path overhead; `BOUNDED_OBJECT_IDS`
//     caches synthetic `id()` assignments for thread-confined values.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread draw disjoint ids from the same monotonic counter and share
//     synthetic id mappings for identical raw values; separate threads maintain
//     independent id spaces with zero contention.
crate::gil_local! {
    /// Append-only per-GIL-group assignment of typed identities to bounded odd
    /// inline `id()` integers.
    static BOUNDED_OBJECT_IDS: RefCell<BoundedObjectIds> =
        RefCell::new(BoundedObjectIds::new());
}

fn take_next_obj_id(counter: &Cell<Option<u64>>) -> u64 {
    let id = counter
        .get()
        .expect("object identity counter exhausted without wrapping");
    counter.set(id.checked_add(1));
    id
}

#[inline(always)]
pub(crate) fn next_obj_id() -> u64 {
    take_next_obj_id(&crate::active_tls().next_obj_id)
}

/// Exact internal identity before it is exposed as Python's numeric `id()`.
///
/// Variants are semantic namespaces, not presentation tags.  Equality is a
/// cheap, allocation-free comparison used by `is`; [`Self::encode`] maps the
/// same key injectively to a bounded non-negative Python integer.  Keeping
/// those two operations on one key makes their equivalence structural rather
/// than a pair of implementations that tests merely sample.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ObjectIdentity {
    /// Address of the live allocation that is the Python object.
    Allocation(u64),
    /// Monotonic identity captured by a representation without a suitable
    /// allocation address (list/tuple/set backing, bound methods, and super).
    /// Encoded arithmetically into `% 8 == 5` without touching
    /// `BOUNDED_OBJECT_IDS`, so `id()` of short-lived containers never leaks.
    Counter(u64),
    /// Signed 44-bit inline integer (`-(1 << 43)..(1 << 43)`), encoded directly
    /// into the `% 4 == 3` residue class without touching `BOUNDED_OBJECT_IDS`.
    DirectInt(i64),
    /// Complete NaN-box bits for tagged inline values and inline strings.
    RawValue(u64),
    /// Complete untagged float box, including minted NaN identity payloads.
    Float(u64),
    /// Both component bit patterns; pyrust's complex `is` compares these.
    Complex { real: u64, imag: u64 },
    /// A built-in implementation type plus the custom identity payload
    /// supplied by its typed `BuiltinTypeOps::identity_payload` hook.
    Builtin { type_id: TypeId, payload: u64 },
}

/// Largest positive integer that [`Value::int`](crate::Value::int) stores in
/// the NaN-box itself.  Aligned allocation addresses are even (`id % 2 == 0`),
/// side-table synthetic ids satisfy `id % 8 == 1`, direct counter ids satisfy
/// `id % 8 == 5`, and direct inline `i44`
/// integer ids satisfy `id % 4 == 3`, so all four domains are mutually
/// disjoint and strictly within `<= MAX_INLINE_OBJECT_ID`.  The `% 4 == 1`
/// class is split in two: side-table ids are `% 8 == 1`, direct counter ids
/// are `% 8 == 5`.
const MAX_INLINE_OBJECT_ID: u64 = (1 << 47) - 1;
const FIRST_SYNTHETIC_OBJECT_ID: u64 = 1;
const SYNTHETIC_OBJECT_ID_STEP: u64 = 8;
const COUNTER_ID_RESIDUE: u64 = 5;
const MAX_DIRECT_COUNTER: u64 = (MAX_INLINE_OBJECT_ID - COUNTER_ID_RESIDUE) / 8;

/// Inclusive lower bound (`-2^43`) for direct `% 4 == 3` inline-`int` `id()`.
pub(crate) const DIRECT_INT_MIN: i64 = -(1i64 << 43);
/// Inclusive upper bound (`2^43 - 1`) for direct `% 4 == 3` inline-`int` `id()`.
pub(crate) const DIRECT_INT_MAX: i64 = (1i64 << 43) - 1;
const DIRECT_INT_PAYLOAD_MASK: u64 = (1u64 << 44) - 1;

/// Whether `n` fits in the signed 44-bit direct `id()` domain (`% 4 == 3`).
#[inline(always)]
pub(crate) fn is_direct_inline_int(n: i64) -> bool {
    (DIRECT_INT_MIN..=DIRECT_INT_MAX).contains(&n)
}

/// Injectively encode an `i44` integer into `[3, 2^46 - 1]` with `id % 4 == 3`.
#[inline(always)]
pub(crate) fn encode_direct_inline_int_unchecked(n: i64) -> u64 {
    debug_assert!(is_direct_inline_int(n));
    (((n as u64) & DIRECT_INT_PAYLOAD_MASK) << 2) | 3
}

/// Directly encode `n` as a `% 4 == 3` object id when `n` fits in `i44`.
#[inline(always)]
pub(crate) fn encode_direct_inline_int(n: i64) -> Option<u64> {
    if is_direct_inline_int(n) {
        Some(encode_direct_inline_int_unchecked(n))
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) fn bounded_object_ids_len() -> usize {
    BOUNDED_OBJECT_IDS.with(|ids| ids.borrow().ids.len())
}

/// Append-only per-thread assignment of typed identities to bounded ids.
///
/// Entries are deliberately never removed and an id is never reassigned to a
/// different typed key.  This gives an identity a stable answer across aliases.
/// If an allocation address is recycled after its old object dies, reusing that
/// key and id is safe because the two objects cannot be observed simultaneously,
/// just as for CPython's address ids.  The cost is O(n) retained metadata for
/// the n distinct non-direct identities observed by `id()` on a thread.
/// `Value` is `!Send + !Sync`, so a thread-local table matches its ownership and
/// avoids synchronization on the call path.
struct BoundedObjectIds {
    ids: HashMap<ObjectIdentity, u64, FxBuildHasher>,
    next: Option<u64>,
}

impl BoundedObjectIds {
    fn new() -> Self {
        Self {
            ids: HashMap::with_hasher(FxBuildHasher),
            next: Some(FIRST_SYNTHETIC_OBJECT_ID),
        }
    }

    fn id_for(&mut self, identity: ObjectIdentity) -> u64 {
        if let Some(id) = self.ids.get(&identity) {
            return *id;
        }

        let id = self
            .next
            .expect("bounded object identity space exhausted without reuse");
        self.next = id
            .checked_add(SYNTHETIC_OBJECT_ID_STEP)
            .filter(|next| *next <= MAX_INLINE_OBJECT_ID);
        self.ids.insert(identity, id);
        id
    }
}

fn synthetic_object_id(identity: ObjectIdentity) -> u64 {
    BOUNDED_OBJECT_IDS.with(|ids| ids.borrow_mut().id_for(identity))
}

impl ObjectIdentity {
    /// Build an allocation identity from a pointer whose pointee alignment
    /// proves that every possible address is even.  The inline const assertion
    /// is evaluated for every concrete `T`, adding no work to `is` or `id()`.
    #[inline(always)]
    pub(crate) fn allocation_from_ptr<T>(ptr: *const T) -> Self {
        const {
            assert!(
                std::mem::align_of::<T>() >= 2,
                "object identity allocation pointer must be even-aligned"
            );
        }
        debug_assert!(!ptr.is_null());
        Self::Allocation(ptr.addr() as u64)
    }

    /// Build an identity from a pointer already validated by the NaN-box
    /// encoder.  That encoder rejects null, unaligned, and wider-than-48-bit
    /// addresses in release builds before they can enter a `Value`.
    #[inline(always)]
    pub(crate) fn allocation_from_nanbox(address: u64) -> Self {
        debug_assert!(address != 0 && address.is_multiple_of(2));
        Self::Allocation(address)
    }

    /// Encode this typed key as a bounded Python object id.
    ///
    /// - Common allocation-backed objects retain their exact even address when
    ///   it fits in `<= MAX_INLINE_OBJECT_ID` (`id % 2 == 0`).
    /// - Inline `i44` integers encode directly into `id % 4 == 3` with zero TLS
    ///   or `HashMap` traffic.
    /// - Monotonic counters encode directly into `id % 8 == 5` (no table entry)
    ///   until `MAX_DIRECT_COUNTER`; beyond that they fall back to the table.
    /// - All other identities use the append-only side table (`id % 8 == 1`).
    ///   The residue classes are mutually disjoint by construction.
    pub(crate) fn encode(self) -> u64 {
        match self {
            Self::Allocation(address) => {
                assert!(
                    address != 0 && address.is_multiple_of(2),
                    "object identity allocation address must be non-null and even-aligned"
                );
                if address <= MAX_INLINE_OBJECT_ID {
                    return address;
                }
                synthetic_object_id(self)
            }
            Self::DirectInt(n) => encode_direct_inline_int_unchecked(n),
            Self::Counter(n) if n <= MAX_DIRECT_COUNTER => n * 8 + COUNTER_ID_RESIDUE,
            _ => synthetic_object_id(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BoundedObjectIds, DIRECT_INT_MAX, DIRECT_INT_MIN, MAX_DIRECT_COUNTER, MAX_INLINE_OBJECT_ID,
        ObjectIdentity, bounded_object_ids_len, encode_direct_inline_int, take_next_obj_id,
    };
    use crate::Value;
    use std::any::TypeId;
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::rc::Rc;

    #[test]
    fn typed_identity_keys_receive_stable_distinct_odd_ids() {
        let identities = [
            ObjectIdentity::Counter(7),
            ObjectIdentity::RawValue(7),
            ObjectIdentity::Float(7),
            ObjectIdentity::Complex { real: 7, imag: 0 },
            ObjectIdentity::Builtin {
                type_id: TypeId::of::<u8>(),
                payload: 7,
            },
            ObjectIdentity::Builtin {
                type_id: TypeId::of::<u16>(),
                payload: 7,
            },
        ];
        let mut registry = BoundedObjectIds::new();
        let mut assigned = Vec::new();

        for identity in identities {
            let id = registry.id_for(identity);
            assert_eq!(id % 8, 1);
            assert!(id <= MAX_INLINE_OBJECT_ID);
            assert_eq!(registry.id_for(identity), id);
            assigned.push(id);
        }

        assigned.sort_unstable();
        assigned.dedup();
        assert_eq!(assigned.len(), identities.len());
    }

    #[test]
    fn direct_and_side_table_ids_occupy_disjoint_ranges() {
        let direct_address = 0x0000_1234_5678_9ab8;
        let direct = ObjectIdentity::Allocation(direct_address).encode();
        assert_eq!(direct, direct_address);
        assert_eq!(direct % 2, 0);

        let direct_int = ObjectIdentity::DirectInt(42).encode();
        assert_eq!(direct_int % 4, 3);
        assert!(direct_int <= MAX_INLINE_OBJECT_ID);
        assert_ne!(direct_int, direct);

        let high_address = MAX_INLINE_OBJECT_ID + 1;
        let bounded = ObjectIdentity::Allocation(high_address).encode();
        assert_eq!(bounded % 8, 1);
        assert!(bounded <= MAX_INLINE_OBJECT_ID);
        assert_ne!(direct, bounded);
        assert_ne!(direct_int, bounded);
        assert_eq!(ObjectIdentity::Allocation(high_address).encode(), bounded);

        let largest_aligned_address = u64::MAX - 1;
        let largest_bounded = ObjectIdentity::Allocation(largest_aligned_address).encode();
        assert_eq!(largest_bounded % 8, 1);
        assert!(largest_bounded <= MAX_INLINE_OBJECT_ID);
        assert_ne!(bounded, largest_bounded);
    }

    #[test]
    #[should_panic(expected = "allocation address must be non-null and even-aligned")]
    fn invalid_odd_allocation_address_is_rejected() {
        ObjectIdentity::Allocation(u64::MAX).encode();
    }

    #[test]
    fn bounded_identity_exhaustion_never_reuses_an_id() {
        let identity = ObjectIdentity::Counter(1);
        let mut registry = BoundedObjectIds::new();
        let last_synthetic = MAX_INLINE_OBJECT_ID - 6;
        assert_eq!(last_synthetic % 8, 1);
        registry.next = Some(last_synthetic);

        assert_eq!(registry.id_for(identity), last_synthetic);
        assert_eq!(registry.id_for(identity), last_synthetic);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                registry.id_for(ObjectIdentity::Counter(2));
            }))
            .is_err()
        );
    }

    #[test]
    fn direct_inline_int_ids_are_injective_disjoint_and_zero_leak() {
        std::thread::spawn(|| {
            // 1. 100,000 distinct inline ints must cause 0 growth in BOUNDED_OBJECT_IDS
            //    and produce pairwise-distinct `% 4 == 3` ids <= MAX_INLINE_OBJECT_ID.
            let table_len_before = bounded_object_ids_len();
            let mut seen_ids = HashSet::with_capacity(100_004);
            for i in -50_000i64..50_000i64 {
                let v = Value::int(i);
                let id_val = v.object_id();
                let id = id_val.as_inline_int().expect("object_id must fit inline") as u64;
                assert_eq!(id % 4, 3);
                assert!(id <= MAX_INLINE_OBJECT_ID);
                assert_eq!(Some(id), encode_direct_inline_int(i));
                assert!(seen_ids.insert(id), "collision on direct int {i}");
            }
            for boundary in [
                DIRECT_INT_MIN,
                DIRECT_INT_MIN + 1,
                DIRECT_INT_MAX - 1,
                DIRECT_INT_MAX,
            ] {
                let id = Value::int(boundary).object_id().as_inline_int().unwrap() as u64;
                assert_eq!(id % 4, 3);
                assert!(id <= MAX_INLINE_OBJECT_ID);
                assert!(seen_ids.insert(id), "collision on boundary {boundary}");
            }
            assert_eq!(
                bounded_object_ids_len(),
                table_len_before,
                "direct i44 inline ints must never insert into BOUNDED_OBJECT_IDS"
            );

            // 2. Full contract `a.is_identical_to(b) == (a.object_id() == b.object_id())`
            //    across int/bool/None/float/str/heap objects, including aliased OpaqueSlots.
            let nan1 = Value::float(f64::NAN);
            let nan1_alias = nan1.clone();
            let nan2 = Value::float(f64::NAN);
            let cls = Rc::new(RefCell::new(crate::PyClass::new(
                "Obj",
                "Obj",
                None,
                indexmap::IndexMap::new(),
            )));
            let inst_rc = Rc::new(RefCell::new(crate::PyInstance {
                class: Rc::clone(&cls),
                attrs: crate::InstanceAttrs::new(),
            }));
            let inst_a = Value::py_instance(Rc::clone(&inst_rc));
            let inst_b = Value::py_instance(Rc::clone(&inst_rc));

            let values: Vec<Value> = vec![
                Value::int(0),
                Value::int(-1),
                Value::int(1),
                Value::int(DIRECT_INT_MIN),
                Value::int(DIRECT_INT_MAX),
                Value::int(DIRECT_INT_MIN - 1),
                Value::int(DIRECT_INT_MAX + 1),
                Value::int(-(1i64 << 47)),
                Value::int((1i64 << 47) - 1),
                Value::int(1i64 << 47),
                Value::int(i64::MIN),
                Value::int(i64::MAX),
                Value::bigint(num_bigint::BigInt::from(1u8) << 100usize),
                Value::bool_(false),
                Value::bool_(true),
                Value::none(),
                Value::not_implemented(),
                Value::ellipsis(),
                Value::float(0.0),
                Value::float(-0.0),
                Value::float(1.0),
                nan1,
                nan1_alias,
                nan2,
                Value::string(""),
                Value::string("a"),
                Value::string("hello"),
                Value::string("longer_heap_string_value"),
                Value::list_empty(),
                Value::dict_empty_pooled(),
                inst_a,
                inst_b,
            ];

            // Verify True != 1 and False != 0 explicitly.
            assert_ne!(Value::bool_(true).object_id(), Value::int(1).object_id());
            assert_ne!(Value::bool_(false).object_id(), Value::int(0).object_id());
            assert!(!Value::bool_(true).is_identical_to(&Value::int(1)));
            assert!(!Value::bool_(false).is_identical_to(&Value::int(0)));

            // Verify out-of-i44 inline ints use `% 4 == 1`.
            for out_of_i44 in [
                DIRECT_INT_MIN - 1,
                DIRECT_INT_MAX + 1,
                -(1i64 << 47),
                (1i64 << 47) - 1,
            ] {
                let id = Value::int(out_of_i44).object_id().as_inline_int().unwrap() as u64;
                assert_eq!(id % 4, 1);
            }

            let ids: Vec<Value> = values.iter().map(Value::object_id).collect();
            for (i, a) in values.iter().enumerate() {
                for (j, b) in values.iter().enumerate() {
                    let identical = a.is_identical_to(b);
                    let same_id = ids[i] == ids[j];
                    assert_eq!(
                        identical, same_id,
                        "identity/id mismatch for pair ({i}, {j})"
                    );
                }
            }
        })
        .join()
        .expect("direct inline int id test thread");
    }

    #[test]
    fn counter_ids_are_direct_unique_and_never_enter_the_side_table() {
        std::thread::spawn(|| {
            // `json.dumps(check_circular=True)` and `copy.deepcopy` call `id()` on
            // every container they visit; 50k rounds must not grow the table (#4318).
            let before = bounded_object_ids_len();
            let mut seen = HashSet::new();
            for i in 0..50_000i64 {
                let list = Value::list(vec![Value::int(i)]);
                let tuple = Value::tuple_pair(Value::int(i), list.clone());
                let set = Value::set_empty();
                for v in [&list, &tuple, &set] {
                    let id = v.object_id().as_inline_int().unwrap() as u64;
                    assert_eq!(id % 8, 5, "counter-backed ids use the % 8 == 5 class");
                    assert_eq!(v.object_id().as_inline_int().unwrap() as u64, id);
                    assert!(seen.insert(id), "duplicate container id {id}");
                }
            }
            assert_eq!(
                bounded_object_ids_len(),
                before,
                "id() leaked table entries"
            );

            // Disjoint from allocation (even), direct-int (% 4 == 3) and
            // side-table (% 8 == 1) ids, and from the table fallback past the cap.
            let nan = Value::float(f64::NAN).object_id().as_inline_int().unwrap() as u64;
            assert_eq!(nan % 8, 1);
            assert!(!seen.contains(&nan));
            let last = ObjectIdentity::Counter(MAX_DIRECT_COUNTER).encode();
            assert_eq!(last % 8, 5);
            assert!(last <= MAX_INLINE_OBJECT_ID);
            let first_table = ObjectIdentity::Counter(MAX_DIRECT_COUNTER + 1).encode();
            assert_eq!(first_table % 8, 1);
            assert_eq!(
                ObjectIdentity::Counter(MAX_DIRECT_COUNTER + 1).encode(),
                first_table
            );
            assert_eq!(bounded_object_ids_len(), before + 2);
        })
        .join()
        .expect("counter id test thread");
    }

    #[test]
    fn monotonic_identity_exhaustion_never_wraps() {
        let counter = Cell::new(Some(u64::MAX));
        assert_eq!(take_next_obj_id(&counter), u64::MAX);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                take_next_obj_id(&counter)
            }))
            .is_err()
        );
    }
}
