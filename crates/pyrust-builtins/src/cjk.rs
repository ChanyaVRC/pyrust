//! Native CJK multibyte codecs (`shift_jis`, `cp932`, `euc_jp`, `gbk`, `gb2312`,
//! `gb18030`, `big5`, `cp950`, `euc_kr`, `cp949`), issue #3789.
//!
//! CPython implements these in `_codecs_jp` / `_codecs_cn` / `_codecs_tw` /
//! `_codecs_kr` on top of the `_multibytecodec` driver.  The mapping tables in
//! `cjk/data/*.bin` were probed from the real CPython 3.12.3 codecs by
//! `tools/gen_cjk_tables.py`; this module ports the per-codec control flow of
//! the C decoders / encoders (which leading bytes need how many trailing bytes,
//! the `euc_kr` jamo make-up sequences, the `gb18030` four-byte ranges, ...).
//!
//! The error model is the one of `multibytecodec.c`:
//!
//! * decoding: an invalid sequence is an error of exactly one byte
//!   (`illegal multibyte sequence`); input that ends inside a sequence is an
//!   error covering the whole remaining tail (`incomplete multibyte sequence`);
//! * encoding: every unencodable character is its own one-character error
//!   (`illegal multibyte sequence`).
//!
//! This module is interpreter-free: it serves `str.encode`, `bytes.decode` and
//! `open(..., encoding=...)`, and the stepping primitives used by the `codecs`
//! registry.  Only error handlers whose result needs no interpreter are applied
//! here; any other handler is reported with the same `LookupError: unknown
//! encoding` the other native tables use, which makes the interpreter retry
//! through the `codecs` registry where every handler is available.

use std::sync::OnceLock;

use pyrust_core::{PyError, PyErrorKind, Result, Value, cesu8_codepoints, cesu8_encode_codepoint};

/// Number of codecs in this module.
pub const COUNT: usize = 10;

/// `decode2` / `single` marker: the byte (pair) is not a valid sequence.
const ILLEGAL: u16 = 0xFFFE;
/// `single` marker: the byte starts a multi-byte sequence.
const LEAD: u16 = 0xFFFD;

pub const REASON_ILLEGAL: &str = "illegal multibyte sequence";
pub const REASON_INCOMPLETE: &str = "incomplete multibyte sequence";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    EucJp,
    EucKr,
    Gb18030,
}

struct Spec {
    /// `CodecInfo.name` (also the name CPython puts in `UnicodeError`s).
    name: &'static str,
    /// `encodings.aliases` entries (already normalized).
    aliases: &'static [&'static str],
    data: &'static [u8],
    kind: Kind,
}

static SPECS: [Spec; COUNT] = [
    Spec {
        name: "shift_jis",
        aliases: &["csshiftjis", "s_jis", "shiftjis", "sjis", "x_mac_japanese"],
        data: include_bytes!("cjk/data/shift_jis.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "cp932",
        aliases: &["932", "ms932", "ms_kanji", "mskanji"],
        data: include_bytes!("cjk/data/cp932.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "euc_jp",
        aliases: &["eucjp", "u_jis", "ujis"],
        data: include_bytes!("cjk/data/euc_jp.bin"),
        kind: Kind::EucJp,
    },
    Spec {
        name: "gbk",
        aliases: &["936", "cp936", "ms936"],
        data: include_bytes!("cjk/data/gbk.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "gb2312",
        aliases: &[
            "chinese",
            "csiso58gb231280",
            "euc_cn",
            "euccn",
            "eucgb2312_cn",
            "gb2312_1980",
            "gb2312_80",
            "iso_ir_58",
            "x_mac_simp_chinese",
        ],
        data: include_bytes!("cjk/data/gb2312.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "gb18030",
        aliases: &["gb18030_2000"],
        data: include_bytes!("cjk/data/gb18030.bin"),
        kind: Kind::Gb18030,
    },
    Spec {
        name: "big5",
        aliases: &["big5_tw", "csbig5", "x_mac_trad_chinese"],
        data: include_bytes!("cjk/data/big5.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "cp950",
        aliases: &["950", "ms950"],
        data: include_bytes!("cjk/data/cp950.bin"),
        kind: Kind::Plain,
    },
    Spec {
        name: "euc_kr",
        aliases: &[
            "euckr",
            "korean",
            "ks_c_5601",
            "ks_c_5601_1987",
            "ks_x_1001",
            "ksc5601",
            "ksx1001",
            "x_mac_korean",
        ],
        data: include_bytes!("cjk/data/euc_kr.bin"),
        kind: Kind::EucKr,
    },
    Spec {
        name: "cp949",
        aliases: &["949", "ms949", "uhc"],
        data: include_bytes!("cjk/data/cp949.bin"),
        kind: Kind::Plain,
    },
];

/// Canonical name (`CodecInfo.name`) of codec `idx`.
pub fn name(idx: usize) -> &'static str {
    SPECS[idx].name
}

/// Index of the codec with the already normalized name or alias `normalized`.
pub fn find_normalized(normalized: &str) -> Option<usize> {
    SPECS
        .iter()
        .position(|s| s.name == normalized || s.aliases.contains(&normalized))
}

/// Index of the codec `encoding` names, or `None`.
pub fn find(encoding: &str) -> Option<usize> {
    find_normalized(&crate::single_byte::normalize(encoding))
}

// ── Table access ─────────────────────────────────────────────────────────────

struct Tables {
    lead_lo: usize,
    lead_hi: usize,
    trail_lo: usize,
    trail_hi: usize,
    /// 256 little-endian u16.
    single: &'static [u8],
    /// Row-major `[lead][trail]` little-endian u16.
    dec2: &'static [u8],
    /// `euc_jp` JIS X 0212 behind `0x8F`: 94 x 94 little-endian u16.
    ext3: &'static [u8],
    /// `gb18030` four-byte BMP ranges: `(first_cp, last_cp, base)` as u32 triples.
    ranges: &'static [u8],
    /// Encoder: `index[cp >> 8]` is `1 + page`, 0 for none; `pages` holds 256 codes each.
    rev_index: Box<[u16; 256]>,
    rev_pages: Vec<u32>,
}

fn u16_at(data: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([data[2 * i], data[2 * i + 1]])
}

fn u32_at(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

static TABLES: [OnceLock<Tables>; COUNT] = [const { OnceLock::new() }; COUNT];

fn tables(idx: usize) -> &'static Tables {
    TABLES[idx].get_or_init(|| load(&SPECS[idx]))
}

fn gb18030_code(lseq: u32) -> u32 {
    ((0x81 + lseq / 12600) << 24)
        | ((0x30 + lseq / 1260 % 10) << 16)
        | ((0x81 + lseq / 10 % 126) << 8)
        | (0x30 + lseq % 10)
}

fn load(spec: &'static Spec) -> Tables {
    let d = spec.data;
    let (lead_lo, lead_hi) = (usize::from(d[0]), usize::from(d[1]));
    let (trail_lo, trail_hi) = (usize::from(d[2]), usize::from(d[3]));
    let has_ext3 = d[4] != 0;
    let mut off = 5;
    let single = &d[off..off + 512];
    off += 512;
    let cells = (lead_hi - lead_lo + 1) * (trail_hi - trail_lo + 1);
    let dec2 = &d[off..off + 2 * cells];
    off += 2 * cells;
    let ext3: &[u8] = if has_ext3 {
        let s = &d[off..off + 2 * 94 * 94];
        off += 2 * 94 * 94;
        s
    } else {
        &[]
    };
    let n_over = u32_at(d, off) as usize;
    off += 4;
    let overrides = &d[off..off + 6 * n_over];
    off += 6 * n_over;
    let ranges: &[u8] = if spec.kind == Kind::Gb18030 {
        let n = u32_at(d, off) as usize;
        &d[off + 4..off + 4 + 12 * n]
    } else {
        &[]
    };

    // Encoder: the inverse of the decoder (lowest byte sequence wins) with the
    // generator's overrides applied on top.
    let mut rev_index = Box::new([0u16; 256]);
    let mut rev_pages: Vec<u32> = Vec::new();
    let mut slot = |cp: usize, code: u32, force: bool| {
        let page = usize::from(rev_index[cp >> 8]);
        let page = if page == 0 {
            rev_pages.resize(rev_pages.len() + 256, 0);
            let p = rev_pages.len() / 256;
            rev_index[cp >> 8] = p as u16;
            p
        } else {
            page
        };
        let cell = &mut rev_pages[(page - 1) * 256 + (cp & 255)];
        if *cell == 0 || force {
            *cell = code;
        }
    };
    for b in 0x80..0x100usize {
        let cp = u16_at(single, b);
        if cp < LEAD {
            slot(usize::from(cp), b as u32, false);
        }
    }
    for l in lead_lo..=lead_hi {
        for t in trail_lo..=trail_hi {
            let cp = u16_at(
                dec2,
                (l - lead_lo) * (trail_hi - trail_lo + 1) + (t - trail_lo),
            );
            if cp != ILLEGAL {
                slot(usize::from(cp), ((l as u32) << 8) | t as u32, false);
            }
        }
    }
    if has_ext3 {
        for i in 0..ext3.len() / 2 {
            let cp = u16_at(ext3, i);
            if cp != ILLEGAL {
                let (a, b) = (0xA1 + i / 94, 0xA1 + i % 94);
                slot(
                    usize::from(cp),
                    (0x8F << 16) | ((a as u32) << 8) | b as u32,
                    false,
                );
            }
        }
    }
    for k in 0..ranges.len() / 12 {
        let r = &ranges[k * 12..];
        let (first, last, base) = (u32_at(r, 0), u32_at(r, 4), u32_at(r, 8));
        for cp in first..=last {
            slot(cp as usize, gb18030_code(base + cp - first), false);
        }
    }
    for k in 0..overrides.len() / 6 {
        let o = &overrides[k * 6..];
        let cp = usize::from(u16::from_le_bytes([o[0], o[1]]));
        slot(cp, u32_at(o, 2), true);
    }

    Tables {
        lead_lo,
        lead_hi,
        trail_lo,
        trail_hi,
        single,
        dec2,
        ext3,
        ranges,
        rev_index,
        rev_pages,
    }
}

// ── Decoding ─────────────────────────────────────────────────────────────────

/// One decoding step at the start of the remaining input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// A character and the number of bytes it took.
    Char(u32, usize),
    /// An invalid sequence of this many bytes (always 1 for these codecs).
    Illegal(usize),
    /// The input ends inside a multi-byte sequence.
    TooFew,
}

const KR_CHOSEONG: [u8; 30] = [
    0, 1, 127, 2, 127, 127, 3, 4, 5, 127, 127, 127, 127, 127, 127, 127, 6, 7, 8, 127, 9, 10, 11,
    12, 13, 14, 15, 16, 17, 18,
];
const KR_JONGSEONG: [u8; 30] = [
    1, 2, 3, 4, 5, 6, 7, 127, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 127, 18, 19, 20, 21, 22, 127,
    23, 24, 25, 26, 27,
];

const KR_JAMO_FIRST: u8 = 0xA4;
const KR_JAMO_FILLER: u8 = 0xD4;

fn euc_kr_jamo(input: &[u8]) -> Step {
    if input.len() < 8 {
        return Step::TooFew;
    }
    if input[2] != KR_JAMO_FIRST || input[4] != KR_JAMO_FIRST || input[6] != KR_JAMO_FIRST {
        return Step::Illegal(1);
    }
    let (c3, c5, c7) = (input[3], input[5], input[7]);
    let cho = if (0xA1..=0xBE).contains(&c3) {
        KR_CHOSEONG[usize::from(c3 - 0xA1)]
    } else {
        127
    };
    let jung = if (0xBF..=0xD3).contains(&c5) {
        c5 - 0xBF
    } else {
        127
    };
    let jong = if c7 == KR_JAMO_FILLER {
        0
    } else if (0xA1..=0xBE).contains(&c7) {
        KR_JONGSEONG[usize::from(c7 - 0xA1)]
    } else {
        127
    };
    if cho == 127 || jung == 127 || jong == 127 {
        return Step::Illegal(1);
    }
    Step::Char(
        0xAC00 + u32::from(cho) * 588 + u32::from(jung) * 28 + u32::from(jong),
        8,
    )
}

fn gb18030_four(t: &Tables, input: &[u8]) -> Step {
    if input.len() < 4 {
        return Step::TooFew;
    }
    let (c, c2, c3, c4) = (input[0], input[1], input[2], input[3]);
    if !(0x81..=0xFE).contains(&c) || !(0x81..=0xFE).contains(&c3) || !(0x30..=0x39).contains(&c4) {
        return Step::Illegal(1);
    }
    let (c, c2, c3, c4) = (
        u32::from(c - 0x81),
        u32::from(c2 - 0x30),
        u32::from(c3 - 0x81),
        u32::from(c4 - 0x30),
    );
    if c < 4 {
        let lseq = (c * 10 + c2) * 1260 + c3 * 10 + c4;
        if lseq < 39420 {
            // The last range whose base is <= lseq.
            let n = t.ranges.len() / 12;
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if u32_at(t.ranges, mid * 12 + 8) <= lseq {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let r = &t.ranges[(lo - 1) * 12..lo * 12];
            return Step::Char(u32_at(r, 0) + lseq - u32_at(r, 8), 4);
        }
    } else if c >= 15 {
        let lseq = 0x10000 + ((c - 15) * 10 + c2) * 1260 + c3 * 10 + c4;
        if lseq <= 0x10FFFF {
            return Step::Char(lseq, 4);
        }
    }
    Step::Illegal(1)
}

/// Decode one character from the start of `input` (which must not be empty).
pub fn decode_step(idx: usize, input: &[u8]) -> Step {
    let t = tables(idx);
    let b = input[0];
    let s = u16_at(t.single, usize::from(b));
    if s < LEAD {
        return Step::Char(u32::from(s), 1);
    }
    if s == ILLEGAL {
        return Step::Illegal(1);
    }
    let kind = SPECS[idx].kind;
    let need = if kind == Kind::EucJp && b == 0x8F {
        3
    } else {
        2
    };
    if input.len() < need {
        return Step::TooFew;
    }
    let b2 = input[1];
    match kind {
        Kind::EucKr if b == KR_JAMO_FIRST && b2 == KR_JAMO_FILLER => return euc_kr_jamo(input),
        Kind::Gb18030 if (0x30..=0x39).contains(&b2) => return gb18030_four(t, input),
        Kind::EucJp if b == 0x8F => {
            let b3 = input[2];
            if (0xA1..=0xFE).contains(&b2) && (0xA1..=0xFE).contains(&b3) {
                let cp = u16_at(t.ext3, usize::from(b2 - 0xA1) * 94 + usize::from(b3 - 0xA1));
                if cp != ILLEGAL {
                    return Step::Char(u32::from(cp), 3);
                }
            }
            return Step::Illegal(1);
        }
        _ => {}
    }
    let (l, tr) = (usize::from(b), usize::from(b2));
    if (t.lead_lo..=t.lead_hi).contains(&l) && (t.trail_lo..=t.trail_hi).contains(&tr) {
        let cp = u16_at(
            t.dec2,
            (l - t.lead_lo) * (t.trail_hi - t.trail_lo + 1) + (tr - t.trail_lo),
        );
        if cp != ILLEGAL {
            return Step::Char(u32::from(cp), 2);
        }
    }
    Step::Illegal(1)
}

/// Append code point `cp` (a lone surrogate becomes its CESU-8 form).
pub fn push_cp(out: &mut String, cp: u32) {
    match char::from_u32(cp) {
        Some(c) => out.push(c),
        None => out.push_str(&cesu8_encode_codepoint(cp)),
    }
}

/// The marker error telling the caller to retry through the `codecs` registry.
fn defer_to_registry(encoding: &str) -> PyError {
    PyError::named("LookupError", format!("unknown encoding: {encoding}"))
}

/// Decode `bytes` with codec `idx` (`bytes.decode(encoding, errors)`).
pub fn decode(idx: usize, bytes: &[u8], encoding: &str, errors: &str) -> Result<Value> {
    if bytes.is_ascii() {
        // Every codec here decodes ASCII to itself.
        return Ok(Value::string(
            std::str::from_utf8(bytes).unwrap_or_default(),
        ));
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let (n, reason) = match decode_step(idx, &bytes[i..]) {
            Step::Char(cp, n) => {
                push_cp(&mut out, cp);
                i += n;
                continue;
            }
            Step::Illegal(n) => (n, REASON_ILLEGAL),
            Step::TooFew => (bytes.len() - i, REASON_INCOMPLETE),
        };
        match errors {
            "strict" => {
                return Err(PyError::new(PyErrorKind::UnicodeDecodeError {
                    encoding: SPECS[idx].name.to_string(),
                    object: bytes.to_vec(),
                    start: i,
                    end: i + n,
                    reason: reason.to_string(),
                }));
            }
            "ignore" => {}
            "replace" => out.push('\u{FFFD}'),
            _ => return Err(defer_to_registry(encoding)),
        }
        i += n;
    }
    Ok(Value::string(out))
}

// ── Encoding ─────────────────────────────────────────────────────────────────

const KR_U2C_CHOSEONG: [u8; 19] = [
    0xA1, 0xA2, 0xA4, 0xA7, 0xA8, 0xA9, 0xB1, 0xB2, 0xB3, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBB,
    0xBC, 0xBD, 0xBE,
];
const KR_U2C_JONGSEONG: [u8; 28] = [
    0xD4, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF, 0xB0,
    0xB1, 0xB2, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE,
];

/// Append the encoding of `cp` to `out`; false if the codec cannot encode it.
pub fn encode_char(idx: usize, cp: u32, out: &mut Vec<u8>) -> bool {
    if cp < 0x80 {
        out.push(cp as u8);
        return true;
    }
    let t = tables(idx);
    let kind = SPECS[idx].kind;
    if cp > 0xFFFF {
        if kind == Kind::Gb18030 && cp <= 0x10FFFF {
            let tc = cp - 0x10000;
            out.extend_from_slice(&[
                (0x90 + tc / 12600) as u8,
                (0x30 + tc / 1260 % 10) as u8,
                (0x81 + tc / 10 % 126) as u8,
                (0x30 + tc % 10) as u8,
            ]);
            return true;
        }
        return false;
    }
    let page = usize::from(t.rev_index[(cp >> 8) as usize]);
    let code = if page == 0 {
        0
    } else {
        t.rev_pages[(page - 1) * 256 + (cp & 255) as usize]
    };
    if code != 0 {
        if code > 0xFF_FFFF {
            out.extend_from_slice(&code.to_be_bytes());
        } else if code > 0xFFFF {
            out.extend_from_slice(&code.to_be_bytes()[1..]);
        } else if code > 0xFF {
            out.extend_from_slice(&(code as u16).to_be_bytes());
        } else {
            out.push(code as u8);
        }
        return true;
    }
    if kind == Kind::EucKr && (0xAC00..=0xD7A3).contains(&cp) {
        // A CP949 extension syllable: the KS X 1001:1998 make-up sequence.
        let c = (cp - 0xAC00) as usize;
        out.extend_from_slice(&[
            KR_JAMO_FIRST,
            KR_JAMO_FILLER,
            KR_JAMO_FIRST,
            KR_U2C_CHOSEONG[c / 588],
            KR_JAMO_FIRST,
            0xBF + ((c / 28) % 21) as u8,
            KR_JAMO_FIRST,
            KR_U2C_JONGSEONG[c % 28],
        ]);
        return true;
    }
    false
}

/// The `\x..` / `\u....` / `\U........` escape `backslashreplace` writes.
fn escape_codepoint(cp: u32) -> String {
    if cp < 0x100 {
        format!("\\x{cp:02x}")
    } else if cp < 0x10000 {
        format!("\\u{cp:04x}")
    } else {
        format!("\\U{cp:08x}")
    }
}

/// Encode `source` with codec `idx` (`str.encode(encoding, errors)`).
pub fn encode(idx: usize, source: &str, encoding: &str, errors: &str) -> Result<Value> {
    if source.is_ascii() {
        return Ok(Value::bytes(source.as_bytes().to_vec()));
    }
    let mut out = Vec::with_capacity(source.len());
    for (i, cp) in cesu8_codepoints(source).enumerate() {
        if encode_char(idx, cp, &mut out) {
            continue;
        }
        // CPython reports one character at a time.
        match errors {
            "strict" => {
                return Err(PyError::new(PyErrorKind::UnicodeEncodeError {
                    encoding: SPECS[idx].name.to_string(),
                    object: source.to_string(),
                    start: i,
                    end: i + 1,
                    reason: REASON_ILLEGAL.to_string(),
                }));
            }
            "ignore" => {}
            "replace" => out.push(b'?'),
            "backslashreplace" => out.extend_from_slice(escape_codepoint(cp).as_bytes()),
            "xmlcharrefreplace" => out.extend_from_slice(format!("&#{cp};").as_bytes()),
            _ => return Err(defer_to_registry(encoding)),
        }
    }
    Ok(Value::bytes(out))
}
