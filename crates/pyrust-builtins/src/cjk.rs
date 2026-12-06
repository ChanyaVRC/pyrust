//! Native CJK multibyte codecs: CPython's `_codecs_cn` / `_codecs_hk` /
//! `_codecs_iso2022` / `_codecs_jp` / `_codecs_kr` / `_codecs_tw` (issues #3789
//! and #3912).
//!
//! Every codec is a port of its C encoder / decoder with the calling convention
//! of `multibytecodec.c`: [`encode_step`] / [`decode_step`] run over the input
//! until it is exhausted or an error stops them, and report the error the way
//! the C functions do (an illegal sequence of `n` characters / bytes, a
//! truncated sequence, or an internal error).  The ISO-2022 family and `hz`
//! keep shift state between calls in a [`State`] (`MultibyteCodec_State.c`),
//! with the C `encinit` / `encreset` / `decinit` / `decreset` hooks.
//!
//! The mapping tables of the ten #3789 codecs (`shift_jis`, `cp932`, `euc_jp`,
//! `gbk`, `gb2312`, `gb18030`, `big5`, `cp950`, `euc_kr`, `cp949`) in
//! `cjk/data/*.bin` were probed from the real CPython 3.12.3 codecs by
//! `tools/gen_cjk_tables.py`; their control flow (which leading bytes need how
//! many trailing bytes, the `euc_kr` jamo make-up sequences, the `gb18030`
//! four-byte ranges, ...) is ported here.  The codecs added by #3912 look
//! characters up through [`maps`], which reuses those tables for the charsets
//! they share and adds the JIS X 0213 and HKSCS tables.
//!
//! This module is interpreter-free: it serves `str.encode`, `bytes.decode` and
//! `open(..., encoding=...)` through [`encode`] / [`decode`], and the stepping
//! primitives the `_multibytecodec` driver of the interpreter runs.  Only error
//! handlers whose result needs no interpreter are applied by [`encode`] /
//! [`decode`]; any other handler is reported with the same `LookupError:
//! unknown encoding` the other native tables use, which makes the interpreter
//! retry through the `codecs` registry where every handler is available.

use std::sync::OnceLock;

use pyrust_core::{PyError, PyErrorKind, Result, Value, cesu8_codepoints, cesu8_encode_codepoint};

mod iso2022;
mod jp2004;
mod maps;
mod misc;

/// Number of codecs in this module.
pub const COUNT: usize = 24;

/// Number of codecs ported by #3789 (table-driven, indices `0..LEGACY`).
const LEGACY: usize = 10;

/// `decode2` / `single` marker: the byte (pair) is not a valid sequence.
const ILLEGAL: u16 = 0xFFFE;
/// `single` marker: the byte starts a multi-byte sequence.
const LEAD: u16 = 0xFFFD;

pub const REASON_ILLEGAL: &str = "illegal multibyte sequence";
pub const REASON_INCOMPLETE: &str = "incomplete multibyte sequence";

/// `MultibyteCodec_State`: eight bytes of codec specific shift state.
pub type State = [u8; 8];

/// `MBENC_FLUSH`: the input ends here (no more characters will follow).
pub const MBENC_FLUSH: u8 = 0x01;
/// `MBENC_RESET`: return to the initial shift state after the input.
pub const MBENC_RESET: u8 = 0x02;

/// Why a codec step stopped before the end of its input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MbErr {
    /// An illegal sequence of this many characters (encoding) or bytes
    /// (decoding) starts at the current position.
    Illegal(usize),
    /// `MBERR_TOOFEW`: the input ends inside a sequence.
    TooFew,
    /// `MBERR_TOOSMALL`: the output does not fit below the `cap` an encoder
    /// was given (CPython's output buffer end; only HZ observes it, see
    /// [`encode_step`]).
    TooSmall,
    /// `MBERR_INTERNAL`: the codec reached an impossible state.
    Internal,
}

/// The `_codecs_*` module a codec lives in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    Cn,
    Hk,
    Iso2022,
    Jp,
    Kr,
    Tw,
}

impl Module {
    /// `"_codecs_" + suffix`.
    pub fn suffix(self) -> &'static str {
        match self {
            Module::Cn => "cn",
            Module::Hk => "hk",
            Module::Iso2022 => "iso2022",
            Module::Jp => "jp",
            Module::Kr => "kr",
            Module::Tw => "tw",
        }
    }

    /// The module named `_codecs_<suffix>`.
    pub fn from_suffix(suffix: &str) -> Option<Module> {
        Some(match suffix {
            "cn" => Module::Cn,
            "hk" => Module::Hk,
            "iso2022" => Module::Iso2022,
            "jp" => Module::Jp,
            "kr" => Module::Kr,
            "tw" => Module::Tw,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A #3789 codec: index into [`LEGACY_SPECS`].
    Legacy(usize),
    Iso2022(&'static iso2022::Config),
    /// `shift_jis_2004` (`false`) / `shift_jisx0213` (`true`: JIS X 0213:2000).
    ShiftJis2004(bool),
    /// `euc_jis_2004` (`false`) / `euc_jisx0213` (`true`: JIS X 0213:2000).
    EucJis2004(bool),
    Big5Hkscs,
    Johab,
    Hz,
}

struct Codec {
    /// `MultibyteCodec.encoding`: `CodecInfo.name` and the name in `UnicodeError`s.
    name: &'static str,
    module: Module,
    /// `encodings.aliases` entries (already normalized).
    aliases: &'static [&'static str],
    kind: Kind,
}

static CODECS: [Codec; COUNT] = [
    Codec {
        name: "shift_jis",
        module: Module::Jp,
        aliases: &["csshiftjis", "s_jis", "shiftjis", "sjis", "x_mac_japanese"],
        kind: Kind::Legacy(0),
    },
    Codec {
        name: "cp932",
        module: Module::Jp,
        aliases: &["932", "ms932", "ms_kanji", "mskanji"],
        kind: Kind::Legacy(1),
    },
    Codec {
        name: "euc_jp",
        module: Module::Jp,
        aliases: &["eucjp", "u_jis", "ujis"],
        kind: Kind::Legacy(2),
    },
    Codec {
        name: "gbk",
        module: Module::Cn,
        aliases: &["936", "cp936", "ms936"],
        kind: Kind::Legacy(3),
    },
    Codec {
        name: "gb2312",
        module: Module::Cn,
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
        kind: Kind::Legacy(4),
    },
    Codec {
        name: "gb18030",
        module: Module::Cn,
        aliases: &["gb18030_2000"],
        kind: Kind::Legacy(5),
    },
    Codec {
        name: "big5",
        module: Module::Tw,
        aliases: &["big5_tw", "csbig5", "x_mac_trad_chinese"],
        kind: Kind::Legacy(6),
    },
    Codec {
        name: "cp950",
        module: Module::Tw,
        aliases: &["950", "ms950"],
        kind: Kind::Legacy(7),
    },
    Codec {
        name: "euc_kr",
        module: Module::Kr,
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
        kind: Kind::Legacy(8),
    },
    Codec {
        name: "cp949",
        module: Module::Kr,
        aliases: &["949", "ms949", "uhc"],
        kind: Kind::Legacy(9),
    },
    Codec {
        name: "iso2022_jp",
        module: Module::Iso2022,
        aliases: &["csiso2022jp", "iso2022jp", "iso_2022_jp"],
        kind: Kind::Iso2022(&iso2022::JP),
    },
    Codec {
        name: "iso2022_jp_1",
        module: Module::Iso2022,
        aliases: &["iso2022jp_1", "iso_2022_jp_1"],
        kind: Kind::Iso2022(&iso2022::JP_1),
    },
    Codec {
        name: "iso2022_jp_2",
        module: Module::Iso2022,
        aliases: &["iso2022jp_2", "iso_2022_jp_2"],
        kind: Kind::Iso2022(&iso2022::JP_2),
    },
    Codec {
        name: "iso2022_jp_2004",
        module: Module::Iso2022,
        aliases: &["iso2022jp_2004", "iso_2022_jp_2004"],
        kind: Kind::Iso2022(&iso2022::JP_2004),
    },
    Codec {
        name: "iso2022_jp_3",
        module: Module::Iso2022,
        aliases: &["iso2022jp_3", "iso_2022_jp_3"],
        kind: Kind::Iso2022(&iso2022::JP_3),
    },
    Codec {
        name: "iso2022_jp_ext",
        module: Module::Iso2022,
        aliases: &["iso2022jp_ext", "iso_2022_jp_ext"],
        kind: Kind::Iso2022(&iso2022::JP_EXT),
    },
    Codec {
        name: "iso2022_kr",
        module: Module::Iso2022,
        aliases: &["csiso2022kr", "iso2022kr", "iso_2022_kr"],
        kind: Kind::Iso2022(&iso2022::KR),
    },
    Codec {
        name: "shift_jis_2004",
        module: Module::Jp,
        aliases: &["s_jis_2004", "shiftjis2004", "sjis_2004"],
        kind: Kind::ShiftJis2004(false),
    },
    Codec {
        name: "shift_jisx0213",
        module: Module::Jp,
        aliases: &["s_jisx0213", "shiftjisx0213", "sjisx0213"],
        kind: Kind::ShiftJis2004(true),
    },
    Codec {
        name: "euc_jis_2004",
        module: Module::Jp,
        aliases: &["euc_jis2004", "eucjis2004", "jisx0213"],
        kind: Kind::EucJis2004(false),
    },
    Codec {
        name: "euc_jisx0213",
        module: Module::Jp,
        aliases: &["eucjisx0213"],
        kind: Kind::EucJis2004(true),
    },
    Codec {
        name: "big5hkscs",
        module: Module::Hk,
        aliases: &["big5_hkscs", "hkscs"],
        kind: Kind::Big5Hkscs,
    },
    Codec {
        name: "johab",
        module: Module::Kr,
        aliases: &["cp1361", "ms1361"],
        kind: Kind::Johab,
    },
    Codec {
        name: "hz",
        module: Module::Cn,
        aliases: &["hz_gb", "hz_gb_2312", "hzgb"],
        kind: Kind::Hz,
    },
];

/// Canonical name (`CodecInfo.name`) of codec `idx`.
pub fn name(idx: usize) -> &'static str {
    CODECS[idx].name
}

/// The `_codecs_*` module that provides codec `idx`.
pub fn module(idx: usize) -> Module {
    CODECS[idx].module
}

/// Index of the codec with the already normalized name or alias `normalized`.
pub fn find_normalized(normalized: &str) -> Option<usize> {
    CODECS
        .iter()
        .position(|s| s.name == normalized || s.aliases.contains(&normalized))
}

/// Index of the codec `encoding` names, or `None`.
pub fn find(encoding: &str) -> Option<usize> {
    find_normalized(&crate::single_byte::normalize(encoding))
}

/// `_codecs_<module>.getcodec(name)`: the codec of `module` whose
/// `MultibyteCodec.encoding` is exactly `name`.
pub fn find_in_module(module: Module, name: &str) -> Option<usize> {
    CODECS
        .iter()
        .position(|c| c.module == module && c.name == name)
}

/// Whether codec `idx` keeps shift state (has `encinit` / `encreset` /
/// `decinit` / `decreset` hooks).
pub fn is_stateful(idx: usize) -> bool {
    matches!(CODECS[idx].kind, Kind::Iso2022(_) | Kind::Hz)
}

/// Whether codec `idx` maps ASCII text to the same bytes (and back) in both
/// directions without any state, so ASCII input can skip the codec.
fn ascii_identity(idx: usize) -> bool {
    matches!(
        CODECS[idx].kind,
        Kind::Legacy(_) | Kind::EucJis2004(_) | Kind::Big5Hkscs | Kind::Johab
    )
}

// ── The C codec entry points ─────────────────────────────────────────────────

/// `codec->encinit` (a no-op for stateless codecs).
pub fn encinit(idx: usize, state: &mut State) {
    match CODECS[idx].kind {
        Kind::Iso2022(_) => iso2022::encode_init(state),
        Kind::Hz => misc::hz_encode_init(state),
        _ => {}
    }
}

/// `codec->encreset`: append what returns the encoder to its initial state.
pub fn encreset(
    idx: usize,
    state: &mut State,
    out: &mut Vec<u8>,
    cap: usize,
) -> std::result::Result<(), MbErr> {
    match CODECS[idx].kind {
        Kind::Iso2022(_) => {
            iso2022::encode_reset(state, out);
            Ok(())
        }
        Kind::Hz => misc::hz_encode_reset(state, out, cap),
        _ => Ok(()),
    }
}

/// `codec->decinit` (a no-op for stateless codecs).
pub fn decinit(idx: usize, state: &mut State) {
    match CODECS[idx].kind {
        Kind::Iso2022(_) => iso2022::decode_init(state),
        Kind::Hz => misc::hz_decode_init(state),
        _ => {}
    }
}

/// `codec->decreset` (a no-op for stateless codecs).
pub fn decreset(idx: usize, state: &mut State) {
    match CODECS[idx].kind {
        Kind::Iso2022(_) => iso2022::decode_reset(state),
        Kind::Hz => misc::hz_decode_reset(state),
        _ => {}
    }
}

/// `codec->encode`: encode `input[*inpos..]` into `out`, advancing `*inpos`
/// past every character it consumed.
///
/// `cap` is where CPython's output buffer ends (`out.len()` may not pass it).
/// Running out of room only changes the output of the HZ encoder, which
/// loses the second `~` of a `~~` escape that does not fit
/// (`MBERR_TOOSMALL` after the character was consumed), so only HZ checks it;
/// the other encoders write as if the buffer were always large enough.
pub fn encode_step(
    idx: usize,
    state: &mut State,
    input: &[u32],
    inpos: &mut usize,
    out: &mut Vec<u8>,
    flags: u8,
    cap: usize,
) -> std::result::Result<(), MbErr> {
    match CODECS[idx].kind {
        Kind::Legacy(l) => {
            while *inpos < input.len() {
                if !legacy_encode_char(l, input[*inpos], out) {
                    return Err(MbErr::Illegal(1));
                }
                *inpos += 1;
            }
            Ok(())
        }
        Kind::Iso2022(cfg) => iso2022::encode(cfg, state, input, inpos, out, flags),
        Kind::ShiftJis2004(is2000) => {
            jp2004::shift_jis_2004_encode(is2000, input, inpos, out, flags)
        }
        Kind::EucJis2004(is2000) => jp2004::euc_jis_2004_encode(is2000, input, inpos, out, flags),
        Kind::Big5Hkscs => misc::big5hkscs_encode(input, inpos, out, flags),
        Kind::Johab => misc::johab_encode(input, inpos, out),
        Kind::Hz => misc::hz_encode(state, input, inpos, out, cap),
    }
}

/// `codec->decode`: decode `input[*inpos..]` into `out`, advancing `*inpos`
/// past every byte it consumed.
pub fn decode_step(
    idx: usize,
    state: &mut State,
    input: &[u8],
    inpos: &mut usize,
    out: &mut String,
) -> std::result::Result<(), MbErr> {
    match CODECS[idx].kind {
        Kind::Legacy(l) => {
            while *inpos < input.len() {
                match legacy_decode_char(l, &input[*inpos..]) {
                    Step::Char(cp, n) => {
                        push_cp(out, cp);
                        *inpos += n;
                    }
                    Step::Illegal(n) => return Err(MbErr::Illegal(n)),
                    Step::TooFew => return Err(MbErr::TooFew),
                }
            }
            Ok(())
        }
        Kind::Iso2022(cfg) => iso2022::decode(cfg, state, input, inpos, out),
        Kind::ShiftJis2004(is2000) => jp2004::shift_jis_2004_decode(is2000, input, inpos, out),
        Kind::EucJis2004(is2000) => jp2004::euc_jis_2004_decode(is2000, input, inpos, out),
        Kind::Big5Hkscs => misc::big5hkscs_decode(input, inpos, out),
        Kind::Johab => misc::johab_decode(input, inpos, out),
        Kind::Hz => misc::hz_decode(state, input, inpos, out),
    }
}

/// The `errors == ERROR_REPLACE` branch of `multibytecodec_encerror`: encode
/// `'?'` with the codec (sharing its state) or write a raw `'?'` if it cannot.
fn encode_replacement_mark(idx: usize, state: &mut State, out: &mut Vec<u8>) {
    let mut inpos = 0;
    let mark = out.len();
    if encode_step(
        idx,
        state,
        &[u32::from(b'?')],
        &mut inpos,
        out,
        0,
        usize::MAX,
    )
    .is_err()
    {
        out.truncate(mark);
        out.push(b'?');
    }
}

// ── Table access (#3789 codecs) ──────────────────────────────────────────────

/// Indices of the #3789 codecs whose tables [`maps`] reads.
const T_EUC_JP: usize = 2;
const T_GB2312: usize = 4;
const T_BIG5: usize = 6;
const T_EUC_KR: usize = 8;
const T_CP949: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegacyKind {
    Plain,
    EucJp,
    EucKr,
    Gb18030,
}

struct LegacySpec {
    data: &'static [u8],
    kind: LegacyKind,
}

static LEGACY_SPECS: [LegacySpec; LEGACY] = [
    LegacySpec {
        data: include_bytes!("cjk/data/shift_jis.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/cp932.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/euc_jp.bin"),
        kind: LegacyKind::EucJp,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/gbk.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/gb2312.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/gb18030.bin"),
        kind: LegacyKind::Gb18030,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/big5.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/cp950.bin"),
        kind: LegacyKind::Plain,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/euc_kr.bin"),
        kind: LegacyKind::EucKr,
    },
    LegacySpec {
        data: include_bytes!("cjk/data/cp949.bin"),
        kind: LegacyKind::Plain,
    },
];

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

static TABLES: [OnceLock<Tables>; LEGACY] = [const { OnceLock::new() }; LEGACY];

fn tables(l: usize) -> &'static Tables {
    TABLES[l].get_or_init(|| load(&LEGACY_SPECS[l]))
}

fn gb18030_code(lseq: u32) -> u32 {
    ((0x81 + lseq / 12600) << 24)
        | ((0x30 + lseq / 1260 % 10) << 16)
        | ((0x81 + lseq / 10 % 126) << 8)
        | (0x30 + lseq % 10)
}

fn load(spec: &'static LegacySpec) -> Tables {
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
    let ranges: &[u8] = if spec.kind == LegacyKind::Gb18030 {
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

/// The character the two-byte sequence `(lead, trail)` decodes to with #3789
/// codec `l`, if any.
fn dec2_cell(l: usize, lead: u8, trail: u8) -> Option<u32> {
    let t = tables(l);
    let (lead, trail) = (usize::from(lead), usize::from(trail));
    if !(t.lead_lo..=t.lead_hi).contains(&lead) || !(t.trail_lo..=t.trail_hi).contains(&trail) {
        return None;
    }
    let cp = u16_at(
        t.dec2,
        (lead - t.lead_lo) * (t.trail_hi - t.trail_lo + 1) + (trail - t.trail_lo),
    );
    (cp != ILLEGAL).then_some(u32::from(cp))
}

/// The `euc_jp` JIS X 0212 cell `(row, cell)` (both `0x21..=0x7E`).
fn ext3_cell(l: usize, row: u8, cell: u8) -> Option<u32> {
    let t = tables(l);
    if t.ext3.is_empty() || !(0x21..=0x7E).contains(&row) || !(0x21..=0x7E).contains(&cell) {
        return None;
    }
    let cp = u16_at(
        t.ext3,
        usize::from(row - 0x21) * 94 + usize::from(cell - 0x21),
    );
    (cp != ILLEGAL).then_some(u32::from(cp))
}

/// The byte sequence (big-endian in a `u32`) #3789 codec `l` encodes `cp` to,
/// or 0.
fn rev_code(l: usize, cp: u32) -> u32 {
    if cp > 0xFFFF {
        return 0;
    }
    let t = tables(l);
    let page = usize::from(t.rev_index[(cp >> 8) as usize]);
    if page == 0 {
        0
    } else {
        t.rev_pages[(page - 1) * 256 + (cp & 255) as usize]
    }
}

// ── Decoding (#3789 codecs) ──────────────────────────────────────────────────

/// One decoding step at the start of the remaining input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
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

/// Decode one character from the start of `input` (which must not be empty)
/// with #3789 codec `l`.
fn legacy_decode_char(l: usize, input: &[u8]) -> Step {
    let t = tables(l);
    let b = input[0];
    let s = u16_at(t.single, usize::from(b));
    if s < LEAD {
        return Step::Char(u32::from(s), 1);
    }
    if s == ILLEGAL {
        return Step::Illegal(1);
    }
    let kind = LEGACY_SPECS[l].kind;
    let need = if kind == LegacyKind::EucJp && b == 0x8F {
        3
    } else {
        2
    };
    if input.len() < need {
        return Step::TooFew;
    }
    let b2 = input[1];
    match kind {
        LegacyKind::EucKr if b == KR_JAMO_FIRST && b2 == KR_JAMO_FILLER => {
            return euc_kr_jamo(input);
        }
        LegacyKind::Gb18030 if (0x30..=0x39).contains(&b2) => return gb18030_four(t, input),
        LegacyKind::EucJp if b == 0x8F => {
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
    let (lead, trail) = (usize::from(b), usize::from(b2));
    if (t.lead_lo..=t.lead_hi).contains(&lead) && (t.trail_lo..=t.trail_hi).contains(&trail) {
        let cp = u16_at(
            t.dec2,
            (lead - t.lead_lo) * (t.trail_hi - t.trail_lo + 1) + (trail - t.trail_lo),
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

// ── Encoding (#3789 codecs) ──────────────────────────────────────────────────

const KR_U2C_CHOSEONG: [u8; 19] = [
    0xA1, 0xA2, 0xA4, 0xA7, 0xA8, 0xA9, 0xB1, 0xB2, 0xB3, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBB,
    0xBC, 0xBD, 0xBE,
];
const KR_U2C_JONGSEONG: [u8; 28] = [
    0xD4, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF, 0xB0,
    0xB1, 0xB2, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE,
];

/// Append the encoding of `cp` with #3789 codec `l` to `out`; false if the
/// codec cannot encode it.
fn legacy_encode_char(l: usize, cp: u32, out: &mut Vec<u8>) -> bool {
    if cp < 0x80 {
        out.push(cp as u8);
        return true;
    }
    let kind = LEGACY_SPECS[l].kind;
    if cp > 0xFFFF {
        if kind == LegacyKind::Gb18030 && cp <= 0x10FFFF {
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
    let code = rev_code(l, cp);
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
    if kind == LegacyKind::EucKr && (0xAC00..=0xD7A3).contains(&cp) {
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

// ── Interpreter-free entry points ────────────────────────────────────────────

/// The marker error telling the caller to retry through the `codecs` registry.
fn defer_to_registry(encoding: &str) -> PyError {
    PyError::named("LookupError", format!("unknown encoding: {encoding}"))
}

fn internal_codec_error() -> PyError {
    PyError::named("RuntimeError", "internal codec error".to_string())
}

/// Decode `bytes` with codec `idx` (`bytes.decode(encoding, errors)`), the
/// `MultibyteCodec.decode` loop with the `strict` / `ignore` / `replace`
/// handlers.
pub fn decode(idx: usize, bytes: &[u8], encoding: &str, errors: &str) -> Result<Value> {
    if !matches!(errors, "strict" | "ignore" | "replace") {
        return Err(defer_to_registry(encoding));
    }
    if ascii_identity(idx) && bytes.is_ascii() {
        return Ok(Value::string(
            std::str::from_utf8(bytes).unwrap_or_default(),
        ));
    }
    let mut out = String::with_capacity(bytes.len());
    let mut state: State = [0; 8];
    decinit(idx, &mut state);
    let mut inpos = 0;
    while inpos < bytes.len() {
        let (esize, reason) = match decode_step(idx, &mut state, bytes, &mut inpos, &mut out) {
            Ok(()) => break,
            Err(MbErr::Illegal(n)) => (n, REASON_ILLEGAL),
            Err(MbErr::TooFew) => (bytes.len() - inpos, REASON_INCOMPLETE),
            Err(MbErr::TooSmall | MbErr::Internal) => return Err(internal_codec_error()),
        };
        match errors {
            "strict" => {
                return Err(PyError::new(PyErrorKind::UnicodeDecodeError {
                    encoding: name(idx).to_string(),
                    object: bytes.to_vec(),
                    start: inpos,
                    end: inpos + esize,
                    reason: reason.to_string(),
                }));
            }
            "replace" => out.push('\u{FFFD}'),
            _ => {}
        }
        inpos += esize;
    }
    Ok(Value::string(out))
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

/// Encode `source` with codec `idx` (`str.encode(encoding, errors)`), the
/// `MultibyteCodec.encode` loop with the `strict` / `ignore` / `replace`
/// handlers and the `backslashreplace` / `xmlcharrefreplace` callbacks.
pub fn encode(idx: usize, source: &str, encoding: &str, errors: &str) -> Result<Value> {
    let escape: Option<fn(u32) -> String> = match errors {
        "strict" | "ignore" | "replace" => None,
        "backslashreplace" => Some(escape_codepoint),
        "xmlcharrefreplace" => Some(|cp| format!("&#{cp};")),
        _ => return Err(defer_to_registry(encoding)),
    };
    if ascii_identity(idx) && source.is_ascii() {
        return Ok(Value::bytes(source.as_bytes().to_vec()));
    }
    if CODECS[idx].kind == Kind::Hz && source.contains('~') {
        // The output of a `~` depends on CPython's output buffer growth,
        // which the registry path emulates (see `encode_step`).
        return Err(defer_to_registry(encoding));
    }
    let cps: Vec<u32> = cesu8_codepoints(source).collect();
    let mut out = Vec::with_capacity(cps.len() * 2 + 16);
    let mut state: State = [0; 8];
    encinit(idx, &mut state);
    let flags = MBENC_FLUSH | MBENC_RESET;
    let mut inpos = 0;
    while inpos < cps.len() {
        let esize = match encode_step(
            idx,
            &mut state,
            &cps,
            &mut inpos,
            &mut out,
            flags,
            usize::MAX,
        ) {
            Ok(()) => break,
            Err(MbErr::Illegal(n)) => n,
            // Unreachable while flushing; the registry path ports it exactly.
            Err(MbErr::TooFew) => return Err(defer_to_registry(encoding)),
            Err(MbErr::TooSmall | MbErr::Internal) => return Err(internal_codec_error()),
        };
        let end = (inpos + esize).min(cps.len());
        if let Some(escape) = escape {
            // The callback's replacement is encoded strictly with the codec
            // (`MBENC_FLUSH`, sharing the shift state).
            let rep: Vec<u32> = cps[inpos..end]
                .iter()
                .flat_map(|&cp| escape(cp).into_bytes())
                .map(u32::from)
                .collect();
            let mut rpos = 0;
            if encode_step(
                idx,
                &mut state,
                &rep,
                &mut rpos,
                &mut out,
                MBENC_FLUSH,
                usize::MAX,
            )
            .is_err()
            {
                return Err(defer_to_registry(encoding));
            }
            inpos = end;
            continue;
        }
        match errors {
            "strict" => {
                return Err(PyError::new(PyErrorKind::UnicodeEncodeError {
                    encoding: name(idx).to_string(),
                    object: source.to_string(),
                    start: inpos,
                    end: inpos + esize,
                    reason: REASON_ILLEGAL.to_string(),
                }));
            }
            "replace" => encode_replacement_mark(idx, &mut state, &mut out),
            _ => {}
        }
        inpos += esize;
    }
    if encreset(idx, &mut state, &mut out, usize::MAX).is_err() {
        return Err(internal_codec_error());
    }
    Ok(Value::bytes(out))
}
