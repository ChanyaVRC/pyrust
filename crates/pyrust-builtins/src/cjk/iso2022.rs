//! The ISO-2022 codecs of `_codecs_iso2022.c`: `iso2022_jp`, `iso2022_jp_1`,
//! `iso2022_jp_2`, `iso2022_jp_2004`, `iso2022_jp_3`, `iso2022_jp_ext` and
//! `iso2022_kr`.
//!
//! State layout (`MultibyteCodec_State.c`): `c[0..4]` are the charsets
//! designated to G0-G3 (`0x80` marks a double-byte set), `c[4]` holds the
//! `F_SHIFTED` / `F_ESCTHROUGHOUT` flags.

use super::jp2004::{emu2000_bmp_invalid, emu2000_emp_invalid, emu2000_plane1_invalid};
use super::maps::{self, DBCINV, MULTIC, jisx0213};
use super::{MBENC_FLUSH, MbErr, State, push_cp};

type Res = std::result::Result<(), MbErr>;

const ESC: u8 = 0x1B;
const SO: u8 = 0x0E;
const SI: u8 = 0x0F;
const LF: u8 = 0x0A;

const MAX_ESCSEQLEN: usize = 16;

const CHARSET_DBCS: u8 = 0x80;
const CHARSET_ISO8859_1: u8 = b'A';
const CHARSET_ASCII: u8 = b'B';
const CHARSET_ISO8859_7: u8 = b'F';
const CHARSET_JISX0201_K: u8 = b'I';
const CHARSET_JISX0201_R: u8 = b'J';
const CHARSET_GB2312: u8 = b'A' | CHARSET_DBCS;
const CHARSET_JISX0208: u8 = b'B' | CHARSET_DBCS;
const CHARSET_KSX1001: u8 = b'C' | CHARSET_DBCS;
const CHARSET_JISX0212: u8 = b'D' | CHARSET_DBCS;
const CHARSET_JISX0213_2000_1: u8 = b'O' | CHARSET_DBCS;
const CHARSET_JISX0213_2: u8 = b'P' | CHARSET_DBCS;
const CHARSET_JISX0213_2004_1: u8 = b'Q' | CHARSET_DBCS;
const CHARSET_JISX0208_O: u8 = b'@' | CHARSET_DBCS;

/// `MAP_UNMAPPABLE`.
const UNMAPPABLE: u16 = 0xFFFF;
/// `MAP_MULTIPLE_AVAIL`.
const MULTIPLE_AVAIL: u16 = 0xFFFE;

const F_SHIFTED: u8 = 0x01;
const F_ESCTHROUGHOUT: u8 = 0x02;

const NO_SHIFT: u8 = 0x01;
const USE_G2: u8 = 0x02;
const USE_JISX0208_EXT: u8 = 0x04;

/// The decoder / encoder pair of a designation (`iso2022_designation`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Ksx1001,
    Jisx0201R,
    Jisx0201K,
    Jisx0208,
    Jisx0212,
    Jisx0213_2000_1,
    Jisx0213_2000_1PairOnly,
    Jisx0213_2000_2,
    Jisx0213_2004_1,
    Jisx0213_2004_1PairOnly,
    Jisx0213_2004_2,
    Gb2312,
    /// `dummy_decoder` / `dummy_encoder` (G2-only sets).
    Dummy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Designation {
    mark: u8,
    plane: u8,
    width: u8,
    set: Set,
}

const fn dsg(mark: u8, plane: u8, width: u8, set: Set) -> Designation {
    Designation {
        mark,
        plane,
        width,
        set,
    }
}

const KSX1001_G0: Designation = dsg(CHARSET_KSX1001, 0, 2, Set::Ksx1001);
const KSX1001_G1: Designation = dsg(CHARSET_KSX1001, 1, 2, Set::Ksx1001);
const JISX0201_R: Designation = dsg(CHARSET_JISX0201_R, 0, 1, Set::Jisx0201R);
const JISX0201_K: Designation = dsg(CHARSET_JISX0201_K, 0, 1, Set::Jisx0201K);
const JISX0208: Designation = dsg(CHARSET_JISX0208, 0, 2, Set::Jisx0208);
const JISX0208_O: Designation = dsg(CHARSET_JISX0208_O, 0, 2, Set::Jisx0208);
const JISX0212: Designation = dsg(CHARSET_JISX0212, 0, 2, Set::Jisx0212);
const JISX0213_2000_1: Designation = dsg(CHARSET_JISX0213_2000_1, 0, 2, Set::Jisx0213_2000_1);
const JISX0213_2000_1_PAIRONLY: Designation =
    dsg(CHARSET_JISX0213_2000_1, 0, 2, Set::Jisx0213_2000_1PairOnly);
const JISX0213_2000_2: Designation = dsg(CHARSET_JISX0213_2, 0, 2, Set::Jisx0213_2000_2);
const JISX0213_2004_1: Designation = dsg(CHARSET_JISX0213_2004_1, 0, 2, Set::Jisx0213_2004_1);
const JISX0213_2004_1_PAIRONLY: Designation =
    dsg(CHARSET_JISX0213_2004_1, 0, 2, Set::Jisx0213_2004_1PairOnly);
const JISX0213_2004_2: Designation = dsg(CHARSET_JISX0213_2, 0, 2, Set::Jisx0213_2004_2);
const GB2312: Designation = dsg(CHARSET_GB2312, 0, 2, Set::Gb2312);
const ISO8859_1: Designation = dsg(CHARSET_ISO8859_1, 2, 1, Set::Dummy);
const ISO8859_7: Designation = dsg(CHARSET_ISO8859_7, 2, 1, Set::Dummy);

/// `iso2022_config`.
#[derive(PartialEq, Eq)]
pub(super) struct Config {
    flags: u8,
    designations: &'static [Designation],
}

pub(super) static KR: Config = Config {
    flags: 0,
    designations: &[KSX1001_G1],
};

pub(super) static JP: Config = Config {
    flags: NO_SHIFT | USE_JISX0208_EXT,
    designations: &[JISX0208, JISX0201_R, JISX0208_O],
};

pub(super) static JP_1: Config = Config {
    flags: NO_SHIFT | USE_JISX0208_EXT,
    designations: &[JISX0208, JISX0212, JISX0201_R, JISX0208_O],
};

pub(super) static JP_2: Config = Config {
    flags: NO_SHIFT | USE_G2 | USE_JISX0208_EXT,
    designations: &[
        JISX0208, JISX0212, KSX1001_G0, GB2312, JISX0201_R, JISX0208_O, ISO8859_1, ISO8859_7,
    ],
};

pub(super) static JP_2004: Config = Config {
    flags: NO_SHIFT | USE_JISX0208_EXT,
    designations: &[
        JISX0213_2004_1_PAIRONLY,
        JISX0208,
        JISX0213_2004_1,
        JISX0213_2004_2,
    ],
};

pub(super) static JP_3: Config = Config {
    flags: NO_SHIFT | USE_JISX0208_EXT,
    designations: &[
        JISX0213_2000_1_PAIRONLY,
        JISX0208,
        JISX0213_2000_1,
        JISX0213_2000_2,
    ],
};

pub(super) static JP_EXT: Config = Config {
    flags: NO_SHIFT | USE_JISX0208_EXT,
    designations: &[JISX0208, JISX0212, JISX0201_R, JISX0201_K, JISX0208_O],
};

// ── Charset access functions ─────────────────────────────────────────────────

/// `jisx0213_encoder`: `length` is 1 (first character), 2 (with the next
/// character of a possible pair) or -1 (flush an unterminated pair start).
fn jisx0213_encoder(data: [u32; 2], length: &mut i32, is2000: bool) -> u16 {
    let t = jisx0213();
    match *length {
        1 => {
            let c = data[0];
            if c >= 0x10000 {
                if c >> 16 == 0x20000 >> 16 {
                    if is2000 && emu2000_emp_invalid(c) {
                        return UNMAPPABLE;
                    } else if let Some(code) = t.emp_enc.get(c & 0xFFFF) {
                        return code;
                    }
                }
                return UNMAPPABLE;
            }
            if is2000 && emu2000_bmp_invalid(c) {
                UNMAPPABLE
            } else if is2000 && c == 0x9B1D {
                0x8000 | 0x7D3B
            } else if let Some(code) = t.bmp_enc.get(c) {
                if code == MULTIC { MULTIPLE_AVAIL } else { code }
            } else if let Some(code) = maps::jisxcommon_enc(c) {
                if code & 0x8000 != 0 { UNMAPPABLE } else { code }
            } else {
                UNMAPPABLE
            }
        }
        2 | -1 => {
            if *length == 2 {
                // Second character of a Unicode pair.
                let code = t.find_pairencmap(data[0] as u16, data[1] as u16);
                if code != DBCINV {
                    return code;
                }
            }
            // Flush an unterminated pair start.
            *length = 1;
            let code = t.find_pairencmap(data[0] as u16, 0);
            if code == DBCINV { UNMAPPABLE } else { code }
        }
        _ => UNMAPPABLE,
    }
}

/// `jisx0213_*_encoder_paironly`.
fn jisx0213_paironly(data: [u32; 2], length: &mut i32, is2000: bool) -> u16 {
    let ilength = *length;
    let coded = jisx0213_encoder(data, length, is2000);
    match ilength {
        1 if coded == MULTIPLE_AVAIL => MULTIPLE_AVAIL,
        2 if *length == 2 => coded,
        _ => UNMAPPABLE,
    }
}

/// `jisx0213_*_1_encoder`: plane 1 codes only.
fn jisx0213_plane1(data: [u32; 2], length: &mut i32, is2000: bool) -> u16 {
    let coded = jisx0213_encoder(data, length, is2000);
    if coded == UNMAPPABLE || coded == MULTIPLE_AVAIL || coded & 0x8000 == 0 {
        coded
    } else {
        UNMAPPABLE
    }
}

/// `jisx0213_*_2_encoder`: plane 2 codes only.
fn jisx0213_plane2(data: [u32; 2], length: &mut i32, is2000: bool) -> u16 {
    let coded = jisx0213_encoder(data, length, is2000);
    if coded == UNMAPPABLE || coded == MULTIPLE_AVAIL {
        coded
    } else if coded & 0x8000 != 0 {
        coded & 0x7FFF
    } else {
        UNMAPPABLE
    }
}

/// The `encoder` of a designation (`data[0] >= 0x80`).
fn encode_with(set: Set, data: [u32; 2], length: &mut i32) -> u16 {
    let c = data[0];
    match set {
        Set::Ksx1001 => {
            if c < 0x10000
                && let Some(code) = maps::ksx1001_enc(c)
            {
                return code;
            }
            UNMAPPABLE
        }
        Set::Jisx0208 => {
            if c < 0x10000 {
                if c == 0xFF3C {
                    // F/W REVERSE SOLIDUS.
                    return 0x2140;
                }
                if let Some(code) = maps::jisxcommon_enc(c)
                    && code & 0x8000 == 0
                {
                    return code;
                }
            }
            UNMAPPABLE
        }
        Set::Jisx0212 => {
            if c < 0x10000
                && let Some(code) = maps::jisxcommon_enc(c)
                && code & 0x8000 != 0
            {
                return code & 0x7FFF;
            }
            UNMAPPABLE
        }
        Set::Jisx0213_2000_1 => jisx0213_plane1(data, length, true),
        Set::Jisx0213_2000_1PairOnly => jisx0213_paironly(data, length, true),
        Set::Jisx0213_2000_2 => jisx0213_plane2(data, length, true),
        Set::Jisx0213_2004_1 => jisx0213_plane1(data, length, false),
        Set::Jisx0213_2004_1PairOnly => jisx0213_paironly(data, length, false),
        Set::Jisx0213_2004_2 => jisx0213_plane2(data, length, false),
        Set::Jisx0201R => {
            if c < 0x80 && c != 0x5C && c != 0x7E {
                c as u16
            } else if c == 0xA5 {
                0x5C
            } else if c == 0x203E {
                0x7E
            } else {
                UNMAPPABLE
            }
        }
        Set::Jisx0201K => {
            if (0xFF61..=0xFF9F).contains(&c) {
                (c - 0xFEC0) as u16 - 0x80
            } else {
                UNMAPPABLE
            }
        }
        Set::Gb2312 => {
            if c < 0x10000
                && let Some(code) = maps::gb2312_enc(c)
            {
                return code;
            }
            UNMAPPABLE
        }
        Set::Dummy => UNMAPPABLE,
    }
}

/// The decoder of `jisx0213_2000_1` / `jisx0213_2004_1`.
fn jisx0213_plane1_decode(d0: u8, d1: u8, is2000: bool) -> u32 {
    let t = jisx0213();
    if is2000 && emu2000_plane1_invalid(d0, d1) {
        u32::from(UNMAPPABLE)
    } else if d0 == 0x21 && d1 == 0x40 {
        // F/W REVERSE SOLIDUS.
        0xFF3C
    } else if let Some(u) = maps::jisx0208_dec(d0, d1) {
        u
    } else if let Some(u) = t.bmp1_dec.cell(d0, d1) {
        u32::from(u)
    } else if let Some(u) = t.emp1_dec.cell(d0, d1) {
        u32::from(u) | 0x20000
    } else if let Some(pair) = t.pair_dec(d0, d1) {
        pair
    } else {
        u32::from(UNMAPPABLE)
    }
}

/// The decoder of the JIS X 0213 plane 2 sets.  (`jisx0213_2000_2_decoder`'s
/// emulation of U+9B1D is overwritten by the table lookups that follow it.)
fn jisx0213_plane2_decode(d0: u8, d1: u8) -> u32 {
    let t = jisx0213();
    if let Some(u) = t.bmp2_dec.cell(d0, d1) {
        u32::from(u)
    } else if let Some(u) = t.emp2_dec.cell(d0, d1) {
        u32::from(u) | 0x20000
    } else {
        u32::from(UNMAPPABLE)
    }
}

/// The `decoder` of a designation over its `width` bytes at `data`.
fn decode_with(set: Set, data: &[u8]) -> u32 {
    let unmappable = u32::from(UNMAPPABLE);
    let d0 = data[0];
    match set {
        Set::Ksx1001 => maps::ksx1001_dec(d0, data[1]).unwrap_or(unmappable),
        Set::Jisx0208 => {
            if d0 == 0x21 && data[1] == 0x40 {
                // F/W REVERSE SOLIDUS.
                0xFF3C
            } else {
                maps::jisx0208_dec(d0, data[1]).unwrap_or(unmappable)
            }
        }
        Set::Jisx0212 => maps::jisx0212_dec(d0, data[1]).unwrap_or(unmappable),
        Set::Jisx0213_2000_1 | Set::Jisx0213_2000_1PairOnly => {
            jisx0213_plane1_decode(d0, data[1], true)
        }
        Set::Jisx0213_2004_1 | Set::Jisx0213_2004_1PairOnly => {
            jisx0213_plane1_decode(d0, data[1], false)
        }
        Set::Jisx0213_2000_2 | Set::Jisx0213_2004_2 => jisx0213_plane2_decode(d0, data[1]),
        Set::Jisx0201R => match d0 {
            0x00..=0x5B | 0x5D..=0x7D | 0x7F => u32::from(d0),
            0x5C => 0xA5,
            0x7E => 0x203E,
            _ => unmappable,
        },
        Set::Jisx0201K => {
            let c = d0 ^ 0x80;
            if (0xA1..=0xDF).contains(&c) {
                0xFEC0 + u32::from(c)
            } else {
                unmappable
            }
        }
        Set::Gb2312 => maps::gb2312_dec(d0, data[1]).unwrap_or(unmappable),
        Set::Dummy => unmappable,
    }
}

// ── Codec ────────────────────────────────────────────────────────────────────

/// `ENCODER_INIT(iso2022)`.
pub(super) fn encode_init(state: &mut State) {
    state[4] = 0;
    state[0] = CHARSET_ASCII;
    state[1] = CHARSET_ASCII;
}

/// `ENCODER_RESET(iso2022)`.
pub(super) fn encode_reset(state: &mut State, out: &mut Vec<u8>) {
    if state[4] & F_SHIFTED != 0 {
        out.push(SI);
        state[4] &= !F_SHIFTED;
    }
    if state[0] != CHARSET_ASCII {
        out.extend_from_slice(&[ESC, b'(', b'B']);
        state[0] = CHARSET_ASCII;
    }
}

/// `ENCODER(iso2022)`.
pub(super) fn encode(
    cfg: &Config,
    state: &mut State,
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    flags: u8,
) -> Res {
    while *inpos < input.len() {
        let c = input[*inpos];
        if c < 0x80 {
            if state[0] != CHARSET_ASCII {
                out.extend_from_slice(&[ESC, b'(', b'B']);
                state[0] = CHARSET_ASCII;
            }
            if state[4] & F_SHIFTED != 0 {
                out.push(SI);
                state[4] &= !F_SHIFTED;
            }
            out.push(c as u8);
            *inpos += 1;
            continue;
        }

        let mut insize = 1;
        let mut found = None;
        for dsg in cfg.designations {
            let mut buf = [c, 0];
            let mut length = 1;
            let mut encoded = encode_with(dsg.set, buf, &mut length);
            if encoded == MULTIPLE_AVAIL {
                // This won't work for a pair of non-BMP characters.
                if input.len() - *inpos < 2 {
                    if flags & MBENC_FLUSH == 0 {
                        return Err(MbErr::TooFew);
                    }
                    length = -1;
                } else {
                    buf[1] = input[*inpos + 1];
                    length = 2;
                }
                encoded = encode_with(dsg.set, buf, &mut length);
                if encoded != UNMAPPABLE {
                    insize = length.max(1) as usize;
                    found = Some((dsg, encoded));
                    break;
                }
            } else if encoded != UNMAPPABLE {
                found = Some((dsg, encoded));
                break;
            }
        }
        let Some((dsg, encoded)) = found else {
            return Err(MbErr::Illegal(1));
        };

        match dsg.plane {
            0 => {
                if state[4] & F_SHIFTED != 0 {
                    out.push(SI);
                    state[4] &= !F_SHIFTED;
                }
                if state[0] != dsg.mark {
                    let mark = dsg.mark & 0x7F;
                    if dsg.width == 1 {
                        out.extend_from_slice(&[ESC, b'(', mark]);
                    } else if dsg.mark == CHARSET_JISX0208 {
                        out.extend_from_slice(&[ESC, b'$', mark]);
                    } else {
                        out.extend_from_slice(&[ESC, b'$', b'(', mark]);
                    }
                    state[0] = dsg.mark;
                }
            }
            1 => {
                if state[1] != dsg.mark {
                    let mark = dsg.mark & 0x7F;
                    if dsg.width == 1 {
                        out.extend_from_slice(&[ESC, b')', mark]);
                    } else {
                        out.extend_from_slice(&[ESC, b'$', b')', mark]);
                    }
                    state[1] = dsg.mark;
                }
                if state[4] & F_SHIFTED == 0 {
                    out.push(SO);
                    state[4] |= F_SHIFTED;
                }
            }
            // G2 and G3 are not supported for encoding.
            _ => return Err(MbErr::Internal),
        }

        if dsg.width == 1 {
            out.push(encoded as u8);
        } else {
            out.extend_from_slice(&[(encoded >> 8) as u8, (encoded & 0xFF) as u8]);
        }
        *inpos += insize;
    }
    Ok(())
}

/// `DECODER_INIT(iso2022)`.
pub(super) fn decode_init(state: &mut State) {
    state[4] = 0;
    state[0] = CHARSET_ASCII;
    state[1] = CHARSET_ASCII;
    state[2] = CHARSET_ASCII;
}

/// `DECODER_RESET(iso2022)`.
pub(super) fn decode_reset(state: &mut State) {
    state[0] = CHARSET_ASCII;
    state[4] &= !F_SHIFTED;
}

fn is_escend(c: u8) -> bool {
    c.is_ascii_uppercase() || c == b'@'
}

fn is_iso2022esc(c2: u8) -> bool {
    matches!(c2, b'(' | b')' | b'$' | b'.' | b'&')
}

/// `iso2022processesc`: apply the designation escape at the start of `rest`.
fn process_esc(cfg: &Config, state: &mut State, rest: &[u8], inpos: &mut usize) -> Res {
    let inleft = rest.len();
    let mut esclen = 0;
    let mut i = 1;
    while i < MAX_ESCSEQLEN {
        if i >= inleft {
            return Err(MbErr::TooFew);
        }
        if is_escend(rest[i]) {
            esclen = i + 1;
            break;
        } else if cfg.flags & USE_JISX0208_EXT != 0
            && i + 1 < inleft
            && rest[i] == b'&'
            && rest[i + 1] == b'@'
        {
            i += 2;
        }
        i += 1;
    }

    let (charset, designation) = match esclen {
        // Unterminated escape sequence.
        0 => return Err(MbErr::Illegal(1)),
        3 => {
            if rest[1] == b'$' {
                (rest[2] | CHARSET_DBCS, 0)
            } else {
                let designation = match rest[1] {
                    b'(' => 0,
                    b')' => 1,
                    b'.' if cfg.flags & USE_G2 != 0 => 2,
                    _ => return Err(MbErr::Illegal(3)),
                };
                (rest[2], designation)
            }
        }
        4 => {
            if rest[1] != b'$' {
                return Err(MbErr::Illegal(4));
            }
            let designation = match rest[2] {
                b'(' => 0,
                b')' => 1,
                _ => return Err(MbErr::Illegal(4)),
            };
            (rest[3] | CHARSET_DBCS, designation)
        }
        // Designation with prefix.
        6 => {
            if cfg.flags & USE_JISX0208_EXT != 0
                && rest[3] == ESC
                && rest[4] == b'$'
                && rest[5] == b'B'
            {
                (b'B' | CHARSET_DBCS, 0)
            } else {
                return Err(MbErr::Illegal(6));
            }
        }
        n => return Err(MbErr::Illegal(n)),
    };

    // Raise an error when the charset is not designated for this encoding.
    if charset != CHARSET_ASCII && !cfg.designations.iter().any(|d| d.mark == charset) {
        return Err(MbErr::Illegal(esclen));
    }
    state[designation] = charset;
    *inpos += esclen;
    Ok(())
}

/// `ISO8859_7_DECODE`.
fn iso8859_7_decode(c: u8) -> Option<u32> {
    let c32 = u32::from(c);
    if c < 0xA0 || (c < 0xC0 && 0x288F_3BC9u32 & (1 << (c - 0xA0)) != 0) {
        Some(c32)
    } else if (0xB4..=0xFE).contains(&c) && (c >= 0xD4 || 0xBFFF_FD77u32 & (1 << (c - 0xB4)) != 0) {
        Some(0x02D0 + c32)
    } else {
        match c {
            0xA1 => Some(0x2018),
            0xA2 => Some(0x2019),
            0xAF => Some(0x2015),
            _ => None,
        }
    }
}

/// `iso2022processg2`: the single shift `ESC N <c>` (at least 3 bytes).
fn process_g2(state: &State, rest: &[u8], inpos: &mut usize, out: &mut String) -> Res {
    let c3 = rest[2];
    match state[2] {
        CHARSET_ISO8859_1 => {
            if c3 >= 0x80 {
                return Err(MbErr::Illegal(3));
            }
            push_cp(out, u32::from(c3) + 0x80);
        }
        CHARSET_ISO8859_7 => match iso8859_7_decode(c3 ^ 0x80) {
            Some(u) => push_cp(out, u),
            None => return Err(MbErr::Illegal(3)),
        },
        CHARSET_ASCII => {
            if c3 & 0x80 != 0 {
                return Err(MbErr::Illegal(3));
            }
            out.push(char::from(c3));
        }
        _ => return Err(MbErr::Internal),
    }
    *inpos += 3;
    Ok(())
}

/// `DECODER(iso2022)`.
pub(super) fn decode(
    cfg: &Config,
    state: &mut State,
    input: &[u8],
    inpos: &mut usize,
    out: &mut String,
) -> Res {
    let no_shift = cfg.flags & NO_SHIFT != 0;
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];

        if state[4] & F_ESCTHROUGHOUT != 0 {
            // ESC throughout mode: for non-iso2022 escape sequences.
            push_cp(out, u32::from(c)); // assume as ISO-8859-1
            *inpos += 1;
            if is_escend(c) {
                state[4] &= !F_ESCTHROUGHOUT;
            }
            continue;
        }

        match c {
            ESC => {
                if rest.len() < 2 {
                    return Err(MbErr::TooFew);
                }
                if is_iso2022esc(rest[1]) {
                    process_esc(cfg, state, rest, inpos)?;
                } else if cfg.flags & USE_G2 != 0 && rest[1] == b'N' {
                    // SS2
                    if rest.len() < 3 {
                        return Err(MbErr::TooFew);
                    }
                    process_g2(state, rest, inpos, out)?;
                } else {
                    out.push(char::from(ESC));
                    state[4] |= F_ESCTHROUGHOUT;
                    *inpos += 1;
                }
            }
            SI if !no_shift => {
                state[4] &= !F_SHIFTED;
                *inpos += 1;
            }
            SO if !no_shift => {
                state[4] |= F_SHIFTED;
                *inpos += 1;
            }
            LF => {
                state[4] &= !F_SHIFTED;
                out.push('\n');
                *inpos += 1;
            }
            // C0 controls (and SI / SO with NO_SHIFT) bypass the charsets.
            0x00..=0x1F => {
                out.push(char::from(c));
                *inpos += 1;
            }
            0x80..=0xFF => return Err(MbErr::Illegal(1)),
            _ => {
                let charset = if state[4] & F_SHIFTED != 0 {
                    state[1]
                } else {
                    state[0]
                };
                if charset == CHARSET_ASCII {
                    out.push(char::from(c));
                    *inpos += 1;
                    continue;
                }
                // CPython walks off the designation table here (only a forged
                // decoder state can name an undesignated charset).
                let Some(dsg) = cfg.designations.iter().find(|d| d.mark == charset) else {
                    return Err(MbErr::Internal);
                };
                let width = usize::from(dsg.width);
                if rest.len() < width {
                    return Err(MbErr::TooFew);
                }
                let decoded = decode_with(dsg.set, rest);
                if decoded == u32::from(UNMAPPABLE) {
                    return Err(MbErr::Illegal(width));
                }
                if decoded < 0x30000 {
                    push_cp(out, decoded);
                } else {
                    // JIS X 0213 pairs.
                    push_cp(out, decoded >> 16);
                    push_cp(out, decoded & 0xFFFF);
                }
                *inpos += width;
            }
        }
    }
    Ok(())
}
