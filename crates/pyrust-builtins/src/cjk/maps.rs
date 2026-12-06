//! The charset mapping tables of CPython's `cjkcodecs` (`mappings_*.h`) as the
//! multibyte codecs of issue #3912 read them (`TRYMAP_DEC` / `TRYMAP_ENC`).
//!
//! The JIS X 0213 and HKSCS maps are only used by the codecs added for #3912 and
//! come from `cjk/data/{jisx0213,big5hkscs}.bin` (`tools/gen_cjk_ext_tables.py`).
//! Every other charset is read out of the probed per-codec tables of the older
//! codecs: `tools/gen_cjk_ext_tables.py` proves for every cell / code point that
//! each adapter below returns exactly what the C map holds.

use std::sync::OnceLock;

use super::{
    T_BIG5, T_CP949, T_EUC_JP, T_EUC_KR, T_GB2312, dec2_cell, ext3_cell, rev_code, u32_at,
};

/// Missing-entry marker of [`SparseMap`].
const NONE: u16 = 0xFFFF;
/// `MULTIC`: the character may start a combining pair (encode maps).
pub(super) const MULTIC: u16 = 0xFFFE;
/// `DBCINV`: `find_pairencmap` found nothing.
pub(super) const DBCINV: u16 = 0xFFFD;

/// A sparse `u16 -> u16` map: a page index on the key's high byte.
pub(super) struct SparseMap {
    index: [u16; 256],
    pages: Vec<u16>,
}

impl SparseMap {
    /// `u32 n; (u16 key, u16 value)[n]` at `*off`.
    fn parse(data: &[u8], off: &mut usize) -> Self {
        let n = u32_at(data, *off) as usize;
        *off += 4;
        let mut index = [0u16; 256];
        let mut pages: Vec<u16> = Vec::new();
        for entry in data[*off..*off + 4 * n].as_chunks::<4>().0 {
            let key = u16::from_le_bytes([entry[0], entry[1]]);
            let value = u16::from_le_bytes([entry[2], entry[3]]);
            let hi = usize::from(key >> 8);
            if index[hi] == 0 {
                pages.resize(pages.len() + 256, NONE);
                index[hi] = (pages.len() / 256) as u16;
            }
            pages[(usize::from(index[hi]) - 1) * 256 + usize::from(key & 0xFF)] = value;
        }
        *off += 4 * n;
        Self { index, pages }
    }

    #[inline]
    pub(super) fn get(&self, key: u32) -> Option<u16> {
        if key > 0xFFFF {
            return None;
        }
        let page = self.index[(key >> 8) as usize];
        if page == 0 {
            return None;
        }
        let value = self.pages[(usize::from(page) - 1) * 256 + (key & 0xFF) as usize];
        (value != NONE).then_some(value)
    }

    /// `TRYMAP_DEC(map, c1, c2)`.
    #[inline]
    pub(super) fn cell(&self, c1: u8, c2: u8) -> Option<u16> {
        self.get(u32::from(c1) << 8 | u32::from(c2))
    }
}

// ── JIS X 0213 ───────────────────────────────────────────────────────────────

pub(super) struct Jisx0213 {
    pub(super) bmp1_dec: SparseMap,
    pub(super) bmp2_dec: SparseMap,
    pub(super) emp1_dec: SparseMap,
    pub(super) emp2_dec: SparseMap,
    /// `jisx0213_bmp_encmap`: plane 1 code, `0x8000 |` plane 2 code, or [`MULTIC`].
    pub(super) bmp_enc: SparseMap,
    /// `jisx0213_emp_encmap`, keyed by the code point's low 16 bits.
    pub(super) emp_enc: SparseMap,
    /// `jisx0213_pair_decmap`: `(c1 << 8 | c2, first << 16 | second)`, sorted.
    pair_dec: Vec<(u16, u32)>,
    /// `jisx0213_pair_encmap` in CPython's order (`find_pairencmap` bisects it).
    pair_enc: Vec<(u32, u16)>,
}

impl Jisx0213 {
    /// `TRYMAP_DEC(jisx0213_pair, c1, c2)`: a pair of BMP code points.
    pub(super) fn pair_dec(&self, c1: u8, c2: u8) -> Option<u32> {
        let key = u16::from(c1) << 8 | u16::from(c2);
        self.pair_dec
            .binary_search_by_key(&key, |&(k, _)| k)
            .ok()
            .map(|i| self.pair_dec[i].1)
    }

    /// `find_pairencmap(body, modifier, jisx0213_pair_encmap, ...)`, including the
    /// quirks of its hand-written bisection.
    pub(super) fn find_pairencmap(&self, body: u16, modifier: u16) -> u16 {
        let value = u32::from(body) << 16 | u32::from(modifier);
        let hay = &self.pair_enc;
        let (mut min, mut max) = (0usize, hay.len());
        let mut pos = hay.len() >> 1;
        while min != max {
            if value < hay[pos].0 {
                if max != pos {
                    max = pos;
                    pos = (min + max) >> 1;
                    continue;
                }
            } else if value > hay[pos].0 && min != pos {
                min = pos;
                pos = (min + max) >> 1;
                continue;
            }
            break;
        }
        if value == hay[pos].0 {
            hay[pos].1
        } else {
            DBCINV
        }
    }
}

pub(super) fn jisx0213() -> &'static Jisx0213 {
    static TABLE: OnceLock<Jisx0213> = OnceLock::new();
    TABLE.get_or_init(|| {
        let data: &[u8] = include_bytes!("data/jisx0213.bin");
        let mut off = 0;
        let bmp1_dec = SparseMap::parse(data, &mut off);
        let bmp2_dec = SparseMap::parse(data, &mut off);
        let emp1_dec = SparseMap::parse(data, &mut off);
        let emp2_dec = SparseMap::parse(data, &mut off);
        let bmp_enc = SparseMap::parse(data, &mut off);
        let emp_enc = SparseMap::parse(data, &mut off);
        let n = u32_at(data, off) as usize;
        off += 4;
        let pair_dec = data[off..off + 6 * n]
            .as_chunks::<6>()
            .0
            .iter()
            .map(|e| (u16::from_le_bytes([e[0], e[1]]), u32_at(e, 2)))
            .collect();
        off += 6 * n;
        let n = u32_at(data, off) as usize;
        off += 4;
        let pair_enc = data[off..off + 6 * n]
            .as_chunks::<6>()
            .0
            .iter()
            .map(|e| (u32_at(e, 0), u16::from_le_bytes([e[4], e[5]])))
            .collect();
        Jisx0213 {
            bmp1_dec,
            bmp2_dec,
            emp1_dec,
            emp2_dec,
            bmp_enc,
            emp_enc,
            pair_dec,
            pair_enc,
        }
    })
}

// ── HKSCS ────────────────────────────────────────────────────────────────────

pub(super) struct Hkscs {
    /// `big5hkscs_decmap` cells whose `phint` bit is clear (a BMP code point).
    pub(super) dec_bmp: SparseMap,
    /// `big5hkscs_decmap` cells whose `phint` bit is set (`| 0x20000`).
    pub(super) dec_emp: SparseMap,
    /// `big5hkscs_bmp_encmap` (`U+00CA` / `U+00EA` are [`MULTIC`]).
    pub(super) bmp_enc: SparseMap,
    /// `big5hkscs_nonbmp_encmap`, keyed by the code point's low 16 bits.
    pub(super) nonbmp_enc: SparseMap,
}

pub(super) fn hkscs() -> &'static Hkscs {
    static TABLE: OnceLock<Hkscs> = OnceLock::new();
    TABLE.get_or_init(|| {
        let data: &[u8] = include_bytes!("data/big5hkscs.bin");
        let mut off = 0;
        Hkscs {
            dec_bmp: SparseMap::parse(data, &mut off),
            dec_emp: SparseMap::parse(data, &mut off),
            bmp_enc: SparseMap::parse(data, &mut off),
            nonbmp_enc: SparseMap::parse(data, &mut off),
        }
    })
}

// ── Charsets shared with the older codecs ────────────────────────────────────

/// A row or cell of a 94 x 94 set.
#[inline]
fn in94(c: u8) -> bool {
    (0x21..=0x7E).contains(&c)
}

/// `TRYMAP_DEC(jisx0208, c1, c2)`.
pub(super) fn jisx0208_dec(c1: u8, c2: u8) -> Option<u32> {
    if !in94(c1) || !in94(c2) {
        return None;
    }
    if (c1, c2) == (0x21, 0x40) {
        // `euc_jp` reads this cell as U+FF3C; the table holds U+005C.
        return Some(0x5C);
    }
    dec2_cell(T_EUC_JP, c1 | 0x80, c2 | 0x80)
}

/// `TRYMAP_DEC(jisx0212, c1, c2)`.
pub(super) fn jisx0212_dec(c1: u8, c2: u8) -> Option<u32> {
    if !in94(c1) || !in94(c2) {
        return None;
    }
    ext3_cell(T_EUC_JP, c1, c2)
}

/// `TRYMAP_ENC(jisxcommon, code, cp)`: a JIS X 0208 code, or `0x8000 |` a
/// JIS X 0212 code.
pub(super) fn jisxcommon_enc(cp: u32) -> Option<u16> {
    match cp {
        0x5C => Some(0x2140),
        0x7E => Some(0xA237),
        // `euc_jp` falls back to `a1 c0` for U+FF3C; the table has no entry.
        0..=0x7F | 0xFF3C => None,
        _ => {
            let code = rev_code(T_EUC_JP, cp);
            if (0xA100..=0xFFFF).contains(&code) {
                Some((code & 0x7F7F) as u16)
            } else if code > 0xFFFF {
                Some(0x8000 | (code & 0x7F7F) as u16)
            } else {
                None
            }
        }
    }
}

/// `TRYMAP_DEC(ksx1001, c1, c2)`.
pub(super) fn ksx1001_dec(c1: u8, c2: u8) -> Option<u32> {
    if !in94(c1) || !in94(c2) {
        return None;
    }
    dec2_cell(T_CP949, c1 | 0x80, c2 | 0x80)
}

/// `TRYMAP_ENC(cp949, code, cp)` without the CP949 extension (`code & 0x8000`,
/// Hangul syllables only), for `cp >= 0x80`.
pub(super) fn ksx1001_enc(cp: u32) -> Option<u16> {
    let code = rev_code(T_EUC_KR, cp);
    (0x100..=0xFFFF)
        .contains(&code)
        .then_some((code & 0x7F7F) as u16)
}

/// `TRYMAP_DEC(gb2312, c1, c2)`.
pub(super) fn gb2312_dec(c1: u8, c2: u8) -> Option<u32> {
    if !in94(c1) || !in94(c2) {
        return None;
    }
    dec2_cell(T_GB2312, c1 | 0x80, c2 | 0x80)
}

/// `TRYMAP_ENC(gbcommon, code, cp)` without the GBK extension (`code & 0x8000`),
/// for `cp >= 0x80`.
pub(super) fn gb2312_enc(cp: u32) -> Option<u16> {
    let code = rev_code(T_GB2312, cp);
    (0x100..=0xFFFF)
        .contains(&code)
        .then_some((code & 0x7F7F) as u16)
}

/// `TRYMAP_DEC(big5, c1, c2)`.
pub(super) fn big5_dec(c1: u8, c2: u8) -> Option<u32> {
    dec2_cell(T_BIG5, c1, c2)
}

/// `TRYMAP_ENC(big5, code, cp)`, for `cp >= 0x80`.
pub(super) fn big5_enc(cp: u32) -> Option<u16> {
    let code = rev_code(T_BIG5, cp);
    (0x100..=0xFFFF).contains(&code).then_some(code as u16)
}
