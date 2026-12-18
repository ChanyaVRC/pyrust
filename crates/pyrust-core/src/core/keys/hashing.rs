// ─────────────────────────────────────────────────────────────────────────────
// Cross-type numeric key helpers & CPython-compatible hashing
//
// CPython guarantees: `hash(x) == hash(y)` whenever `x == y`, even across
// numeric types.  In particular `hash(1.0) == hash(1)` and `1.0 == 1` for
// dict/set purposes.  The helpers below implement the required logic without
// depending on the `pyrust` interpreter crate (which would create a cycle).
// ─────────────────────────────────────────────────────────────────────────────

/// If `bits` (an `f64` stored as its IEEE-754 bit pattern) represents a
/// finite, integer-valued float whose magnitude fits in an `i64`, return
/// `Some(i as i64)`.  Otherwise return `None`.
///
/// Safe conversion range: `[i64::MIN, 2^63)`.  `i64::MIN as f64` is exactly
/// representable; `i64::MAX as f64` rounds up to `2^63`, so the upper bound
/// is strictly less than `-(i64::MIN as f64)`.
#[inline]
fn float_bits_as_exact_i64(bits: u64) -> Option<i64> {
    let f = f64::from_bits(bits);
    if !f.is_finite() || f.fract() != 0.0 {
        return None;
    }
    let min_f = i64::MIN as f64; // exact: -9223372036854775808.0
    let max_exclusive = -min_f; // 9223372036854775808.0 = 2^63
    if f >= min_f && f < max_exclusive {
        Some(f as i64)
    } else {
        None
    }
}

/// Exact equality between an IEEE-754 float bit pattern and an `i64`.
#[inline]
fn float_bits_eq_i64(bits: u64, i: i64) -> bool {
    float_bits_as_exact_i64(bits).is_some_and(|fi| fi == i)
}

/// Complex component equality with raw bit-equality fallback so NaN-bearing
/// complex keys find *themselves* in dicts/sets (`{z: 1}[z]` / `z in {z}`,
/// mirroring CPython's `a is b` short-circuit in `PyObject_RichCompareBool`,
/// #2535).
#[inline]
fn complex_key_components_eq(ar: f64, ai: f64, br: f64, bi: f64) -> bool {
    (ar == br || ar.to_bits() == br.to_bits()) && (ai == bi || ai.to_bits() == bi.to_bits())
}

/// CPython's `Py_HASH_MODULUS = 2^61 - 1` (Mersenne prime).
///
/// Duplicated from `interpreter::helpers::PY_HASH_MODULUS` — pyrust-core
/// cannot depend on the interpreter crate (that would create a cycle), so we
/// keep a private copy here for `PyKey` hashing.
const PY_HASH_MODULUS_BIGINT: i64 = (1i64 << 61) - 1;

#[inline]
fn py_hash_i64_raw(v: i64) -> i64 {
    let raw = v % PY_HASH_MODULUS_BIGINT;
    if raw == -1 { -2 } else { raw }
}

/// Hash a `BigInt` key using CPython's Mersenne-prime scheme so that
/// `PyKey::BigInt(n)` hashes identically to `hash(n)` and equal to the
/// corresponding `PyKey::Float` when `bigint_float_eq(n, f)` holds.
///
/// The remainder `n % modulus` is in `[-(modulus-1), modulus-1]`, which is
/// strictly within `i64` range (`modulus = 2^61 - 1 < i64::MAX`), so
/// `to_i64()` is always `Some`.  We use `expect` rather than `unwrap_or(0)`
/// so that any future logic error surfaces immediately instead of silently
/// producing a wrong hash.
#[inline]
fn pykey_hash_bigint(n: &BigInt) -> i64 {
    let modulus = BigInt::from(PY_HASH_MODULUS_BIGINT);
    let reduced = n % &modulus;
    let raw = reduced.to_i64().expect("n % (2^61-1) always fits in i64");
    if raw == -1 { -2 } else { raw }
}

/// Hash a NaN from the stable object identity carried in its IEEE-754 bits.
///
/// CPython hashes NaN with `_Py_HashPointer`: rotate the object's identity
/// word right by four bits, then remap the reserved `-1` result to `-2`.
/// pyrust's floats are immediate values rather than heap allocations, but each
/// boxed NaN carries a unique, stable identity in its payload (#2911).  Treating
/// the complete bit pattern as the identity word gives the same observable
/// contract: aliases hash stably while simultaneously live NaNs hash apart.
#[cold]
#[inline(never)]
pub fn py_hash_nan(value: f64) -> i64 {
    debug_assert!(value.is_nan());
    let hash = value.to_bits().rotate_right(4) as i64;
    if hash == -1 { -2 } else { hash }
}

/// Hash a single IEEE-754 `f64` using CPython's Mersenne-prime float algorithm.
///
/// Shared by `py_hash_complex` and `py_hash_pykey`'s `Float` arm so that
/// `hash(1.0)`, `hash(1+0j)`, and `hash(frozenset({x}))` cannot drift.
#[inline]
fn py_hash_float_bits(raw_bits: u64) -> i64 {
    const P: u64 = (1u64 << 61) - 1;
    let f = f64::from_bits(raw_bits);
    if f.is_nan() {
        return py_hash_nan(f);
    }
    if f.is_infinite() {
        return if f > 0.0 { 314159 } else { -314159 };
    }
    if f == 0.0 {
        return 0;
    }
    if let Some(i) = float_bits_as_exact_i64(raw_bits) {
        return py_hash_i64_raw(i);
    }
    let sign: i64 = if f < 0.0 { -1 } else { 1 };
    let biased_exp = ((raw_bits >> 52) & 0x7ff) as i64;
    let mantissa_bits = raw_bits & 0x000f_ffff_ffff_ffff;
    let (m, e): (u64, i64) = if biased_exp == 0 {
        (mantissa_bits, -1074)
    } else {
        (mantissa_bits | (1u64 << 52), biased_exp - 1023 - 52)
    };
    let h: u64 = if e >= 0 {
        let shift = (e as u64) % 61;
        ((m as u128 * (1u128 << shift)) % (P as u128)) as u64
    } else {
        let neg_e_mod = ((-e) as u64) % 61;
        let inv_shift = if neg_e_mod == 0 { 0u64 } else { 61 - neg_e_mod };
        ((m as u128 * (1u128 << inv_shift)) % (P as u128)) as u64
    };
    let signed = h as i64 * sign;
    if signed == -1 { -2 } else { signed }
}

/// Compute the CPython-compatible hash for a complex number.
///
/// Mirrors `complexobject.c` in CPython 3.12:
///   hash_real = _Py_HashDouble(re)  (as Py_uhash_t / u64)
///   hash_imag = _Py_HashDouble(im)  (as Py_uhash_t / u64)
///   combined  = hash_real + _Py_HASH_IMAG * hash_imag  (wrapping u64)
///   result    = combined as i64; if -1 return -2
///
/// The individual float hashes are reduced mod 2^61-1 by the CPython float
/// hash algorithm; wrapping u64 overflow on the combined sum matches C
/// behaviour (no additional modulo is applied to the sum).
fn py_hash_complex(re: f64, im: f64) -> i64 {
    const HASH_IMAG: u64 = 1000003;
    let hash_re = py_hash_float_bits(re.to_bits()) as u64;
    let hash_im = py_hash_float_bits(im.to_bits()) as u64;
    let combined = hash_re.wrapping_add(HASH_IMAG.wrapping_mul(hash_im));
    let result = combined as i64;
    if result == -1 { -2 } else { result }
}

/// Feed an integer-valued key into the `IndexMap`/`IndexSet` bucket hasher.
///
/// This is the single choke point for every key whose value is an integer
/// that fits in an `i64`: `Int`, `Bool`, integer-valued `Float`, in-range
/// `BigInt`, and real-valued `Complex` with an integral real part.  Equal
/// numeric keys (`1 == 1.0 == True == 1+0j`) therefore feed the identical
/// single `write_i64` call, which is also the only `write_i64` any key hash
/// performs: [`PyKeyHashState`] treats it as the integer channel and places
/// the key with [`int_key_bucket_hash`].  Other hashers see a plain `i64`.
#[inline]
fn hash_i64_key<H: Hasher>(value: i64, state: &mut H) {
    state.write_i64(value);
}

/// Feed a `BigInt` into the `IndexMap`/`IndexSet` bucket hasher, unifying with
/// `Int` when in range and with out-of-range integer `Float` otherwise.
#[inline]
fn hash_bigint_key<H: Hasher>(n: &BigInt, state: &mut H) {
    if let Some(i) = n.to_i64() {
        hash_i64_key(i, state);
    } else {
        1u8.hash(state);
        (pykey_hash_bigint(n) as u64).hash(state);
    }
}

/// log2 of the run of consecutive integers that [`int_key_bucket_hash`] keeps
/// in consecutive buckets.
///
/// Eight keys fill one 64-byte line of hashbrown's index slots.  Longer runs
/// improve locality further but make two neighbouring runs overlap more
/// often, which costs extra probes while small and medium tables grow.
const INT_KEY_BLOCK_BITS: u32 = 3;

/// Multiplier of the block-number mix: `rustc-hash` 2's `FxHasher` constant,
/// so a block number is spread exactly like Fx spreads a lone integer.
const INT_KEY_MIX: u64 = 0xf135_7aea_2e62_a9c5;

/// Left rotation `rustc-hash` 2 applies in `FxHasher::finish`, moving the
/// best-mixed product bits down to where hashbrown reads its bucket index.
const INT_KEY_FX_ROTATE: u32 = 26;

/// The top 7 hash bits, which hashbrown stores as a bucket's control tag.
const INT_KEY_TAG_BITS: u64 = 0x7f << 57;

/// Locality-preserving bucket hash for an integer key (#3721).
///
/// hashbrown (behind `IndexMap`/`IndexSet`) takes the bucket index from the
/// low bits of the hash and its 7-bit control tag (`h2`) from the top 7 bits.
/// Hashing each integer independently scatters `0, 1, 2, ...` over the whole
/// table, so every operation on a large int-keyed dict or set misses cache
/// and TLB; CPython avoids that because `hash(int)` is the identity.  Here,
/// with `B = INT_KEY_BLOCK_BITS`, `y = x >> B` is the key's block number:
///
/// - each block starts at the Fx spread of `y` (`y * INT_KEY_MIX`, rotated
///   like `FxHasher::finish`), and its `2^B` keys occupy the consecutive
///   buckets from there.  A dense or sequential key range therefore touches a
///   new region of the table once per block instead of once per key, and
///   consecutive blocks follow Fx's multiplicative (Weyl) sequence, which
///   spaces them evenly, so neighbouring runs rarely overlap;
/// - keys whose low `B` bits are all equal (strides of `2^B` or more) are
///   spread exactly like Fx spreads their block numbers;
/// - `y` is first XORed with `y >> 32`.  That leaves `y < 2^32` untouched, but
///   moves bits down for keys with many trailing zero bits (`i << 50` makes a
///   plain multiplicative hash collapse onto a few buckets).  For `i << k` the
///   two copies never overlap, so the block positions still advance by a
///   constant stride that hardware prefetchers follow;
/// - the `h2` tag XORs `x`'s low `B` bits into the top bits, so the members of
///   one run get distinct tags and a probe does not compare against its
///   neighbours, and also mixes in the product's top bits.  Keys that are
///   neighbours in a Weyl sequence differ by structured amounts in the bits
///   just below the bucket bits, so tags taken from there alone repeat inside
///   a probe window for strided keys such as `i << 20`.
///
/// Bucket placement is unobservable from Python: iteration order comes from
/// the insertion-ordered entry vector, and CPython's set/dict probe-order
/// emulation keeps its own `py_hash_pykey` journals.
#[inline(always)]
const fn int_key_bucket_hash(value: i64) -> u64 {
    const B: u32 = INT_KEY_BLOCK_BITS;
    let x = value as u64;
    let block = x >> B;
    let mixed = (block ^ (block >> 32)).wrapping_mul(INT_KEY_MIX);
    let start = mixed.rotate_left(INT_KEY_FX_ROTATE + B);
    let placed = start.wrapping_add(x & ((1 << B) - 1));
    placed ^ (x << (64 - B)) ^ (mixed & INT_KEY_TAG_BITS)
}

/// `BuildHasher` for the `PyDict` and `PySet` backing stores (#3721).
///
/// Integer keys get the block-local [`int_key_bucket_hash`]; every other key
/// (strings, tuples, floats, bytes, objects, ...) is hashed exactly as
/// [`PyHasher`] (`FxBuildHasher`) hashes it.  Like `PyHasher`, it only decides
/// bucket placement and carries no DoS-resistance requirement.
#[derive(Clone, Copy, Debug, Default)]
pub struct PyKeyHasher;

/// Pack a `<= STR_INLINE_MAX` byte slice into the exact canonical NaN-boxed
/// inline `TAG_STR` bit pattern produced by `make_inline_str_bytes` (#4206).
#[inline(always)]
fn inline_str_bits_from_bytes(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    debug_assert!(len <= STR_INLINE_MAX);
    let header: u64 = TAG_STR_BITS | STR_INLINE_MARK | ((len as u64) << 1);
    let payload: u64 = match len {
        0 => 0,
        1 => (bytes[0] as u64) << 8,
        2 => (u16::from_le_bytes([bytes[0], bytes[1]]) as u64) << 8,
        3 => ((u16::from_le_bytes([bytes[0], bytes[1]]) as u64) | ((bytes[2] as u64) << 16)) << 8,
        4 => (u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64) << 8,
        _ => {
            ((u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64)
                | ((bytes[4] as u64) << 32))
                << 8
        }
    };
    header | payload
}

/// Hash a `TAG_STR` [`Value`] identically across [`PyKey::Str`],
/// [`ValueKeyRef`], [`StrKey`], and [`PyKeyHasher::hash_str`] (#4206).
///
/// Inline strings (`<= 5` B) hash their canonical NaN-box `u64` in one
/// `write_u64` call (zero stack spill); heap strings (`>= 6` B) hash `2u8`
/// followed by the UTF-8 `&str`.
#[inline(always)]
fn hash_str_value<H: Hasher>(value: &Value, state: &mut H) {
    debug_assert!(value.is_str());
    if str_is_inline_bits(value.0) {
        state.write_u64(value.0);
    } else {
        2u8.hash(state);
        // SAFETY: callers guarantee `value` is `TAG_STR`, and the check above
        // proved `!str_is_inline_bits(value.0)`.
        unsafe { value.str_heap_as_str() }.hash(state);
    }
}

/// Hash a `&str` identically to [`hash_str_value`] (#4206).
#[inline(always)]
fn hash_str_slice<H: Hasher>(s: &str, state: &mut H) {
    let bytes = s.as_bytes();
    if bytes.len() <= STR_INLINE_MAX {
        state.write_u64(inline_str_bits_from_bytes(bytes));
    } else {
        2u8.hash(state);
        s.hash(state);
    }
}

/// Precompute the exact [`PyKeyHasher`] bucket hash for a `TAG_STR` [`Value`]
/// (#4206), matching [`PyKey::Str`], [`ValueKeyRef`], and [`StrKey`].
#[inline(always)]
fn hash_str_value_one(value: &Value) -> u64 {
    use std::hash::BuildHasher;
    let mut state = PyKeyHasher.build_hasher();
    hash_str_value(value, &mut state);
    state.finish()
}

/// Fast equality for two `TAG_STR` [`Value`]s (#4206).
///
/// Because every `<= 5`-byte string is canonically inline (`STR_INLINE_MARK`),
/// equal bits immediately imply equality, and differing bits with either side
/// inline immediately imply inequality without decoding slices.
#[inline(always)]
fn str_values_eq(a: &Value, b: &Value) -> bool {
    debug_assert!(a.is_str() && b.is_str());
    if a.0 == b.0 {
        return true;
    }
    if ((a.0 | b.0) & STR_INLINE_MARK) != 0 {
        return false;
    }
    // SAFETY: callers guarantee both `a` and `b` are `TAG_STR`, and the mask
    // check above proved neither has `STR_INLINE_MARK` set.
    unsafe { a.str_heap_as_str() == b.str_heap_as_str() }
}

impl PyKeyHasher {
    /// Precompute the exact [`IndexMap`]/[`IndexSet`] bucket hash for a
    /// [`PyKey::Str`] holding `s`, matching `BuildHasher::hash_one(&PyKeyHasher, StrKey(s))`.
    #[inline]
    pub fn hash_str(s: &str) -> u64 {
        use std::hash::BuildHasher;
        let mut state = PyKeyHasher.build_hasher();
        hash_str_slice(s, &mut state);
        state.finish()
    }
}

impl std::hash::BuildHasher for PyKeyHasher {
    type Hasher = PyKeyHashState;

    #[inline]
    fn build_hasher(&self) -> PyKeyHashState {
        PyKeyHashState {
            fx: rustc_hash::FxHasher::default(),
            pending_int: 0,
        }
    }
}

/// Hasher state built by [`PyKeyHasher`].
///
/// `write_i64` is the integer channel (see [`hash_i64_key`]): it parks the
/// value's [`int_key_bucket_hash`] in `pending_int` and first flushes any
/// previously parked value into the Fx stream, so the position of an int
/// inside a tuple key still matters.  All other writes go straight to an
/// inner `FxHasher`, and `finish` XORs the two halves.
///
/// - A lone int key never touches the Fx stream (flushing the initial zero
///   leaves the zero Fx state unchanged, and `FxHasher::finish(0) == 0`), so
///   its hash is exactly `int_key_bucket_hash(value)`.
/// - A key without ints leaves `pending_int == 0`, so its hash is exactly the
///   `FxHasher` hash.
/// - A tuple ending in an int XORs a fixed prefix hash with that int's
///   block-local hash, which keeps runs of the last element local too.
#[derive(Clone)]
pub struct PyKeyHashState {
    fx: rustc_hash::FxHasher,
    pending_int: u64,
}

impl Hasher for PyKeyHashState {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.fx.write(bytes);
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.fx.write_u8(i);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.fx.write_u16(i);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.fx.write_u32(i);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.fx.write_u64(i);
    }

    #[inline]
    fn write_u128(&mut self, i: u128) {
        self.fx.write_u128(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.fx.write_usize(i);
    }

    #[inline]
    fn write_i64(&mut self, value: i64) {
        self.fx.write_u64(self.pending_int);
        self.pending_int = int_key_bucket_hash(value);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.fx.finish() ^ self.pending_int
    }
}

/// Feed the IEEE-754 bit pattern `bits` into `state` using the bucket scheme
/// that `PyKey::Float` relies on.
///
/// Shared by `PyKey::Float`, `ValueKeyRef` float, and real-valued `Complex`
/// hashing: equal numeric keys must produce identical hasher input.
///
/// - Integer-valued and within `i64`: the [`hash_i64_key`] integer channel,
///   identical to `PyKey::Int` / `PyKey::Bool`.
/// - Integer-valued beyond `i64`: tag 1 + Mersenne-prime reduction, identical
///   to the `PyKey::BigInt` out-of-range arm (so `1e20` and `10**20` collide).
/// - Fractional or non-finite: tag 1 + the raw bits.
#[inline]
fn hash_float_bits<H: Hasher>(bits: u64, state: &mut H) {
    if let Some(i) = float_bits_as_exact_i64(bits) {
        hash_i64_key(i, state);
        return;
    }
    let f = f64::from_bits(bits);
    1u8.hash(state);
    if f.is_finite()
        && f.fract() == 0.0
        && let Some(big) = BigInt::from_f64(f)
    {
        (pykey_hash_bigint(&big) as u64).hash(state);
        return;
    }
    bits.hash(state);
}

/// Hash a complex key, mirroring [`real_valued_complex_eq`]'s notion of "real".
///
/// A real-valued complex delegates to the float hasher so `1+0j` and `1.0`
/// share a bucket; anything else uses the CPython complex formula so that this
/// impl and [`py_hash_pykey`] agree.  Cold and out-of-line because complex
/// dict keys are rare while `Hash::hash` is inlined into hot int/str probes.
#[cold]
#[inline(never)]
fn hash_complex_key<H: Hasher>(re: f64, im: f64, state: &mut H) {
    if im == 0.0 {
        hash_float_bits(re.to_bits(), state);
    } else {
        (py_hash_complex(re, im) as u64).hash(state);
    }
}

#[inline]
fn hash_sentinel_addr(sentinel: &'static u8) -> i64 {
    let addr = (sentinel as *const u8 as usize) >> 4;
    let h = (addr as i64).wrapping_rem(PY_HASH_MODULUS_BIGINT);
    if h == 0 || h == -1 { 2654435761 } else { h }
}

/// Returns the canonical Python-level hash of `None`.
///
/// CPython's `hash(None)` returns `_Py_HashPointer(Py_None)` — a stable
/// per-process value derived from `None`'s memory address.  pyrust's `None`
/// is NaN-boxed (no heap pointer), so we derive a stable per-process value
/// from a single `static` sentinel whose address is stable for the lifetime
/// of this process (fixed at process launch; may differ across runs with ASLR).
///
/// **All callers must use this function** — do NOT define a separate
/// `static NONE_SENTINEL` in another crate; two statics compile to two
/// distinct addresses, violating the invariant that `hash(None)` equals the
/// hash used for `None` in any container.
pub fn py_hash_none() -> i64 {
    static NONE_SENTINEL: u8 = 0;
    hash_sentinel_addr(&NONE_SENTINEL)
}

/// Compute a stable per-process hash for `Ellipsis`, matching CPython's
/// approach of using the object's identity address.
pub fn py_hash_ellipsis() -> i64 {
    static ELLIPSIS_SENTINEL: u8 = 0;
    hash_sentinel_addr(&ELLIPSIS_SENTINEL)
}

/// Compute a stable per-process hash for `NotImplemented`, matching CPython's
/// approach of using the object's identity address.
pub fn py_hash_not_implemented() -> i64 {
    static NOT_IMPLEMENTED_SENTINEL: u8 = 0;
    hash_sentinel_addr(&NOT_IMPLEMENTED_SENTINEL)
}

#[inline]
fn frozenset_shuffle_bits(h: u64) -> u64 {
    let shuffled = (h ^ 89869747u64) ^ (h << 16);
    shuffled.wrapping_mul(3644798167u64)
}

fn py_hash_frozenset_items(items: &PySet) -> i64 {
    let mut h: u64 = 0;
    for item in items {
        h ^= frozenset_shuffle_bits(py_hash_pykey(item) as u64);
    }
    let n = items.len() as u64;
    h ^= (n + 1).wrapping_mul(1927868237u64);
    h ^= (h >> 11) ^ (h >> 25);
    h = h.wrapping_mul(69069u64).wrapping_add(907133923u64);
    let result = h as i64;
    if result == -1 { 590923713 } else { result }
}

/// Compute the CPython-compatible hash for a `PyKey`.
///
/// This replicates the hash semantics that CPython applies at the C level for
/// each primitive type.  It is used by `FrozenSetOps::hash` so that
/// `hash(frozenset({1, 2}))` in pyrust produces the same value as CPython.
///
/// - `Int` / `Bool`: Mersenne-prime reduction (`v % (2^61-1)`), -1 mapped to -2.
/// - `Float`: integer-valued floats hash identically to the corresponding `Int`.
/// - `Str` / `Bytes`: CPython's per-process keyed SipHash-1-3 ([`py_hash_str`] /
///   [`py_hash_bytes`], #4051), so they match `hash(value)` and, under a fixed
///   `PYTHONHASHSEED`, CPython itself.
/// - `None`: stable per-process value via [`py_hash_none`].
/// - `Tuple`: CPython 3.12 xxHash-based tuplehash (Python 3.8+ algorithm):
///   `acc = PRIME5; for each item: acc = rotl31(acc + hash*PRIME2)*PRIME1; acc += n^(PRIME5^3527539)`.
/// - `FrozenSet`: CPython's XOR-shuffle accumulation with length mixing and
///   final scramble (Objects/setobject.c `frozenset_hash`).
/// - `Object { hash, .. }`: the precomputed hash cast to `i64`.
pub fn py_hash_pykey(key: &PyKey) -> i64 {
    match key {
        PyKey::Int(v) => py_hash_i64_raw(*v),
        PyKey::Bool(b) => *b as i64,
        PyKey::BigInt(n) => pykey_hash_bigint(n),
        PyKey::Float(bits) => py_hash_float_bits(*bits),
        PyKey::Str(s) => py_hash_str(s.as_str().unwrap_or("")),
        PyKey::None => py_hash_none(),
        PyKey::Ellipsis => py_hash_ellipsis(),
        PyKey::NotImplemented => py_hash_not_implemented(),
        PyKey::Tuple(items) => {
            // CPython 3.12 xxHash-based tuplehash (Python 3.8+ algorithm).
            const PRIME1: u64 = 11400714785074694791;
            const PRIME2: u64 = 14029467366897019727;
            const PRIME5: u64 = 2870177450012600261;

            // Shared per-element accumulation step; mirrors the xxstep helper
            // in pyrust's tuple_hash_cpython / slice_hash_cpython.
            #[inline(always)]
            fn xxstep(acc: u64, lane: u64) -> u64 {
                let acc = acc.wrapping_add(lane.wrapping_mul(PRIME2));
                let acc = acc.rotate_left(31); // rotl31
                acc.wrapping_mul(PRIME1)
            }

            let mut acc: u64 = PRIME5;
            let mut n: u64 = 0;
            for item in items.iter() {
                acc = xxstep(acc, py_hash_pykey(item) as u64);
                n += 1;
            }
            acc = acc.wrapping_add(n ^ (PRIME5 ^ 3527539u64));
            if acc == u64::MAX {
                acc = 1546275796;
            }
            acc as i64
        }
        PyKey::FrozenSet(key) => key.py_hash(),
        // Same keyed SipHash-1-3 as the `hash_value` Bytes arm, so that
        // `py_hash_pykey(key) == hash(value)`.
        PyKey::Bytes(b) => py_hash_bytes(b.as_bytes().unwrap_or(&[])),
        // A real-valued complex must report the *float* hash: CPython's
        // `hash(1+0j) == hash(1.0) == hash(1)`.  Delegating (rather than
        // relying on `py_hash_complex(re, 0.0)` reducing to the same number)
        // makes the invariant structural (#2900).
        PyKey::Complex(re, im) if *im == 0.0 => py_hash_float_bits(re.to_bits()),
        PyKey::Complex(re, im) => py_hash_complex(*re, *im),
        PyKey::Object { hash, .. } => *hash as i64,
    }
}
