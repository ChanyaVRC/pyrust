// `PyKeyHasher` (#3721): integer keys get a block-local bucket hash, every
// other key hashes exactly like `FxBuildHasher`, and equal numeric keys of any
// representation still share one bucket.

/// Hash `key` with the `dict`/`set` bucket hasher.
fn key_bucket_hash<T: std::hash::Hash + ?Sized>(key: &T) -> u64 {
    use std::hash::BuildHasher;
    super::PyKeyHasher.hash_one(key)
}

#[test]
fn key_hasher_unifies_equal_numeric_keys() {
    use super::{ValueKeyRef, int_key_bucket_hash};
    use num_bigint::BigInt;

    let samples = [
        0,
        1,
        -1,
        2,
        31,
        32,
        33,
        1000,
        -1000,
        1 << 31,
        -(1 << 31),
        (1 << 47) - 1,
        1 << 47,
        -(1 << 47),
        1 << 53,
        -(1 << 53),
        (1 << 53) + 1,
        1 << 62,
        i64::MIN,
        i64::MIN + 1,
        i64::MAX - 1,
        i64::MAX,
    ];
    for v in samples {
        let expected = int_key_bucket_hash(v);
        let mut keys = vec![PyKey::Int(v), PyKey::BigInt(Box::new(BigInt::from(v)))];
        let mut values = vec![Value::int(v), Value::bigint(BigInt::from(v))];
        let f = v as f64;
        if float_bits_as_exact_i64(f.to_bits()) == Some(v) {
            keys.extend([
                PyKey::Float(f.to_bits()),
                PyKey::Complex(f, 0.0),
                PyKey::Complex(f, -0.0),
            ]);
            values.extend([
                Value::float(f),
                Value::complex(f, 0.0),
                Value::complex(f, -0.0),
            ]);
        }
        if v == 0 || v == 1 {
            keys.push(PyKey::Bool(v == 1));
            values.push(Value::bool_(v == 1));
        }
        for key in &keys {
            assert_eq!(*key, PyKey::Int(v), "{key:?} must equal Int({v})");
            assert_eq!(
                key_bucket_hash(key),
                expected,
                "{key:?} must share Int({v})'s bucket hash"
            );
        }
        for value in &values {
            let probe = ValueKeyRef::try_new(value).expect("numeric values are pure keys");
            assert_eq!(
                key_bucket_hash(&probe),
                expected,
                "ValueKeyRef({}) must share Int({v})'s bucket hash",
                value.repr_raw()
            );
            let owned = value.to_key().expect("numeric values convert to keys");
            assert_eq!(key_bucket_hash(&owned), expected);
        }
    }

    // Integer-valued keys beyond `i64` unify through the out-of-range arm:
    // `{1e20: 'a', 10**20: 'b', complex(1e20): 'c'}` has one entry.
    let big = BigInt::from(10u8).pow(20);
    let expected = key_bucket_hash(&PyKey::BigInt(Box::new(big.clone())));
    assert_eq!(key_bucket_hash(&PyKey::Float(1e20f64.to_bits())), expected);
    assert_eq!(key_bucket_hash(&PyKey::Complex(1e20, 0.0)), expected);
    for value in [
        Value::bigint(big),
        Value::float(1e20),
        Value::complex(1e20, 0.0),
    ] {
        let probe = ValueKeyRef::try_new(&value).expect("numeric values are pure keys");
        assert_eq!(key_bucket_hash(&probe), expected, "{}", value.repr_raw());
    }
}

#[test]
fn key_hasher_matches_fx_for_keys_without_an_integer() {
    use super::PyHasher;
    use num_bigint::BigInt;
    use std::hash::BuildHasher;

    let mut members = PySet::default();
    members.insert(PyKey::Int(1));
    members.insert(PyKey::Int(2));
    let keys = [
        PyKey::str_from(""),
        PyKey::str_from("abc"),
        PyKey::str_from("12"),
        PyKey::Float(1.5f64.to_bits()),
        PyKey::Float((-0.25f64).to_bits()),
        PyKey::Float(f64::INFINITY.to_bits()),
        PyKey::Float(f64::NAN.to_bits()),
        PyKey::None,
        PyKey::Ellipsis,
        PyKey::Bytes(Rc::new(b"xyz".to_vec())),
        PyKey::Complex(1.0, 2.0),
        PyKey::BigInt(Box::new(BigInt::from(10u8).pow(30))),
        PyKey::Tuple(vec![PyKey::str_from("a"), PyKey::None].into_boxed_slice()),
        PyKey::FrozenSet(Rc::new(FrozenSetKey::new(Rc::new(members)))),
        PyKey::Object {
            hash: 42,
            value: Value::none(),
        },
    ];
    for key in &keys {
        assert_eq!(
            key_bucket_hash(key),
            PyHasher::default().hash_one(key),
            "{key:?} must keep its Fx bucket hash"
        );
    }
    assert_eq!(
        key_bucket_hash(&StrKey("abc")),
        key_bucket_hash(&PyKey::str_from("abc"))
    );
}

#[test]
fn int_key_bucket_hash_places_each_aligned_run_in_consecutive_buckets() {
    use super::{INT_KEY_BLOCK_BITS, int_key_bucket_hash};

    const B: u32 = INT_KEY_BLOCK_BITS;
    let run_len = 1i64 << B;
    let bases = [
        0,
        1 << 20,
        -(1 << 20),
        123_456 << B,
        1 << 40,
        -run_len,
        i64::MIN,
        i64::MAX - (run_len - 1),
    ];
    for base in bases {
        let base = base & !(run_len - 1);
        let hashes: Vec<u64> = (0..run_len)
            .map(|offset| int_key_bucket_hash(base + offset))
            .collect();
        // hashbrown indexes buckets with the low bits: for every table size,
        // the run occupies the 2^B consecutive buckets (modulo the table
        // size) that follow its first key's bucket.
        for table_bits in 0..=40 {
            let mask = (1u64 << table_bits) - 1;
            for (offset, hash) in hashes.iter().enumerate() {
                assert_eq!(
                    hash.wrapping_sub(hashes[0]) & mask,
                    offset as u64 & mask,
                    "run at {base}: key +{offset} is not +{offset} buckets in a 2^{table_bits} table"
                );
            }
        }
        // Distinct 7-bit control tags, so a probe never compares neighbours.
        let mut tags: Vec<u64> = hashes.iter().map(|h| h >> 57).collect();
        tags.sort_unstable();
        tags.dedup();
        assert_eq!(tags.len(), run_len as usize, "run at {base}");
    }
}

/// Model of hashbrown's probing (16-wide control groups, triangular probe
/// sequence, 7-bit `h2` tags) over [`super::PyKeyHasher`] int hashes.
struct IntProbeModel {
    mask: usize,
    slots: Vec<Option<(u8, i64)>>,
}

impl IntProbeModel {
    const GROUP: usize = 16;

    fn with_keys(buckets: usize, keys: &[i64]) -> Self {
        let mut model = Self {
            mask: buckets - 1,
            slots: vec![None; buckets],
        };
        for &key in keys {
            let (hash, mut pos) = model.home(key);
            let mut stride = 0;
            loop {
                let free = (0..Self::GROUP)
                    .map(|offset| (pos + offset) & model.mask)
                    .find(|&slot| model.slots[slot].is_none());
                if let Some(slot) = free {
                    model.slots[slot] = Some(((hash >> 57) as u8, key));
                    break;
                }
                stride += Self::GROUP;
                pos = (pos + stride) & model.mask;
            }
        }
        model
    }

    fn home(&self, key: i64) -> (u64, usize) {
        let hash = key_bucket_hash(&PyKey::Int(key));
        (hash, hash as usize & self.mask)
    }

    /// Groups probed, `h2` matches against other keys, and whether `key` was
    /// found.
    fn lookup(&self, key: i64) -> (usize, usize, bool) {
        let (hash, mut pos) = self.home(key);
        let tag = (hash >> 57) as u8;
        let (mut groups, mut false_matches, mut stride) = (0, 0, 0);
        loop {
            groups += 1;
            let mut saw_empty = false;
            for offset in 0..Self::GROUP {
                match self.slots[(pos + offset) & self.mask] {
                    None => saw_empty = true,
                    Some((slot_tag, slot_key)) if slot_tag == tag => {
                        if slot_key == key {
                            return (groups, false_matches, true);
                        }
                        false_matches += 1;
                    }
                    Some(_) => {}
                }
            }
            if saw_empty {
                return (groups, false_matches, false);
            }
            stride += Self::GROUP;
            pos = (pos + stride) & self.mask;
        }
    }
}

#[test]
fn key_hasher_keeps_int_probe_sequences_short() {
    let buckets = 1usize << 12;
    let lcg = |i: i64| {
        (i as u64)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407)
            .rotate_left(29) as i64
    };
    // hashbrown's maximum load (7/8) and the load right after a resize, with
    // bounds on mean/worst groups per hit, tag false matches per hit, and mean
    // groups per miss.  Measured worst cases at this size are 1.28 / 6 / 0.05
    // / 2.6 at 7/8 and 1.00 / 1 / 0.02 / 1.0 at 7/16; a plain multiplicative
    // hash fails them (1.3 tag hits per hit for `i << 40`, 4 groups per hit
    // for `i << 45`).
    for (n, mean_bound, max_bound, false_bound, miss_bound) in [
        (buckets as i64 * 7 / 8, 1.5, 12, 0.1, 4.0),
        (buckets as i64 * 7 / 16, 1.1, 4, 0.05, 1.5),
    ] {
        let mut patterns: Vec<(String, Vec<i64>, Vec<i64>)> = vec![
            ("sequential".into(), (0..n).collect(), (n..2 * n).collect()),
            ("negative".into(), (-n..0).collect(), (-2 * n..-n).collect()),
            (
                "i64::MIN + i".into(),
                (0..n).map(|i| i64::MIN + i).collect(),
                (n..2 * n).map(|i| i64::MIN + i).collect(),
            ),
            (
                "i64::MAX - i".into(),
                (0..n).map(|i| i64::MAX - i).collect(),
                (n..2 * n).map(|i| i64::MAX - i).collect(),
            ),
            ("random".into(), (0..n).map(lcg).collect(), Vec::new()),
            (
                "1_000_003 * i".into(),
                (0..n).map(|i| i * 1_000_003).collect(),
                (0..n).map(|i| i * 1_000_003 + 1).collect(),
            ),
        ];
        // Strides `i << k`, including every multiple of the block size.
        for k in 1..=40 {
            patterns.push((
                format!("i << {k}"),
                (0..n).map(|i| i << k).collect(),
                (0..n).map(|i| (i << k) | (1 << (k - 1))).collect(),
            ));
            patterns.push((
                format!("-(i << {k}) - 1"),
                (0..n).map(|i| -(i << k) - 1).collect(),
                Vec::new(),
            ));
        }
        for (name, keys, misses) in patterns {
            let model = IntProbeModel::with_keys(buckets, &keys);
            let (mut groups, mut max_groups, mut false_matches) = (0, 0, 0);
            for &key in &keys {
                let (g, f, found) = model.lookup(key);
                assert!(found, "{name}: inserted key {key} not found");
                groups += g;
                max_groups = max_groups.max(g);
                false_matches += f;
            }
            let mean = groups as f64 / keys.len() as f64;
            let false_rate = false_matches as f64 / keys.len() as f64;
            assert!(
                mean <= mean_bound,
                "{name} (n={n}): {mean:.2} groups per hit"
            );
            assert!(
                max_groups <= max_bound,
                "{name} (n={n}): {max_groups} groups"
            );
            assert!(
                false_rate <= false_bound,
                "{name} (n={n}): {false_rate:.2} tag hits"
            );
            if !misses.is_empty() {
                let mut miss_groups = 0;
                for &key in &misses {
                    let (g, _, found) = model.lookup(key);
                    assert!(!found, "{name}: absent key {key} found");
                    miss_groups += g;
                }
                let miss_mean = miss_groups as f64 / misses.len() as f64;
                assert!(
                    miss_mean <= miss_bound,
                    "{name} (n={n}): {miss_mean:.2} groups per miss"
                );
            }
        }
    }
}

#[test]
fn int_keyed_sets_and_dicts_stay_correct_under_adversarial_strides() {
    for shift in [0u32, 1, 4, 5, 6, 16, 32, 40, 48, 56] {
        let count = 4096i64.min(1 << (62 - shift));
        let keys: Vec<i64> = (0..count)
            .flat_map(|i| [i << shift, -(i << shift) - 1])
            .collect();
        let mut set = PySet::default();
        let mut dict = PyDict::default();
        for &key in &keys {
            assert!(
                set.insert(PyKey::Int(key)),
                "shift {shift}: duplicate {key}"
            );
            assert_eq!(dict.insert(PyKey::Int(key), Value::int(key)), None);
        }
        assert_eq!(set.len(), keys.len());
        assert_eq!(dict.len(), keys.len());
        for &key in &keys {
            assert!(set.contains(&PyKey::Int(key)), "shift {shift}: lost {key}");
            assert_eq!(dict.get(&PyKey::Int(key)), Some(&Value::int(key)));
            assert!(!set.contains(&PyKey::Int(key ^ (1 << 62))), "shift {shift}");
        }
        // Insertion order is unaffected by bucket placement.
        assert!(set.iter().cloned().eq(keys.iter().map(|&k| PyKey::Int(k))));
        assert!(dict.keys().cloned().eq(keys.iter().map(|&k| PyKey::Int(k))));
    }
}

#[test]
fn key_hasher_distinguishes_int_tuple_element_order() {
    let mut hashes = std::collections::HashSet::new();
    for i in 0..64 {
        for j in 0..64 {
            let key = PyKey::Tuple(vec![PyKey::Int(i), PyKey::Int(j)].into_boxed_slice());
            assert!(hashes.insert(key_bucket_hash(&key)), "({i}, {j}) collided");
        }
    }
    let ab = PyKey::Tuple(vec![PyKey::Int(1), PyKey::str_from("a")].into_boxed_slice());
    let ba = PyKey::Tuple(vec![PyKey::str_from("a"), PyKey::Int(1)].into_boxed_slice());
    assert_ne!(key_bucket_hash(&ab), key_bucket_hash(&ba));
}
