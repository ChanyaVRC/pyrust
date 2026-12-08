// `aifc` module — 100% native Rust implementation of Python 3.12.3's
// deprecated PEP 594 AIFF / AIFF-C audio file reader and writer (issue #3998).
//
// Provides `Error`, `_aifc_params`, `Chunk`, `Aifc_read`, `Aifc_write`,
// `open`, `_AIFC_version`, `_HUGE_VAL`, big-endian 80-bit IEEE 754 extended
// float helpers, compression via `audioop` (`NONE`, `ULAW`/`ulaw`,
// `ALAW`/`alaw`, `G722`, `sowt`/`SOWT`), markers, and `DeprecationWarning`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::audioop::{
    adpcm2lin_bytes, alaw2lin_bytes, byteswap_bytes, emit_pep594_deprecation, lin2adpcm_bytes,
    lin2alaw_bytes, lin2ulaw_bytes, ulaw2lin_bytes,
};
use crate::builtin_modules::bz2::support::call_kw;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    FromValue, OptValueRef, OptionalArg, PyBool, PyBytesLike, PyIndex, PyNumber, PyValue,
    PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyModule, Value, ValueKind};

const AIFC_VERSION: i64 = 0xA280_5140;
const HUGE_VAL: f64 = 1.797_693_134_862_31e308;

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    emit_pep594_deprecation(interp, "aifc")?;
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let params_cls = call_kw(
        interp,
        namedtuple,
        &[
            Value::string("_aifc_params"),
            Value::string("nchannels sampwidth framerate nframes comptype compname"),
        ],
        &[("module", Value::string("aifc"))],
    )?;
    module
        .borrow_mut()
        .insert_attr("_aifc_params".to_string(), params_cls);
    Ok(())
}

fn make_aifc_params(interp: &mut Interpreter, args: &[Value]) -> Result<Value> {
    let m = interp.load_module("aifc")?;
    let cls = interp.get_attr(&m, "_aifc_params")?;
    call_pos(interp, cls, args)
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let f = interp.get_attr(obj, method)?;
    call_pos(interp, f, args)
}

fn raise_aifc_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("aifc")
        && let Ok(err_cls) = interp.get_attr(&m, "Error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

fn emit_user_warning(interp: &mut Interpreter, msg: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    call_pos(interp, warn_fn, &[Value::string(msg)])?;
    Ok(())
}

fn fp_read(interp: &mut Interpreter, fp: &Value, n: usize) -> Result<Vec<u8>> {
    let val = call_method(interp, fp, "read", &[Value::int(n as i64)])?;
    let bytes = PyBytesLike::try_from_value_with_interp(interp, &val, "read", "data")?;
    Ok(bytes.as_bytes().to_vec())
}

fn fp_read_exact(interp: &mut Interpreter, fp: &Value, n: usize) -> Result<Vec<u8>> {
    let data = fp_read(interp, fp, n)?;
    if data.len() < n {
        return Err(PyError::named("EOFError", ""));
    }
    Ok(data)
}

fn fp_write(interp: &mut Interpreter, fp: &Value, data: &[u8]) -> Result<()> {
    call_method(interp, fp, "write", &[Value::bytes(data.to_vec())])?;
    Ok(())
}

fn fp_tell(interp: &mut Interpreter, fp: &Value) -> Option<u64> {
    let val = call_method(interp, fp, "tell", &[]).ok()?;
    let pos = val.as_int()?;
    u64::try_from(pos).ok()
}

fn fp_seek(interp: &mut Interpreter, fp: &Value, offset: i64, whence: i64) -> Result<()> {
    call_method(
        interp,
        fp,
        "seek",
        &[Value::int(offset), Value::int(whence)],
    )?;
    Ok(())
}

fn fp_skip(interp: &mut Interpreter, fp: &Value, seekable: bool, mut remaining: u64) -> Result<()> {
    if remaining == 0 {
        return Ok(());
    }
    if seekable && fp_seek(interp, fp, remaining as i64, 1).is_ok() {
        return Ok(());
    }
    while remaining > 0 {
        let to_read = remaining.min(8192) as usize;
        let chunk = fp_read(interp, fp, to_read)?;
        if chunk.is_empty() {
            return Err(PyError::named("EOFError", ""));
        }
        remaining -= chunk.len() as u64;
    }
    Ok(())
}

// ── IEEE 754 80-bit Extended Float & Binary Helpers ──────────────────────────

fn frexp_f64(x: f64) -> (f64, i32) {
    if x == 0.0 || !x.is_finite() {
        return (x, 0);
    }
    let bits = x.to_bits();
    let sign = bits & (1u64 << 63);
    let mut exp = ((bits >> 52) & 0x7FF) as i32;
    if exp == 0 {
        // Subnormal: scale up by 2^54.
        let scaled = x * f64::from_bits(0x4350_0000_0000_0000);
        let (m, e) = frexp_f64(scaled);
        return (m, e - 54);
    }
    exp -= 1022;
    let mant_bits = sign | (bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FE0_0000_0000_0000;
    (f64::from_bits(mant_bits), exp)
}

fn ldexp_f64(mut x: f64, mut exp: i32) -> f64 {
    if x == 0.0 || !x.is_finite() || exp == 0 {
        return x;
    }
    while exp > 1023 {
        x *= 2.0f64.powi(1023);
        exp -= 1023;
    }
    while exp < -1022 {
        x *= 2.0f64.powi(-1022);
        exp += 1022;
    }
    x * 2.0f64.powi(exp)
}

fn encode_ieee80(mut x: f64) -> [u8; 10] {
    let sign: u16 = if x < 0.0 {
        x = -x;
        0x8000
    } else {
        0
    };
    let (expon, himant, lomant) = if x == 0.0 {
        (0u16, 0u32, 0u32)
    } else {
        let (mut fmant, mut exp) = frexp_f64(x);
        if exp > 16384 || fmant >= 1.0 || fmant.is_nan() {
            (sign | 0x7FFF, 0u32, 0u32)
        } else {
            exp += 16382;
            if exp < 0 {
                fmant = ldexp_f64(fmant, exp);
                exp = 0;
            }
            let exp_u16 = (exp as u16) | sign;
            fmant = ldexp_f64(fmant, 32);
            let fsmant = fmant.floor();
            let hi = fsmant as u32;
            fmant = ldexp_f64(fmant - fsmant, 32);
            let lo = fmant.floor() as u32;
            (exp_u16, hi, lo)
        }
    };
    let mut out = [0u8; 10];
    out[0..2].copy_from_slice(&expon.to_be_bytes());
    out[2..6].copy_from_slice(&himant.to_be_bytes());
    out[6..10].copy_from_slice(&lomant.to_be_bytes());
    out
}

fn decode_ieee80(buf: &[u8; 10]) -> f64 {
    let mut expon = i16::from_be_bytes([buf[0], buf[1]]) as i32;
    let sign = if expon < 0 {
        expon += 0x8000;
        -1.0f64
    } else {
        1.0f64
    };
    let himant = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]);
    let lomant = u32::from_be_bytes([buf[6], buf[7], buf[8], buf[9]]);
    let f = if expon == 0 && himant == 0 && lomant == 0 {
        0.0
    } else if expon == 0x7FFF {
        HUGE_VAL
    } else {
        let e = expon - 16383;
        ((himant as f64) * 4_294_967_296.0 + (lomant as f64)) * ldexp_f64(1.0, e - 63)
    };
    sign * f
}

fn read_be_i16(interp: &mut Interpreter, fp: &Value) -> Result<i16> {
    let b = fp_read_exact(interp, fp, 2)?;
    Ok(i16::from_be_bytes([b[0], b[1]]))
}

fn read_be_u16(interp: &mut Interpreter, fp: &Value) -> Result<u16> {
    let b = fp_read_exact(interp, fp, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn read_be_i32(interp: &mut Interpreter, fp: &Value) -> Result<i32> {
    let b = fp_read_exact(interp, fp, 4)?;
    Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_be_u32(interp: &mut Interpreter, fp: &Value) -> Result<u32> {
    let b = fp_read_exact(interp, fp, 4)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_pstring_fp(interp: &mut Interpreter, fp: &Value) -> Result<Vec<u8>> {
    let len_b = fp_read_exact(interp, fp, 1)?;
    let length = len_b[0] as usize;
    let data = if length == 0 {
        Vec::new()
    } else {
        fp_read(interp, fp, length)?
    };
    if (length & 1) == 0 {
        let _ = fp_read(interp, fp, 1)?;
    }
    Ok(data)
}

fn write_pstring_fp(interp: &mut Interpreter, fp: &Value, s: &[u8]) -> Result<()> {
    if s.len() > 255 {
        return Err(PyError::named(
            "ValueError",
            "string exceeds maximum pstring length",
        ));
    }
    let mut buf = Vec::with_capacity(s.len() + 2);
    buf.push(s.len() as u8);
    buf.extend_from_slice(s);
    if (s.len() & 1) == 0 {
        buf.push(0);
    }
    fp_write(interp, fp, &buf)
}

// ── Chunk State (IFF chunk reader compatible with `chunk.Chunk`) ─────────────

struct ChunkState {
    closed: bool,
    align: bool,
    file: Value,
    chunkname: Vec<u8>,
    chunksize: u64,
    size_read: u64,
    offset: Option<u64>,
    seekable: bool,
}

impl ChunkState {
    fn open(
        interp: &mut Interpreter,
        file: Value,
        align: bool,
        bigendian: bool,
        inclheader: bool,
    ) -> Result<Self> {
        let chunkname = fp_read(interp, &file, 4)?;
        if chunkname.len() < 4 {
            return Err(PyError::named("EOFError", ""));
        }
        let size_bytes = fp_read(interp, &file, 4)?;
        if size_bytes.len() < 4 {
            return Err(PyError::named("EOFError", ""));
        }
        let raw_size = if bigendian {
            u32::from_be_bytes([size_bytes[0], size_bytes[1], size_bytes[2], size_bytes[3]])
        } else {
            u32::from_le_bytes([size_bytes[0], size_bytes[1], size_bytes[2], size_bytes[3]])
        } as u64;
        let chunksize = if inclheader {
            raw_size.saturating_sub(8)
        } else {
            raw_size
        };
        let offset = fp_tell(interp, &file);
        Ok(Self {
            closed: false,
            align,
            file,
            chunkname,
            chunksize,
            size_read: 0,
            offset,
            seekable: offset.is_some(),
        })
    }

    fn read_bytes(&mut self, interp: &mut Interpreter, size: i64) -> Result<Vec<u8>> {
        if self.closed {
            return Err(PyError::named("ValueError", "I/O operation on closed file"));
        }
        if self.size_read >= self.chunksize {
            return Ok(Vec::new());
        }
        let remaining = self.chunksize - self.size_read;
        let to_read = if size < 0 {
            remaining as usize
        } else {
            (size as u64).min(remaining) as usize
        };
        let data = fp_read(interp, &self.file, to_read)?;
        self.size_read += data.len() as u64;
        if self.size_read == self.chunksize && self.align && (self.chunksize & 1) != 0 {
            let _ = fp_read(interp, &self.file, 1)?;
            self.size_read += 1;
        }
        Ok(data)
    }

    fn seek_pos(&mut self, interp: &mut Interpreter, pos: i64, whence: i64) -> Result<()> {
        if self.closed {
            return Err(PyError::named("ValueError", "I/O operation on closed file"));
        }
        if !self.seekable {
            return Err(PyError::named("OSError", "cannot seek"));
        }
        let target: i64 = match whence {
            0 => pos,
            1 => pos + self.size_read as i64,
            2 => pos + self.chunksize as i64,
            _ => pos,
        };
        if target < 0 || (target as u64) > self.chunksize {
            return Err(PyError::named("RuntimeError", ""));
        }
        let base = self.offset.unwrap();
        fp_seek(interp, &self.file, (base as i64) + target, 0)?;
        self.size_read = target as u64;
        Ok(())
    }

    fn skip_rest(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.closed {
            return Err(PyError::named("ValueError", "I/O operation on closed file"));
        }
        let mut target = self.chunksize;
        if self.align && (self.chunksize & 1) != 0 {
            target += 1;
        }
        if self.seekable
            && let Some(base) = self.offset
            && self.size_read < target
        {
            let diff = target - self.size_read;
            if fp_seek(interp, &self.file, (base + target) as i64, 0).is_ok() {
                self.size_read += diff;
                return Ok(());
            }
        }
        while self.size_read < target {
            let n = (target - self.size_read).min(8192) as usize;
            let dummy = fp_read(interp, &self.file, n)?;
            if dummy.is_empty() {
                return Err(PyError::named("EOFError", ""));
            }
            self.size_read += dummy.len() as u64;
        }
        Ok(())
    }
}

// ── Compression Mode ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum AifcConv {
    None,
    Ulaw,
    Alaw,
    Adpcm,
    Sowt,
}

fn is_supported_comptype(ct: &[u8]) -> bool {
    matches!(
        ct,
        b"NONE" | b"ulaw" | b"ULAW" | b"alaw" | b"ALAW" | b"G722" | b"sowt" | b"SOWT"
    )
}

fn conv_for_comptype(ct: &[u8]) -> Option<AifcConv> {
    match ct {
        b"NONE" => Some(AifcConv::None),
        b"ulaw" | b"ULAW" => Some(AifcConv::Ulaw),
        b"alaw" | b"ALAW" => Some(AifcConv::Alaw),
        b"G722" => Some(AifcConv::Adpcm),
        b"sowt" | b"SOWT" => Some(AifcConv::Sowt),
        _ => None,
    }
}

// ── Aifc_read State ──────────────────────────────────────────────────────────

struct AifcReadState {
    file: Option<Value>,
    aifc: bool,
    version: u32,
    nchannels: usize,
    nframes: i64,
    sampwidth: usize,
    framerate: i64,
    framesize: usize,
    comptype: Vec<u8>,
    compname: Vec<u8>,
    conv: AifcConv,
    adpcm_state: (i32, i32),
    markers: Vec<(i16, i32, Vec<u8>)>,
    soundpos: i64,
    ssnd_offset: Option<u64>,
    ssnd_size: u64,
    ssnd_read: u64,
    ssnd_seek_needed: bool,
}

impl AifcReadState {
    fn init_from_file(interp: &mut Interpreter, file: Value) -> Result<Self> {
        // Read FORM chunk header.
        let form_id = fp_read(interp, &file, 4)?;
        if form_id.len() < 4 {
            return Err(PyError::named("EOFError", ""));
        }
        let form_size_b = fp_read(interp, &file, 4)?;
        if form_size_b.len() < 4 {
            return Err(PyError::named("EOFError", ""));
        }
        if form_id != b"FORM" {
            return Err(raise_aifc_error(interp, "file does not start with FORM id"));
        }
        let form_type = fp_read(interp, &file, 4)?;
        let aifc = if form_type == b"AIFF" {
            false
        } else if form_type == b"AIFC" {
            true
        } else {
            return Err(raise_aifc_error(interp, "not an AIFF or AIFF-C file"));
        };

        let seekable = fp_tell(interp, &file).is_some();
        let mut state = Self {
            file: Some(file.clone()),
            aifc,
            version: 0,
            nchannels: 0,
            nframes: 0,
            sampwidth: 0,
            framerate: 0,
            framesize: 0,
            comptype: b"NONE".to_vec(),
            compname: b"not compressed".to_vec(),
            conv: AifcConv::None,
            adpcm_state: (0, 0),
            markers: Vec::new(),
            soundpos: 0,
            ssnd_offset: None,
            ssnd_size: 0,
            ssnd_read: 0,
            ssnd_seek_needed: true,
        };

        let mut comm_read = false;
        let mut ssnd_found = false;

        loop {
            state.ssnd_seek_needed = true;
            let chunk_id = fp_read(interp, &file, 4)?;
            if chunk_id.len() < 4 {
                break;
            }
            let size_b = fp_read(interp, &file, 4)?;
            if size_b.len() < 4 {
                break;
            }
            let mut chunk_size =
                u32::from_be_bytes([size_b[0], size_b[1], size_b[2], size_b[3]]) as u64;
            let chunk_start = fp_tell(interp, &file);
            let mut consumed: u64 = 0;

            if chunk_id == b"COMM" {
                let nch = read_be_i16(interp, &file)?;
                let nf = read_be_i32(interp, &file)?;
                let sample_bits = read_be_i16(interp, &file)?;
                let rate_bytes = fp_read_exact(interp, &file, 10)?;
                consumed = 18;
                let rate = decode_ieee80(rate_bytes.as_slice().try_into().unwrap()) as i64;
                let sw = (sample_bits as i32 + 7).div_euclid(8);
                if sw <= 0 {
                    return Err(raise_aifc_error(interp, "bad sample width"));
                }
                if nch <= 0 {
                    return Err(raise_aifc_error(interp, "bad # of channels"));
                }
                state.nchannels = nch as usize;
                state.nframes = nf as i64;
                state.sampwidth = sw as usize;
                state.framerate = rate;
                state.framesize = state.nchannels * state.sampwidth;

                if state.aifc {
                    let kludge = if chunk_size == 18 {
                        emit_user_warning(interp, "Warning: bad COMM chunk size")?;
                        chunk_size = 23;
                        true
                    } else {
                        false
                    };
                    let ct = fp_read_exact(interp, &file, 4)?;
                    consumed += 4;
                    if kludge {
                        let len_b = fp_read_exact(interp, &file, 1)?;
                        let mut extra = len_b[0] as u64;
                        if (extra & 1) == 0 {
                            extra += 1;
                        }
                        chunk_size += extra;
                        fp_seek(interp, &file, -1, 1)?;
                    }
                    let cn = read_pstring_fp(interp, &file)?;
                    let pstr_bytes = 1 + cn.len() as u64 + u64::from((cn.len() & 1) == 0);
                    consumed += pstr_bytes;
                    state.comptype = ct;
                    state.compname = cn;
                    if state.comptype != b"NONE" {
                        let Some(conv) = conv_for_comptype(&state.comptype) else {
                            return Err(raise_aifc_error(interp, "unsupported compression type"));
                        };
                        state.conv = conv;
                        state.sampwidth = 2;
                    }
                } else {
                    state.comptype = b"NONE".to_vec();
                    state.compname = b"not compressed".to_vec();
                }
                comm_read = true;
            } else if chunk_id == b"SSND" {
                ssnd_found = true;
                state.ssnd_offset = chunk_start;
                state.ssnd_size = chunk_size;
                let _ = fp_read(interp, &file, 8)?;
                consumed = 8;
                state.ssnd_read = 8;
                state.ssnd_seek_needed = false;
            } else if chunk_id == b"FVER" {
                state.version = read_be_u32(interp, &file)?;
                consumed = 4;
            } else if chunk_id == b"MARK" {
                let nmarkers = read_be_i16(interp, &file)?;
                consumed = 2;
                let mut eof_hit = false;
                for _ in 0..nmarkers.max(0) {
                    if consumed >= chunk_size {
                        eof_hit = true;
                        break;
                    }
                    let Ok(id) = read_be_i16(interp, &file) else {
                        eof_hit = true;
                        break;
                    };
                    let Ok(pos) = read_be_i32(interp, &file) else {
                        eof_hit = true;
                        break;
                    };
                    let Ok(name) = read_pstring_fp(interp, &file) else {
                        eof_hit = true;
                        break;
                    };
                    let pstr_len = 1 + name.len() as u64 + u64::from((name.len() & 1) == 0);
                    consumed += 6 + pstr_len;
                    if pos != 0 || !name.is_empty() {
                        state.markers.push((id, pos, name));
                    }
                }
                if eof_hit {
                    let count = state.markers.len();
                    let plural = if count == 1 { "" } else { "s" };
                    let w = format!(
                        "Warning: MARK chunk contains only {count} marker{plural} instead of {nmarkers}"
                    );
                    emit_user_warning(interp, &w)?;
                }
            }

            let target = chunk_size + (chunk_size & 1);
            if target > consumed {
                let leftover = target - consumed;
                // Ignore EOF when skipping trailing pad at end of file.
                let _ = fp_skip(interp, &file, seekable, leftover);
            }
        }

        if !comm_read || !ssnd_found {
            return Err(raise_aifc_error(
                interp,
                "COMM chunk and/or SSND chunk missing",
            ));
        }
        Ok(state)
    }
}

// ── Aifc_write State ─────────────────────────────────────────────────────────

struct AifcWriteState {
    file: Option<Value>,
    aifc: bool,
    version: u32,
    comptype: Vec<u8>,
    compname: Vec<u8>,
    conv: AifcConv,
    adpcm_state: (i32, i32),
    nchannels: usize,
    sampwidth: usize,
    framerate: i64,
    nframes: usize,
    nframeswritten: usize,
    datawritten: u64,
    datalength: u64,
    markers: Vec<(i16, u32, Vec<u8>)>,
    marklength: u64,
    form_length_pos: Option<u64>,
    nframes_pos: Option<u64>,
    ssnd_length_pos: Option<u64>,
    header_written: bool,
}

impl AifcWriteState {
    fn new(file: Value, aifc: bool) -> Self {
        Self {
            file: Some(file),
            aifc,
            version: AIFC_VERSION as u32,
            comptype: b"NONE".to_vec(),
            compname: b"not compressed".to_vec(),
            conv: AifcConv::None,
            adpcm_state: (0, 0),
            nchannels: 0,
            sampwidth: 0,
            framerate: 0,
            nframes: 0,
            nframeswritten: 0,
            datawritten: 0,
            datalength: 0,
            markers: Vec::new(),
            marklength: 0,
            form_length_pos: None,
            nframes_pos: None,
            ssnd_length_pos: None,
            header_written: false,
        }
    }

    fn ensure_header_written(&mut self, interp: &mut Interpreter, datasize: usize) -> Result<()> {
        if self.header_written {
            return Ok(());
        }
        if matches!(
            self.comptype.as_slice(),
            b"ULAW" | b"ulaw" | b"ALAW" | b"alaw" | b"G722" | b"sowt" | b"SOWT"
        ) {
            if self.sampwidth == 0 {
                self.sampwidth = 2;
            }
            if self.sampwidth != 2 {
                return Err(raise_aifc_error(
                    interp,
                    "sample width must be 2 when compressing with ulaw/ULAW, alaw/ALAW, sowt/SOWT or G7.22 (ADPCM)",
                ));
            }
        }
        if self.nchannels == 0 {
            return Err(raise_aifc_error(interp, "# channels not specified"));
        }
        if self.sampwidth == 0 {
            return Err(raise_aifc_error(interp, "sample width not specified"));
        }
        if self.framerate == 0 {
            return Err(raise_aifc_error(interp, "sampling rate not specified"));
        }
        self.write_header(interp, datasize)
    }

    fn write_form_length(
        &self,
        interp: &mut Interpreter,
        fp: &Value,
        datalength: u64,
    ) -> Result<u64> {
        let (commlength, verslength) = if self.aifc {
            let mut cl = 18 + 5 + self.compname.len() as u64;
            if (cl & 1) != 0 {
                cl += 1;
            }
            (cl, 12u64)
        } else {
            (18u64, 0u64)
        };
        let total = 4 + verslength + self.marklength + 8 + commlength + 16 + datalength;
        fp_write(interp, fp, &(total as u32).to_be_bytes())?;
        Ok(commlength)
    }

    fn write_header(&mut self, interp: &mut Interpreter, initlength: usize) -> Result<()> {
        let fp = self
            .file
            .clone()
            .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
        if self.aifc && self.comptype != b"NONE" {
            self.conv = conv_for_comptype(&self.comptype).unwrap_or(AifcConv::None);
        }
        fp_write(interp, &fp, b"FORM")?;
        if self.nframes == 0 {
            self.nframes = initlength / (self.nchannels * self.sampwidth);
        }
        self.datalength = (self.nframes * self.nchannels * self.sampwidth) as u64;
        if (self.datalength & 1) != 0 {
            self.datalength += 1;
        }
        if self.aifc {
            match self.comptype.as_slice() {
                b"ulaw" | b"ULAW" | b"alaw" | b"ALAW" => {
                    self.datalength /= 2;
                    if (self.datalength & 1) != 0 {
                        self.datalength += 1;
                    }
                }
                b"G722" => {
                    self.datalength = self.datalength.div_ceil(4);
                    if (self.datalength & 1) != 0 {
                        self.datalength += 1;
                    }
                }
                _ => {}
            }
        }
        self.form_length_pos = fp_tell(interp, &fp);
        let commlength = self.write_form_length(interp, &fp, self.datalength)?;
        if self.aifc {
            fp_write(interp, &fp, b"AIFC")?;
            fp_write(interp, &fp, b"FVER")?;
            fp_write(interp, &fp, &4u32.to_be_bytes())?;
            fp_write(interp, &fp, &self.version.to_be_bytes())?;
        } else {
            fp_write(interp, &fp, b"AIFF")?;
        }
        fp_write(interp, &fp, b"COMM")?;
        fp_write(interp, &fp, &(commlength as u32).to_be_bytes())?;
        fp_write(interp, &fp, &(self.nchannels as i16).to_be_bytes())?;
        if self.form_length_pos.is_some() {
            self.nframes_pos = fp_tell(interp, &fp);
        }
        fp_write(interp, &fp, &(self.nframes as u32).to_be_bytes())?;
        let sample_bits: i16 = if matches!(
            self.comptype.as_slice(),
            b"ULAW" | b"ulaw" | b"ALAW" | b"alaw" | b"G722"
        ) {
            8
        } else {
            (self.sampwidth * 8) as i16
        };
        fp_write(interp, &fp, &sample_bits.to_be_bytes())?;
        let rate_bytes = encode_ieee80(self.framerate as f64);
        fp_write(interp, &fp, &rate_bytes)?;
        if self.aifc {
            fp_write(interp, &fp, &self.comptype)?;
            write_pstring_fp(interp, &fp, &self.compname)?;
        }
        fp_write(interp, &fp, b"SSND")?;
        if self.form_length_pos.is_some() {
            self.ssnd_length_pos = fp_tell(interp, &fp);
        }
        fp_write(interp, &fp, &((self.datalength + 8) as u32).to_be_bytes())?;
        fp_write(interp, &fp, &0u32.to_be_bytes())?;
        fp_write(interp, &fp, &0u32.to_be_bytes())?;
        self.header_written = true;
        Ok(())
    }

    fn write_markers(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.markers.is_empty() {
            return Ok(());
        }
        let fp = self
            .file
            .clone()
            .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
        fp_write(interp, &fp, b"MARK")?;
        let mut length: u64 = 2;
        for (_, _, name) in &self.markers {
            length += name.len() as u64 + 1 + 6;
            if (name.len() & 1) == 0 {
                length += 1;
            }
        }
        fp_write(interp, &fp, &(length as u32).to_be_bytes())?;
        self.marklength = length + 8;
        fp_write(interp, &fp, &(self.markers.len() as i16).to_be_bytes())?;
        for (id, pos, name) in &self.markers {
            fp_write(interp, &fp, &id.to_be_bytes())?;
            fp_write(interp, &fp, &pos.to_be_bytes())?;
            write_pstring_fp(interp, &fp, name)?;
        }
        Ok(())
    }

    fn patch_header(&mut self, interp: &mut Interpreter) -> Result<()> {
        let fp = self
            .file
            .clone()
            .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
        let curpos =
            fp_tell(interp, &fp).ok_or_else(|| PyError::named("OSError", "cannot seek"))?;
        let datalength = if (self.datawritten & 1) != 0 {
            fp_write(interp, &fp, &[0u8])?;
            self.datawritten + 1
        } else {
            self.datawritten
        };
        if datalength == self.datalength
            && self.nframes == self.nframeswritten
            && self.marklength == 0
        {
            fp_seek(interp, &fp, curpos as i64, 0)?;
            return Ok(());
        }
        let form_pos = self
            .form_length_pos
            .ok_or_else(|| PyError::named("OSError", "cannot seek"))?;
        let nframes_pos = self
            .nframes_pos
            .ok_or_else(|| PyError::named("OSError", "cannot seek"))?;
        let ssnd_pos = self
            .ssnd_length_pos
            .ok_or_else(|| PyError::named("OSError", "cannot seek"))?;
        fp_seek(interp, &fp, form_pos as i64, 0)?;
        let _ = self.write_form_length(interp, &fp, datalength)?;
        fp_seek(interp, &fp, nframes_pos as i64, 0)?;
        fp_write(interp, &fp, &(self.nframeswritten as u32).to_be_bytes())?;
        fp_seek(interp, &fp, ssnd_pos as i64, 0)?;
        fp_write(interp, &fp, &((datalength + 8) as u32).to_be_bytes())?;
        fp_seek(interp, &fp, curpos as i64, 0)?;
        self.nframes = self.nframeswritten;
        self.datalength = datalength;
        Ok(())
    }
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![Value::string("Error"), Value::string("open")]),
        "_AIFC_version" => Value::int(AIFC_VERSION),
        "_HUGE_VAL" => Value::float(HUGE_VAL),
    }

    exception Error;

    fn _read_long(file: PyValue) -> Result<Value> {
        Ok(Value::int(read_be_i32(_interp, &file.0)? as i64))
    }

    fn _read_ulong(file: PyValue) -> Result<Value> {
        Ok(Value::int(read_be_u32(_interp, &file.0)? as i64))
    }

    fn _read_short(file: PyValue) -> Result<Value> {
        Ok(Value::int(read_be_i16(_interp, &file.0)? as i64))
    }

    fn _read_ushort(file: PyValue) -> Result<Value> {
        Ok(Value::int(read_be_u16(_interp, &file.0)? as i64))
    }

    fn _read_string(file: PyValue) -> Result<Value> {
        Ok(Value::bytes(read_pstring_fp(_interp, &file.0)?))
    }

    fn _read_float(f: PyValue) -> Result<Value> {
        let b = fp_read_exact(_interp, &f.0, 10)?;
        let arr: [u8; 10] = b.try_into().unwrap();
        Ok(Value::float(decode_ieee80(&arr)))
    }

    fn _write_short(f: PyValue, x: PyIndex) -> Result<Value> {
        let v = x.expect_i64(FN_NAME, "x")? as i16;
        fp_write(_interp, &f.0, &v.to_be_bytes())?;
        Ok(Value::none())
    }

    fn _write_ushort(f: PyValue, x: PyIndex) -> Result<Value> {
        let v = x.expect_i64(FN_NAME, "x")? as u16;
        fp_write(_interp, &f.0, &v.to_be_bytes())?;
        Ok(Value::none())
    }

    fn _write_long(f: PyValue, x: PyIndex) -> Result<Value> {
        let v = x.expect_i64(FN_NAME, "x")? as i32;
        fp_write(_interp, &f.0, &v.to_be_bytes())?;
        Ok(Value::none())
    }

    fn _write_ulong(f: PyValue, x: PyIndex) -> Result<Value> {
        let v = x.expect_i64(FN_NAME, "x")? as u32;
        fp_write(_interp, &f.0, &v.to_be_bytes())?;
        Ok(Value::none())
    }

    fn _write_string(f: PyValue, s: PyBytesLike<'_>) -> Result<Value> {
        write_pstring_fp(_interp, &f.0, s.as_bytes())?;
        Ok(Value::none())
    }

    fn _write_float(f: PyValue, x: PyNumber) -> Result<Value> {
        let bytes = encode_ieee80(x.as_f64());
        fp_write(_interp, &f.0, &bytes)?;
        Ok(Value::none())
    }

    #[native_state(ChunkState)]
    class Chunk {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            file: PyValue,
            #[default(PyBool(true))] align: PyBool,
            #[default(PyBool(true))] bigendian: PyBool,
            #[default(PyBool(false))] inclheader: PyBool,
        ) -> Result<Value> {
            let state = ChunkState::open(_interp, file.0, align.0, bigendian.0, inclheader.0)?;
            set_state(self_val.0, state)?;
            Ok(Value::none())
        }

        fn getname(#[state] st: &ChunkState) -> Result<Value> {
            Ok(Value::bytes(st.chunkname.clone()))
        }

        fn getsize(#[state] st: &ChunkState) -> Result<Value> {
            Ok(Value::int(st.chunksize as i64))
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                if !st.closed {
                    let res = st.skip_rest(_interp);
                    st.closed = true;
                    res?;
                }
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn isatty(#[state] st: &ChunkState) -> Result<Value> {
            if st.closed {
                return Err(PyError::named("ValueError", "I/O operation on closed file"));
            }
            Ok(Value::bool_(false))
        }

        fn seek(
            #[positional_only] self_val: PyValueRef<'_>,
            pos: PyIndex,
            #[default(OptionalArg::Omitted)] whence: OptValueRef<'_>,
        ) -> Result<Value> {
            let p = pos.expect_i64(FN_NAME, "pos")?;
            let w = match whence.as_value() {
                Some(v) => v.as_int().unwrap_or(0),
                None => 0,
            };
            with_state_mut(self_val.0, |st| st.seek_pos(_interp, p, w))?;
            Ok(Value::none())
        }

        fn tell(#[state] st: &ChunkState) -> Result<Value> {
            if st.closed {
                return Err(PyError::named("ValueError", "I/O operation on closed file"));
            }
            Ok(Value::int(st.size_read as i64))
        }

        fn read(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] size: OptValueRef<'_>,
        ) -> Result<Value> {
            let sz = match size.as_value() {
                Some(v) if !v.is_none() => v.as_int().unwrap_or(-1),
                _ => -1,
            };
            let data = with_state_mut(self_val.0, |st| st.read_bytes(_interp, sz))?;
            Ok(Value::bytes(data))
        }

        fn skip(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| st.skip_rest(_interp))?;
            Ok(Value::none())
        }
    }

    #[native_state(AifcReadState)]
    class Aifc_read {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, f: PyValue) -> Result<Value> {
            if f.0.as_str().is_some() {
                let opened = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[f.0, Value::string("rb")],
                )?;
                match AifcReadState::init_from_file(_interp, opened.clone()) {
                    Ok(state) => {
                        set_state(self_val.0, state)?;
                        Ok(Value::none())
                    }
                    Err(err) => {
                        let _ = call_method(_interp, &opened, "close", &[]);
                        Err(err)
                    }
                }
            } else {
                let state = AifcReadState::init_from_file(_interp, f.0)?;
                set_state(self_val.0, state)?;
                Ok(Value::none())
            }
        }

        fn initfp(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            let state = AifcReadState::init_from_file(_interp, file.0)?;
            set_state(self_val.0, state)?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "close", &[])?;
            Ok(Value::none())
        }

        fn getfp(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(st.file.clone().unwrap_or_else(Value::none))
        }

        fn rewind(#[state_mut] st: &mut AifcReadState) -> Result<Value> {
            st.ssnd_seek_needed = true;
            st.soundpos = 0;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let fp = with_state_mut(self_val.0, |st| Ok(st.file.take()))?;
            if let Some(f) = fp {
                call_method(_interp, &f, "close", &[])?;
            }
            Ok(Value::none())
        }

        fn tell(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::int(st.soundpos))
        }

        fn getnchannels(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::int(st.nchannels as i64))
        }

        fn getnframes(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::int(st.nframes))
        }

        fn getsampwidth(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::int(st.sampwidth as i64))
        }

        fn getframerate(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::int(st.framerate))
        }

        fn getcomptype(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::bytes(st.comptype.clone()))
        }

        fn getcompname(#[state] st: &AifcReadState) -> Result<Value> {
            Ok(Value::bytes(st.compname.clone()))
        }

        fn getparams(#[state] st: &AifcReadState) -> Result<Value> {
            make_aifc_params(
                _interp,
                &[
                    Value::int(st.nchannels as i64),
                    Value::int(st.sampwidth as i64),
                    Value::int(st.framerate),
                    Value::int(st.nframes),
                    Value::bytes(st.comptype.clone()),
                    Value::bytes(st.compname.clone()),
                ],
            )
        }

        fn getmarkers(#[state] st: &AifcReadState) -> Result<Value> {
            if st.markers.is_empty() {
                return Ok(Value::none());
            }
            let list = st
                .markers
                .iter()
                .map(|(id, pos, name)| {
                    Value::tuple(vec![
                        Value::int(*id as i64),
                        Value::int(*pos as i64),
                        Value::bytes(name.clone()),
                    ])
                })
                .collect();
            Ok(Value::list(list))
        }

        fn getmark(#[positional_only] self_val: PyValueRef<'_>, id: PyValue) -> Result<Value> {
            let found = with_state(self_val.0, |st| {
                for (mid, pos, name) in &st.markers {
                    if let Some(id_int) = id.0.as_int()
                        && id_int == (*mid as i64)
                    {
                        return Ok(Some(Value::tuple(vec![
                            Value::int(*mid as i64),
                            Value::int(*pos as i64),
                            Value::bytes(name.clone()),
                        ])));
                    }
                }
                Ok(None)
            })?;
            match found {
                Some(m) => Ok(m),
                None => {
                    let r = render_value_repr(_interp, &id.0)?;
                    Err(raise_aifc_error(
                        _interp,
                        &format!("marker {r} does not exist"),
                    ))
                }
            }
        }

        fn setpos(#[positional_only] self_val: PyValueRef<'_>, pos: PyIndex) -> Result<Value> {
            let p = pos.expect_i64(FN_NAME, "pos")?;
            let nframes = with_state(self_val.0, |st| Ok(st.nframes))?;
            if p < 0 || p > nframes {
                return Err(raise_aifc_error(_interp, "position not in range"));
            }
            with_state_mut(self_val.0, |st| {
                st.soundpos = p;
                st.ssnd_seek_needed = true;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn readframes(
            #[positional_only] self_val: PyValueRef<'_>,
            nframes: PyIndex,
        ) -> Result<Value> {
            let requested = nframes.expect_i64(FN_NAME, "nframes")?;
            let (
                fp,
                need_seek,
                ssnd_offset,
                ssnd_size,
                mut ssnd_read,
                soundpos,
                framesize,
                nchannels,
                sampwidth,
                conv,
                adpcm_state,
            ) = with_state(self_val.0, |st| {
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                Ok((
                    fp,
                    st.ssnd_seek_needed,
                    st.ssnd_offset,
                    st.ssnd_size,
                    st.ssnd_read,
                    st.soundpos,
                    st.framesize,
                    st.nchannels,
                    st.sampwidth,
                    st.conv,
                    st.adpcm_state,
                ))
            })?;

            if need_seek {
                let start = ssnd_offset
                    .ok_or_else(|| PyError::named("OSError", "cannot seek"))?;
                let pos = (soundpos as u64) * (framesize as u64);
                let target = pos + 8;
                if target > ssnd_size {
                    return Err(PyError::named("RuntimeError", ""));
                }
                fp_seek(_interp, &fp, (start + target) as i64, 0)?;
                ssnd_read = target;
                with_state_mut(self_val.0, |st| {
                    st.ssnd_read = ssnd_read;
                    st.ssnd_seek_needed = false;
                    Ok(())
                })?;
            }

            if requested == 0 {
                return Ok(Value::bytes(Vec::new()));
            }
            if ssnd_read >= ssnd_size {
                return Ok(Value::bytes(Vec::new()));
            }
            let remaining = ssnd_size - ssnd_read;
            let to_read = if requested < 0 {
                remaining as usize
            } else {
                ((requested as u64).saturating_mul(framesize as u64)).min(remaining) as usize
            };
            let raw = fp_read(_interp, &fp, to_read)?;
            let raw_len = raw.len() as u64;
            let (out, new_adpcm) = if raw.is_empty() {
                (raw, adpcm_state)
            } else {
                match conv {
                    AifcConv::None => (raw, adpcm_state),
                    AifcConv::Ulaw => (ulaw2lin_bytes(&raw, 2), adpcm_state),
                    AifcConv::Alaw => (alaw2lin_bytes(&raw, 2), adpcm_state),
                    AifcConv::Adpcm => adpcm2lin_bytes(&raw, 2, adpcm_state.0, adpcm_state.1),
                    AifcConv::Sowt => (byteswap_bytes(&raw, 2), adpcm_state),
                }
            };
            let frames_got = (out.len() / (nchannels * sampwidth)) as i64;
            with_state_mut(self_val.0, |st| {
                st.ssnd_read += raw_len;
                st.soundpos += frames_got;
                st.adpcm_state = new_adpcm;
                Ok(())
            })?;
            Ok(Value::bytes(out))
        }
    }

    #[native_state(AifcWriteState)]
    class Aifc_write {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, f: PyValue) -> Result<Value> {
            if let Some(path) = f.0.as_str() {
                let aifc = !path.ends_with(".aiff");
                let opened = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[f.0, Value::string("wb")],
                )?;
                set_state(self_val.0, AifcWriteState::new(opened, aifc))?;
                Ok(Value::none())
            } else {
                set_state(self_val.0, AifcWriteState::new(f.0, true))?;
                Ok(Value::none())
            }
        }

        fn initfp(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            set_state(self_val.0, AifcWriteState::new(file.0, true))?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "close", &[])?;
            Ok(Value::none())
        }

        fn aiff(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            with_state_mut(self_val.0, |st| {
                st.aifc = false;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn aifc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            with_state_mut(self_val.0, |st| {
                st.aifc = true;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn setnchannels(
            #[positional_only] self_val: PyValueRef<'_>,
            nchannels: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let n = nchannels.expect_i64(FN_NAME, "nchannels")?;
            if n < 1 {
                return Err(raise_aifc_error(_interp, "bad # of channels"));
            }
            with_state_mut(self_val.0, |st| {
                st.nchannels = n as usize;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getnchannels(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let n = with_state(self_val.0, |st| Ok(st.nchannels))?;
            if n == 0 {
                return Err(raise_aifc_error(_interp, "number of channels not set"));
            }
            Ok(Value::int(n as i64))
        }

        fn setsampwidth(
            #[positional_only] self_val: PyValueRef<'_>,
            sampwidth: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let w = sampwidth.expect_i64(FN_NAME, "sampwidth")?;
            if !(1..=4).contains(&w) {
                return Err(raise_aifc_error(_interp, "bad sample width"));
            }
            with_state_mut(self_val.0, |st| {
                st.sampwidth = w as usize;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getsampwidth(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let w = with_state(self_val.0, |st| Ok(st.sampwidth))?;
            if w == 0 {
                return Err(raise_aifc_error(_interp, "sample width not set"));
            }
            Ok(Value::int(w as i64))
        }

        fn setframerate(
            #[positional_only] self_val: PyValueRef<'_>,
            framerate: PyNumber,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let r = framerate.as_f64();
            if r <= 0.0 {
                return Err(raise_aifc_error(_interp, "bad frame rate"));
            }
            with_state_mut(self_val.0, |st| {
                st.framerate = r as i64;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getframerate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let r = with_state(self_val.0, |st| Ok(st.framerate))?;
            if r == 0 {
                return Err(raise_aifc_error(_interp, "frame rate not set"));
            }
            Ok(Value::int(r))
        }

        fn setnframes(
            #[positional_only] self_val: PyValueRef<'_>,
            nframes: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let nf = nframes.expect_i64(FN_NAME, "nframes")?;
            with_state_mut(self_val.0, |st| {
                st.nframes = nf.max(0) as usize;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getnframes(#[state] st: &AifcWriteState) -> Result<Value> {
            Ok(Value::int(st.nframeswritten as i64))
        }

        fn setcomptype(
            #[positional_only] self_val: PyValueRef<'_>,
            comptype: PyValue,
            compname: PyValue,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let ct = match comptype.0.kind() {
                ValueKind::Bytes(b) => b.to_vec(),
                _ => {
                    return Err(raise_aifc_error(_interp, "unsupported compression type"));
                }
            };
            if !is_supported_comptype(&ct) {
                return Err(raise_aifc_error(_interp, "unsupported compression type"));
            }
            let cn = PyBytesLike::try_from_value_with_interp(
                _interp,
                &compname.0,
                FN_NAME,
                "compname",
            )?
            .as_bytes()
            .to_vec();
            with_state_mut(self_val.0, |st| {
                st.comptype = ct;
                st.compname = cn;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getcomptype(#[state] st: &AifcWriteState) -> Result<Value> {
            Ok(Value::bytes(st.comptype.clone()))
        }

        fn getcompname(#[state] st: &AifcWriteState) -> Result<Value> {
            Ok(Value::bytes(st.compname.clone()))
        }

        fn setparams(
            #[positional_only] self_val: PyValueRef<'_>,
            params: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&params.0)?;
            if items.len() != 6 {
                return Err(PyError::named(
                    "ValueError",
                    format!("expected 6 values to unpack, got {}", items.len()),
                ));
            }
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_aifc_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let valid_ct = match items[4].kind() {
                ValueKind::Bytes(b) => is_supported_comptype(b),
                _ => false,
            };
            if !valid_ct {
                return Err(raise_aifc_error(_interp, "unsupported compression type"));
            }
            call_method(_interp, self_val.0, "setnchannels", &[items[0].clone()])?;
            call_method(_interp, self_val.0, "setsampwidth", &[items[1].clone()])?;
            call_method(_interp, self_val.0, "setframerate", &[items[2].clone()])?;
            call_method(_interp, self_val.0, "setnframes", &[items[3].clone()])?;
            call_method(
                _interp,
                self_val.0,
                "setcomptype",
                &[items[4].clone(), items[5].clone()],
            )?;
            Ok(Value::none())
        }

        fn getparams(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (nc, sw, fr, nf, ct, cn) = with_state(self_val.0, |st| {
                Ok((
                    st.nchannels,
                    st.sampwidth,
                    st.framerate,
                    st.nframes,
                    st.comptype.clone(),
                    st.compname.clone(),
                ))
            })?;
            if nc == 0 || sw == 0 || fr == 0 {
                return Err(raise_aifc_error(_interp, "not all parameters set"));
            }
            make_aifc_params(
                _interp,
                &[
                    Value::int(nc as i64),
                    Value::int(sw as i64),
                    Value::int(fr),
                    Value::int(nf as i64),
                    Value::bytes(ct),
                    Value::bytes(cn),
                ],
            )
        }

        fn setmark(
            #[positional_only] self_val: PyValueRef<'_>,
            id: PyIndex,
            pos: PyIndex,
            name: PyValue,
        ) -> Result<Value> {
            let id_v = id.expect_i64(FN_NAME, "id")?;
            if id_v <= 0 {
                return Err(raise_aifc_error(_interp, "marker ID must be > 0"));
            }
            let pos_v = pos.expect_i64(FN_NAME, "pos")?;
            if pos_v < 0 {
                return Err(raise_aifc_error(_interp, "marker position must be >= 0"));
            }
            let name_bytes = match name.0.kind() {
                ValueKind::Bytes(b) => b.to_vec(),
                _ => {
                    return Err(raise_aifc_error(_interp, "marker name must be bytes"));
                }
            };
            let id_i16 = id_v as i16;
            let pos_u32 = pos_v as u32;
            with_state_mut(self_val.0, |st| {
                for m in &mut st.markers {
                    if m.0 == id_i16 {
                        *m = (id_i16, pos_u32, name_bytes);
                        return Ok(());
                    }
                }
                st.markers.push((id_i16, pos_u32, name_bytes));
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getmark(#[positional_only] self_val: PyValueRef<'_>, id: PyValue) -> Result<Value> {
            let found = with_state(self_val.0, |st| {
                for (mid, pos, name) in &st.markers {
                    if let Some(id_int) = id.0.as_int()
                        && id_int == (*mid as i64)
                    {
                        return Ok(Some(Value::tuple(vec![
                            Value::int(*mid as i64),
                            Value::int(*pos as i64),
                            Value::bytes(name.clone()),
                        ])));
                    }
                }
                Ok(None)
            })?;
            match found {
                Some(m) => Ok(m),
                None => {
                    let r = render_value_repr(_interp, &id.0)?;
                    Err(raise_aifc_error(
                        _interp,
                        &format!("marker {r} does not exist"),
                    ))
                }
            }
        }

        fn getmarkers(#[state] st: &AifcWriteState) -> Result<Value> {
            if st.markers.is_empty() {
                return Ok(Value::none());
            }
            let list = st
                .markers
                .iter()
                .map(|(id, pos, name)| {
                    Value::tuple(vec![
                        Value::int(*id as i64),
                        Value::int(*pos as i64),
                        Value::bytes(name.clone()),
                    ])
                })
                .collect();
            Ok(Value::list(list))
        }

        fn tell(#[state] st: &AifcWriteState) -> Result<Value> {
            Ok(Value::int(st.nframeswritten as i64))
        }

        fn writeframesraw(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let raw = data.as_bytes().to_vec();
            let raw_len = raw.len();
            with_state_mut(self_val.0, |st| {
                st.ensure_header_written(_interp, raw_len)?;
                let nframes = raw_len / (st.sampwidth * st.nchannels);
                let out_bytes = match st.conv {
                    AifcConv::None => raw,
                    AifcConv::Ulaw => lin2ulaw_bytes(&raw, 2),
                    AifcConv::Alaw => lin2alaw_bytes(&raw, 2),
                    AifcConv::Adpcm => {
                        let (enc, new_st) =
                            lin2adpcm_bytes(&raw, 2, st.adpcm_state.0, st.adpcm_state.1);
                        st.adpcm_state = new_st;
                        enc
                    }
                    AifcConv::Sowt => byteswap_bytes(&raw, 2),
                };
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                fp_write(_interp, &fp, &out_bytes)?;
                st.nframeswritten += nframes;
                st.datawritten += out_bytes.len() as u64;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn writeframes(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let raw = data.as_bytes().to_vec();
            let raw_len = raw.len();
            with_state_mut(self_val.0, |st| {
                st.ensure_header_written(_interp, raw_len)?;
                let nframes = raw_len / (st.sampwidth * st.nchannels);
                let out_bytes = match st.conv {
                    AifcConv::None => raw,
                    AifcConv::Ulaw => lin2ulaw_bytes(&raw, 2),
                    AifcConv::Alaw => lin2alaw_bytes(&raw, 2),
                    AifcConv::Adpcm => {
                        let (enc, new_st) =
                            lin2adpcm_bytes(&raw, 2, st.adpcm_state.0, st.adpcm_state.1);
                        st.adpcm_state = new_st;
                        enc
                    }
                    AifcConv::Sowt => byteswap_bytes(&raw, 2),
                };
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                fp_write(_interp, &fp, &out_bytes)?;
                st.nframeswritten += nframes;
                st.datawritten += out_bytes.len() as u64;
                if st.nframeswritten != st.nframes || st.datalength != st.datawritten {
                    st.patch_header(_interp)?;
                }
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut fp_to_close = None;
            let res = with_state_mut(self_val.0, |st| {
                if st.file.is_none() {
                    return Ok(());
                }
                let inner = (|| -> Result<()> {
                    st.ensure_header_written(_interp, 0)?;
                    if (st.datawritten & 1) != 0 {
                        if let Some(ref fp) = st.file {
                            fp_write(_interp, fp, &[0u8])?;
                        }
                        st.datawritten += 1;
                    }
                    st.write_markers(_interp)?;
                    if st.nframeswritten != st.nframes
                        || st.datalength != st.datawritten
                        || st.marklength != 0
                    {
                        st.patch_header(_interp)?;
                    }
                    Ok(())
                })();
                st.conv = AifcConv::None;
                fp_to_close = st.file.take();
                inner
            });
            if let Some(f) = fp_to_close {
                let _ = call_method(_interp, &f, "close", &[]);
            }
            res?;
            Ok(Value::none())
        }
    }

    fn open(
        f: PyValue,
        #[default(OptionalArg::Omitted)] mode: OptValueRef<'_>,
    ) -> Result<Value> {
        let mode_str = match mode.as_value() {
            Some(v) if !v.is_none() => match v.as_str() {
                Some(s) => s.to_string(),
                None => {
                    return Err(raise_aifc_error(
                        _interp,
                        "mode must be 'r', 'rb', 'w', or 'wb'",
                    ));
                }
            },
            _ => {
                if let Ok(m) = _interp.get_attr(&f.0, "mode")
                    && let Some(s) = m.as_str()
                {
                    s.to_string()
                } else {
                    "rb".to_string()
                }
            }
        };

        let m = _interp.load_module("aifc")?;
        match mode_str.as_str() {
            "r" | "rb" => {
                let cls = _interp.get_attr(&m, "Aifc_read")?;
                call_pos(_interp, cls, &[f.0])
            }
            "w" | "wb" => {
                let cls = _interp.get_attr(&m, "Aifc_write")?;
                call_pos(_interp, cls, &[f.0])
            }
            _ => Err(raise_aifc_error(
                _interp,
                "mode must be 'r', 'rb', 'w', or 'wb'",
            )),
        }
    }
}
