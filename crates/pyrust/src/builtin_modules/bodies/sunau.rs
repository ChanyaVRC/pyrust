// `sunau` module — 100% native Rust implementation of Python 3.12.3's
// deprecated PEP 594 Sun/NeXT AU audio file reader and writer (issue #3998).
//
// Provides `Error`, `AUDIO_FILE_MAGIC`, `AUDIO_FILE_ENCODING_*`,
// `AUDIO_UNKNOWN_SIZE`, `_simple_encodings`, `_sunau_params`, `_read_u32`,
// `_write_u32`, `Au_read`, `Au_write`, and `open`, with `ULAW` encoding /
// decoding via `audioop` and exact CPython 3.12.3 `DeprecationWarning`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::audioop::{emit_pep594_deprecation, lin2ulaw_bytes, ulaw2lin_bytes};
use crate::builtin_modules::bz2::support::call_kw;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    FromValue, OptValueRef, OptionalArg, PyBytesLike, PyIndex, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const AUDIO_FILE_MAGIC: i64 = 0x2e73_6e64;
const AUDIO_FILE_ENCODING_MULAW_8: i64 = 1;
const AUDIO_FILE_ENCODING_LINEAR_8: i64 = 2;
const AUDIO_FILE_ENCODING_LINEAR_16: i64 = 3;
const AUDIO_FILE_ENCODING_LINEAR_24: i64 = 4;
const AUDIO_FILE_ENCODING_LINEAR_32: i64 = 5;
const AUDIO_FILE_ENCODING_FLOAT: i64 = 6;
const AUDIO_FILE_ENCODING_DOUBLE: i64 = 7;
const AUDIO_FILE_ENCODING_ADPCM_G721: i64 = 23;
const AUDIO_FILE_ENCODING_ADPCM_G722: i64 = 24;
const AUDIO_FILE_ENCODING_ADPCM_G723_3: i64 = 25;
const AUDIO_FILE_ENCODING_ADPCM_G723_5: i64 = 26;
const AUDIO_FILE_ENCODING_ALAW_8: i64 = 27;
const AUDIO_UNKNOWN_SIZE: i64 = 0xFFFF_FFFF;

const SIMPLE_ENCODINGS: [i64; 6] = [
    AUDIO_FILE_ENCODING_MULAW_8,
    AUDIO_FILE_ENCODING_LINEAR_8,
    AUDIO_FILE_ENCODING_LINEAR_16,
    AUDIO_FILE_ENCODING_LINEAR_24,
    AUDIO_FILE_ENCODING_LINEAR_32,
    AUDIO_FILE_ENCODING_ALAW_8,
];

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    emit_pep594_deprecation(interp, "sunau")?;
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let params_cls = call_kw(
        interp,
        namedtuple,
        &[
            Value::string("_sunau_params"),
            Value::string("nchannels sampwidth framerate nframes comptype compname"),
        ],
        &[("module", Value::string("sunau"))],
    )?;
    module
        .borrow_mut()
        .insert_attr("_sunau_params".to_string(), params_cls);
    Ok(())
}

fn make_sunau_params(interp: &mut Interpreter, args: &[Value]) -> Result<Value> {
    let m = interp.load_module("sunau")?;
    let cls = interp.get_attr(&m, "_sunau_params")?;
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

fn raise_sunau_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("sunau")
        && let Ok(err_cls) = interp.get_attr(&m, "Error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

fn fp_read(interp: &mut Interpreter, fp: &Value, n: Option<usize>) -> Result<Vec<u8>> {
    let val = match n {
        Some(count) => call_method(interp, fp, "read", &[Value::int(count as i64)])?,
        None => call_method(interp, fp, "read", &[])?,
    };
    let bytes = PyBytesLike::try_from_value_with_interp(interp, &val, "read", "data")?;
    Ok(bytes.as_bytes().to_vec())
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

fn read_u32_fp(interp: &mut Interpreter, fp: &Value) -> Result<u32> {
    let mut x: u32 = 0;
    for _ in 0..4 {
        let b = fp_read(interp, fp, Some(1))?;
        if b.is_empty() {
            return Err(PyError::named("EOFError", ""));
        }
        x = (x << 8) | (b[0] as u32);
    }
    Ok(x)
}

fn write_u32_fp(interp: &mut Interpreter, fp: &Value, x: u32) -> Result<()> {
    fp_write(interp, fp, &x.to_be_bytes())
}

// ── Au_read State ────────────────────────────────────────────────────────────

struct AuReadState {
    file: Option<Value>,
    opened: bool,
    soundpos: i64,
    data_size: i64,
    encoding: i64,
    sampwidth: usize,
    framesize: usize,
    framerate: i64,
    nchannels: usize,
    data_pos: Option<u64>,
}

impl AuReadState {
    fn init_from_file(interp: &mut Interpreter, file: Value, opened: bool) -> Result<Self> {
        let magic = read_u32_fp(interp, &file)? as i64;
        if magic != AUDIO_FILE_MAGIC {
            return Err(raise_sunau_error(interp, "bad magic number"));
        }
        let hdr_size = read_u32_fp(interp, &file)? as usize;
        if hdr_size < 24 {
            return Err(raise_sunau_error(interp, "header size too small"));
        }
        if hdr_size > 100 {
            return Err(raise_sunau_error(interp, "header size ridiculously large"));
        }
        let data_size = read_u32_fp(interp, &file)? as i64;
        let encoding = read_u32_fp(interp, &file)? as i64;
        if !SIMPLE_ENCODINGS.contains(&encoding) {
            return Err(raise_sunau_error(interp, "encoding not (yet) supported"));
        }
        let (sampwidth, sample_frame_bytes) = match encoding {
            AUDIO_FILE_ENCODING_MULAW_8 | AUDIO_FILE_ENCODING_ALAW_8 => (2usize, 1usize),
            AUDIO_FILE_ENCODING_LINEAR_8 => (1, 1),
            AUDIO_FILE_ENCODING_LINEAR_16 => (2, 2),
            AUDIO_FILE_ENCODING_LINEAR_24 => (3, 3),
            AUDIO_FILE_ENCODING_LINEAR_32 => (4, 4),
            _ => return Err(raise_sunau_error(interp, "unknown encoding")),
        };
        let framerate = read_u32_fp(interp, &file)? as i64;
        let nchannels = read_u32_fp(interp, &file)? as usize;
        if nchannels == 0 {
            return Err(raise_sunau_error(interp, "bad # of channels"));
        }
        let framesize = sample_frame_bytes * nchannels;
        if hdr_size > 24 {
            let _ = fp_read(interp, &file, Some(hdr_size - 24))?;
        }
        let data_pos = fp_tell(interp, &file);
        Ok(Self {
            file: Some(file),
            opened,
            soundpos: 0,
            data_size,
            encoding,
            sampwidth,
            framesize,
            framerate,
            nchannels,
            data_pos,
        })
    }

    fn nframes(&self) -> i64 {
        if self.data_size == AUDIO_UNKNOWN_SIZE {
            return AUDIO_UNKNOWN_SIZE;
        }
        if SIMPLE_ENCODINGS.contains(&self.encoding) {
            return self.data_size / (self.framesize as i64);
        }
        0
    }

    fn comptype(&self) -> &'static str {
        match self.encoding {
            AUDIO_FILE_ENCODING_MULAW_8 => "ULAW",
            AUDIO_FILE_ENCODING_ALAW_8 => "ALAW",
            _ => "NONE",
        }
    }

    fn compname(&self) -> &'static str {
        match self.encoding {
            AUDIO_FILE_ENCODING_MULAW_8 => "CCITT G.711 u-law",
            AUDIO_FILE_ENCODING_ALAW_8 => "CCITT G.711 A-law",
            _ => "not compressed",
        }
    }
}

// ── Au_write State ───────────────────────────────────────────────────────────

struct AuWriteState {
    file: Option<Value>,
    opened: bool,
    framerate: i64,
    nchannels: usize,
    sampwidth: usize,
    framesize: usize,
    nframes: i64,
    nframeswritten: i64,
    datawritten: u64,
    datalength: i64,
    info: Vec<u8>,
    comptype: String,
    form_length_pos: Option<u64>,
    header_written: bool,
}

impl AuWriteState {
    fn new(file: Value, opened: bool) -> Self {
        Self {
            file: Some(file),
            opened,
            framerate: 0,
            nchannels: 0,
            sampwidth: 0,
            framesize: 0,
            nframes: AUDIO_UNKNOWN_SIZE,
            nframeswritten: 0,
            datawritten: 0,
            datalength: 0,
            info: Vec::new(),
            comptype: "ULAW".to_string(),
            form_length_pos: None,
            header_written: false,
        }
    }

    fn compname(&self) -> &'static str {
        match self.comptype.as_str() {
            "ULAW" => "CCITT G.711 u-law",
            "ALAW" => "CCITT G.711 A-law",
            _ => "not compressed",
        }
    }

    fn ensure_header_written(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.header_written {
            return Ok(());
        }
        if self.nchannels == 0 {
            return Err(raise_sunau_error(interp, "# of channels not specified"));
        }
        if self.sampwidth == 0 {
            return Err(raise_sunau_error(interp, "sample width not specified"));
        }
        if self.framerate == 0 {
            return Err(raise_sunau_error(interp, "frame rate not specified"));
        }
        self.write_header(interp)
    }

    fn write_header(&mut self, interp: &mut Interpreter) -> Result<()> {
        let fp = self
            .file
            .clone()
            .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
        let (encoding, sample_frame_bytes) = match self.comptype.as_str() {
            "NONE" => match self.sampwidth {
                1 => (AUDIO_FILE_ENCODING_LINEAR_8, 1usize),
                2 => (AUDIO_FILE_ENCODING_LINEAR_16, 2),
                3 => (AUDIO_FILE_ENCODING_LINEAR_24, 3),
                4 => (AUDIO_FILE_ENCODING_LINEAR_32, 4),
                _ => return Err(raise_sunau_error(interp, "internal error")),
            },
            "ULAW" => (AUDIO_FILE_ENCODING_MULAW_8, 1),
            _ => return Err(raise_sunau_error(interp, "internal error")),
        };
        self.framesize = sample_frame_bytes * self.nchannels;
        write_u32_fp(interp, &fp, AUDIO_FILE_MAGIC as u32)?;
        let header_size = (25 + self.info.len() + 7) & !7;
        write_u32_fp(interp, &fp, header_size as u32)?;
        let length = if self.nframes == AUDIO_UNKNOWN_SIZE {
            AUDIO_UNKNOWN_SIZE
        } else {
            self.nframes * (self.framesize as i64)
        };
        self.form_length_pos = fp_tell(interp, &fp);
        write_u32_fp(interp, &fp, length as u32)?;
        self.datalength = length;
        write_u32_fp(interp, &fp, encoding as u32)?;
        write_u32_fp(interp, &fp, self.framerate as u32)?;
        write_u32_fp(interp, &fp, self.nchannels as u32)?;
        if !self.info.is_empty() {
            fp_write(interp, &fp, &self.info)?;
        }
        let pad_len = header_size - self.info.len() - 24;
        if pad_len > 0 {
            fp_write(interp, &fp, &vec![0u8; pad_len])?;
        }
        self.header_written = true;
        Ok(())
    }

    fn patch_header(&mut self, interp: &mut Interpreter) -> Result<()> {
        let Some(pos) = self.form_length_pos else {
            return Err(PyError::named("OSError", "cannot seek"));
        };
        let fp = self
            .file
            .clone()
            .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
        fp_seek(interp, &fp, pos as i64, 0)?;
        write_u32_fp(interp, &fp, self.datawritten as u32)?;
        self.datalength = self.datawritten as i64;
        fp_seek(interp, &fp, 0, 2)?;
        Ok(())
    }
}

pyrust_module! {
    constants {
        "AUDIO_FILE_MAGIC" => Value::int(AUDIO_FILE_MAGIC),
        "AUDIO_FILE_ENCODING_MULAW_8" => Value::int(AUDIO_FILE_ENCODING_MULAW_8),
        "AUDIO_FILE_ENCODING_LINEAR_8" => Value::int(AUDIO_FILE_ENCODING_LINEAR_8),
        "AUDIO_FILE_ENCODING_LINEAR_16" => Value::int(AUDIO_FILE_ENCODING_LINEAR_16),
        "AUDIO_FILE_ENCODING_LINEAR_24" => Value::int(AUDIO_FILE_ENCODING_LINEAR_24),
        "AUDIO_FILE_ENCODING_LINEAR_32" => Value::int(AUDIO_FILE_ENCODING_LINEAR_32),
        "AUDIO_FILE_ENCODING_FLOAT" => Value::int(AUDIO_FILE_ENCODING_FLOAT),
        "AUDIO_FILE_ENCODING_DOUBLE" => Value::int(AUDIO_FILE_ENCODING_DOUBLE),
        "AUDIO_FILE_ENCODING_ADPCM_G721" => Value::int(AUDIO_FILE_ENCODING_ADPCM_G721),
        "AUDIO_FILE_ENCODING_ADPCM_G722" => Value::int(AUDIO_FILE_ENCODING_ADPCM_G722),
        "AUDIO_FILE_ENCODING_ADPCM_G723_3" => Value::int(AUDIO_FILE_ENCODING_ADPCM_G723_3),
        "AUDIO_FILE_ENCODING_ADPCM_G723_5" => Value::int(AUDIO_FILE_ENCODING_ADPCM_G723_5),
        "AUDIO_FILE_ENCODING_ALAW_8" => Value::int(AUDIO_FILE_ENCODING_ALAW_8),
        "AUDIO_UNKNOWN_SIZE" => Value::int(AUDIO_UNKNOWN_SIZE),
        "_simple_encodings" => Value::list(
            SIMPLE_ENCODINGS.iter().map(|&v| Value::int(v)).collect(),
        ),
    }

    exception Error;

    fn _read_u32(file: PyValue) -> Result<Value> {
        Ok(Value::int(read_u32_fp(_interp, &file.0)? as i64))
    }

    fn _write_u32(file: PyValue, x: PyIndex) -> Result<Value> {
        let v = x.expect_i64(FN_NAME, "x")? as u32;
        write_u32_fp(_interp, &file.0, v)?;
        Ok(Value::none())
    }

    #[native_state(AuReadState)]
    class Au_read {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, f: PyValue) -> Result<Value> {
            let (fp, opened) = if f.0.as_str().is_some() {
                let opened_fp = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[f.0, Value::string("rb")],
                )?;
                (opened_fp, true)
            } else {
                (f.0, false)
            };
            match AuReadState::init_from_file(_interp, fp.clone(), opened) {
                Ok(state) => {
                    set_state(self_val.0, state)?;
                    Ok(Value::none())
                }
                Err(err) => {
                    if opened {
                        let _ = call_method(_interp, &fp, "close", &[]);
                    }
                    Err(err)
                }
            }
        }

        fn initfp(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            let state = AuReadState::init_from_file(_interp, file.0, false)?;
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

        fn getfp(#[state] st: &AuReadState) -> Result<Value> {
            Ok(st.file.clone().unwrap_or_else(Value::none))
        }

        fn getnchannels(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::int(st.nchannels as i64))
        }

        fn getsampwidth(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::int(st.sampwidth as i64))
        }

        fn getframerate(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::int(st.framerate))
        }

        fn getnframes(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::int(st.nframes()))
        }

        fn getcomptype(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::string(st.comptype()))
        }

        fn getcompname(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::string(st.compname()))
        }

        fn getparams(#[state] st: &AuReadState) -> Result<Value> {
            make_sunau_params(
                _interp,
                &[
                    Value::int(st.nchannels as i64),
                    Value::int(st.sampwidth as i64),
                    Value::int(st.framerate),
                    Value::int(st.nframes()),
                    Value::string(st.comptype()),
                    Value::string(st.compname()),
                ],
            )
        }

        fn getmarkers(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn getmark(#[positional_only] _self: PyValueRef<'_>, _id: PyValue) -> Result<Value> {
            Err(raise_sunau_error(_interp, "no marks"))
        }

        fn readframes(
            #[positional_only] self_val: PyValueRef<'_>,
            nframes: PyIndex,
        ) -> Result<Value> {
            let req = nframes.expect_i64(FN_NAME, "nframes")?;
            let (fp, encoding, framesize, sampwidth) = with_state(self_val.0, |st| {
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                Ok((fp, st.encoding, st.framesize, st.sampwidth))
            })?;
            if !SIMPLE_ENCODINGS.contains(&encoding) {
                return Ok(Value::none());
            }
            let raw = if req == AUDIO_UNKNOWN_SIZE {
                fp_read(_interp, &fp, None)?
            } else if req <= 0 {
                fp_read(_interp, &fp, Some(0))?
            } else {
                let byte_count = (req as usize).saturating_mul(framesize);
                fp_read(_interp, &fp, Some(byte_count))?
            };
            let frames_read = (raw.len() / framesize) as i64;
            with_state_mut(self_val.0, |st| {
                st.soundpos += frames_read;
                Ok(())
            })?;
            let out = if encoding == AUDIO_FILE_ENCODING_MULAW_8 {
                ulaw2lin_bytes(&raw, sampwidth)
            } else {
                raw
            };
            Ok(Value::bytes(out))
        }

        fn rewind(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (fp, data_pos) = with_state(self_val.0, |st| {
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                Ok((fp, st.data_pos))
            })?;
            let Some(pos) = data_pos else {
                return Err(PyError::named("OSError", "cannot seek"));
            };
            fp_seek(_interp, &fp, pos as i64, 0)?;
            with_state_mut(self_val.0, |st| {
                st.soundpos = 0;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn tell(#[state] st: &AuReadState) -> Result<Value> {
            Ok(Value::int(st.soundpos))
        }

        fn setpos(#[positional_only] self_val: PyValueRef<'_>, pos: PyIndex) -> Result<Value> {
            let p = pos.expect_i64(FN_NAME, "pos")?;
            let (fp, nframes, data_pos, framesize) = with_state(self_val.0, |st| {
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                Ok((fp, st.nframes(), st.data_pos, st.framesize))
            })?;
            if p < 0 || p > nframes {
                return Err(raise_sunau_error(_interp, "position not in range"));
            }
            let Some(start) = data_pos else {
                return Err(PyError::named("OSError", "cannot seek"));
            };
            let byte_pos = (start as i64) + p * (framesize as i64);
            fp_seek(_interp, &fp, byte_pos, 0)?;
            with_state_mut(self_val.0, |st| {
                st.soundpos = p;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let to_close = with_state_mut(self_val.0, |st| {
                let fp = st.file.take();
                if st.opened {
                    Ok(fp)
                } else {
                    Ok(None)
                }
            })?;
            if let Some(f) = to_close {
                call_method(_interp, &f, "close", &[])?;
            }
            Ok(Value::none())
        }
    }

    #[native_state(AuWriteState)]
    class Au_write {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, f: PyValue) -> Result<Value> {
            let (fp, opened) = if f.0.as_str().is_some() {
                let opened_fp = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[f.0, Value::string("wb")],
                )?;
                (opened_fp, true)
            } else {
                (f.0, false)
            };
            set_state(self_val.0, AuWriteState::new(fp, opened))?;
            Ok(Value::none())
        }

        fn initfp(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            set_state(self_val.0, AuWriteState::new(file.0, false))?;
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

        fn setnchannels(
            #[positional_only] self_val: PyValueRef<'_>,
            nchannels: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_sunau_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let n = nchannels.expect_i64(FN_NAME, "nchannels")?;
            if !matches!(n, 1 | 2 | 4) {
                return Err(raise_sunau_error(
                    _interp,
                    "only 1, 2, or 4 channels supported",
                ));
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
                return Err(raise_sunau_error(_interp, "number of channels not set"));
            }
            Ok(Value::int(n as i64))
        }

        fn setsampwidth(
            #[positional_only] self_val: PyValueRef<'_>,
            sampwidth: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_sunau_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let w = sampwidth.expect_i64(FN_NAME, "sampwidth")?;
            if !matches!(w, 1..=4) {
                return Err(raise_sunau_error(_interp, "bad sample width"));
            }
            with_state_mut(self_val.0, |st| {
                st.sampwidth = w as usize;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getsampwidth(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (fr, sw) = with_state(self_val.0, |st| Ok((st.framerate, st.sampwidth)))?;
            if fr == 0 {
                return Err(raise_sunau_error(_interp, "sample width not specified"));
            }
            Ok(Value::int(sw as i64))
        }

        fn setframerate(
            #[positional_only] self_val: PyValueRef<'_>,
            framerate: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_sunau_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let r = framerate.expect_i64(FN_NAME, "framerate")?;
            with_state_mut(self_val.0, |st| {
                st.framerate = r;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getframerate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let r = with_state(self_val.0, |st| Ok(st.framerate))?;
            if r == 0 {
                return Err(raise_sunau_error(_interp, "frame rate not set"));
            }
            Ok(Value::int(r))
        }

        fn setnframes(
            #[positional_only] self_val: PyValueRef<'_>,
            nframes: PyIndex,
        ) -> Result<Value> {
            let started = with_state(self_val.0, |st| Ok(st.nframeswritten != 0))?;
            if started {
                return Err(raise_sunau_error(
                    _interp,
                    "cannot change parameters after starting to write",
                ));
            }
            let nf = nframes.expect_i64(FN_NAME, "nframes")?;
            if nf < 0 {
                return Err(raise_sunau_error(_interp, "# of frames cannot be negative"));
            }
            with_state_mut(self_val.0, |st| {
                st.nframes = nf;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getnframes(#[state] st: &AuWriteState) -> Result<Value> {
            Ok(Value::int(st.nframeswritten))
        }

        fn setcomptype(
            #[positional_only] self_val: PyValueRef<'_>,
            r#type: PyValue,
            _name: PyValue,
        ) -> Result<Value> {
            let Some(ct) = r#type.0.as_str() else {
                return Err(raise_sunau_error(_interp, "unknown compression type"));
            };
            if ct != "NONE" && ct != "ULAW" {
                return Err(raise_sunau_error(_interp, "unknown compression type"));
            }
            let ct_owned = ct.to_string();
            with_state_mut(self_val.0, |st| {
                st.comptype = ct_owned;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn getcomptype(#[state] st: &AuWriteState) -> Result<Value> {
            Ok(Value::string(&st.comptype))
        }

        fn getcompname(#[state] st: &AuWriteState) -> Result<Value> {
            Ok(Value::string(st.compname()))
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
            let nc = call_method(_interp, self_val.0, "getnchannels", &[])?;
            let sw = call_method(_interp, self_val.0, "getsampwidth", &[])?;
            let fr = call_method(_interp, self_val.0, "getframerate", &[])?;
            let nf = call_method(_interp, self_val.0, "getnframes", &[])?;
            let ct = call_method(_interp, self_val.0, "getcomptype", &[])?;
            let cn = call_method(_interp, self_val.0, "getcompname", &[])?;
            make_sunau_params(_interp, &[nc, sw, fr, nf, ct, cn])
        }

        fn tell(#[state] st: &AuWriteState) -> Result<Value> {
            Ok(Value::int(st.nframeswritten))
        }

        fn writeframesraw(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let raw = data.as_bytes().to_vec();
            with_state_mut(self_val.0, |st| {
                st.ensure_header_written(_interp)?;
                let out_bytes = if st.comptype == "ULAW" {
                    lin2ulaw_bytes(&raw, st.sampwidth)
                } else {
                    raw
                };
                let nframes = (out_bytes.len() / st.framesize) as i64;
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
            with_state_mut(self_val.0, |st| {
                st.ensure_header_written(_interp)?;
                let out_bytes = if st.comptype == "ULAW" {
                    lin2ulaw_bytes(&raw, st.sampwidth)
                } else {
                    raw
                };
                let nframes = (out_bytes.len() / st.framesize) as i64;
                let fp = st
                    .file
                    .clone()
                    .ok_or_else(|| PyError::named("ValueError", "I/O operation on closed file"))?;
                fp_write(_interp, &fp, &out_bytes)?;
                st.nframeswritten += nframes;
                st.datawritten += out_bytes.len() as u64;
                if st.nframeswritten != st.nframes || st.datalength != (st.datawritten as i64) {
                    st.patch_header(_interp)?;
                }
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut own_fp = None;
            let res = with_state_mut(self_val.0, |st| {
                if st.file.is_none() {
                    return Ok(());
                }
                let inner = (|| -> Result<()> {
                    st.ensure_header_written(_interp)?;
                    if st.nframeswritten != st.nframes
                        || st.datalength != (st.datawritten as i64)
                    {
                        st.patch_header(_interp)?;
                    }
                    if let Some(ref fp) = st.file
                        && let Ok(flush_fn) = _interp.get_attr(fp, "flush")
                    {
                        let _ = call_pos(_interp, flush_fn, &[])?;
                    }
                    Ok(())
                })();
                let fp = st.file.take();
                if st.opened {
                    own_fp = fp;
                }
                inner
            });
            if let Some(f) = own_fp {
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
                    return Err(raise_sunau_error(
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

        let m = _interp.load_module("sunau")?;
        match mode_str.as_str() {
            "r" | "rb" => {
                let cls = _interp.get_attr(&m, "Au_read")?;
                call_pos(_interp, cls, &[f.0])
            }
            "w" | "wb" => {
                let cls = _interp.get_attr(&m, "Au_write")?;
                call_pos(_interp, cls, &[f.0])
            }
            _ => Err(raise_sunau_error(
                _interp,
                "mode must be 'r', 'rb', 'w', or 'wb'",
            )),
        }
    }
}
