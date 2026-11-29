//! Filter specifiers of `Modules/_lzmamodule.c`: the conversion of Python
//! filter dicts into filter chains (`lzma_filter_converter`,
//! `parse_filter_chain_spec`), their encoded properties
//! (`_encode_filter_properties` / `_decode_filter_properties`), and the
//! checks liblzma runs on a chain before it codes anything, with the
//! `lzma_ret` each failure maps to.  `lzma-rust2` only sees chains that
//! passed these checks.

use lzma_rust2::{EncodeMode, FilterConfig, LzmaOptions, MfType};

use crate::builtin_modules::bz2::support::{call, int_i64, type_error, value_error};
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, value_type_name_str};
use crate::value::{PyDict, PyKey, PyToPrimitive, Value, ValueKind};

use super::{LzmaRet, lzma_error};

pub(crate) const FILTER_LZMA1: u64 = 0x4000_0000_0000_0001;
pub(crate) const FILTER_LZMA2: u64 = 0x21;
pub(crate) const FILTER_DELTA: u64 = 0x03;
pub(crate) const FILTER_X86: u64 = 0x04;
pub(crate) const FILTER_POWERPC: u64 = 0x05;
pub(crate) const FILTER_IA64: u64 = 0x06;
pub(crate) const FILTER_ARM: u64 = 0x07;
pub(crate) const FILTER_ARMTHUMB: u64 = 0x08;
pub(crate) const FILTER_SPARC: u64 = 0x09;

pub(crate) const MF_HC3: u32 = 3;
pub(crate) const MF_HC4: u32 = 4;
pub(crate) const MF_BT2: u32 = 18;
pub(crate) const MF_BT3: u32 = 19;
pub(crate) const MF_BT4: u32 = 20;

pub(crate) const MODE_FAST: u32 = 1;
pub(crate) const MODE_NORMAL: u32 = 2;

pub(crate) const PRESET_DEFAULT: u32 = 6;
pub(crate) const PRESET_EXTREME: u32 = 0x8000_0000;

/// `LZMA_FILTERS_MAX`.
const FILTERS_MAX: usize = 4;
/// `LZMA_DICT_SIZE_MIN`.
pub(crate) const DICT_SIZE_MIN: u32 = 4096;
/// The largest dictionary liblzma's LZ encoder accepts (1.5 GiB).
const ENCODER_DICT_SIZE_MAX: u32 = (1 << 30) + (1 << 29);
/// `LZMA_FILTER_RESERVED_START`: IDs from here on cannot appear in `.xz`.
const FILTER_RESERVED_START: u64 = 1 << 62;

// ---------------------------------------------------------------------------
// Argument conversions
// ---------------------------------------------------------------------------

/// `PyLong_AsUnsignedLongLong`: an exact `int` (no `__index__`).
pub(crate) fn ulonglong(value: &Value) -> Result<u64> {
    let negative = || PyError::named("OverflowError", "can't convert negative int to unsigned");
    let backing;
    let value = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => value,
        _ => match crate::interpreter::builtin_data_backing(value) {
            Some(b) => {
                backing = b;
                &backing
            }
            None => return Err(type_error("an integer is required")),
        },
    };
    match value.kind() {
        ValueKind::Bool(b) => Ok(u64::from(b)),
        ValueKind::Int(n) => u64::try_from(n).map_err(|_| negative()),
        ValueKind::BigInt(n) if n.sign() == num_bigint::Sign::Minus => Err(negative()),
        ValueKind::BigInt(n) => n
            .to_u64()
            .ok_or_else(|| PyError::named("OverflowError", "int too big to convert")),
        _ => Err(type_error("an integer is required")),
    }
}

/// `uint32_converter` (and the enum converters, whose types are 32-bit).
pub(crate) fn uint32(value: &Value) -> Result<u32> {
    let n = ulonglong(value)?;
    u32::try_from(n)
        .map_err(|_| PyError::named("OverflowError", "Value too large for uint32_t type"))
}

// ---------------------------------------------------------------------------
// Filter chains
// ---------------------------------------------------------------------------

/// `lzma_options_lzma`, as `lzma_lzma_preset` fills it in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LzmaOpts {
    pub(crate) dict_size: u32,
    pub(crate) lc: u32,
    pub(crate) lp: u32,
    pub(crate) pb: u32,
    pub(crate) mode: u32,
    pub(crate) nice_len: u32,
    pub(crate) mf: u32,
    pub(crate) depth: u32,
}

impl LzmaOpts {
    /// `lzma_lzma_preset`: `None` for an invalid preset.
    pub(crate) fn from_preset(preset: u32) -> Option<Self> {
        let level = preset & 0x1F;
        let flags = preset & !0x1F;
        if level > 9 || flags & !PRESET_EXTREME != 0 {
            return None;
        }
        const DICT_POW2: [u32; 10] = [18, 20, 21, 22, 22, 23, 23, 24, 25, 26];
        let mut opts = if level <= 3 {
            const DEPTHS: [u32; 4] = [4, 8, 24, 48];
            Self {
                dict_size: 1 << DICT_POW2[level as usize],
                lc: 3,
                lp: 0,
                pb: 2,
                mode: MODE_FAST,
                nice_len: if level <= 1 { 128 } else { 273 },
                mf: if level == 0 { MF_HC3 } else { MF_HC4 },
                depth: DEPTHS[level as usize],
            }
        } else {
            Self {
                dict_size: 1 << DICT_POW2[level as usize],
                lc: 3,
                lp: 0,
                pb: 2,
                mode: MODE_NORMAL,
                nice_len: match level {
                    4 => 16,
                    5 => 32,
                    _ => 64,
                },
                mf: MF_BT4,
                depth: 0,
            }
        };
        if flags & PRESET_EXTREME != 0 {
            opts.mode = MODE_NORMAL;
            opts.mf = MF_BT4;
            if level == 3 || level == 5 {
                opts.nice_len = 192;
                opts.depth = 0;
            } else {
                opts.nice_len = 273;
                opts.depth = 512;
            }
        }
        Some(opts)
    }

    /// `is_lclppb_valid`.
    pub(crate) fn lclppb_valid(&self) -> bool {
        self.lc <= 4 && self.lp <= 4 && self.lc + self.lp <= 4 && self.pb <= 4
    }

    /// The LZMA encoder's option checks (`is_options_valid` and the LZ
    /// encoder's dictionary, match length and match finder checks).
    fn encoder_valid(&self) -> bool {
        self.lclppb_valid()
            && (2..=273).contains(&self.nice_len)
            && (self.mode == MODE_FAST || self.mode == MODE_NORMAL)
            && (DICT_SIZE_MIN..=ENCODER_DICT_SIZE_MAX).contains(&self.dict_size)
            && matches!(self.mf, MF_HC3 | MF_HC4 | MF_BT2 | MF_BT3 | MF_BT4)
    }

    /// The `lzma-rust2` encoder options closest to these: it has only the
    /// HC4 and BT4 match finders and a larger minimum `nice_len`.
    pub(crate) fn to_encoder_options(&self) -> LzmaOptions {
        let mut opts = LzmaOptions::with_preset(6);
        opts.dict_size = self.dict_size;
        opts.lc = self.lc;
        opts.lp = self.lp;
        opts.pb = self.pb;
        opts.mode = if self.mode == MODE_FAST {
            EncodeMode::Fast
        } else {
            EncodeMode::Normal
        };
        opts.nice_len = self
            .nice_len
            .clamp(LzmaOptions::NICE_LEN_MIN, LzmaOptions::NICE_LEN_MAX);
        opts.mf = if matches!(self.mf, MF_HC3 | MF_HC4) {
            MfType::Hc4
        } else {
            MfType::Bt4
        };
        opts.depth_limit = i32::try_from(self.depth).unwrap_or(i32::MAX);
        opts
    }

    /// The `.lzma` header's dictionary size: rounded up to `2^n` or
    /// `2^n + 2^(n-1)` (`lzma_alone_encoder`).
    pub(crate) fn alone_dict_size(&self) -> u32 {
        let mut d = self.dict_size.wrapping_sub(1);
        d |= d >> 2;
        d |= d >> 3;
        d |= d >> 4;
        d |= d >> 8;
        d |= d >> 16;
        if d == u32::MAX { d } else { d + 1 }
    }
}

/// One parsed `lzma_filter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    Lzma1(LzmaOpts),
    Lzma2(LzmaOpts),
    Delta { dist: u32 },
    Bcj { id: u64, start_offset: u32 },
}

impl Filter {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Lzma1(_) => FILTER_LZMA1,
            Self::Lzma2(_) => FILTER_LZMA2,
            Self::Delta { .. } => FILTER_DELTA,
            Self::Bcj { id, .. } => *id,
        }
    }

    fn is_lzma(&self) -> bool {
        matches!(self, Self::Lzma1(_) | Self::Lzma2(_))
    }

    /// The `lzma-rust2` configuration of a delta or BCJ filter.
    pub(crate) fn pre_filter_config(&self) -> Option<FilterConfig> {
        Some(match *self {
            Self::Delta { dist } => FilterConfig::new_delta(dist),
            Self::Bcj { id, start_offset } => match id {
                FILTER_X86 => FilterConfig::new_bcj_x86(start_offset),
                FILTER_POWERPC => FilterConfig::new_bcj_ppc(start_offset),
                FILTER_IA64 => FilterConfig::new_bcj_ia64(start_offset),
                FILTER_ARM => FilterConfig::new_bcj_arm(start_offset),
                FILTER_ARMTHUMB => FilterConfig::new_bcj_arm_thumb(start_offset),
                _ => FilterConfig::new_bcj_sparc(start_offset),
            },
            Self::Lzma1(_) | Self::Lzma2(_) => return None,
        })
    }

    /// The init-time option checks of the filter's coder.
    fn coder_check(&self, encoder: bool) -> std::result::Result<(), LzmaRet> {
        match self {
            Self::Lzma1(opts) if !encoder => {
                // `lzma_lzma_decoder_init`.
                if opts.lclppb_valid() {
                    Ok(())
                } else {
                    Err(LzmaRet::ProgError)
                }
            }
            Self::Lzma1(opts) | Self::Lzma2(opts) => {
                if !encoder || opts.encoder_valid() {
                    Ok(())
                } else {
                    Err(LzmaRet::OptionsError)
                }
            }
            Self::Delta { dist } => {
                if (1..=256).contains(dist) {
                    Ok(())
                } else {
                    Err(LzmaRet::OptionsError)
                }
            }
            Self::Bcj { id, start_offset } => {
                let alignment = match *id {
                    FILTER_POWERPC | FILTER_ARM | FILTER_SPARC => 4,
                    FILTER_IA64 => 16,
                    FILTER_ARMTHUMB => 2,
                    _ => 1,
                };
                if start_offset % alignment == 0 {
                    Ok(())
                } else {
                    Err(LzmaRet::OptionsError)
                }
            }
        }
    }
}

/// `validate_chain` plus the coder initialisation of `lzma_raw_coder_init`
/// (the encoder initialises the chain from its last filter).
pub(crate) fn check_raw_chain(chain: &[Filter], encoder: bool) -> std::result::Result<(), LzmaRet> {
    if chain.is_empty() {
        return Err(LzmaRet::ProgError);
    }
    let mut non_last_ok = true;
    let mut last_ok = false;
    let mut changes_size = 0;
    for filter in chain {
        if !non_last_ok {
            return Err(LzmaRet::OptionsError);
        }
        non_last_ok = !filter.is_lzma();
        last_ok = filter.is_lzma();
        changes_size += usize::from(filter.is_lzma());
    }
    if chain.len() > FILTERS_MAX || !last_ok || changes_size > 3 {
        return Err(LzmaRet::OptionsError);
    }
    if encoder {
        chain.iter().rev().try_for_each(|f| f.coder_check(true))
    } else {
        chain.iter().try_for_each(|f| f.coder_check(false))
    }
}

/// `lzma_block_header_size`'s filter checks: `.xz` blocks cannot hold
/// filters with reserved IDs (LZMA1).
pub(crate) fn check_block_chain(chain: &[Filter]) -> std::result::Result<(), LzmaRet> {
    if chain.is_empty() || chain.iter().any(|f| f.id() >= FILTER_RESERVED_START) {
        return Err(LzmaRet::ProgError);
    }
    Ok(())
}

/// The plain `dict` behind a filter specifier (`PyArg_ParseTupleAndKeywords`
/// requires a real dict for its keyword arguments).
fn spec_dict(spec: &Value) -> Option<PyDict> {
    if let Some(dict) = spec.as_dict() {
        return Some(dict.clone());
    }
    crate::interpreter::builtin_data_backing(spec)
        .and_then(|backing| backing.as_dict().map(|dict| dict.clone()))
}

/// `PyMapping_Check(spec)`: the type has a `__getitem__`.
fn is_mapping(interp: &mut Interpreter, spec: &Value) -> Result<bool> {
    Ok(match spec.kind() {
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_) => false,
        ValueKind::BigInt(_) => false,
        ValueKind::Dict(_) | ValueKind::List(_) | ValueKind::Tuple(_) => true,
        ValueKind::Str(_) | ValueKind::Bytes(_) => true,
        _ => {
            let ty = call(
                interp,
                Value::builtin_function("type"),
                std::slice::from_ref(spec),
            )?;
            crate::builtin_modules::bz2::support::hasattr(interp, &ty, "__getitem__")?
        }
    })
}

/// `PyMapping_GetItemString(spec, key)`; `Ok(None)` on `KeyError`.
fn mapping_item(interp: &mut Interpreter, spec: &Value, key: &str) -> Result<Option<Value>> {
    if let Some(dict) = spec.as_dict() {
        return Ok(dict.get(&PyKey::str_from(key)).cloned());
    }
    let looked_up =
        crate::builtin_modules::bz2::support::try_except(interp, "KeyError", |interp| {
            crate::builtin_modules::operator::getitem_value(
                interp,
                spec.clone(),
                Value::string(key),
            )
        })?;
    Ok(looked_up.ok())
}

/// `PyArg_ParseTupleAndKeywords(empty_tuple, spec, "|O...O&", optnames)` for
/// the options of one filter: every key must be one of `names` and every
/// converted value a `uint32_t`; any failure is the caller's `ValueError`.
fn parse_options(
    spec: &Value,
    names: &[&str],
    what: &str,
    mut store: impl FnMut(&str, u32),
) -> Result<()> {
    let invalid = || value_error(format!("Invalid filter specifier for {what} filter"));
    let Some(dict) = spec_dict(spec) else {
        return Err(invalid());
    };
    for (key, value) in &dict {
        let PyKey::Str(key) = key else {
            return Err(invalid());
        };
        let Some(name) = key.as_str() else {
            return Err(invalid());
        };
        if !names.contains(&name) {
            return Err(invalid());
        }
        // `id` and `preset` are parsed with `O` (no conversion here).
        if name == "id" || name == "preset" {
            continue;
        }
        let n = uint32(value).map_err(|_| invalid())?;
        store(name, n);
    }
    Ok(())
}

/// `parse_filter_spec_lzma`.
fn parse_lzma(interp: &mut Interpreter, spec: &Value) -> Result<LzmaOpts> {
    let preset = match mapping_item(interp, spec, "preset")? {
        Some(value) => uint32(&value)?,
        None => PRESET_DEFAULT,
    };
    let Some(mut opts) = LzmaOpts::from_preset(preset) else {
        return Err(lzma_error(format!("Invalid compression preset: {preset}")));
    };
    parse_options(
        spec,
        &[
            "id",
            "preset",
            "dict_size",
            "lc",
            "lp",
            "pb",
            "mode",
            "nice_len",
            "mf",
            "depth",
        ],
        "LZMA",
        |name, n| match name {
            "dict_size" => opts.dict_size = n,
            "lc" => opts.lc = n,
            "lp" => opts.lp = n,
            "pb" => opts.pb = n,
            "mode" => opts.mode = n,
            "nice_len" => opts.nice_len = n,
            "mf" => opts.mf = n,
            _ => opts.depth = n,
        },
    )?;
    Ok(opts)
}

/// `lzma_filter_converter`.
pub(crate) fn parse_filter(interp: &mut Interpreter, spec: &Value) -> Result<Filter> {
    if !is_mapping(interp, spec)? {
        return Err(type_error(
            "Filter specifier must be a dict or dict-like object",
        ));
    }
    let Some(id) = mapping_item(interp, spec, "id")? else {
        return Err(value_error("Filter specifier must have an \"id\" entry"));
    };
    let id = ulonglong(&id)?;
    match id {
        FILTER_LZMA1 => Ok(Filter::Lzma1(parse_lzma(interp, spec)?)),
        FILTER_LZMA2 => Ok(Filter::Lzma2(parse_lzma(interp, spec)?)),
        FILTER_DELTA => {
            let mut dist = 1;
            parse_options(spec, &["id", "dist"], "delta", |_, n| dist = n)?;
            Ok(Filter::Delta { dist })
        }
        FILTER_X86 | FILTER_POWERPC | FILTER_IA64 | FILTER_ARM | FILTER_ARMTHUMB | FILTER_SPARC => {
            let mut start_offset = 0;
            parse_options(spec, &["id", "start_offset"], "BCJ", |_, n| {
                start_offset = n;
            })?;
            Ok(Filter::Bcj { id, start_offset })
        }
        _ => Err(value_error(format!("Invalid filter ID: {id}"))),
    }
}

/// `parse_filter_chain_spec`.
pub(crate) fn parse_chain(interp: &mut Interpreter, specs: &Value) -> Result<Vec<Filter>> {
    let items: Vec<Value> = match specs.kind() {
        ValueKind::List(items) => items.clone(),
        ValueKind::Tuple(items) => items.to_vec(),
        ValueKind::Dict(_) => {
            return Err(type_error(format!(
                "{} is not a sequence",
                value_type_name_str(specs)
            )));
        }
        _ => {
            let len = call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(specs),
            )?;
            let len = int_i64(&len).unwrap_or(0);
            if usize::try_from(len).is_ok_and(|n| n > FILTERS_MAX) {
                return Err(too_many_filters());
            }
            let mut items = Vec::new();
            for i in 0..len {
                items.push(crate::builtin_modules::operator::getitem_value(
                    interp,
                    specs.clone(),
                    Value::int(i),
                )?);
            }
            items
        }
    };
    if items.len() > FILTERS_MAX {
        return Err(too_many_filters());
    }
    items
        .iter()
        .map(|spec| parse_filter(interp, spec))
        .collect()
}

fn too_many_filters() -> PyError {
    value_error(format!(
        "Too many filters - liblzma supports a maximum of {FILTERS_MAX}"
    ))
}

// ---------------------------------------------------------------------------
// Encoded properties
// ---------------------------------------------------------------------------

/// The LZMA2 dictionary-size byte (`lzma_lzma2_props_encode`).
fn lzma2_dict_byte(dict_size: u32) -> u8 {
    let mut d = dict_size.max(DICT_SIZE_MIN) - 1;
    d |= d >> 2;
    d |= d >> 3;
    d |= d >> 4;
    d |= d >> 8;
    d |= d >> 16;
    if d == u32::MAX {
        40
    } else {
        // `get_dist_slot(d + 1) - 24`.
        let n = d + 1;
        let bits = 31 - n.leading_zeros();
        let slot = (bits << 1) | ((n >> (bits - 1)) & 1);
        (slot - 24) as u8
    }
}

/// `lzma_properties_encode` (after `lzma_properties_size`).
pub(crate) fn encode_properties(filter: &Filter) -> std::result::Result<Vec<u8>, LzmaRet> {
    match filter {
        Filter::Lzma1(opts) => {
            if !opts.lclppb_valid() {
                return Err(LzmaRet::ProgError);
            }
            let props = ((opts.pb * 5 + opts.lp) * 9 + opts.lc) as u8;
            let mut out = vec![props];
            out.extend_from_slice(&opts.dict_size.to_le_bytes());
            Ok(out)
        }
        Filter::Lzma2(opts) => Ok(vec![lzma2_dict_byte(opts.dict_size)]),
        Filter::Delta { dist } => {
            if !(1..=256).contains(dist) {
                return Err(LzmaRet::ProgError);
            }
            Ok(vec![(dist - 1) as u8])
        }
        Filter::Bcj { start_offset, .. } => Ok(if *start_offset == 0 {
            Vec::new()
        } else {
            start_offset.to_le_bytes().to_vec()
        }),
    }
}

/// `lzma_properties_decode` + `build_filter_spec`: the filter dict.
pub(crate) fn decode_properties(id: u64, props: &[u8]) -> std::result::Result<Value, LzmaRet> {
    let mut fields: Vec<(&str, u64)> = vec![("id", id)];
    match id {
        FILTER_LZMA1 => {
            let [byte, d0, d1, d2, d3] = props else {
                return Err(LzmaRet::OptionsError);
            };
            if *byte > (4 * 5 + 4) * 9 + 8 {
                return Err(LzmaRet::OptionsError);
            }
            let pb = byte / (9 * 5);
            let rest = byte - pb * 9 * 5;
            let lp = rest / 9;
            let lc = rest - lp * 9;
            if lc + lp > 4 {
                return Err(LzmaRet::OptionsError);
            }
            fields.extend([
                ("lc", u64::from(lc)),
                ("lp", u64::from(lp)),
                ("pb", u64::from(pb)),
                (
                    "dict_size",
                    u64::from(u32::from_le_bytes([*d0, *d1, *d2, *d3])),
                ),
            ]);
        }
        FILTER_LZMA2 => {
            let [byte] = props else {
                return Err(LzmaRet::OptionsError);
            };
            if byte & 0xC0 != 0 || *byte > 40 {
                return Err(LzmaRet::OptionsError);
            }
            let dict_size = if *byte == 40 {
                u32::MAX
            } else {
                (2 | u32::from(byte & 1)) << (byte / 2 + 11)
            };
            fields.push(("dict_size", u64::from(dict_size)));
        }
        FILTER_DELTA => {
            let [byte] = props else {
                return Err(LzmaRet::OptionsError);
            };
            fields.push(("dist", u64::from(*byte) + 1));
        }
        FILTER_X86 | FILTER_POWERPC | FILTER_IA64 | FILTER_ARM | FILTER_ARMTHUMB | FILTER_SPARC => {
            match props {
                [] => {}
                [a, b, c, d] => {
                    let start_offset = u32::from_le_bytes([*a, *b, *c, *d]);
                    if start_offset != 0 {
                        fields.push(("start_offset", u64::from(start_offset)));
                    }
                }
                _ => return Err(LzmaRet::OptionsError),
            }
        }
        _ => return Err(LzmaRet::OptionsError),
    }
    let mut dict = PyDict::default();
    for (key, value) in fields {
        // Every field fits an `i64` (the largest is `FILTER_LZMA1`).
        dict.insert(PyKey::str_from(key), Value::int(value as i64));
    }
    Ok(Value::dict(dict))
}
