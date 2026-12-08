// `audioop` module — 100% native Rust implementation of Python 3.12.3's
// deprecated PEP 594 `audioop` raw audio manipulation module (issue #3998).
//
// Provides `audioop.error` and all 26 PCM / u-law / A-law / IMA ADPCM /
// sample-rate conversion primitives with exact CPython 3.12.3 width
// (`1, 2, 3, 4` bytes, signed two's-complement native endian), saturation,
// wrapping, rounding, and `DeprecationWarning` parity.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::call_kw;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBytesLike, PyIndex, PyNumber, PyValue,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value, ValueKind};

const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

const STEPSIZE_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const SEG_UEND: [i16; 8] = [0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF, 0x1FFF];
const SEG_AEND: [i16; 8] = [0x1F, 0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF];
const ULAW_BIAS: i32 = 0x84;
const ULAW_CLIP: i16 = 8159;

/// Emit CPython 3.12.3's exact PEP 594 `DeprecationWarning` on import.
pub(crate) fn emit_pep594_deprecation(interp: &mut Interpreter, name: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string(format!(
                "'{name}' is deprecated and slated for removal in Python 3.13"
            )),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(())
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    _module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    emit_pep594_deprecation(interp, "audioop")
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn raise_audioop_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("audioop")
        && let Ok(err_cls) = interp.get_attr(&m, "error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

fn check_width(interp: &mut Interpreter, width: i64) -> Result<usize> {
    match width {
        1..=4 => Ok(width as usize),
        _ => Err(raise_audioop_error(interp, "Size should be 1, 2, 3 or 4")),
    }
}

fn check_frames(interp: &mut Interpreter, len: usize, frame_size: usize) -> Result<()> {
    if !len.is_multiple_of(frame_size) {
        return Err(raise_audioop_error(interp, "not a whole number of frames"));
    }
    Ok(())
}

#[inline]
fn width_bounds(size: usize) -> (i32, i32) {
    match size {
        1 => (-0x80, 0x7f),
        2 => (-0x8000, 0x7fff),
        3 => (-0x80_0000, 0x7f_ffff),
        4 => (i32::MIN, i32::MAX),
        _ => unreachable!(),
    }
}

#[inline]
fn read_sample(data: &[u8], offset: usize, size: usize) -> i32 {
    match size {
        1 => data[offset] as i8 as i32,
        2 => i16::from_ne_bytes([data[offset], data[offset + 1]]) as i32,
        3 => {
            #[cfg(target_endian = "little")]
            {
                (data[offset] as i32)
                    | ((data[offset + 1] as i32) << 8)
                    | ((data[offset + 2] as i8 as i32) << 16)
            }
            #[cfg(target_endian = "big")]
            {
                ((data[offset] as i8 as i32) << 16)
                    | ((data[offset + 1] as i32) << 8)
                    | (data[offset + 2] as i32)
            }
        }
        4 => i32::from_ne_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]),
        _ => unreachable!(),
    }
}

#[inline]
fn write_sample(out: &mut [u8], offset: usize, size: usize, val: i32) {
    match size {
        1 => out[offset] = val as u8,
        2 => {
            let b = (val as i16).to_ne_bytes();
            out[offset] = b[0];
            out[offset + 1] = b[1];
        }
        3 => {
            #[cfg(target_endian = "little")]
            {
                out[offset] = val as u8;
                out[offset + 1] = (val >> 8) as u8;
                out[offset + 2] = (val >> 16) as u8;
            }
            #[cfg(target_endian = "big")]
            {
                out[offset] = (val >> 16) as u8;
                out[offset + 1] = (val >> 8) as u8;
                out[offset + 2] = val as u8;
            }
        }
        4 => {
            let b = val.to_ne_bytes();
            out[offset..offset + 4].copy_from_slice(&b);
        }
        _ => unreachable!(),
    }
}

#[inline]
fn clip_i64_to_width(val: i64, size: usize) -> i32 {
    let (min_v, max_v) = width_bounds(size);
    val.clamp(min_v as i64, max_v as i64) as i32
}

#[inline]
fn fbound(val: f64, size: usize) -> i32 {
    if val.is_nan() {
        return 0;
    }
    let (min_v, max_v) = width_bounds(size);
    let min_f = min_v as f64;
    let max_f = max_v as f64;
    if val > max_f {
        max_v
    } else if val < min_f {
        min_v
    } else {
        val.floor() as i32
    }
}

#[inline]
fn sample_to_i16(val: i32, size: usize) -> i16 {
    match size {
        1 => (val << 8) as i16,
        2 => val as i16,
        3 => (val >> 8) as i16,
        4 => (val >> 16) as i16,
        _ => unreachable!(),
    }
}

#[inline]
fn i16_to_sample(val: i16, size: usize) -> i32 {
    let v = val as i32;
    match size {
        1 => v >> 8,
        2 => v,
        3 => v << 8,
        4 => v << 16,
        _ => unreachable!(),
    }
}

#[inline]
fn search_seg(val: i16, table: &[i16; 8]) -> usize {
    for (i, &entry) in table.iter().enumerate() {
        if val <= entry {
            return i;
        }
    }
    table.len()
}

#[inline]
fn st_14linear2ulaw(mut pcm_val: i16) -> u8 {
    let mask: u8 = if pcm_val < 0 {
        pcm_val = pcm_val.wrapping_neg();
        0x7F
    } else {
        0xFF
    };
    if pcm_val > ULAW_CLIP {
        pcm_val = ULAW_CLIP;
    }
    pcm_val += (ULAW_BIAS >> 2) as i16;
    let seg = search_seg(pcm_val, &SEG_UEND);
    if seg >= 8 {
        0x7F ^ mask
    } else {
        let uval = ((seg as u8) << 4) | (((pcm_val >> (seg + 1)) & 0xF) as u8);
        uval ^ mask
    }
}

#[inline]
fn st_ulaw2linear16(u_val: u8) -> i16 {
    let u = !u_val;
    let mut t = (((u & 0x0F) as i32) << 3) + ULAW_BIAS;
    t <<= (u & 0x70) >> 4;
    if (u & 0x80) != 0 {
        (ULAW_BIAS - t) as i16
    } else {
        (t - ULAW_BIAS) as i16
    }
}

#[inline]
fn st_linear2alaw(mut pcm_val: i16) -> u8 {
    pcm_val >>= 3;
    let mask: u8 = if pcm_val >= 0 {
        0xD5
    } else {
        pcm_val = -pcm_val - 1;
        0x55
    };
    let seg = search_seg(pcm_val, &SEG_AEND);
    if seg >= 8 {
        0x7F ^ mask
    } else {
        let mut aval = (seg as u8) << 4;
        if seg < 2 {
            aval |= ((pcm_val >> 1) & 0xF) as u8;
        } else {
            aval |= ((pcm_val >> seg) & 0xF) as u8;
        }
        aval ^ mask
    }
}

#[inline]
fn st_alaw2linear16(a_val: u8) -> i16 {
    let a = a_val ^ 0x55;
    let mut t = ((a & 0x0F) as i32) << 4;
    let seg = (a & 0x70) >> 4;
    match seg {
        0 => t += 8,
        1 => t += 0x108,
        _ => {
            t += 0x108;
            t <<= seg - 1;
        }
    }
    if (a & 0x80) != 0 {
        t as i16
    } else {
        (-t) as i16
    }
}

/// Pure-Rust helpers shared with `aifc` and `sunau`.
pub(crate) fn byteswap_bytes(data: &[u8], width: usize) -> Vec<u8> {
    if width == 1 {
        return data.to_vec();
    }
    let mut out = vec![0u8; data.len()];
    for (src, dst) in data.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
        for j in 0..width {
            dst[width - 1 - j] = src[j];
        }
    }
    out
}

pub(crate) fn lin2ulaw_bytes(data: &[u8], width: usize) -> Vec<u8> {
    let n = data.len() / width;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let v = sample_to_i16(read_sample(data, i * width, width), width);
        out.push(st_14linear2ulaw(v >> 2));
    }
    out
}

pub(crate) fn ulaw2lin_bytes(data: &[u8], width: usize) -> Vec<u8> {
    let mut out = vec![0u8; data.len() * width];
    for (i, &b) in data.iter().enumerate() {
        let v = i16_to_sample(st_ulaw2linear16(b), width);
        write_sample(&mut out, i * width, width, v);
    }
    out
}

pub(crate) fn lin2alaw_bytes(data: &[u8], width: usize) -> Vec<u8> {
    let n = data.len() / width;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let v = sample_to_i16(read_sample(data, i * width, width), width);
        out.push(st_linear2alaw(v));
    }
    out
}

pub(crate) fn alaw2lin_bytes(data: &[u8], width: usize) -> Vec<u8> {
    let mut out = vec![0u8; data.len() * width];
    for (i, &b) in data.iter().enumerate() {
        let v = i16_to_sample(st_alaw2linear16(b), width);
        write_sample(&mut out, i * width, width, v);
    }
    out
}

pub(crate) fn lin2adpcm_bytes(
    data: &[u8],
    width: usize,
    mut valpred: i32,
    mut index: i32,
) -> (Vec<u8>, (i32, i32)) {
    let nsamples = data.len() / width;
    let mut out = Vec::with_capacity(nsamples / 2);
    let mut step = STEPSIZE_TABLE[index as usize];
    let mut bufferstep = true;
    let mut outputbuffer: u8 = 0;

    for i in 0..nsamples {
        let val = sample_to_i16(read_sample(data, i * width, width), width) as i32;
        let mut diff = val - valpred;
        let sign = if diff < 0 {
            diff = -diff;
            8
        } else {
            0
        };
        let mut delta = 0;
        let mut vpdiff = step >> 3;
        if diff >= step {
            delta = 4;
            diff -= step;
            vpdiff += step;
        }
        let step_half = step >> 1;
        if diff >= step_half {
            delta |= 2;
            diff -= step_half;
            vpdiff += step_half;
        }
        let step_quarter = step_half >> 1;
        if diff >= step_quarter {
            delta |= 1;
            vpdiff += step_quarter;
        }
        if sign != 0 {
            valpred -= vpdiff;
        } else {
            valpred += vpdiff;
        }
        valpred = valpred.clamp(-32768, 32767);
        delta |= sign;
        index = (index + INDEX_TABLE[delta as usize]).clamp(0, 88);
        step = STEPSIZE_TABLE[index as usize];

        if bufferstep {
            outputbuffer = ((delta << 4) & 0xF0) as u8;
        } else {
            out.push(outputbuffer | ((delta & 0x0F) as u8));
        }
        bufferstep = !bufferstep;
    }

    (out, (valpred, index))
}

pub(crate) fn adpcm2lin_bytes(
    data: &[u8],
    width: usize,
    mut valpred: i32,
    mut index: i32,
) -> (Vec<u8>, (i32, i32)) {
    let mut out = vec![0u8; data.len() * 2 * width];
    let mut out_idx = 0usize;

    for &byte in data {
        for shift in [4u8, 0u8] {
            let delta = ((byte >> shift) & 0x0F) as i32;
            let step = STEPSIZE_TABLE[index as usize];
            index = (index + INDEX_TABLE[delta as usize]).clamp(0, 88);
            let sign = delta & 8;
            let delta_mag = delta & 7;
            let mut vpdiff = step >> 3;
            if (delta_mag & 4) != 0 {
                vpdiff += step;
            }
            if (delta_mag & 2) != 0 {
                vpdiff += step >> 1;
            }
            if (delta_mag & 1) != 0 {
                vpdiff += step >> 2;
            }
            if sign != 0 {
                valpred -= vpdiff;
            } else {
                valpred += vpdiff;
            }
            valpred = valpred.clamp(-32768, 32767);
            let sample = i16_to_sample(valpred as i16, width);
            write_sample(&mut out, out_idx, width, sample);
            out_idx += width;
        }
    }

    (out, (valpred, index))
}

fn parse_adpcm_state(fn_name: &str, state: &Value) -> Result<(i32, i32)> {
    if state.is_none() {
        return Ok((0, 0));
    }
    let ValueKind::Tuple(t) = state.kind() else {
        return Err(PyError::named("TypeError", "state must be a tuple or None"));
    };
    if t.len() != 2 {
        return Err(PyError::named(
            "TypeError",
            format!("{fn_name}(): illegal state argument"),
        ));
    }
    let Some(valpred) = t[0].as_int() else {
        return Err(PyError::named(
            "TypeError",
            format!("{fn_name}(): illegal state argument"),
        ));
    };
    let Some(index) = t[1].as_int() else {
        return Err(PyError::named(
            "TypeError",
            format!("{fn_name}(): illegal state argument"),
        ));
    };
    if !(-32768..=32767).contains(&valpred) || !(0..89).contains(&index) {
        return Err(PyError::named("ValueError", "bad state"));
    }
    Ok((valpred as i32, index as i32))
}

fn gcd_i64(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn read_i16_slice(data: &[u8]) -> Vec<f64> {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|c| i16::from_ne_bytes([c[0], c[1]]) as f64)
        .collect()
}

pyrust_module! {
    /// Exception raised on invalid audioop arguments or frame alignment.
    exception error;

    fn getsample(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] index: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let idx = index.expect_i64(FN_NAME, "index")?;
        let nsamples = (data.len() / w) as i64;
        if idx < 0 || idx >= nsamples {
            return Err(raise_audioop_error(_interp, "Index out of range"));
        }
        let val = read_sample(data, (idx as usize) * w, w);
        Ok(Value::int(val as i64))
    }

    fn max(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut best: u64 = 0;
        let mut off = 0;
        while off < data.len() {
            let v = (read_sample(data, off, w) as i64).unsigned_abs();
            if v > best {
                best = v;
            }
            off += w;
        }
        Ok(Value::int(best as i64))
    }

    fn minmax(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut min_v: i64 = 0x7fff_ffff;
        let mut max_v: i64 = -0x8000_0000;
        let mut off = 0;
        while off < data.len() {
            let v = read_sample(data, off, w) as i64;
            if v > max_v {
                max_v = v;
            }
            if v < min_v {
                min_v = v;
            }
            off += w;
        }
        Ok(Value::tuple(vec![Value::int(min_v), Value::int(max_v)]))
    }

    fn avg(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let nsamples = data.len() / w;
        if nsamples == 0 {
            return Ok(Value::int(0));
        }
        let mut total: i128 = 0;
        let mut off = 0;
        while off < data.len() {
            total += read_sample(data, off, w) as i128;
            off += w;
        }
        let mean = total.div_euclid(nsamples as i128);
        Ok(Value::int(mean as i64))
    }

    fn rms(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let nsamples = data.len() / w;
        if nsamples == 0 {
            return Ok(Value::int(0));
        }
        let mut sum_rss: f64 = 0.0;
        let mut off = 0;
        while off < data.len() {
            let v = read_sample(data, off, w) as f64;
            sum_rss += v * v;
            off += w;
        }
        let res = (sum_rss / (nsamples as f64)).sqrt();
        Ok(Value::int(res as i64))
    }

    fn avgpp(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        if data.len() <= w {
            return Ok(Value::int(0));
        }
        let mut prevval = read_sample(data, 0, w) as i64;
        let mut off = w;
        let mut prevdiff: i64 = 0;
        while off < data.len() {
            let val = read_sample(data, off, w) as i64;
            off += w;
            let diff = val - prevval;
            prevval = val;
            if diff != 0 {
                prevdiff = diff;
                break;
            }
        }
        if prevdiff == 0 {
            return Ok(Value::int(0));
        }
        let mut prevextremevalid = false;
        let mut prevextreme: i64 = 0;
        let mut sum_delta: u128 = 0;
        let mut navg: u128 = 0;
        while off < data.len() {
            let val = read_sample(data, off, w) as i64;
            off += w;
            let diff = val - prevval;
            if diff != 0 {
                if (diff < 0 && prevdiff > 0) || (diff > 0 && prevdiff < 0) {
                    if prevextremevalid {
                        sum_delta += (prevval - prevextreme).unsigned_abs() as u128;
                        navg += 1;
                    }
                    prevextremevalid = true;
                    prevextreme = prevval;
                }
                prevdiff = diff;
            }
            prevval = val;
        }
        Ok(Value::int(sum_delta.checked_div(navg).unwrap_or(0) as i64))
    }

    fn maxpp(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        if data.len() <= w {
            return Ok(Value::int(0));
        }
        let mut prevval = read_sample(data, 0, w) as i64;
        let mut off = w;
        let mut prevdiff: i64 = 0;
        while off < data.len() {
            let val = read_sample(data, off, w) as i64;
            off += w;
            let diff = val - prevval;
            prevval = val;
            if diff != 0 {
                prevdiff = diff;
                break;
            }
        }
        if prevdiff == 0 {
            return Ok(Value::int(0));
        }
        let mut prevextremevalid = false;
        let mut prevextreme: i64 = 0;
        let mut best: u64 = 0;
        while off < data.len() {
            let val = read_sample(data, off, w) as i64;
            off += w;
            let diff = val - prevval;
            if diff != 0 {
                if (diff < 0 && prevdiff > 0) || (diff > 0 && prevdiff < 0) {
                    if prevextremevalid {
                        let delta = (prevval - prevextreme).unsigned_abs();
                        if delta > best {
                            best = delta;
                        }
                    }
                    prevextremevalid = true;
                    prevextreme = prevval;
                }
                prevdiff = diff;
            }
            prevval = val;
        }
        Ok(Value::int(best as i64))
    }

    fn cross(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut prev: i32 = 17;
        let mut ncross: i64 = -1;
        let mut off = 0;
        while off < data.len() {
            let cur = i32::from(read_sample(data, off, w) < 0);
            if cur != prev {
                ncross += 1;
                prev = cur;
            }
            off += w;
        }
        Ok(Value::int(ncross))
    }

    fn add(
        #[positional_only] fragment1: PyBytesLike<'_>,
        #[positional_only] fragment2: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let d1 = fragment1.as_bytes();
        let d2 = fragment2.as_bytes();
        if d1.len() != d2.len() {
            return Err(raise_audioop_error(_interp, "Lengths should be the same"));
        }
        check_frames(_interp, d1.len(), w)?;
        let mut out = vec![0u8; d1.len()];
        let mut off = 0;
        while off < d1.len() {
            let v1 = read_sample(d1, off, w) as i64;
            let v2 = read_sample(d2, off, w) as i64;
            let sum = clip_i64_to_width(v1 + v2, w);
            write_sample(&mut out, off, w, sum);
            off += w;
        }
        Ok(Value::bytes(out))
    }

    fn bias(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] bias: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let b = bias.expect_i64(FN_NAME, "bias")?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut out = vec![0u8; data.len()];
        let mut off = 0;
        while off < data.len() {
            let v = (read_sample(data, off, w) as i64).wrapping_add(b) as i32;
            write_sample(&mut out, off, w, v);
            off += w;
        }
        Ok(Value::bytes(out))
    }

    fn mul(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] factor: PyNumber,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let f = factor.as_f64();
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut out = vec![0u8; data.len()];
        let mut off = 0;
        while off < data.len() {
            let v = fbound((read_sample(data, off, w) as f64) * f, w);
            write_sample(&mut out, off, w, v);
            off += w;
        }
        Ok(Value::bytes(out))
    }

    fn tomono(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] lfactor: PyNumber,
        #[positional_only] rfactor: PyNumber,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let lf = lfactor.as_f64();
        let rf = rfactor.as_f64();
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w * 2)?;
        let mut out = vec![0u8; data.len() / 2];
        let mut in_off = 0;
        let mut out_off = 0;
        while in_off < data.len() {
            let v1 = read_sample(data, in_off, w) as f64;
            let v2 = read_sample(data, in_off + w, w) as f64;
            let v = fbound(v1 * lf + v2 * rf, w);
            write_sample(&mut out, out_off, w, v);
            in_off += w * 2;
            out_off += w;
        }
        Ok(Value::bytes(out))
    }

    fn tostereo(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] lfactor: PyNumber,
        #[positional_only] rfactor: PyNumber,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let lf = lfactor.as_f64();
        let rf = rfactor.as_f64();
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut out = vec![0u8; data.len() * 2];
        let mut in_off = 0;
        let mut out_off = 0;
        while in_off < data.len() {
            let v = read_sample(data, in_off, w) as f64;
            write_sample(&mut out, out_off, w, fbound(v * lf, w));
            write_sample(&mut out, out_off + w, w, fbound(v * rf, w));
            in_off += w;
            out_off += w * 2;
        }
        Ok(Value::bytes(out))
    }

    fn reverse(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let mut out = vec![0u8; data.len()];
        let nsamples = data.len() / w;
        for i in 0..nsamples {
            let src_off = (nsamples - 1 - i) * w;
            let dst_off = i * w;
            out[dst_off..dst_off + w].copy_from_slice(&data[src_off..src_off + w]);
        }
        Ok(Value::bytes(out))
    }

    fn byteswap(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        Ok(Value::bytes(byteswap_bytes(data, w)))
    }

    fn lin2lin(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] newwidth: PyIndex,
    ) -> Result<Value> {
        let w1 = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let w2 = check_width(_interp, newwidth.expect_i64(FN_NAME, "newwidth")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w1)?;
        if w1 == w2 {
            return Ok(Value::bytes(data.to_vec()));
        }
        let nsamples = data.len() / w1;
        let mut out = vec![0u8; nsamples * w2];
        for i in 0..nsamples {
            let v = read_sample(data, i * w1, w1);
            let converted = if w1 < w2 {
                ((v as u32) << ((w2 - w1) * 8)) as i32
            } else {
                v >> ((w1 - w2) * 8)
            };
            write_sample(&mut out, i * w2, w2, converted);
        }
        Ok(Value::bytes(out))
    }

    fn findfactor(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] reference: PyBytesLike<'_>,
    ) -> Result<Value> {
        let d1 = fragment.as_bytes();
        let d2 = reference.as_bytes();
        if !d1.len().is_multiple_of(2) || !d2.len().is_multiple_of(2) {
            return Err(raise_audioop_error(_interp, "Strings should be even-sized"));
        }
        if d1.len() != d2.len() {
            return Err(raise_audioop_error(_interp, "Samples should be same size"));
        }
        let a = read_i16_slice(d1);
        let r = read_i16_slice(d2);
        let mut sum_ri_2 = 0.0f64;
        let mut sum_aij = 0.0f64;
        for (&ai, &ri) in a.iter().zip(r.iter()) {
            sum_ri_2 += ri * ri;
            sum_aij += ai * ri;
        }
        Ok(Value::float(sum_aij / sum_ri_2))
    }

    fn findfit(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] reference: PyBytesLike<'_>,
    ) -> Result<Value> {
        let d1 = fragment.as_bytes();
        let d2 = reference.as_bytes();
        if !d1.len().is_multiple_of(2) || !d2.len().is_multiple_of(2) {
            return Err(raise_audioop_error(_interp, "Strings should be even-sized"));
        }
        if d1.len() < d2.len() {
            return Err(raise_audioop_error(
                _interp,
                "First sample should be longer",
            ));
        }
        let a = read_i16_slice(d1);
        let r = read_i16_slice(d2);
        let n1 = a.len();
        let n2 = r.len();
        let sum_ri_2: f64 = r.iter().map(|&ri| ri * ri).sum();
        let mut sum_aj_2: f64 = a[..n2].iter().map(|&ai| ai * ai).sum();
        let mut best_result: f64 = -1.0;
        let mut best_i: usize = 0;
        let mut best_factor: f64 = 0.0;

        for j in 0..=(n1 - n2) {
            let mut sum_aij = 0.0f64;
            for i in 0..n2 {
                sum_aij += a[j + i] * r[i];
            }
            let factor = sum_aij / sum_ri_2;
            let res = sum_aj_2 - 2.0 * factor * sum_aij + factor * factor * sum_ri_2;
            if best_result == -1.0 || res < best_result {
                best_result = res;
                best_i = j;
                best_factor = factor;
            }
            if j + n2 < n1 {
                let old = a[j];
                let new = a[j + n2];
                sum_aj_2 += new * new - old * old;
            }
        }
        Ok(Value::tuple(vec![
            Value::int(best_i as i64),
            Value::float(best_factor),
        ]))
    }

    fn findmax(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] length: PyIndex,
    ) -> Result<Value> {
        let d = fragment.as_bytes();
        if !d.len().is_multiple_of(2) {
            return Err(raise_audioop_error(_interp, "Strings should be even-sized"));
        }
        let n = d.len() / 2;
        let len_arg = length.expect_i64(FN_NAME, "length")?;
        if len_arg < 0 || (n as i64) < len_arg {
            return Err(raise_audioop_error(
                _interp,
                "Input sample should be longer",
            ));
        }
        let win = len_arg as usize;
        let samples = read_i16_slice(d);
        let mut best_result: f64 = -1.0;
        let mut best_i: usize = 0;
        for j in 0..=(n - win) {
            let mut energy = 0.0f64;
            for &s in &samples[j..j + win] {
                energy += s * s;
            }
            if energy > best_result {
                best_result = energy;
                best_i = j;
            }
        }
        Ok(Value::int(best_i as i64))
    }

    fn lin2ulaw(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        Ok(Value::bytes(lin2ulaw_bytes(data, w)))
    }

    fn ulaw2lin(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        Ok(Value::bytes(ulaw2lin_bytes(data, w)))
    }

    fn lin2alaw(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        Ok(Value::bytes(lin2alaw_bytes(data, w)))
    }

    fn alaw2lin(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        Ok(Value::bytes(alaw2lin_bytes(data, w)))
    }

    fn lin2adpcm(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] state: PyValue,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), w)?;
        let (valpred, index) = parse_adpcm_state("lin2adpcm", &state.0)?;
        let (out, (new_valpred, new_index)) = lin2adpcm_bytes(data, w, valpred, index);
        let new_state = Value::tuple(vec![
            Value::int(new_valpred as i64),
            Value::int(new_index as i64),
        ]);
        Ok(Value::tuple(vec![Value::bytes(out), new_state]))
    }

    fn adpcm2lin(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] state: PyValue,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let data = fragment.as_bytes();
        let (valpred, index) = parse_adpcm_state("adpcm2lin", &state.0)?;
        let (out, (new_valpred, new_index)) = adpcm2lin_bytes(data, w, valpred, index);
        let new_state = Value::tuple(vec![
            Value::int(new_valpred as i64),
            Value::int(new_index as i64),
        ]);
        Ok(Value::tuple(vec![Value::bytes(out), new_state]))
    }

    #[allow(clippy::too_many_arguments)]
    fn ratecv(
        #[positional_only] fragment: PyBytesLike<'_>,
        #[positional_only] width: PyIndex,
        #[positional_only] nchannels: PyIndex,
        #[positional_only] inrate: PyIndex,
        #[positional_only] outrate: PyIndex,
        #[positional_only] state: PyValue,
        #[positional_only]
        #[default(OptionalArg::Omitted)]
        weightA: OptValueRef<'_>,
        #[positional_only]
        #[default(OptionalArg::Omitted)]
        weightB: OptValueRef<'_>,
    ) -> Result<Value> {
        let w = check_width(_interp, width.expect_i64(FN_NAME, "width")?)?;
        let nch_i64 = nchannels.expect_i64(FN_NAME, "nchannels")?;
        if nch_i64 < 1 {
            return Err(raise_audioop_error(_interp, "# of channels should be >= 1"));
        }
        let nch = nch_i64 as usize;
        let bytes_per_frame = w
            .checked_mul(nch)
            .ok_or_else(|| PyError::named("OverflowError", "not enough memory for output buffer"))?;
        let data = fragment.as_bytes();
        check_frames(_interp, data.len(), bytes_per_frame)?;

        let mut inr = inrate.expect_i64(FN_NAME, "inrate")?;
        let mut outr = outrate.expect_i64(FN_NAME, "outrate")?;
        if inr <= 0 || outr <= 0 {
            return Err(raise_audioop_error(_interp, "sampling rate not > 0"));
        }

        let wa: i64 = match weightA.as_value() {
            Some(v) => v.as_int().ok_or_else(|| {
                PyError::named("TypeError", "weightA must be an integer")
            })?,
            None => 1,
        };
        let wb: i64 = match weightB.as_value() {
            Some(v) => v.as_int().ok_or_else(|| {
                PyError::named("TypeError", "weightB must be an integer")
            })?,
            None => 0,
        };
        if wa < 1 || wb < 0 {
            return Err(raise_audioop_error(
                _interp,
                "weightA should be >= 1, weightB should be >= 0",
            ));
        }

        let g = gcd_i64(inr, outr);
        inr /= g;
        outr /= g;

        let mut d: i64;
        let mut prev_i: Vec<i32>;
        let mut cur_i: Vec<i32>;

        if state.0.is_none() {
            d = -outr;
            prev_i = vec![0i32; nch];
            cur_i = vec![0i32; nch];
        } else {
            let ValueKind::Tuple(st_tup) = state.0.kind() else {
                return Err(PyError::named("TypeError", "state must be a tuple or None"));
            };
            if st_tup.len() != 2 {
                return Err(PyError::named(
                    "TypeError",
                    "ratecv(): illegal state argument",
                ));
            }
            let Some(d_val) = st_tup[0].as_int() else {
                return Err(PyError::named(
                    "TypeError",
                    "ratecv(): illegal state argument",
                ));
            };
            d = d_val;
            let ValueKind::Tuple(samps) = st_tup[1].kind() else {
                return Err(PyError::named(
                    "TypeError",
                    "ratecv(): illegal state argument",
                ));
            };
            if samps.len() != nch {
                return Err(PyError::named(
                    "ValueError",
                    "illegal state argument",
                ));
            }
            prev_i = Vec::with_capacity(nch);
            cur_i = Vec::with_capacity(nch);
            for item in samps.iter() {
                let ValueKind::Tuple(pair) = item.kind() else {
                    return Err(PyError::named(
                        "TypeError",
                        "ratecv(): illegal state argument",
                    ));
                };
                if pair.len() != 2 {
                    return Err(PyError::named(
                        "TypeError",
                        "ratecv(): illegal state argument",
                    ));
                }
                let (Some(p), Some(c)) = (pair[0].as_int(), pair[1].as_int()) else {
                    return Err(PyError::named(
                        "TypeError",
                        "ratecv(): illegal state argument",
                    ));
                };
                prev_i.push(p as i32);
                cur_i.push(c as i32);
            }
        }

        let shift = (4 - w) * 8;
        let nframes = data.len() / bytes_per_frame;
        let mut frame_idx = 0usize;
        let mut out: Vec<u8> = Vec::new();
        let mut tmp_frame = vec![0u8; bytes_per_frame];

        loop {
            while d < 0 {
                if frame_idx >= nframes {
                    let samp_tuples: Vec<Value> = (0..nch)
                        .map(|c| {
                            Value::tuple(vec![
                                Value::int(prev_i[c] as i64),
                                Value::int(cur_i[c] as i64),
                            ])
                        })
                        .collect();
                    let new_state = Value::tuple(vec![
                        Value::int(d),
                        Value::tuple(samp_tuples),
                    ]);
                    return Ok(Value::tuple(vec![Value::bytes(out), new_state]));
                }
                let base = frame_idx * bytes_per_frame;
                for chan in 0..nch {
                    let raw = read_sample(data, base + chan * w, w);
                    let shifted = ((raw as u32) << shift) as i32;
                    prev_i[chan] = cur_i[chan];
                    cur_i[chan] = if wb == 0 {
                        shifted
                    } else {
                        let num = (wa as i128) * (shifted as i128)
                            + (wb as i128) * (prev_i[chan] as i128);
                        let den = (wa as i128) + (wb as i128);
                        (num / den) as i32
                    };
                }
                frame_idx += 1;
                d += outr;
            }
            while d >= 0 {
                for chan in 0..nch {
                    let num = (prev_i[chan] as i128) * (d as i128)
                        + (cur_i[chan] as i128) * ((outr - d) as i128);
                    let cur_o = (num / (outr as i128)) as i32;
                    let sample = cur_o >> shift;
                    write_sample(&mut tmp_frame, chan * w, w, sample);
                }
                out.extend_from_slice(&tmp_frame);
                d -= inr;
            }
        }
    }
}
