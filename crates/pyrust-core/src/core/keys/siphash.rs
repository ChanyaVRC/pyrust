// ─────────────────────────────────────────────────────────────────────────────
// Per-process SipHash-1-3 string / bytes hashing (CPython 3.12 `Python/pyhash.c`
// and `Python/bootstrap_hash.c`, #4051).
//
// CPython hashes `str` and `bytes` with SipHash-1-3 keyed by a 128-bit
// per-process secret (`_Py_HashSecret`).  The secret is
//
// - 24 bytes of OS entropy by default (`PYTHONHASHSEED` unset / `random`),
// - all zero when `PYTHONHASHSEED=0` (hash randomization disabled), and
// - the deterministic `lcg_urandom(seed)` stream for `PYTHONHASHSEED=<n>`.
//
// The secret lives here, in the lowest crate, so that every hash producer
// (`hash()`, frozenset/tuple element hashing, dict/set probe journals,
// `datetime` / `memoryview` hashing) reads the same keys.  It is installed once
// by the CLI before any Python code runs.  Embedders that never install a
// secret get the all-zero secret, i.e. the deterministic `PYTHONHASHSEED=0`
// behaviour.
// ─────────────────────────────────────────────────────────────────────────────

static HASH_SECRET_K0: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HASH_SECRET_K1: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Install the process-wide SipHash-1-3 secret `(k0, k1)`.
pub fn set_hash_secret(k0: u64, k1: u64) {
    HASH_SECRET_K0.store(k0, std::sync::atomic::Ordering::Relaxed);
    HASH_SECRET_K1.store(k1, std::sync::atomic::Ordering::Relaxed);
}

/// The active process-wide SipHash-1-3 secret `(k0, k1)`.
#[inline]
pub fn hash_secret() -> (u64, u64) {
    (
        HASH_SECRET_K0.load(std::sync::atomic::Ordering::Relaxed),
        HASH_SECRET_K1.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Derive the secret CPython's `lcg_urandom(seed, secret, 24)` produces for an
/// explicit non-zero `PYTHONHASHSEED`, returning the `(k0, k1)` SipHash keys
/// (the first sixteen little-endian bytes of `_Py_HashSecret`).
///
/// A seed of `0` disables randomization and yields the all-zero secret.
pub fn hash_secret_from_seed(seed: u32) -> (u64, u64) {
    if seed == 0 {
        return (0, 0);
    }
    let mut bytes = [0u8; 16];
    let mut x: u32 = seed;
    for byte in &mut bytes {
        x = x.wrapping_mul(214_013).wrapping_add(2_531_011);
        *byte = ((x >> 16) & 0xff) as u8;
    }
    let (k0, k1) = bytes.split_at(8);
    (
        u64::from_le_bytes(k0.try_into().expect("8-byte half")),
        u64::from_le_bytes(k1.try_into().expect("8-byte half")),
    )
}

/// SipHash-1-3 (one compression round, three finalization rounds) of `data`
/// under the 128-bit key `(k0, k1)`, exactly CPython's `siphash13`.
pub fn siphash13_keyed(k0: u64, k1: u64, data: &[u8]) -> u64 {
    let mut v0 = 0x736f_6d65_7073_6575u64 ^ k0;
    let mut v1 = 0x646f_7261_6e64_6f6du64 ^ k1;
    let mut v2 = 0x6c79_6765_6e65_7261u64 ^ k0;
    let mut v3 = 0x7465_6462_7974_6573u64 ^ k1;

    macro_rules! sipround {
        () => {
            v0 = v0.wrapping_add(v1);
            v1 = v1.rotate_left(13);
            v1 ^= v0;
            v0 = v0.rotate_left(32);
            v2 = v2.wrapping_add(v3);
            v3 = v3.rotate_left(16);
            v3 ^= v2;
            v0 = v0.wrapping_add(v3);
            v3 = v3.rotate_left(21);
            v3 ^= v0;
            v2 = v2.wrapping_add(v1);
            v1 = v1.rotate_left(17);
            v1 ^= v2;
            v2 = v2.rotate_left(32);
        };
    }

    let (chunks, rem) = data.as_chunks::<8>();
    for chunk in chunks {
        let m = u64::from_le_bytes(*chunk);
        v3 ^= m;
        sipround!();
        v0 ^= m;
    }

    let mut b = ((data.len() as u64) & 0xff) << 56;
    for (i, &byte) in rem.iter().enumerate() {
        b |= u64::from(byte) << (i * 8);
    }
    v3 ^= b;
    sipround!();
    v0 ^= b;

    v2 ^= 0xff;
    sipround!();
    sipround!();
    sipround!();
    v0 ^ v1 ^ v2 ^ v3
}

/// CPython's `_Py_HashBytes`: the empty input hashes to `0`, everything else
/// to the keyed SipHash-1-3 with `-1` (the error sentinel) remapped to `-2`.
#[inline]
pub fn py_hash_bytes(data: &[u8]) -> i64 {
    if data.is_empty() {
        return 0;
    }
    let (k0, k1) = hash_secret();
    let hash = siphash13_keyed(k0, k1, data) as i64;
    if hash == -1 { -2 } else { hash }
}

/// Decode one codepoint of pyrust's string representation (UTF-8, with lone
/// surrogates stored as three-byte CESU-8 sequences) starting at `bytes[at]`.
/// Returns the codepoint and its encoded length.  Never builds a `char`, so a
/// surrogate is not undefined behaviour.
#[inline]
fn decode_str_codepoint(bytes: &[u8], at: usize) -> (u32, usize) {
    let b0 = u32::from(bytes[at]);
    let cont = |i: usize| u32::from(bytes[at + i]) & 0x3f;
    match b0 {
        0x00..=0x7f => (b0, 1),
        0xc0..=0xdf => (((b0 & 0x1f) << 6) | cont(1), 2),
        0xe0..=0xef => (((b0 & 0x0f) << 12) | (cont(1) << 6) | cont(2), 3),
        _ => (
            ((b0 & 0x07) << 18) | (cont(1) << 12) | (cont(2) << 6) | cont(3),
            4,
        ),
    }
}

/// CPython's `unicode_hash` for a `str`: the keyed SipHash-1-3 of the string's
/// canonical in-memory form — one byte per codepoint when every codepoint is
/// below U+0100, two little-endian bytes when below U+10000, else four — and
/// `0` for the empty string.
pub fn py_hash_str(s: &str) -> i64 {
    let bytes = s.as_bytes();
    if bytes.is_ascii() {
        return py_hash_bytes(bytes);
    }
    // Pass 1: widest codepoint decides the storage width (PEP 393 kind).
    let mut max_cp = 0u32;
    let mut count = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        let (cp, len) = decode_str_codepoint(bytes, at);
        max_cp = max_cp.max(cp);
        count += 1;
        at += len;
    }
    let width = if max_cp < 0x100 {
        1
    } else if max_cp < 0x1_0000 {
        2
    } else {
        4
    };
    let mut raw = Vec::with_capacity(count * width);
    at = 0;
    while at < bytes.len() {
        let (cp, len) = decode_str_codepoint(bytes, at);
        raw.extend_from_slice(&cp.to_le_bytes()[..width]);
        at += len;
    }
    py_hash_bytes(&raw)
}
