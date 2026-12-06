//! `shift_jis_2004` / `shift_jisx0213` and `euc_jis_2004` / `euc_jisx0213`
//! (`_codecs_jp.c`), and the JIS X 0213:2000 emulation of
//! `emu_jisx0213_2000.h` they share with `_codecs_iso2022.c`.
//!
//! The `*x0213` variants are the same C functions run with `config == 2000`.

use super::maps::{self, DBCINV, MULTIC, jisx0213};
use super::{MBENC_FLUSH, MbErr, push_cp};

/// `EMPBASE`: JIS X 0213 non-BMP characters all live in plane 2.
const EMPBASE: u32 = 0x20000;
/// `NOCHAR`.
const NOCHAR: u16 = 0xFFFF;

type Res = std::result::Result<(), MbErr>;

/// `EMULATE_JISX0213_2000_ENCODE_BMP`: characters JIS X 0213:2000 lacks.
pub(super) fn emu2000_bmp_invalid(c: u32) -> bool {
    matches!(
        c,
        0x9B1C | 0x4FF1 | 0x525D | 0x541E | 0x5653 | 0x59F8 | 0x5C5B | 0x5E77 | 0x7626 | 0x7E6B
    )
}

/// `EMULATE_JISX0213_2000_ENCODE_EMP`.
pub(super) fn emu2000_emp_invalid(c: u32) -> bool {
    c == 0x20B9F
}

/// `EMULATE_JISX0213_2000_DECODE_PLANE1`: plane 1 cells JIS X 0213:2000 lacks.
pub(super) fn emu2000_plane1_invalid(c1: u8, c2: u8) -> bool {
    matches!(
        (c1, c2),
        (0x2E, 0x21)
            | (0x2F, 0x7E)
            | (0x4F, 0x54)
            | (0x4F, 0x7E)
            | (0x74, 0x27)
            | (0x7E, 0x7A)
            | (0x7E, 0x7B)
            | (0x7E, 0x7C)
            | (0x7E, 0x7D)
            | (0x7E, 0x7E)
    )
}

/// The `code == MULTIC` branch of the `_codecs_jp` encoders: the JIS X 0213
/// code of `c` alone or combined with the next character.  Returns the code and
/// the number of characters it covers.
fn multic_code(
    c: u32,
    input: &[u32],
    inpos: usize,
    flags: u8,
) -> std::result::Result<(u16, usize), MbErr> {
    let t = jisx0213();
    if input.len() - inpos < 2 {
        if flags & MBENC_FLUSH == 0 {
            return Err(MbErr::TooFew);
        }
        let code = t.find_pairencmap(c as u16, 0);
        if code == DBCINV {
            return Err(MbErr::Illegal(1));
        }
        return Ok((code, 1));
    }
    let code = t.find_pairencmap(c as u16, input[inpos + 1] as u16);
    if code != DBCINV {
        return Ok((code, 2));
    }
    let code = t.find_pairencmap(c as u16, 0);
    if code == DBCINV {
        return Err(MbErr::Illegal(1));
    }
    Ok((code, 1))
}

/// `ENCODER(euc_jis_2004)`.
pub(super) fn euc_jis_2004_encode(
    is2000: bool,
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    flags: u8,
) -> Res {
    let t = jisx0213();
    while *inpos < input.len() {
        let c = input[*inpos];
        if c < 0x80 {
            out.push(c as u8);
            *inpos += 1;
            continue;
        }
        let mut insize = 1;
        let code: u16;
        if c <= 0xFFFF {
            if is2000 && emu2000_bmp_invalid(c) {
                return Err(MbErr::Illegal(1));
            } else if is2000 && c == 0x9B1D {
                code = 0x8000 | 0x7D3B;
            } else if let Some(v) = t.bmp_enc.get(c) {
                if v == MULTIC {
                    let (pair, n) = multic_code(c, input, *inpos, flags)?;
                    code = pair;
                    insize = n;
                } else {
                    code = v;
                }
            } else if let Some(v) = maps::jisxcommon_enc(c) {
                code = v;
            } else if (0xFF61..=0xFF9F).contains(&c) {
                // JIS X 0201 half-width katakana.
                out.extend_from_slice(&[0x8E, (c - 0xFEC0) as u8]);
                *inpos += 1;
                continue;
            } else if c == 0xFF3C {
                // F/W REVERSE SOLIDUS.
                code = 0x2140;
            } else if c == 0xFF5E {
                // F/W TILDE.
                code = 0x2232;
            } else {
                return Err(MbErr::Illegal(1));
            }
        } else if c >> 16 == EMPBASE >> 16 {
            if is2000 && emu2000_emp_invalid(c) {
                return Err(MbErr::Illegal(1));
            }
            match t.emp_enc.get(c & 0xFFFF) {
                Some(v) => code = v,
                None => return Err(MbErr::Illegal(insize)),
            }
        } else {
            return Err(MbErr::Illegal(insize));
        }

        if code & 0x8000 != 0 {
            // Codeset 2.
            out.extend_from_slice(&[0x8F, (code >> 8) as u8, (code & 0xFF) as u8 | 0x80]);
        } else {
            // Codeset 1.
            out.extend_from_slice(&[(code >> 8) as u8 | 0x80, (code & 0xFF) as u8 | 0x80]);
        }
        *inpos += insize;
    }
    Ok(())
}

/// `DECODER(euc_jis_2004)`.
pub(super) fn euc_jis_2004_decode(
    is2000: bool,
    input: &[u8],
    inpos: &mut usize,
    out: &mut String,
) -> Res {
    let t = jisx0213();
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];
        if c < 0x80 {
            out.push(char::from(c));
            *inpos += 1;
            continue;
        }
        if c == 0x8E {
            // JIS X 0201 half-width katakana.
            if rest.len() < 2 {
                return Err(MbErr::TooFew);
            }
            let c2 = rest[1];
            if !(0xA1..=0xDF).contains(&c2) {
                return Err(MbErr::Illegal(1));
            }
            push_cp(out, 0xFEC0 + u32::from(c2));
            *inpos += 2;
        } else if c == 0x8F {
            if rest.len() < 3 {
                return Err(MbErr::TooFew);
            }
            let (c2, c3) = (rest[1] ^ 0x80, rest[2] ^ 0x80);
            // JIS X 0213 plane 2 or JIS X 0212.
            if is2000 && c2 == 0x7D && c3 == 0x3B {
                push_cp(out, 0x9B1D);
            } else if let Some(u) = t.bmp2_dec.cell(c2, c3) {
                push_cp(out, u32::from(u));
            } else if let Some(u) = t.emp2_dec.cell(c2, c3) {
                push_cp(out, EMPBASE | u32::from(u));
            } else if let Some(u) = maps::jisx0212_dec(c2, c3) {
                push_cp(out, u);
            } else {
                return Err(MbErr::Illegal(1));
            }
            *inpos += 3;
        } else {
            if rest.len() < 2 {
                return Err(MbErr::TooFew);
            }
            let (c, c2) = (c ^ 0x80, rest[1] ^ 0x80);
            // JIS X 0213 plane 1.
            if is2000 && emu2000_plane1_invalid(c, c2) {
                return Err(MbErr::Illegal(2));
            } else if c == 0x21 && c2 == 0x40 {
                push_cp(out, 0xFF3C);
            } else if c == 0x22 && c2 == 0x32 {
                push_cp(out, 0xFF5E);
            } else if let Some(u) = maps::jisx0208_dec(c, c2) {
                push_cp(out, u);
            } else if let Some(u) = t.bmp1_dec.cell(c, c2) {
                push_cp(out, u32::from(u));
            } else if let Some(u) = t.emp1_dec.cell(c, c2) {
                push_cp(out, EMPBASE | u32::from(u));
            } else if let Some(pair) = t.pair_dec(c, c2) {
                push_cp(out, pair >> 16);
                push_cp(out, pair & 0xFFFF);
            } else {
                return Err(MbErr::Illegal(1));
            }
            *inpos += 2;
        }
    }
    Ok(())
}

/// `ENCODER(shift_jis_2004)`.
pub(super) fn shift_jis_2004_encode(
    is2000: bool,
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    flags: u8,
) -> Res {
    let t = jisx0213();
    while *inpos < input.len() {
        let c = input[*inpos];
        // JISX0201_ENCODE
        let mut code = if c < 0x80 && c != 0x5C && c != 0x7E {
            c as u16
        } else if c == 0xA5 {
            0x5C
        } else if c == 0x203E {
            0x7E
        } else if (0xFF61..=0xFF9F).contains(&c) {
            (c - 0xFEC0) as u16
        } else {
            NOCHAR
        };
        if code < 0x80 || (0xA1..=0xDF).contains(&code) {
            out.push(code as u8);
            *inpos += 1;
            continue;
        }

        let mut insize = 1;
        if code == NOCHAR {
            if c <= 0xFFFF {
                if is2000 && emu2000_bmp_invalid(c) {
                    return Err(MbErr::Illegal(1));
                } else if is2000 && c == 0x9B1D {
                    code = 0x8000 | 0x7D3B;
                } else if let Some(v) = t.bmp_enc.get(c) {
                    if v == MULTIC {
                        let (pair, n) = multic_code(c, input, *inpos, flags)?;
                        code = pair;
                        insize = n;
                    } else {
                        code = v;
                    }
                } else if let Some(v) = maps::jisxcommon_enc(c) {
                    // Abandon JIS X 0212 codes.
                    if v & 0x8000 != 0 {
                        return Err(MbErr::Illegal(1));
                    }
                    code = v;
                } else {
                    return Err(MbErr::Illegal(1));
                }
            } else if c >> 16 == EMPBASE >> 16 {
                if is2000 && emu2000_emp_invalid(c) {
                    return Err(MbErr::Illegal(1));
                }
                match t.emp_enc.get(c & 0xFFFF) {
                    Some(v) => code = v,
                    None => return Err(MbErr::Illegal(insize)),
                }
            } else {
                return Err(MbErr::Illegal(insize));
            }
        }

        let mut c1 = i32::from(code >> 8);
        let mut c2 = i32::from(code & 0xFF) - 0x21;
        if c1 & 0x80 != 0 {
            // Plane 2.
            if c1 >= 0xEE {
                c1 -= 0x87;
            } else if c1 >= 0xAC || c1 == 0xA8 {
                c1 -= 0x49;
            } else {
                c1 -= 0x43;
            }
        } else {
            // Plane 1.
            c1 -= 0x21;
        }
        if c1 & 1 != 0 {
            c2 += 0x5E;
        }
        c1 >>= 1;
        out.push((c1 + if c1 < 0x1F { 0x81 } else { 0xC1 }) as u8);
        out.push((c2 + if c2 < 0x3F { 0x40 } else { 0x41 }) as u8);
        *inpos += insize;
    }
    Ok(())
}

/// `DECODER(shift_jis_2004)`.
pub(super) fn shift_jis_2004_decode(
    is2000: bool,
    input: &[u8],
    inpos: &mut usize,
    out: &mut String,
) -> Res {
    let t = jisx0213();
    while *inpos < input.len() {
        let rest = &input[*inpos..];
        let c = rest[0];
        // JISX0201_DECODE
        let single = match c {
            0x00..=0x5B | 0x5D..=0x7D | 0x7F => Some(u32::from(c)),
            0x5C => Some(0xA5),
            0x7E => Some(0x203E),
            0xA1..=0xDF => Some(0xFEC0 + u32::from(c)),
            _ => None,
        };
        if let Some(u) = single {
            push_cp(out, u);
            *inpos += 1;
            continue;
        }
        if !((0x81..=0x9F).contains(&c) || (0xE0..=0xFC).contains(&c)) {
            return Err(MbErr::Illegal(1));
        }
        if rest.len() < 2 {
            return Err(MbErr::TooFew);
        }
        let c2 = rest[1];
        if c2 < 0x40 || (c2 > 0x7E && c2 < 0x80) || c2 > 0xFC {
            return Err(MbErr::Illegal(1));
        }
        let c1 = if c < 0xE0 { c - 0x81 } else { c - 0xC1 };
        let c2 = if c2 < 0x80 { c2 - 0x40 } else { c2 - 0x41 };
        let mut c1 = 2 * c1 + u8::from(c2 >= 0x5E);
        let c2 = (if c2 < 0x5E { c2 } else { c2 - 0x5E }) + 0x21;

        if c1 < 0x5E {
            // Plane 1.
            c1 += 0x21;
            if is2000 && emu2000_plane1_invalid(c1, c2) {
                return Err(MbErr::Illegal(2));
            } else if let Some(u) = maps::jisx0208_dec(c1, c2) {
                push_cp(out, u);
            } else if let Some(u) = t.bmp1_dec.cell(c1, c2) {
                push_cp(out, u32::from(u));
            } else if let Some(u) = t.emp1_dec.cell(c1, c2) {
                push_cp(out, EMPBASE | u32::from(u));
            } else if let Some(pair) = t.pair_dec(c1, c2) {
                push_cp(out, pair >> 16);
                push_cp(out, pair & 0xFFFF);
            } else {
                return Err(MbErr::Illegal(1));
            }
        } else {
            // Plane 2.
            if c1 >= 0x67 {
                c1 += 0x07;
            } else if c1 >= 0x63 || c1 == 0x5F {
                c1 -= 0x37;
            } else {
                c1 -= 0x3D;
            }
            if is2000 && c1 == 0x7D && c2 == 0x3B {
                push_cp(out, 0x9B1D);
            } else if let Some(u) = t.bmp2_dec.cell(c1, c2) {
                push_cp(out, u32::from(u));
            } else if let Some(u) = t.emp2_dec.cell(c1, c2) {
                push_cp(out, EMPBASE | u32::from(u));
            } else {
                return Err(MbErr::Illegal(1));
            }
        }
        *inpos += 2;
    }
    Ok(())
}
