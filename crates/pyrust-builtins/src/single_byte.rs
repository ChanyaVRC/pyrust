//! Native single-byte charmap code pages (`cp437`, `iso8859-2`, `koi8-r`,
//! `cp037`, ...), issue #3788.
//!
//! CPython implements each of these as a generated `encodings.<codec>` module
//! that calls `codecs.charmap_encode` / `charmap_decode` with a 256-entry
//! decoding table.  The tables below were extracted from CPython 3.12.3 and the
//! encoder is the exact inverse of the decoder (verified against CPython's
//! `encode` for every code point).
//!
//! This module is interpreter-free: it serves `str.encode`, `bytes.decode`,
//! `open(..., encoding=...)` and the `codecs` module's table lookups.  Only the
//! built-in error handlers whose result does not need the interpreter are
//! applied here; any other handler (`namereplace`, `register_error` handlers,
//! ...) is reported with the same `LookupError: unknown encoding` the other
//! native tables use, which makes the interpreter retry through the `codecs`
//! registry where every handler is available.

use std::sync::OnceLock;

use pyrust_core::{PyError, PyErrorKind, Result, Value, cesu8_codepoints, cesu8_encode_codepoint};

mod tables;

pub use tables::{CODECS, COUNT, SingleByteEntry, UNDEFINED, find_normalized};

/// `encodings.normalize_encoding` (plus lower-casing, as `codecs.lookup` does).
pub(crate) fn normalize(encoding: &str) -> String {
    let mut out = String::with_capacity(encoding.len());
    let mut punct = false;
    for c in encoding.chars() {
        if c.is_alphanumeric() || c == '.' {
            if punct && !out.is_empty() {
                out.push('_');
            }
            if c.is_ascii() {
                out.push(c.to_ascii_lowercase());
            }
            punct = false;
        } else {
            punct = true;
        }
    }
    out
}

/// Index into [`CODECS`] of the code page `encoding` names (module name or any
/// `encodings.aliases` alias), or `None`.
pub fn find(encoding: &str) -> Option<usize> {
    find_normalized(&normalize(encoding))
}

/// Inverse of one decoding table.
struct Reverse {
    /// Bytes `0..128` decode to themselves and no other byte decodes to an
    /// ASCII code point, so code points below 128 encode to themselves.
    ascii_identity: bool,
    /// `(code point, byte)` sorted by code point.  CPython's encoding map keeps
    /// the *last* byte when a code point is decoded from several bytes.
    pairs: Box<[(u16, u8)]>,
}

static REVERSE: [OnceLock<Reverse>; COUNT] = [const { OnceLock::new() }; COUNT];

fn reverse(idx: usize) -> &'static Reverse {
    REVERSE[idx].get_or_init(|| {
        let table = CODECS[idx].table;
        let ascii_identity = (0..128).all(|i| usize::from(table[i]) == i)
            && table[128..].iter().all(|&cp| cp >= 0x80);
        let mut pairs: Vec<(u16, u8)> = Vec::with_capacity(256);
        for (byte, &cp) in table.iter().enumerate() {
            if cp != UNDEFINED {
                pairs.push((cp, byte as u8));
            }
        }
        // Stable sort keeps equal code points in byte order; the last one wins.
        pairs.sort_by_key(|&(cp, _)| cp);
        let mut deduped: Vec<(u16, u8)> = Vec::with_capacity(pairs.len());
        for pair in pairs {
            match deduped.last_mut() {
                Some(last) if last.0 == pair.0 => *last = pair,
                _ => deduped.push(pair),
            }
        }
        Reverse {
            ascii_identity,
            pairs: deduped.into_boxed_slice(),
        }
    })
}

/// True when ASCII text encodes to the same bytes in code page `idx`.
pub fn is_ascii_compatible(idx: usize) -> bool {
    reverse(idx).ascii_identity
}

/// The byte that code point `cp` encodes to in code page `idx`.
pub fn encode_cp(idx: usize, cp: u32) -> Option<u8> {
    encode_cp_in(reverse(idx), cp)
}

fn encode_cp_in(rev: &Reverse, cp: u32) -> Option<u8> {
    if cp < 0x80 && rev.ascii_identity {
        return Some(cp as u8);
    }
    let cp = u16::try_from(cp).ok()?;
    rev.pairs
        .binary_search_by_key(&cp, |&(c, _)| c)
        .ok()
        .map(|i| rev.pairs[i].1)
}

/// The code point byte `byte` decodes to in code page `idx`, if defined.
pub fn decode_byte(idx: usize, byte: u8) -> Option<char> {
    let cp = CODECS[idx].table[usize::from(byte)];
    if cp == UNDEFINED {
        None
    } else {
        char::from_u32(u32::from(cp))
    }
}

/// `encodings.<module>.decoding_table` of the code page named `codec_name`
/// (`CodecInfo.name`): 256 characters, U+FFFE for an undefined byte.
pub fn decoding_table_string(codec_name: &str) -> Option<String> {
    let entry = CODECS.iter().find(|e| e.name == codec_name)?;
    Some(
        entry
            .table
            .iter()
            .map(|&cp| char::from_u32(u32::from(cp)).unwrap_or('\u{fffe}'))
            .collect(),
    )
}

/// The marker error telling the caller to retry through the `codecs` registry.
fn defer_to_registry(encoding: &str) -> PyError {
    PyError::named("LookupError", format!("unknown encoding: {encoding}"))
}

fn escape_codepoint(cp: u32) -> String {
    if cp < 0x100 {
        format!("\\x{cp:02x}")
    } else if cp < 0x10000 {
        format!("\\u{cp:04x}")
    } else {
        format!("\\U{cp:08x}")
    }
}

/// Decode `bytes` with code page `idx` (`bytes.decode(encoding, errors)`).
pub fn decode(idx: usize, bytes: &[u8], encoding: &str, errors: &str) -> Result<Value> {
    let table = CODECS[idx].table;
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let cp = table[usize::from(b)];
        if cp != UNDEFINED
            && let Some(ch) = char::from_u32(u32::from(cp))
        {
            out.push(ch);
            i += 1;
            continue;
        }
        match errors {
            "strict" => {
                return Err(PyError::new(PyErrorKind::UnicodeDecodeError {
                    encoding: "charmap".to_string(),
                    object: bytes.to_vec(),
                    start: i,
                    end: i + 1,
                    reason: "character maps to <undefined>".to_string(),
                }));
            }
            "ignore" => {}
            "replace" => out.push('\u{FFFD}'),
            "backslashreplace" => out.push_str(&format!("\\x{b:02x}")),
            // Only bytes >= 0x80 can be escaped; anything else re-raises.
            "surrogateescape" if b >= 0x80 => {
                out.push_str(&cesu8_encode_codepoint(0xDC00 + u32::from(b)));
            }
            "surrogateescape" => {
                return Err(PyError::new(PyErrorKind::UnicodeDecodeError {
                    encoding: "charmap".to_string(),
                    object: bytes.to_vec(),
                    start: i,
                    end: i + 1,
                    reason: "character maps to <undefined>".to_string(),
                }));
            }
            _ => return Err(defer_to_registry(encoding)),
        }
        i += 1;
    }
    Ok(Value::string(out))
}

/// Encode `source` with code page `idx` (`str.encode(encoding, errors)`).
pub fn encode(idx: usize, source: &str, encoding: &str, errors: &str) -> Result<Value> {
    let rev = reverse(idx);
    if rev.ascii_identity && source.is_ascii() {
        return Ok(Value::bytes(source.as_bytes().to_vec()));
    }
    let cps: Vec<u32> = cesu8_codepoints(source).collect();
    let mut out = Vec::with_capacity(cps.len());
    let mut i = 0;
    while i < cps.len() {
        if let Some(b) = encode_cp_in(rev, cps[i]) {
            out.push(b);
            i += 1;
            continue;
        }
        // CPython hands the whole run of unencodable code points to the handler.
        let mut j = i + 1;
        while j < cps.len() && encode_cp_in(rev, cps[j]).is_none() {
            j += 1;
        }
        let strict_error = || {
            PyError::new(PyErrorKind::UnicodeEncodeError {
                encoding: "charmap".to_string(),
                object: source.to_string(),
                start: i,
                end: j,
                reason: "character maps to <undefined>".to_string(),
            })
        };
        // The replacement text is itself encoded with the code page, so it is
        // not ASCII for EBCDIC pages; failing to encode it re-raises.
        let encode_replacement = |text: &str| -> Option<Vec<u8>> {
            text.chars()
                .map(|c| encode_cp_in(rev, u32::from(c)))
                .collect()
        };
        match errors {
            "strict" | "surrogatepass" => return Err(strict_error()),
            "ignore" => {}
            "replace" => {
                let rep = "?".repeat(j - i);
                out.extend(encode_replacement(&rep).ok_or_else(strict_error)?);
            }
            "backslashreplace" => {
                let rep: String = cps[i..j].iter().map(|&cp| escape_codepoint(cp)).collect();
                out.extend(encode_replacement(&rep).ok_or_else(strict_error)?);
            }
            "xmlcharrefreplace" => {
                let rep: String = cps[i..j].iter().map(|cp| format!("&#{cp};")).collect();
                out.extend(encode_replacement(&rep).ok_or_else(strict_error)?);
            }
            // All-or-nothing over the run, as CPython's handler.
            "surrogateescape" => {
                if !cps[i..j].iter().all(|cp| (0xDC80..=0xDCFF).contains(cp)) {
                    return Err(strict_error());
                }
                out.extend(cps[i..j].iter().map(|&cp| (cp - 0xDC00) as u8));
            }
            _ => return Err(defer_to_registry(encoding)),
        }
        i = j;
    }
    Ok(Value::bytes(out))
}
