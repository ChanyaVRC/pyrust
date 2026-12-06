//! `big5hkscs` (`_codecs_hk.c`), `johab` (`_codecs_kr.c`) and `hz`
//! (`_codecs_cn.c`).

use super::maps::{self, MULTIC, hkscs};
use super::{MBENC_FLUSH, MbErr, State, push_cp};

type Res = std::result::Result<(), MbErr>;

// ── BIG5HKSCS ────────────────────────────────────────────────────────────────

/// `big5hkscs_pairenc_table`: `U+00CA` / `U+00EA` followed by `U+0304` /
/// `U+030C`.
const BIG5HKSCS_PAIRENC: [u16; 4] = [0x8862, 0x8864, 0x88A3, 0x88A5];

/// `ENCODER(big5hkscs)`.
pub(super) fn big5hkscs_encode(
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    flags: u8,
) -> Res {
    let h = hkscs();
    while *inpos < input.len() {
        let c = input[*inpos];
        if c < 0x80 {
            out.push(c as u8);
            *inpos += 1;
            continue;
        }
        let mut insize = 1;
        let code: u16;
        if c < 0x10000 {
            if let Some(v) = h.bmp_enc.get(c) {
                if v == MULTIC {
                    let have2 = input.len() - *inpos >= 2;
                    let c2 = if have2 { input[*inpos + 1] } else { 0 };
                    if have2 && (c & 0xFFDF) == 0x00CA && (c2 & 0xFFF7) == 0x0304 {
                        code = BIG5HKSCS_PAIRENC[(((c >> 4) | (c2 >> 3)) & 3) as usize];
                        insize = 2;
                    } else if !have2 && flags & MBENC_FLUSH == 0 {
                        return Err(MbErr::TooFew);
                    } else if c == 0xCA {
                        code = 0x8866;
                    } else {
                        code = 0x88A7;
                    }
                } else {
                    code = v;
                }
            } else if let Some(v) = maps::big5_enc(c) {
                code = v;
            } else {
                return Err(MbErr::Illegal(1));
            }
        } else if c < 0x20000 {
            return Err(MbErr::Illegal(insize));
        } else if c < 0x30000 {
            match h.nonbmp_enc.get(c & 0xFFFF) {
                Some(v) => code = v,
                None => return Err(MbErr::Illegal(insize)),
            }
        } else {
            return Err(MbErr::Illegal(insize));
        }
        out.extend_from_slice(&[(code >> 8) as u8, (code & 0xFF) as u8]);
        *inpos += insize;
    }
    Ok(())
}

/// `DECODER(big5hkscs)`.
pub(super) fn big5hkscs_decode(input: &[u8], inpos: &mut usize, out: &mut String) -> Res {
    let h = hkscs();
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];
        if c < 0x80 {
            out.push(char::from(c));
            *inpos += 1;
            continue;
        }
        if rest.len() < 2 {
            return Err(MbErr::TooFew);
        }
        let c2 = rest[1];
        if (!(0xC6..=0xC8).contains(&c) || (c < 0xC7 && c2 < 0xA1))
            && let Some(u) = maps::big5_dec(c, c2)
        {
            push_cp(out, u);
            *inpos += 2;
            continue;
        }
        // `big5hkscs_decmap`, split by its `phint` bitmaps into BMP and
        // plane 2 characters.
        if let Some(u) = h.dec_bmp.cell(c, c2) {
            push_cp(out, u32::from(u));
        } else if let Some(u) = h.dec_emp.cell(c, c2) {
            push_cp(out, u32::from(u) | 0x20000);
        } else {
            let (first, second) = match u16::from(c) << 8 | u16::from(c2) {
                0x8862 => (0x00CA, 0x0304),
                0x8864 => (0x00CA, 0x030C),
                0x88A3 => (0x00EA, 0x0304),
                0x88A5 => (0x00EA, 0x030C),
                _ => return Err(MbErr::Illegal(1)),
            };
            push_cp(out, first);
            push_cp(out, second);
        }
        *inpos += 2;
    }
    Ok(())
}

// ── JOHAB ────────────────────────────────────────────────────────────────────

const U2JOHABIDX_CHOSEONG: [u16; 19] = [
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11,
    0x12, 0x13, 0x14,
];
const U2JOHABIDX_JUNGSEONG: [u16; 21] = [
    0x03, 0x04, 0x05, 0x06, 0x07, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x12, 0x13, 0x14, 0x15, 0x16,
    0x17, 0x1a, 0x1b, 0x1c, 0x1d,
];
const U2JOHABIDX_JONGSEONG: [u16; 28] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
    0x11, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
];
const U2JOHABJAMO: [u16; 51] = [
    0x8841, 0x8c41, 0x8444, 0x9041, 0x8446, 0x8447, 0x9441, 0x9841, 0x9c41, 0x844a, 0x844b, 0x844c,
    0x844d, 0x844e, 0x844f, 0x8450, 0xa041, 0xa441, 0xa841, 0x8454, 0xac41, 0xb041, 0xb441, 0xb841,
    0xbc41, 0xc041, 0xc441, 0xc841, 0xcc41, 0xd041, 0x8461, 0x8481, 0x84a1, 0x84c1, 0x84e1, 0x8541,
    0x8561, 0x8581, 0x85a1, 0x85c1, 0x85e1, 0x8641, 0x8661, 0x8681, 0x86a1, 0x86c1, 0x86e1, 0x8741,
    0x8761, 0x8781, 0x87a1,
];

/// `ENCODER(johab)`.
pub(super) fn johab_encode(input: &[u32], inpos: &mut usize, out: &mut Vec<u8>) -> Res {
    while *inpos < input.len() {
        let c = input[*inpos];
        if c < 0x80 {
            out.push(c as u8);
            *inpos += 1;
            continue;
        }
        if c > 0xFFFF {
            return Err(MbErr::Illegal(1));
        }
        let code = if (0xAC00..=0xD7A3).contains(&c) {
            let c = (c - 0xAC00) as usize;
            0x8000
                | (U2JOHABIDX_CHOSEONG[c / 588] << 10)
                | (U2JOHABIDX_JUNGSEONG[(c / 28) % 21] << 5)
                | U2JOHABIDX_JONGSEONG[c % 28]
        } else if (0x3131..=0x3163).contains(&c) {
            U2JOHABJAMO[(c - 0x3131) as usize]
        } else if let Some(code) = maps::ksx1001_enc(c) {
            let (c1, c2) = ((code >> 8) as u8, (code & 0xFF) as u8);
            if ((0x21..=0x2C).contains(&c1) || (0x4A..=0x7D).contains(&c1))
                && (0x21..=0x7E).contains(&c2)
            {
                let t1: u16 = if c1 < 0x4A {
                    u16::from(c1) - 0x21 + 0x1B2
                } else {
                    u16::from(c1) - 0x21 + 0x197
                };
                let t2 = (if t1 & 1 != 0 { 0x5E } else { 0 }) + (c2 - 0x21);
                out.push((t1 >> 1) as u8);
                out.push(if t2 < 0x4E {
                    t2 + 0x31
                } else {
                    t2.wrapping_add(0x43)
                });
                *inpos += 1;
                continue;
            }
            return Err(MbErr::Illegal(1));
        } else {
            return Err(MbErr::Illegal(1));
        };
        out.extend_from_slice(&[(code >> 8) as u8, (code & 0xFF) as u8]);
        *inpos += 1;
    }
    Ok(())
}

const FILL: u8 = 0xFD;
const NONE: u8 = 0xFF;

const JOHABIDX_CHOSEONG: [u8; 32] = [
    NONE, FILL, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
    0x0e, 0x0f, 0x10, 0x11, 0x12, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE,
];
const JOHABIDX_JUNGSEONG: [u8; 32] = [
    NONE, NONE, FILL, 0x00, 0x01, 0x02, 0x03, 0x04, NONE, NONE, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a,
    NONE, NONE, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, NONE, NONE, 0x11, 0x12, 0x13, 0x14, NONE, NONE,
];
const JOHABIDX_JONGSEONG: [u8; 32] = [
    NONE, FILL, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x0f, 0x10, NONE, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, NONE, NONE,
];
const JOHABJAMO_CHOSEONG: [u8; 32] = [
    NONE, FILL, 0x31, 0x32, 0x34, 0x37, 0x38, 0x39, 0x41, 0x42, 0x43, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x4b, 0x4c, 0x4d, 0x4e, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE, NONE,
];
const JOHABJAMO_JUNGSEONG: [u8; 32] = [
    NONE, NONE, FILL, 0x4f, 0x50, 0x51, 0x52, 0x53, NONE, NONE, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
    NONE, NONE, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, NONE, NONE, 0x60, 0x61, 0x62, 0x63, NONE, NONE,
];
const JOHABJAMO_JONGSEONG: [u8; 32] = [
    NONE, FILL, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f,
    0x40, 0x41, NONE, 0x42, 0x44, 0x45, 0x46, 0x47, 0x48, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, NONE, NONE,
];

/// `DECODER(johab)`.
pub(super) fn johab_decode(input: &[u8], inpos: &mut usize, out: &mut String) -> Res {
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];
        if c < 0x80 {
            out.push(char::from(c));
            *inpos += 1;
            continue;
        }
        if rest.len() < 2 {
            return Err(MbErr::TooFew);
        }
        let c2 = rest[1];

        if c < 0xD8 {
            // Johab hangul.
            let c_cho = usize::from((c >> 2) & 0x1F);
            let c_jung = ((u32::from(c) << 3 | u32::from(c2) >> 5) & 0x1F) as usize;
            let c_jong = usize::from(c2 & 0x1F);
            let i_cho = JOHABIDX_CHOSEONG[c_cho];
            let i_jung = JOHABIDX_JUNGSEONG[c_jung];
            let i_jong = JOHABIDX_JONGSEONG[c_jong];
            if i_cho == NONE || i_jung == NONE || i_jong == NONE {
                return Err(MbErr::Illegal(1));
            }
            // U+1100 hangul jamo are not used yet.
            let decoded = if i_cho == FILL {
                if i_jung == FILL {
                    if i_jong == FILL {
                        0x3000
                    } else {
                        0x3100 | u32::from(JOHABJAMO_JONGSEONG[c_jong])
                    }
                } else if i_jong == FILL {
                    0x3100 | u32::from(JOHABJAMO_JUNGSEONG[c_jung])
                } else {
                    return Err(MbErr::Illegal(1));
                }
            } else if i_jung == FILL {
                if i_jong == FILL {
                    0x3100 | u32::from(JOHABJAMO_CHOSEONG[c_cho])
                } else {
                    return Err(MbErr::Illegal(1));
                }
            } else {
                0xAC00
                    + u32::from(i_cho) * 588
                    + u32::from(i_jung) * 28
                    + if i_jong == FILL { 0 } else { u32::from(i_jong) }
            };
            push_cp(out, decoded);
            *inpos += 2;
        } else {
            // KS X 1001 except hangul jamos and syllables.
            if c == 0xDF
                || c > 0xF9
                || c2 < 0x31
                || (0x80..0x91).contains(&c2)
                || (c2 & 0x7F) == 0x7F
                || (c == 0xDA && (0xA1..=0xD3).contains(&c2))
            {
                return Err(MbErr::Illegal(1));
            }
            let t1 = (if c < 0xE0 {
                2 * (i32::from(c) - 0xD9)
            } else {
                2 * i32::from(c) - 0x197
            }) as u8;
            let t2 = if c2 < 0x91 { c2 - 0x31 } else { c2 - 0x43 };
            let t1 = t1.wrapping_add(u8::from(t2 >= 0x5E)).wrapping_add(0x21);
            let t2 = (if t2 < 0x5E { t2 } else { t2 - 0x5E }) + 0x21;
            match maps::ksx1001_dec(t1, t2) {
                Some(u) => push_cp(out, u),
                None => return Err(MbErr::Illegal(1)),
            }
            *inpos += 2;
        }
    }
    Ok(())
}

// ── HZ ───────────────────────────────────────────────────────────────────────

/// `CN_STATE_OFFSET`: `state.c[0]` is 1 in GB mode.
const CN_STATE: usize = 0;

/// `ENCODER_INIT(hz)`.
pub(super) fn hz_encode_init(state: &mut State) {
    state[CN_STATE] = 0;
}

/// `REQUIRE_OUTBUF(n)` against CPython's output buffer end `cap`.
fn require_outbuf(out: &[u8], n: usize, cap: usize) -> Res {
    if out.len() + n > cap {
        Err(MbErr::TooSmall)
    } else {
        Ok(())
    }
}

/// `ENCODER_RESET(hz)`.
pub(super) fn hz_encode_reset(state: &mut State, out: &mut Vec<u8>, cap: usize) -> Res {
    if state[CN_STATE] != 0 {
        require_outbuf(out, 2, cap)?;
        out.extend_from_slice(b"~}");
        state[CN_STATE] = 0;
    }
    Ok(())
}

/// `ENCODER(hz)`.  Every write checks CPython's output buffer end `cap`:
/// the `~` escape is written after the character was consumed, so when its
/// second `~` does not fit, `MBERR_TOOSMALL` makes CPython lose it (the
/// driver retries after the `~` and never writes it).
pub(super) fn hz_encode(
    state: &mut State,
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    cap: usize,
) -> Res {
    while *inpos < input.len() {
        let c = input[*inpos];
        if c < 0x80 {
            if state[CN_STATE] != 0 {
                require_outbuf(out, 2, cap)?;
                out.extend_from_slice(b"~}");
                state[CN_STATE] = 0;
            }
            require_outbuf(out, 1, cap)?;
            out.push(c as u8);
            *inpos += 1;
            if c == u32::from(b'~') {
                require_outbuf(out, 1, cap)?;
                out.push(b'~');
            }
            continue;
        }
        if c > 0xFFFF {
            return Err(MbErr::Illegal(1));
        }
        // `gbcommon` codes with the MSB set are GBK, which HZ lacks.
        let Some(code) = maps::gb2312_enc(c) else {
            return Err(MbErr::Illegal(1));
        };
        if state[CN_STATE] == 0 {
            require_outbuf(out, 4, cap)?;
            out.extend_from_slice(&[b'~', b'{', (code >> 8) as u8, (code & 0xFF) as u8]);
            state[CN_STATE] = 1;
        } else {
            require_outbuf(out, 2, cap)?;
            out.extend_from_slice(&[(code >> 8) as u8, (code & 0xFF) as u8]);
        }
        *inpos += 1;
    }
    Ok(())
}

/// `DECODER_INIT(hz)`.
pub(super) fn hz_decode_init(state: &mut State) {
    state[CN_STATE] = 0;
}

/// `DECODER_RESET(hz)`.
pub(super) fn hz_decode_reset(state: &mut State) {
    state[CN_STATE] = 0;
}

/// `DECODER(hz)`.
pub(super) fn hz_decode(
    state: &mut State,
    input: &[u8],
    inpos: &mut usize,
    out: &mut String,
) -> Res {
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];
        if c == b'~' {
            if rest.len() < 2 {
                return Err(MbErr::TooFew);
            }
            let mode = state[CN_STATE];
            match rest[1] {
                b'~' if mode == 0 => out.push('~'),
                // Set GB.
                b'{' if mode == 0 => state[CN_STATE] = 1,
                // Line continuation.
                b'\n' if mode == 0 => {}
                // Set ASCII.
                b'}' if mode == 1 => state[CN_STATE] = 0,
                _ => return Err(MbErr::Illegal(1)),
            }
            *inpos += 2;
            continue;
        }
        if c & 0x80 != 0 {
            return Err(MbErr::Illegal(1));
        }
        if state[CN_STATE] == 0 {
            // ASCII mode.
            out.push(char::from(c));
            *inpos += 1;
        } else {
            // GB mode.
            if rest.len() < 2 {
                return Err(MbErr::TooFew);
            }
            match maps::gb2312_dec(c, rest[1]) {
                Some(u) => push_cp(out, u),
                None => return Err(MbErr::Illegal(1)),
            }
            *inpos += 2;
        }
    }
    Ok(())
}
