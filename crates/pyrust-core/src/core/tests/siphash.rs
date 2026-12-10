// SipHash-1-3 string / bytes hashing (#4051).  Expected values were produced by
// CPython 3.12.3.  These tests never install a process secret (it is global),
// so keyed vectors go through `siphash13_keyed` with explicit keys.

fn cpython_seeded_hash(seed: u32, data: &[u8]) -> i64 {
    let (k0, k1) = hash_secret_from_seed(seed);
    let hash = siphash13_keyed(k0, k1, data) as i64;
    if hash == -1 { -2 } else { hash }
}

#[test]
fn seed_zero_secret_is_all_zero() {
    assert_eq!(hash_secret_from_seed(0), (0, 0));
    assert_eq!(cpython_seeded_hash(0, b"a"), 4644417185603328019);
    assert_eq!(cpython_seeded_hash(0, b"abc"), -4594863902769663758);
}

#[test]
fn lcg_seeded_secret_matches_cpython() {
    // `PYTHONHASHSEED=1`, `123` and `4294967295`: hash('a') / hash('abc').
    assert_eq!(cpython_seeded_hash(1, b"a"), -3012895188637184397);
    assert_eq!(cpython_seeded_hash(1, b"abc"), -4667308735975688587);
    assert_eq!(cpython_seeded_hash(123, b"a"), -4226623170815027173);
    assert_eq!(cpython_seeded_hash(123, b"abc"), -6019719312852672851);
    assert_eq!(cpython_seeded_hash(u32::MAX, b"a"), -5989683813037840249);
}

#[test]
fn seeded_non_ascii_strings_hash_their_pep393_storage() {
    // U+3042 is stored as two little-endian bytes (UCS-2), U+00E9 as one
    // (Latin-1) and U+1F600 as four (UCS-4); mixed text widens every codepoint.
    assert_eq!(cpython_seeded_hash(0, &[0x42, 0x30]), 4351142102496506432);
    assert_eq!(cpython_seeded_hash(0, &[0xe9]), 6047309291227476195);
    assert_eq!(
        cpython_seeded_hash(0, &[0x00, 0xf6, 0x01, 0x00]),
        -3536540696076613844
    );
    assert_eq!(
        cpython_seeded_hash(0, &[0x61, 0x00, 0x42, 0x30]),
        5142245912897157587
    );
}

#[test]
fn str_hash_uses_the_widest_codepoint_width() {
    assert_eq!(py_hash_str(""), 0);
    assert_eq!(py_hash_bytes(b""), 0);
    assert_eq!(py_hash_str("abc"), py_hash_bytes(b"abc"));
    assert_eq!(py_hash_str("\u{e9}"), py_hash_bytes(&[0xe9]));
    assert_eq!(py_hash_str("\u{3042}"), py_hash_bytes(&[0x42, 0x30]));
    assert_eq!(
        py_hash_str("a\u{3042}"),
        py_hash_bytes(&[0x61, 0, 0x42, 0x30])
    );
    assert_eq!(
        py_hash_str("\u{1f600}"),
        py_hash_bytes(&[0x00, 0xf6, 0x01, 0x00])
    );
    // A lone surrogate is held as CESU-8 and hashes as its UCS-2 code unit.
    let mut surrogate = String::new();
    push_codepoint(&mut surrogate, 0xd800);
    assert_eq!(py_hash_str(&surrogate), py_hash_bytes(&[0x00, 0xd8]));
}

#[test]
fn str_and_bytes_pykeys_share_the_keyed_hash() {
    assert_eq!(py_hash_pykey(&PyKey::str_from("abc")), py_hash_str("abc"));
    assert_eq!(
        py_hash_pykey(&PyKey::Bytes(b"abc".to_vec().into())),
        py_hash_bytes(b"abc")
    );
}
