//! Pure-Rust implementation of POSIX `crypt(3)` password hashing algorithms
//! (`$6$` SHA-512, `$5$` SHA-256, `$1$` MD5, `$2b$`/`$2y$`/`$2a$`/`$2$` Blowfish/bcrypt,
//! and traditional 2-character DES crypt) with zero external C library linkage.

use super::crypt_tables::{
    BF_P, BF_S, DES_E, DES_FP, DES_P, DES_PC1, DES_PC2, DES_SBOX, DES_SHIFTS,
};
use super::hashlib::{md5_digest_chunks, sha256_digest_chunks, sha512_digest_chunks};

/// Standard Unix crypt(3) base64 alphabet used by DES, MD5, SHA-256, and SHA-512 crypt.
const CRYPT_B64: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Openwall bcrypt base64 alphabet.
const BCRYPT_B64: &[u8; 64] = b"./ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Errors returned by [`crypt_hash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CryptError {
    /// Invalid or unsupported salt / setting string (maps to `EINVAL`).
    InvalidSalt,
}

/// Hash `word` with `salt` using the matching POSIX `crypt(3)` algorithm.
pub(crate) fn crypt_hash(word: &[u8], salt: &[u8]) -> Result<String, CryptError> {
    if salt.starts_with(b"$6$") {
        return sha512_crypt(word, &salt[3..]);
    }
    if salt.starts_with(b"$5$") {
        return sha256_crypt(word, &salt[3..]);
    }
    if salt.starts_with(b"$1$") {
        return md5_crypt(word, &salt[3..]);
    }
    if salt.starts_with(b"$2b$")
        || salt.starts_with(b"$2y$")
        || salt.starts_with(b"$2a$")
        || salt.starts_with(b"$2$")
    {
        return bcrypt_crypt(word, salt);
    }
    if salt.starts_with(b"$") || salt.starts_with(b"_") || salt.len() < 2 {
        return Err(CryptError::InvalidSalt);
    }
    des_crypt(word, salt)
}

// ─── Base64 helpers ──────────────────────────────────────────────────────────

#[inline]
fn b64_from_24bit(out: &mut String, b2: u8, b1: u8, b0: u8, n: usize) {
    let mut w = (u32::from(b2) << 16) | (u32::from(b1) << 8) | u32::from(b0);
    for _ in 0..n {
        out.push(CRYPT_B64[(w & 0x3f) as usize] as char);
        w >>= 6;
    }
}

#[inline]
fn crypt_b64_val(b: u8) -> Option<u8> {
    match b {
        b'.' => Some(0),
        b'/' => Some(1),
        b'0'..=b'9' => Some(b - b'0' + 2),
        b'A'..=b'Z' => Some(b - b'A' + 12),
        b'a'..=b'z' => Some(b - b'a' + 38),
        _ => None,
    }
}

#[inline]
fn bcrypt_b64_val(b: u8) -> Option<u8> {
    match b {
        b'.' => Some(0),
        b'/' => Some(1),
        b'A'..=b'Z' => Some(b - b'A' + 2),
        b'a'..=b'z' => Some(b - b'a' + 28),
        b'0'..=b'9' => Some(b - b'0' + 54),
        _ => None,
    }
}

// ─── SHA-256 / SHA-512 crypt (Ulrich Drepper specification) ──────────────────

const SHA_ROUNDS_DEFAULT: u64 = 5_000;
const SHA_ROUNDS_MIN: u64 = 1_000;
const SHA_ROUNDS_MAX: u64 = 999_999_999;

/// Parse optional `rounds=N$` prefix and up to 16 salt bytes before `$`.
fn parse_sha_salt(mut rest: &[u8]) -> Result<(u64, bool, &[u8]), CryptError> {
    let mut rounds = SHA_ROUNDS_DEFAULT;
    let mut rounds_custom = false;

    if let Some(after_prefix) = rest.strip_prefix(b"rounds=")
        && let Some(dollar_pos) = after_prefix.iter().position(|&b| b == b'$')
    {
        let digits = &after_prefix[..dollar_pos];
        if !digits.is_empty() && digits.iter().all(|b| b.is_ascii_digit()) {
            let mut val: u64 = 0;
            for &d in digits {
                val = val.saturating_mul(10).saturating_add(u64::from(d - b'0'));
            }
            rounds = val.clamp(SHA_ROUNDS_MIN, SHA_ROUNDS_MAX);
            rounds_custom = true;
            rest = &after_prefix[dollar_pos + 1..];
        }
    }

    let salt_end = rest.iter().position(|&b| b == b'$').unwrap_or(rest.len());
    let salt = &rest[..salt_end.min(16)];
    if salt.iter().any(|&b| b == b'\n' || b == b':' || b == 0) {
        return Err(CryptError::InvalidSalt);
    }
    Ok((rounds, rounds_custom, salt))
}

fn expand_digest_to_len(digest: &[u8], target_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(target_len);
    let mut rem = target_len;
    while rem >= digest.len() {
        out.extend_from_slice(digest);
        rem -= digest.len();
    }
    if rem > 0 {
        out.extend_from_slice(&digest[..rem]);
    }
    out
}

fn sha512_crypt(key: &[u8], rest: &[u8]) -> Result<String, CryptError> {
    let (rounds, rounds_custom, salt) = parse_sha_salt(rest)?;
    let key_len = key.len();
    let salt_len = salt.len();

    // Digest B = SHA512(key + salt + key)
    let digest_b = sha512_digest_chunks(&[key, salt, key]);

    // Digest A
    let mut a_chunks: Vec<&[u8]> = Vec::new();
    a_chunks.push(key);
    a_chunks.push(salt);
    let mut cnt = key_len;
    while cnt > 64 {
        a_chunks.push(&digest_b);
        cnt -= 64;
    }
    if cnt > 0 {
        a_chunks.push(&digest_b[..cnt]);
    }
    let mut bits = key_len;
    while bits > 0 {
        if bits & 1 != 0 {
            a_chunks.push(&digest_b);
        } else {
            a_chunks.push(key);
        }
        bits >>= 1;
    }
    let digest_a = sha512_digest_chunks(&a_chunks);

    // Digest DP -> P sequence
    let dp_chunks = vec![key; key_len];
    let digest_dp = sha512_digest_chunks(&dp_chunks);
    let p_bytes = expand_digest_to_len(&digest_dp, key_len);

    // Digest DS -> S sequence
    let ds_chunks = vec![salt; 16 + usize::from(digest_a[0])];
    let digest_ds = sha512_digest_chunks(&ds_chunks);
    let s_bytes = &digest_ds[..salt_len];

    // Main rounds loop
    let mut c = digest_a;
    for i in 0..rounds {
        let mut chunks: [&[u8]; 4] = [&[]; 4];
        let mut n = 0usize;
        if i & 1 != 0 {
            chunks[n] = &p_bytes;
        } else {
            chunks[n] = &c;
        }
        n += 1;
        if i % 3 != 0 {
            chunks[n] = s_bytes;
            n += 1;
        }
        if i % 7 != 0 {
            chunks[n] = &p_bytes;
            n += 1;
        }
        if i & 1 != 0 {
            chunks[n] = &c;
        } else {
            chunks[n] = &p_bytes;
        }
        n += 1;
        c = sha512_digest_chunks(&chunks[..n]);
    }

    let salt_str = std::str::from_utf8(salt).map_err(|_| CryptError::InvalidSalt)?;
    let mut out = String::with_capacity(128);
    out.push_str("$6$");
    if rounds_custom {
        out.push_str(&format!("rounds={rounds}$"));
    }
    out.push_str(salt_str);
    out.push('$');

    b64_from_24bit(&mut out, c[0], c[21], c[42], 4);
    b64_from_24bit(&mut out, c[22], c[43], c[1], 4);
    b64_from_24bit(&mut out, c[44], c[2], c[23], 4);
    b64_from_24bit(&mut out, c[3], c[24], c[45], 4);
    b64_from_24bit(&mut out, c[25], c[46], c[4], 4);
    b64_from_24bit(&mut out, c[47], c[5], c[26], 4);
    b64_from_24bit(&mut out, c[6], c[27], c[48], 4);
    b64_from_24bit(&mut out, c[28], c[49], c[7], 4);
    b64_from_24bit(&mut out, c[50], c[8], c[29], 4);
    b64_from_24bit(&mut out, c[9], c[30], c[51], 4);
    b64_from_24bit(&mut out, c[31], c[52], c[10], 4);
    b64_from_24bit(&mut out, c[53], c[11], c[32], 4);
    b64_from_24bit(&mut out, c[12], c[33], c[54], 4);
    b64_from_24bit(&mut out, c[34], c[55], c[13], 4);
    b64_from_24bit(&mut out, c[56], c[14], c[35], 4);
    b64_from_24bit(&mut out, c[15], c[36], c[57], 4);
    b64_from_24bit(&mut out, c[37], c[58], c[16], 4);
    b64_from_24bit(&mut out, c[59], c[17], c[38], 4);
    b64_from_24bit(&mut out, c[18], c[39], c[60], 4);
    b64_from_24bit(&mut out, c[40], c[61], c[19], 4);
    b64_from_24bit(&mut out, c[62], c[20], c[41], 4);
    b64_from_24bit(&mut out, 0, 0, c[63], 2);

    Ok(out)
}

fn sha256_crypt(key: &[u8], rest: &[u8]) -> Result<String, CryptError> {
    let (rounds, rounds_custom, salt) = parse_sha_salt(rest)?;
    let key_len = key.len();
    let salt_len = salt.len();

    // Digest B = SHA256(key + salt + key)
    let digest_b = sha256_digest_chunks(&[key, salt, key]);

    // Digest A
    let mut a_chunks: Vec<&[u8]> = Vec::new();
    a_chunks.push(key);
    a_chunks.push(salt);
    let mut cnt = key_len;
    while cnt > 32 {
        a_chunks.push(&digest_b);
        cnt -= 32;
    }
    if cnt > 0 {
        a_chunks.push(&digest_b[..cnt]);
    }
    let mut bits = key_len;
    while bits > 0 {
        if bits & 1 != 0 {
            a_chunks.push(&digest_b);
        } else {
            a_chunks.push(key);
        }
        bits >>= 1;
    }
    let digest_a = sha256_digest_chunks(&a_chunks);

    // Digest DP -> P sequence
    let dp_chunks = vec![key; key_len];
    let digest_dp = sha256_digest_chunks(&dp_chunks);
    let p_bytes = expand_digest_to_len(&digest_dp, key_len);

    // Digest DS -> S sequence
    let ds_chunks = vec![salt; 16 + usize::from(digest_a[0])];
    let digest_ds = sha256_digest_chunks(&ds_chunks);
    let s_bytes = &digest_ds[..salt_len];

    // Main rounds loop
    let mut c = digest_a;
    for i in 0..rounds {
        let mut chunks: [&[u8]; 4] = [&[]; 4];
        let mut n = 0usize;
        if i & 1 != 0 {
            chunks[n] = &p_bytes;
        } else {
            chunks[n] = &c;
        }
        n += 1;
        if i % 3 != 0 {
            chunks[n] = s_bytes;
            n += 1;
        }
        if i % 7 != 0 {
            chunks[n] = &p_bytes;
            n += 1;
        }
        if i & 1 != 0 {
            chunks[n] = &c;
        } else {
            chunks[n] = &p_bytes;
        }
        n += 1;
        c = sha256_digest_chunks(&chunks[..n]);
    }

    let salt_str = std::str::from_utf8(salt).map_err(|_| CryptError::InvalidSalt)?;
    let mut out = String::with_capacity(80);
    out.push_str("$5$");
    if rounds_custom {
        out.push_str(&format!("rounds={rounds}$"));
    }
    out.push_str(salt_str);
    out.push('$');

    b64_from_24bit(&mut out, c[0], c[10], c[20], 4);
    b64_from_24bit(&mut out, c[21], c[1], c[11], 4);
    b64_from_24bit(&mut out, c[12], c[22], c[2], 4);
    b64_from_24bit(&mut out, c[3], c[13], c[23], 4);
    b64_from_24bit(&mut out, c[24], c[4], c[14], 4);
    b64_from_24bit(&mut out, c[15], c[25], c[5], 4);
    b64_from_24bit(&mut out, c[6], c[16], c[26], 4);
    b64_from_24bit(&mut out, c[27], c[7], c[17], 4);
    b64_from_24bit(&mut out, c[18], c[28], c[8], 4);
    b64_from_24bit(&mut out, c[9], c[19], c[29], 4);
    b64_from_24bit(&mut out, 0, c[31], c[30], 3);

    Ok(out)
}

// ─── MD5 crypt (`$1$`, Poul-Henning Kamp specification) ──────────────────────

fn md5_crypt(key: &[u8], rest: &[u8]) -> Result<String, CryptError> {
    let salt_end = rest.iter().position(|&b| b == b'$').unwrap_or(rest.len());
    let salt = &rest[..salt_end.min(8)];
    if salt.iter().any(|&b| b == b'\n' || b == b':' || b == 0) {
        return Err(CryptError::InvalidSalt);
    }

    let alt = md5_digest_chunks(&[key, salt, key]);

    let mut init_chunks: Vec<&[u8]> = Vec::new();
    init_chunks.push(key);
    init_chunks.push(b"$1$");
    init_chunks.push(salt);
    let mut cnt = key.len();
    while cnt > 16 {
        init_chunks.push(&alt);
        cnt -= 16;
    }
    if cnt > 0 {
        init_chunks.push(&alt[..cnt]);
    }
    let zero = [0u8; 1];
    let mut bits = key.len();
    while bits > 0 {
        if bits & 1 != 0 {
            init_chunks.push(&zero);
        } else {
            init_chunks.push(&key[..1]);
        }
        bits >>= 1;
    }
    let mut final_digest = md5_digest_chunks(&init_chunks);

    for i in 0..1000u32 {
        let mut chunks: [&[u8]; 4] = [&[]; 4];
        let mut n = 0usize;
        if i & 1 != 0 {
            chunks[n] = key;
        } else {
            chunks[n] = &final_digest;
        }
        n += 1;
        if i % 3 != 0 {
            chunks[n] = salt;
            n += 1;
        }
        if i % 7 != 0 {
            chunks[n] = key;
            n += 1;
        }
        if i & 1 != 0 {
            chunks[n] = &final_digest;
        } else {
            chunks[n] = key;
        }
        n += 1;
        final_digest = md5_digest_chunks(&chunks[..n]);
    }

    let salt_str = std::str::from_utf8(salt).map_err(|_| CryptError::InvalidSalt)?;
    let mut out = String::with_capacity(36);
    out.push_str("$1$");
    out.push_str(salt_str);
    out.push('$');

    b64_from_24bit(
        &mut out,
        final_digest[0],
        final_digest[6],
        final_digest[12],
        4,
    );
    b64_from_24bit(
        &mut out,
        final_digest[1],
        final_digest[7],
        final_digest[13],
        4,
    );
    b64_from_24bit(
        &mut out,
        final_digest[2],
        final_digest[8],
        final_digest[14],
        4,
    );
    b64_from_24bit(
        &mut out,
        final_digest[3],
        final_digest[9],
        final_digest[15],
        4,
    );
    b64_from_24bit(
        &mut out,
        final_digest[4],
        final_digest[10],
        final_digest[5],
        4,
    );
    b64_from_24bit(&mut out, 0, 0, final_digest[11], 2);

    Ok(out)
}

// ─── Blowfish / bcrypt (`$2b$`, `$2y$`, `$2a$`, `$2$`, Openwall spec) ────────

struct BlowfishState {
    p: [u32; 18],
    s: [[u32; 256]; 4],
}

impl BlowfishState {
    fn new() -> Self {
        Self { p: BF_P, s: BF_S }
    }

    #[inline]
    fn f(&self, x: u32) -> u32 {
        let a = ((x >> 24) & 0xff) as usize;
        let b = ((x >> 16) & 0xff) as usize;
        let c = ((x >> 8) & 0xff) as usize;
        let d = (x & 0xff) as usize;
        ((self.s[0][a].wrapping_add(self.s[1][b])) ^ self.s[2][c]).wrapping_add(self.s[3][d])
    }

    #[inline]
    fn encrypt(&self, l: &mut u32, r: &mut u32) {
        let mut xl = *l;
        let mut xr = *r;
        for round in 0..8 {
            xl ^= self.p[round * 2];
            xr ^= self.f(xl);
            xr ^= self.p[round * 2 + 1];
            xl ^= self.f(xr);
        }
        xl ^= self.p[16];
        xr ^= self.p[17];
        *l = xr;
        *r = xl;
    }

    fn expand_key(&mut self, salt: &[u32; 4], key: &[u8]) {
        let mut kidx = 0usize;
        for p_slot in &mut self.p {
            let mut word = 0u32;
            for _ in 0..4 {
                word = (word << 8) | u32::from(key[kidx]);
                kidx += 1;
                if kidx == key.len() {
                    kidx = 0;
                }
            }
            *p_slot ^= word;
        }
        let mut l = 0u32;
        let mut r = 0u32;
        let mut s_idx = 0usize;
        for i in (0..18).step_by(2) {
            l ^= salt[s_idx];
            r ^= salt[s_idx + 1];
            s_idx = (s_idx + 2) & 3;
            self.encrypt(&mut l, &mut r);
            self.p[i] = l;
            self.p[i + 1] = r;
        }
        for sbox in 0..4 {
            for i in (0..256).step_by(2) {
                l ^= salt[s_idx];
                r ^= salt[s_idx + 1];
                s_idx = (s_idx + 2) & 3;
                self.encrypt(&mut l, &mut r);
                self.s[sbox][i] = l;
                self.s[sbox][i + 1] = r;
            }
        }
    }

    fn expand_key_no_salt(&mut self, data: &[u8]) {
        let mut didx = 0usize;
        for p_slot in &mut self.p {
            let mut word = 0u32;
            for _ in 0..4 {
                word = (word << 8) | u32::from(data[didx]);
                didx += 1;
                if didx == data.len() {
                    didx = 0;
                }
            }
            *p_slot ^= word;
        }
        let mut l = 0u32;
        let mut r = 0u32;
        for i in (0..18).step_by(2) {
            self.encrypt(&mut l, &mut r);
            self.p[i] = l;
            self.p[i + 1] = r;
        }
        for sbox in 0..4 {
            for i in (0..256).step_by(2) {
                self.encrypt(&mut l, &mut r);
                self.s[sbox][i] = l;
                self.s[sbox][i + 1] = r;
            }
        }
    }
}

fn bcrypt_decode(src: &[u8], out: &mut [u8]) -> Result<(), CryptError> {
    let mut s_idx = 0usize;
    let mut o_idx = 0usize;
    while o_idx < out.len() {
        if s_idx + 1 >= src.len() {
            return Err(CryptError::InvalidSalt);
        }
        let c1 = bcrypt_b64_val(src[s_idx]).ok_or(CryptError::InvalidSalt)?;
        let c2 = bcrypt_b64_val(src[s_idx + 1]).ok_or(CryptError::InvalidSalt)?;
        s_idx += 2;
        out[o_idx] = (c1 << 2) | (c2 >> 4);
        o_idx += 1;
        if o_idx >= out.len() {
            break;
        }
        if s_idx >= src.len() {
            return Err(CryptError::InvalidSalt);
        }
        let c3 = bcrypt_b64_val(src[s_idx]).ok_or(CryptError::InvalidSalt)?;
        s_idx += 1;
        out[o_idx] = (c2 << 4) | (c3 >> 2);
        o_idx += 1;
        if o_idx >= out.len() {
            break;
        }
        if s_idx >= src.len() {
            return Err(CryptError::InvalidSalt);
        }
        let c4 = bcrypt_b64_val(src[s_idx]).ok_or(CryptError::InvalidSalt)?;
        s_idx += 1;
        out[o_idx] = (c3 << 6) | c4;
        o_idx += 1;
    }
    Ok(())
}

fn bcrypt_encode(out: &mut String, data: &[u8]) {
    let mut i = 0usize;
    while i < data.len() {
        let c1 = data[i];
        i += 1;
        out.push(BCRYPT_B64[(c1 >> 2) as usize] as char);
        let mut c1_rem = (c1 & 0x03) << 4;
        if i >= data.len() {
            out.push(BCRYPT_B64[c1_rem as usize] as char);
            break;
        }
        let c2 = data[i];
        i += 1;
        c1_rem |= (c2 >> 4) & 0x0f;
        out.push(BCRYPT_B64[c1_rem as usize] as char);
        let mut c2_rem = (c2 & 0x0f) << 2;
        if i >= data.len() {
            out.push(BCRYPT_B64[c2_rem as usize] as char);
            break;
        }
        let c3 = data[i];
        i += 1;
        c2_rem |= (c3 >> 6) & 0x03;
        out.push(BCRYPT_B64[c2_rem as usize] as char);
        out.push(BCRYPT_B64[(c3 & 0x3f) as usize] as char);
    }
}

fn bcrypt_crypt(word: &[u8], setting: &[u8]) -> Result<String, CryptError> {
    let (prefix, rest) = if let Some(r) = setting.strip_prefix(b"$2b$") {
        ("$2b$", r)
    } else if let Some(r) = setting.strip_prefix(b"$2y$") {
        ("$2y$", r)
    } else if let Some(r) = setting.strip_prefix(b"$2a$") {
        ("$2a$", r)
    } else if let Some(r) = setting.strip_prefix(b"$2$") {
        ("$2$", r)
    } else {
        return Err(CryptError::InvalidSalt);
    };

    // Expect `<2-digit cost>$<22-char base64 salt>`
    if rest.len() < 25 || rest[2] != b'$' || !rest[0].is_ascii_digit() || !rest[1].is_ascii_digit()
    {
        return Err(CryptError::InvalidSalt);
    }
    let cost = u32::from(rest[0] - b'0') * 10 + u32::from(rest[1] - b'0');
    if !(4..=31).contains(&cost) {
        return Err(CryptError::InvalidSalt);
    }

    let salt_b64 = &rest[3..25];
    let mut salt_bytes = [0u8; 16];
    bcrypt_decode(salt_b64, &mut salt_bytes)?;

    let mut salt_words = [0u32; 4];
    for (i, word) in salt_words.iter_mut().enumerate() {
        let base = i * 4;
        *word = u32::from_be_bytes([
            salt_bytes[base],
            salt_bytes[base + 1],
            salt_bytes[base + 2],
            salt_bytes[base + 3],
        ]);
    }

    // Openwall bcrypt key handling:
    // - `$2$`: no trailing NUL byte (unless key is empty).
    // - `$2a$`/`$2b$`/`$2y$`: truncated at 72 bytes, with trailing NUL byte
    //   included when length < 72 (for 72 bytes, P is exactly 72 bytes so
    //   the 72 key bytes fill P[0..18] completely).
    let truncated = &word[..word.len().min(72)];
    let mut key_buf = Vec::with_capacity(truncated.len() + 1);
    key_buf.extend_from_slice(truncated);
    if (prefix != "$2$" || key_buf.is_empty()) && key_buf.len() < 72 {
        key_buf.push(0);
    }

    let mut state = BlowfishState::new();
    state.expand_key(&salt_words, &key_buf);

    let rounds = 1u64 << cost;
    for _ in 0..rounds {
        state.expand_key_no_salt(&key_buf);
        state.expand_key_no_salt(&salt_bytes);
    }

    // Encrypt 24-byte magic constant "OrpheanBeholderScryDoubt" 64 times.
    let mut ctext: [u32; 6] = [
        0x4f72_7068, // "Orph"
        0x6561_6e42, // "eanB"
        0x6568_6f6c, // "ehol"
        0x6465_7253, // "derS"
        0x6372_7944, // "cryD"
        0x6f75_6274, // "oubt"
    ];
    for _ in 0..64 {
        for pair in (0..6).step_by(2) {
            let mut l = ctext[pair];
            let mut r = ctext[pair + 1];
            state.encrypt(&mut l, &mut r);
            ctext[pair] = l;
            ctext[pair + 1] = r;
        }
    }

    let mut hash_bytes = [0u8; 24];
    for (i, &w) in ctext.iter().enumerate() {
        hash_bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }

    let mut out = String::with_capacity(60);
    out.push_str(prefix);
    out.push_str(&format!("{cost:02}$"));
    bcrypt_encode(&mut out, &salt_bytes);
    // Standard bcrypt encodes only the first 23 bytes of the 24-byte ciphertext (31 base64 chars).
    bcrypt_encode(&mut out, &hash_bytes[..23]);
    Ok(out)
}

// ─── Traditional 2-char DES crypt (POSIX `crypt(3)`) ─────────────────────────

#[inline]
fn get_bit_64(val: u64, bit_1based: u8) -> u64 {
    (val >> (64 - bit_1based)) & 1
}

#[inline]
fn get_bit_56(val: u64, bit_1based: u8) -> u64 {
    (val >> (56 - bit_1based)) & 1
}

#[inline]
fn get_bit_32(val: u32, bit_1based: u8) -> u32 {
    (val >> (32 - bit_1based)) & 1
}

fn des_key_schedule(word: &[u8]) -> [u64; 16] {
    // Low 7 bits of each of the first 8 bytes, placed in the top 7 bits of each
    // key byte (bit 0 is DES parity bit, ignored by PC-1).
    let mut key64 = 0u64;
    for i in 0..8 {
        let ch = word.get(i).copied().unwrap_or(0);
        let key_byte = (ch & 0x7f) << 1;
        key64 |= u64::from(key_byte) << (56 - i * 8);
    }

    // Apply PC-1 -> 28-bit C and 28-bit D
    let mut c: u32 = 0;
    for &pos in &DES_PC1[..28] {
        c = (c << 1) | (get_bit_64(key64, pos) as u32);
    }
    let mut d: u32 = 0;
    for &pos in &DES_PC1[28..56] {
        d = (d << 1) | (get_bit_64(key64, pos) as u32);
    }

    let mut subkeys = [0u64; 16];
    for (round, &shift) in DES_SHIFTS.iter().enumerate() {
        c = ((c << shift) | (c >> (28 - shift))) & 0x0fff_ffff;
        d = ((d << shift) | (d >> (28 - shift))) & 0x0fff_ffff;
        let cd = (u64::from(c) << 28) | u64::from(d);
        let mut k = 0u64;
        for &pos in &DES_PC2 {
            k = (k << 1) | get_bit_56(cd, pos);
        }
        subkeys[round] = k;
    }
    subkeys
}

fn des_crypt(word: &[u8], salt: &[u8]) -> Result<String, CryptError> {
    if salt.len() < 2 {
        return Err(CryptError::InvalidSalt);
    }
    let s0 = crypt_b64_val(salt[0]).ok_or(CryptError::InvalidSalt)?;
    let s1 = crypt_b64_val(salt[1]).ok_or(CryptError::InvalidSalt)?;
    let salt12 = u16::from(s0) | (u16::from(s1) << 6);

    // Perturb E-expansion table using the 12-bit salt.
    let mut e_table = DES_E;
    for i in 0..12 {
        if (salt12 >> i) & 1 != 0 {
            e_table.swap(i, i + 24);
        }
    }

    let subkeys = des_key_schedule(word);

    // 25 iterations of modified DES starting from all-zero 64-bit block.
    // IP(0) == 0 and IP(FP(x)) == x between iterations, so only FP is needed at the end.
    let mut l: u32 = 0;
    let mut r: u32 = 0;
    for _ in 0..25 {
        for &subkey in &subkeys {
            // Expand 32-bit R to 48 bits via salt-perturbed E table
            let mut expanded = 0u64;
            for &pos in &e_table {
                expanded = (expanded << 1) | u64::from(get_bit_32(r, pos));
            }
            let xored = expanded ^ subkey;

            // 8 S-box lookups -> 32-bit output
            let mut s_out: u32 = 0;
            for (box_idx, sbox) in DES_SBOX.iter().enumerate() {
                let six = ((xored >> (42 - box_idx * 6)) & 0x3f) as usize;
                let row = ((six & 0x20) >> 4) | (six & 0x01);
                let col = (six >> 1) & 0x0f;
                let nibble = sbox[row * 16 + col];
                s_out = (s_out << 4) | u32::from(nibble);
            }

            // P permutation
            let mut f_out: u32 = 0;
            for &pos in &DES_P {
                f_out = (f_out << 1) | get_bit_32(s_out, pos);
            }

            let new_r = l ^ f_out;
            l = r;
            r = new_r;
        }
        // Final swap (R16, L16) at the end of each 16-round DES pass
        std::mem::swap(&mut l, &mut r);
    }

    // Apply Final Permutation FP
    let pre_fp = (u64::from(l) << 32) | u64::from(r);
    let mut block = 0u64;
    for &pos in &DES_FP {
        block = (block << 1) | get_bit_64(pre_fp, pos);
    }

    // Encode 2-char salt + 11 base64 chars (64 bits right-padded with 2 zero bits -> 66 bits = 11 * 6)
    let mut out = String::with_capacity(13);
    out.push(salt[0] as char);
    out.push(salt[1] as char);
    for i in 0..11 {
        let idx = if i < 10 {
            ((block >> (58 - i * 6)) & 0x3f) as usize
        } else {
            ((block & 0x0f) << 2) as usize
        };
        out.push(CRYPT_B64[idx] as char);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_sboxes_are_valid_permutations() {
        for (idx, sbox) in DES_SBOX.iter().enumerate() {
            for row in 0..4 {
                let mut seen = [false; 16];
                for col in 0..16 {
                    let v = sbox[row * 16 + col] as usize;
                    assert!(v < 16, "S{} row {} col {} out of range", idx + 1, row, col);
                    assert!(!seen[v], "S{} row {} duplicate value {}", idx + 1, row, v);
                    seen[v] = true;
                }
            }
        }
    }

    #[test]
    fn sha512_crypt_official_vectors() {
        assert_eq!(
            crypt_hash(b"Hello world!", b"$6$saltstring").unwrap(),
            "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1"
        );
        assert_eq!(
            crypt_hash(b"", b"$6$rounds=1000$saltstring").unwrap(),
            "$6$rounds=1000$saltstring$CF.N.0BYYN72qUcyvvSEsw6BVOF30ljypIAf09OO9srNHWPxyxF8MeuK7MXWjGoVlM.3yAAk/owEEJQEYuWsY1"
        );
        assert_eq!(
            crypt_hash(b"", b"$6$rounds=1000$short").unwrap(),
            "$6$rounds=1000$short$Ocl6K/qPAcDqPeFvc9A.3r9CpINjXCDnNaLAGbHGaUfW/VAnUhMnVHLP9fLC0f.gFxi5W6DCYe3HkDMICsYY21"
        );
        assert_eq!(
            crypt_hash(b"", b"$6$saltstring").unwrap(),
            "$6$saltstring$kyGrqt6gmjAdtFLPrflEFifSYLCWWq1pyx95SvqinLDy2UHmj0sTF0MSLMwxPFZc3tu5kQckI8fks0zOPda3n1"
        );
        assert_eq!(
            crypt_hash(b" ", b"$6$rounds=1000$saltstring").unwrap(),
            "$6$rounds=1000$saltstring$z9/OGLq8a1gH78Tr8AOieA72kANE1.AvrdSKbMGFlvl9Xvo/iMuzUr0iwhY0MUGTQ0Ml0axZ8aent6Ku3oE10."
        );
        // Re-hashing full output verifies idempotence
        let hashed = crypt_hash(b"Hello world!", b"$6$saltstring").unwrap();
        assert_eq!(
            crypt_hash(b"Hello world!", hashed.as_bytes()).unwrap(),
            hashed
        );
    }

    #[test]
    fn sha256_crypt_official_vectors() {
        assert_eq!(
            crypt_hash(b"Hello world!", b"$5$saltstring").unwrap(),
            "$5$saltstring$5B8vYYiY.CVt1RlTTf8KbXBH3hsxY/GNooZaBBGWEc5"
        );
        assert_eq!(
            crypt_hash(b"", b"$5$rounds=1000$saltstring").unwrap(),
            "$5$rounds=1000$saltstring$TzAJABAaJwl111nyuH1uQy8kjHahyMHq1D7Y09hLQV1"
        );
        assert_eq!(
            crypt_hash(b"", b"$5$rounds=1000$short").unwrap(),
            "$5$rounds=1000$short$9rs63TM4j6doEhq2MAUYxnS5Mc/aeEhOVfpnwHTpz6D"
        );
        assert_eq!(
            crypt_hash(b"", b"$5$saltstring").unwrap(),
            "$5$saltstring$FdNfA4gXqvCeO6iZs7G/.wwwoywYZqo0l1pwmfWaBA7"
        );
        assert_eq!(
            crypt_hash(b" ", b"$5$rounds=1000$saltstring").unwrap(),
            "$5$rounds=1000$saltstring$4nti.9yeDGrq7dgFVF6jua2B1WVYRoUDP9bEunlHAoB"
        );
    }

    #[test]
    fn md5_crypt_official_vectors() {
        assert_eq!(
            crypt_hash(b"Hello world!", b"$1$saltstring").unwrap(),
            "$1$saltstri$YMyguxXMBpd2TEZ.vS/3q1"
        );
        assert_eq!(
            crypt_hash(b"", b"$1$CCCCCCCC").unwrap(),
            "$1$CCCCCCCC$3VEFvYjOvLeslZkqpLoqn."
        );
        assert_eq!(
            crypt_hash(b"", b"$1$abcdefgh").unwrap(),
            "$1$abcdefgh$M55TzYaaccxVGbptZWaxX/"
        );
        assert_eq!(
            crypt_hash(b" ", b"$1$CCCCCCCC").unwrap(),
            "$1$CCCCCCCC$fF1eBrniyJJXCQxhnuZWu/"
        );
        assert_eq!(
            crypt_hash(b"a", b"$1$CCCCCCCC").unwrap(),
            "$1$CCCCCCCC$G8nuxHw3XLmkyKhpNPCog."
        );
    }

    #[test]
    fn bcrypt_official_vectors() {
        assert_eq!(
            crypt_hash(b"", b"$2b$05$CCCCCCCCCCCCCCCCCCCCC.").unwrap(),
            "$2b$05$CCCCCCCCCCCCCCCCCCCCC.7uG0VCzI2bS7j6ymqJi9CdcdxiRTWNy"
        );
        assert_eq!(
            crypt_hash(b"", b"$2b$04$abcdefghijklmnopqrstuu").unwrap(),
            "$2b$04$abcdefghijklmnopqrstuubyCG3zY1GIXMyxfivm.ClDiInHzxjiq"
        );
        assert_eq!(
            crypt_hash(b"abc", b"$2b$04$abcdefghijklmnopqrstuu").unwrap(),
            "$2b$04$abcdefghijklmnopqrstuuCi15uRb1eH7NAlJ/TgeJertyknQpYn2"
        );
        assert_eq!(
            crypt_hash(b"U*U*", b"$2b$05$CCCCCCCCCCCCCCCCCCCCC.").unwrap(),
            "$2b$05$CCCCCCCCCCCCCCCCCCCCC.VGOzA784oUp/Z0DY336zx7pLYAy0lwK"
        );
        assert_eq!(
            crypt_hash(
                b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789chars after 72 are ignored",
                b"$2a$05$abcdefghijklmnopqrstuu"
            )
            .unwrap(),
            "$2a$05$abcdefghijklmnopqrstuu5s2v8.iXieOjg/.AySBTTZIIVFJeBui"
        );
        assert_eq!(
            crypt_hash(b"dragon", b"$2y$04$CCCCCCCCCCCCCCCCCCCCC.").unwrap(),
            "$2y$04$CCCCCCCCCCCCCCCCCCCCC.tidtIFf5ZCN.gk6Mobs.YyDMzNhFfFm"
        );
    }

    #[test]
    fn des_crypt_official_vectors() {
        assert_eq!(crypt_hash(b"", b"CC").unwrap(), "CCHYKxYMMLQN2");
        assert_eq!(crypt_hash(b"", b"ab").unwrap(), "abmF1QH4PEr.E");
        assert_eq!(crypt_hash(b" ", b"CC").unwrap(), "CCcePb2UhZY96");
        assert_eq!(crypt_hash(b" ", b"ab").unwrap(), "ab3nfvqkpDCz6");
        assert_eq!(crypt_hash(b"a", b"CC").unwrap(), "CCu3ZS/UCwMaA");
        // Verify 8-byte truncation and full-hash verification
        let h1 = crypt_hash(b"12345678extra", b"ab").unwrap();
        let h2 = crypt_hash(b"12345678", b"ab").unwrap();
        assert_eq!(h1, h2);
        assert_eq!(crypt_hash(b"12345678", h1.as_bytes()).unwrap(), h1);
    }

    #[test]
    fn invalid_salts_rejected() {
        assert_eq!(crypt_hash(b"pw", b""), Err(CryptError::InvalidSalt));
        assert_eq!(crypt_hash(b"pw", b"a"), Err(CryptError::InvalidSalt));
        assert_eq!(crypt_hash(b"pw", b"!!"), Err(CryptError::InvalidSalt));
        assert_eq!(crypt_hash(b"pw", b"$9$foo"), Err(CryptError::InvalidSalt));
        assert_eq!(
            crypt_hash(b"pw", b"$2b$03$CCCCCCCCCCCCCCCCCCCCC."),
            Err(CryptError::InvalidSalt)
        );
        assert_eq!(
            crypt_hash(b"pw", b"$2b$32$CCCCCCCCCCCCCCCCCCCCC."),
            Err(CryptError::InvalidSalt)
        );
        assert_eq!(
            crypt_hash(b"pw", b"$2b$04$short"),
            Err(CryptError::InvalidSalt)
        );
    }
}
