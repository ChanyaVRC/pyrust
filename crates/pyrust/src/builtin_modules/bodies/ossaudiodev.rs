// `ossaudiodev` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #4000).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'ossaudiodev' is deprecated and slated for removal in Python 3.13"
//
// Compiles cleanly on both Linux (x86_64/aarch64) and macOS (x86_64/aarch64) with
// zero external C headers or libraries.
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: <https://docs.python.org/3.12/library/ossaudiodev.html>

use std::cell::RefCell;
use std::ffi::CString;
use std::mem::size_of;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::{
    set_native_state, with_native_state, with_native_state_mut,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBool, PyBytesLike, PyIndex, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

#[cfg(target_os = "linux")]
type IoctlReq = libc::Ioctl;
#[cfg(not(target_os = "linux"))]
type IoctlReq = libc::c_ulong;

// ─── OSS ioctl encoding & ABI struct definitions (Linux `<uapi/linux/soundcard.h>`) ─

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u32 {
    (dir << 30) | (((size as u32) & 0x3fff) << 16) | ((ty as u32) << 8) | (nr as u32)
}

const fn sio(ty: u8, nr: u8) -> u32 {
    ioc(IOC_NONE, ty, nr, 0)
}

const fn sior<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_READ, ty, nr, size_of::<T>())
}

const fn siow<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_WRITE, ty, nr, size_of::<T>())
}

const fn siowr<T>(ty: u8, nr: u8) -> u32 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, size_of::<T>())
}

#[allow(dead_code)]
#[repr(C)]
struct AudioBufInfo {
    fragments: libc::c_int,
    fragstotal: libc::c_int,
    fragsize: libc::c_int,
    bytes: libc::c_int,
}

#[repr(C)]
struct CountInfo {
    bytes: libc::c_int,
    blocks: libc::c_int,
    ptr: libc::c_int,
}

#[allow(dead_code)]
#[repr(C)]
struct BuffmemDesc {
    buffer: *mut libc::c_uint,
    size: libc::c_int,
}

#[allow(dead_code)]
#[repr(C)]
struct CoprBuffer {
    command: libc::c_int,
    flags: libc::c_int,
    len: libc::c_int,
    offs: libc::c_int,
    data: [u8; 4000],
}

#[allow(dead_code)]
#[repr(C)]
struct CoprDebugBuf {
    command: libc::c_int,
    parm1: libc::c_int,
    parm2: libc::c_int,
    flags: libc::c_int,
    len: libc::c_int,
}

#[allow(dead_code)]
#[repr(C)]
struct CoprMsg {
    len: libc::c_int,
    data: [u8; 4000],
}

#[allow(dead_code)]
#[repr(C)]
struct SynthControl {
    devno: libc::c_int,
    data: [u8; 4000],
}

#[allow(dead_code)]
#[repr(C)]
struct RemoveSample {
    devno: libc::c_int,
    bankno: libc::c_int,
    instrno: libc::c_int,
}

#[allow(dead_code)]
#[repr(C)]
struct SeqEventRec {
    arr: [u8; 8],
}

#[allow(dead_code)]
#[repr(C)]
struct SbiInstrument {
    key: u16,
    device: i16,
    channel: libc::c_int,
    operators: [u8; 32],
}

#[allow(dead_code)]
#[repr(C)]
struct SynthInfo {
    name: [u8; 30],
    device: libc::c_int,
    synth_type: libc::c_int,
    synth_subtype: libc::c_int,
    perc_mode: libc::c_int,
    nr_voices: libc::c_int,
    nr_drums: libc::c_int,
    instr_bank_size: libc::c_int,
    capabilities: libc::c_uint,
    dummies: [libc::c_int; 19],
}

#[allow(dead_code)]
#[repr(C)]
struct MidiInfo {
    name: [u8; 30],
    device: libc::c_int,
    capabilities: libc::c_uint,
    dev_type: libc::c_int,
    dummies: [libc::c_int; 18],
}

#[allow(dead_code)]
#[repr(C)]
struct MpuCommandRec {
    cmd: u8,
    nr_args: i8,
    nr_returns: i8,
    data: [u8; 30],
}

// ─── Audio format constants ──────────────────────────────────────────────────

const AFMT_QUERY: i64 = 0x0000_0000;
const AFMT_MU_LAW: i64 = 0x0000_0001;
const AFMT_A_LAW: i64 = 0x0000_0002;
const AFMT_IMA_ADPCM: i64 = 0x0000_0004;
const AFMT_U8: i64 = 0x0000_0008;
const AFMT_S16_LE: i64 = 0x0000_0010;
const AFMT_S16_BE: i64 = 0x0000_0020;
const AFMT_S8: i64 = 0x0000_0040;
const AFMT_U16_LE: i64 = 0x0000_0080;
const AFMT_U16_BE: i64 = 0x0000_0100;
const AFMT_MPEG: i64 = 0x0000_0200;
const AFMT_AC3: i64 = 0x0000_0400;

#[cfg(target_endian = "little")]
const AFMT_S16_NE: i64 = AFMT_S16_LE;
#[cfg(target_endian = "big")]
const AFMT_S16_NE: i64 = AFMT_S16_BE;

#[cfg(target_endian = "little")]
const AFMT_U16_NE: i64 = AFMT_U16_LE;
#[cfg(target_endian = "big")]
const AFMT_U16_NE: i64 = AFMT_U16_BE;

// ─── Mixer device numbers & labels ───────────────────────────────────────────

const SOUND_MIXER_NRDEVICES: i64 = 25;
const SOUND_MIXER_VOLUME: i64 = 0;
const SOUND_MIXER_BASS: i64 = 1;
const SOUND_MIXER_TREBLE: i64 = 2;
const SOUND_MIXER_SYNTH: i64 = 3;
const SOUND_MIXER_PCM: i64 = 4;
const SOUND_MIXER_SPEAKER: i64 = 5;
const SOUND_MIXER_LINE: i64 = 6;
const SOUND_MIXER_MIC: i64 = 7;
const SOUND_MIXER_CD: i64 = 8;
const SOUND_MIXER_IMIX: i64 = 9;
const SOUND_MIXER_ALTPCM: i64 = 10;
const SOUND_MIXER_RECLEV: i64 = 11;
const SOUND_MIXER_IGAIN: i64 = 12;
const SOUND_MIXER_OGAIN: i64 = 13;
const SOUND_MIXER_LINE1: i64 = 14;
const SOUND_MIXER_LINE2: i64 = 15;
const SOUND_MIXER_LINE3: i64 = 16;
const SOUND_MIXER_DIGITAL1: i64 = 17;
const SOUND_MIXER_DIGITAL2: i64 = 18;
const SOUND_MIXER_DIGITAL3: i64 = 19;
const SOUND_MIXER_PHONEIN: i64 = 20;
const SOUND_MIXER_PHONEOUT: i64 = 21;
const SOUND_MIXER_VIDEO: i64 = 22;
const SOUND_MIXER_RADIO: i64 = 23;
const SOUND_MIXER_MONITOR: i64 = 24;

const SOUND_MIXER_RECSRC: u8 = 0xff;
const SOUND_MIXER_DEVMASK: u8 = 0xfe;
const SOUND_MIXER_RECMASK: u8 = 0xfd;
const SOUND_MIXER_STEREODEVS: u8 = 0xfb;

const fn mixer_read(dev: u8) -> u32 {
    sior::<libc::c_int>(b'M', dev)
}

const fn mixer_write(dev: u8) -> u32 {
    siowr::<libc::c_int>(b'M', dev)
}

const SOUND_MIXER_READ_RECSRC: u32 = mixer_read(SOUND_MIXER_RECSRC);
const SOUND_MIXER_WRITE_RECSRC: u32 = mixer_write(SOUND_MIXER_RECSRC);
const SOUND_MIXER_READ_DEVMASK: u32 = mixer_read(SOUND_MIXER_DEVMASK);
const SOUND_MIXER_READ_RECMASK: u32 = mixer_read(SOUND_MIXER_RECMASK);
const SOUND_MIXER_READ_STEREODEVS: u32 = mixer_read(SOUND_MIXER_STEREODEVS);

const CONTROL_LABELS: [&str; 25] = [
    "Vol  ", "Bass ", "Trebl", "Synth", "Pcm  ", "Spkr ", "Line ", "Mic  ", "CD   ", "Mix  ",
    "Pcm2 ", "Rec  ", "IGain", "OGain", "Line1", "Line2", "Line3", "Digital1", "Digital2",
    "Digital3", "PhoneIn", "PhoneOut", "Video", "Radio", "Monitor",
];

const CONTROL_NAMES: [&str; 25] = [
    "vol", "bass", "treble", "synth", "pcm", "speaker", "line", "mic", "cd", "mix", "pcm2", "rec",
    "igain", "ogain", "line1", "line2", "line3", "dig1", "dig2", "dig3", "phin", "phout", "video",
    "radio", "monitor",
];

// ─── SNDCTL_* ioctl request constants ────────────────────────────────────────

const SNDCTL_COPR_RESET: u32 = sio(b'C', 0);
const SNDCTL_COPR_LOAD: u32 = siowr::<CoprBuffer>(b'C', 1);
const SNDCTL_COPR_RDATA: u32 = siowr::<CoprDebugBuf>(b'C', 2);
const SNDCTL_COPR_RCODE: u32 = siowr::<CoprDebugBuf>(b'C', 3);
const SNDCTL_COPR_WDATA: u32 = siow::<CoprDebugBuf>(b'C', 4);
const SNDCTL_COPR_WCODE: u32 = siow::<CoprDebugBuf>(b'C', 5);
const SNDCTL_COPR_RUN: u32 = siowr::<CoprDebugBuf>(b'C', 6);
const SNDCTL_COPR_HALT: u32 = siowr::<CoprDebugBuf>(b'C', 7);
const SNDCTL_COPR_SENDMSG: u32 = siowr::<CoprMsg>(b'C', 8);
const SNDCTL_COPR_RCVMSG: u32 = sior::<CoprMsg>(b'C', 9);

const SNDCTL_DSP_RESET: u32 = sio(b'P', 0);
const SNDCTL_DSP_SYNC: u32 = sio(b'P', 1);
const SNDCTL_DSP_SPEED: u32 = siowr::<libc::c_int>(b'P', 2);
const SNDCTL_DSP_STEREO: u32 = siowr::<libc::c_int>(b'P', 3);
const SNDCTL_DSP_GETBLKSIZE: u32 = siowr::<libc::c_int>(b'P', 4);
const SNDCTL_DSP_SETFMT: u32 = siowr::<libc::c_int>(b'P', 5);
const SNDCTL_DSP_SAMPLESIZE: u32 = SNDCTL_DSP_SETFMT;
const SNDCTL_DSP_CHANNELS: u32 = siowr::<libc::c_int>(b'P', 6);
const SNDCTL_DSP_POST: u32 = sio(b'P', 8);
const SNDCTL_DSP_SUBDIVIDE: u32 = siowr::<libc::c_int>(b'P', 9);
const SNDCTL_DSP_SETFRAGMENT: u32 = siowr::<libc::c_int>(b'P', 10);
const SNDCTL_DSP_GETFMTS: u32 = sior::<libc::c_int>(b'P', 11);
const SNDCTL_DSP_GETOSPACE: u32 = sior::<AudioBufInfo>(b'P', 12);
const SNDCTL_DSP_GETISPACE: u32 = sior::<AudioBufInfo>(b'P', 13);
const SNDCTL_DSP_NONBLOCK: u32 = sio(b'P', 14);
const SNDCTL_DSP_GETCAPS: u32 = sior::<libc::c_int>(b'P', 15);
const SNDCTL_DSP_GETTRIGGER: u32 = sior::<libc::c_int>(b'P', 16);
const SNDCTL_DSP_SETTRIGGER: u32 = siow::<libc::c_int>(b'P', 16);
const SNDCTL_DSP_GETIPTR: u32 = sior::<CountInfo>(b'P', 17);
const SNDCTL_DSP_GETOPTR: u32 = sior::<CountInfo>(b'P', 18);
const SNDCTL_DSP_MAPINBUF: u32 = sior::<BuffmemDesc>(b'P', 19);
const SNDCTL_DSP_MAPOUTBUF: u32 = sior::<BuffmemDesc>(b'P', 20);
const SNDCTL_DSP_SETSYNCRO: u32 = sio(b'P', 21);
const SNDCTL_DSP_SETDUPLEX: u32 = sio(b'P', 22);
const SNDCTL_DSP_GETODELAY: u32 = sior::<libc::c_int>(b'P', 23);
const SNDCTL_DSP_PROFILE: u32 = siow::<libc::c_int>(b'P', 23);
const SNDCTL_DSP_GETCHANNELMASK: u32 = siowr::<libc::c_int>(b'P', 64);
const SNDCTL_DSP_BIND_CHANNEL: u32 = siowr::<libc::c_int>(b'P', 65);
const SNDCTL_DSP_SETSPDIF: u32 = siow::<libc::c_int>(b'P', 66);
const SNDCTL_DSP_GETSPDIF: u32 = sior::<libc::c_int>(b'P', 67);

const SNDCTL_SEQ_RESET: u32 = sio(b'Q', 0);
const SNDCTL_SEQ_SYNC: u32 = sio(b'Q', 1);
const SNDCTL_SYNTH_INFO: u32 = siowr::<SynthInfo>(b'Q', 2);
const SNDCTL_SEQ_CTRLRATE: u32 = siowr::<libc::c_int>(b'Q', 3);
const SNDCTL_SEQ_GETOUTCOUNT: u32 = sior::<libc::c_int>(b'Q', 4);
const SNDCTL_SEQ_GETINCOUNT: u32 = sior::<libc::c_int>(b'Q', 5);
const SNDCTL_SEQ_PERCMODE: u32 = siow::<libc::c_int>(b'Q', 6);
const SNDCTL_FM_LOAD_INSTR: u32 = siow::<SbiInstrument>(b'Q', 7);
const SNDCTL_SEQ_TESTMIDI: u32 = siow::<libc::c_int>(b'Q', 8);
const SNDCTL_SEQ_RESETSAMPLES: u32 = siow::<libc::c_int>(b'Q', 9);
const SNDCTL_SEQ_NRSYNTHS: u32 = sior::<libc::c_int>(b'Q', 10);
const SNDCTL_SEQ_NRMIDIS: u32 = sior::<libc::c_int>(b'Q', 11);
const SNDCTL_MIDI_INFO: u32 = siowr::<MidiInfo>(b'Q', 12);
const SNDCTL_SEQ_THRESHOLD: u32 = siow::<libc::c_int>(b'Q', 13);
const SNDCTL_SYNTH_MEMAVL: u32 = siowr::<libc::c_int>(b'Q', 14);
const SNDCTL_FM_4OP_ENABLE: u32 = siow::<libc::c_int>(b'Q', 15);
const SNDCTL_SEQ_PANIC: u32 = sio(b'Q', 17);
const SNDCTL_SEQ_OUTOFBAND: u32 = siow::<SeqEventRec>(b'Q', 18);
const SNDCTL_SEQ_GETTIME: u32 = sior::<libc::c_int>(b'Q', 19);
const SNDCTL_SYNTH_ID: u32 = siowr::<SynthInfo>(b'Q', 20);
const SNDCTL_SYNTH_CONTROL: u32 = siowr::<SynthControl>(b'Q', 21);
const SNDCTL_SYNTH_REMOVESAMPLE: u32 = siowr::<RemoveSample>(b'Q', 22);

const SNDCTL_MIDI_PRETIME: u32 = siowr::<libc::c_int>(b'm', 0);
const SNDCTL_MIDI_MPUMODE: u32 = siowr::<libc::c_int>(b'm', 1);
const SNDCTL_MIDI_MPUCMD: u32 = siowr::<MpuCommandRec>(b'm', 2);

const SNDCTL_TMR_TIMEBASE: u32 = siowr::<libc::c_int>(b'T', 1);
const SNDCTL_TMR_START: u32 = sio(b'T', 2);
const SNDCTL_TMR_STOP: u32 = sio(b'T', 3);
const SNDCTL_TMR_CONTINUE: u32 = sio(b'T', 4);
const SNDCTL_TMR_TEMPO: u32 = siowr::<libc::c_int>(b'T', 5);
const SNDCTL_TMR_SOURCE: u32 = siowr::<libc::c_int>(b'T', 6);
const SNDCTL_TMR_METRONOME: u32 = siow::<libc::c_int>(b'T', 7);
const SNDCTL_TMR_SELECT: u32 = siow::<libc::c_int>(b'T', 8);

// ─── Native device state ─────────────────────────────────────────────────────

struct OssAudioState {
    devicename: String,
    fd: libc::c_int,
    mode: libc::c_int,
    afmts: u32,
}

impl Drop for OssAudioState {
    fn drop(&mut self) {
        if self.fd >= 0 {
            // SAFETY: `self.fd` is an owned file descriptor opened by `open()`.
            unsafe {
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

struct OssMixerState {
    fd: libc::c_int,
}

impl Drop for OssMixerState {
    fn drop(&mut self) {
        if self.fd >= 0 {
            // SAFETY: `self.fd` is an owned file descriptor opened by `openmixer()`.
            unsafe {
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

thread_local! {
    static AUDIO_DEVICE_CLASS: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
    static MIXER_DEVICE_CLASS: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
}

fn with_audio<R>(self_val: &Value, f: impl FnOnce(&OssAudioState) -> Result<R>) -> Result<R> {
    with_native_state::<OssAudioState, R>(self_val, "ossaudiodev.oss_audio_device", f)
}

fn with_audio_mut<R>(
    self_val: &Value,
    f: impl FnOnce(&mut OssAudioState) -> Result<R>,
) -> Result<R> {
    with_native_state_mut::<OssAudioState, R>(self_val, "ossaudiodev.oss_audio_device", f)
}

fn with_mixer<R>(self_val: &Value, f: impl FnOnce(&OssMixerState) -> Result<R>) -> Result<R> {
    with_native_state::<OssMixerState, R>(self_val, "ossaudiodev.oss_mixer_device", f)
}

fn with_mixer_mut<R>(
    self_val: &Value,
    f: impl FnOnce(&mut OssMixerState) -> Result<R>,
) -> Result<R> {
    with_native_state_mut::<OssMixerState, R>(self_val, "ossaudiodev.oss_mixer_device", f)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded = Vec::with_capacity(pos.len() + kw.len());
    for v in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: v.clone(),
        });
    }
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn raise_oss_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("ossaudiodev")
        && let Ok(err_cls) = interp.get_attr(&m, "OSSAudioError")
        && let Ok(inst) = call_kw(interp, err_cls, &[Value::string(msg)], &[])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

fn check_fd_valid(fd: libc::c_int) -> Result<libc::c_int> {
    if fd >= 0 {
        Ok(fd)
    } else {
        Err(PyError::named(
            "ValueError",
            "Operation on closed OSS device.".to_string(),
        ))
    }
}

fn ioctl_int_inout(fd: libc::c_int, cmd: u32, mut arg: libc::c_int) -> Result<libc::c_int> {
    // SAFETY: `fd` is an open file descriptor and `arg` is a valid stack `c_int`.
    let rc = unsafe { libc::ioctl(fd, cmd as IoctlReq, &mut arg) };
    if rc == -1 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ));
    }
    Ok(arg)
}

fn ioctl_noarg(fd: libc::c_int, cmd: u32) -> Result<Value> {
    // SAFETY: `fd` is an open file descriptor; no-arg OSS ioctl passes 0.
    let rc = unsafe { libc::ioctl(fd, cmd as IoctlReq, 0_i32) };
    if rc == -1 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ));
    }
    Ok(Value::none())
}

fn query_ssize(fd: libc::c_int) -> Result<(libc::c_int, libc::c_int)> {
    let fmt = ioctl_int_inout(fd, SNDCTL_DSP_SETFMT, 0)?;
    let ssize = match i64::from(fmt) {
        AFMT_MU_LAW | AFMT_A_LAW | AFMT_U8 | AFMT_S8 => 1,
        AFMT_S16_LE | AFMT_S16_BE | AFMT_U16_LE | AFMT_U16_BE => 2,
        _ => {
            return Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(libc::EOPNOTSUPP),
                None,
            ));
        }
    };
    let nchannels = ioctl_int_inout(fd, SNDCTL_DSP_CHANNELS, 0)?;
    if nchannels == 0 || ssize == 0 {
        return Err(PyError::from_io_error(
            &std::io::Error::from_raw_os_error(libc::EINVAL),
            None,
        ));
    }
    Ok((nchannels, ssize))
}

fn query_ospace(fd: libc::c_int) -> Result<AudioBufInfo> {
    let mut ai = AudioBufInfo {
        fragments: 0,
        fragstotal: 0,
        fragsize: 0,
        bytes: 0,
    };
    // SAFETY: `ai` is a valid `AudioBufInfo` buffer matching `SNDCTL_DSP_GETOSPACE`.
    let rc = unsafe { libc::ioctl(fd, SNDCTL_DSP_GETOSPACE as IoctlReq, &mut ai) };
    if rc == -1 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ));
    }
    Ok(ai)
}

fn audio_device_class() -> Result<Rc<RefCell<PyClass>>> {
    AUDIO_DEVICE_CLASS.with(|slot| {
        slot.borrow().as_ref().map(Rc::clone).ok_or_else(|| {
            PyError::runtime("ossaudiodev.oss_audio_device class is not initialized".into())
        })
    })
}

fn mixer_device_class() -> Result<Rc<RefCell<PyClass>>> {
    MIXER_DEVICE_CLASS.with(|slot| {
        slot.borrow().as_ref().map(Rc::clone).ok_or_else(|| {
            PyError::runtime("ossaudiodev.oss_mixer_device class is not initialized".into())
        })
    })
}

fn expect_str_arg(val: &Value, fn_name: &str) -> Result<String> {
    match val.kind() {
        ValueKind::Str(s) => {
            if s.as_bytes().contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            Ok(s.to_string())
        }
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() argument must be str, not {}",
                value_type_name_str(val)
            ),
        )),
    }
}

fn open_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "open() takes no keyword arguments".to_string(),
        ));
    }
    let (devicename, mode_str) = match args.len() {
        1 => {
            let mode = expect_str_arg(&args[0].value, "open")?;
            let dev = std::env::var("AUDIODEV").unwrap_or_else(|_| "/dev/dsp".to_string());
            (dev, mode)
        }
        2 => {
            let dev = expect_str_arg(&args[0].value, "open")?;
            let mode = expect_str_arg(&args[1].value, "open")?;
            (dev, mode)
        }
        n => {
            return Err(PyError::named(
                "TypeError",
                format!("open() takes from 1 to 2 positional arguments but {n} were given"),
            ));
        }
    };

    let imode = match mode_str.as_str() {
        "r" => libc::O_RDONLY,
        "w" => libc::O_WRONLY,
        "rw" => libc::O_RDWR,
        _ => {
            return Err(raise_oss_error(interp, "mode must be 'r', 'w', or 'rw'"));
        }
    };

    let c_dev = CString::new(devicename.as_bytes())
        .map_err(|_| PyError::named("ValueError", "embedded null character".to_string()))?;

    // SAFETY: `c_dev` is a valid NUL-terminated path string.
    let fd = unsafe { libc::open(c_dev.as_ptr(), imode | libc::O_NONBLOCK) };
    if fd == -1 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            Some(&devicename),
        ));
    }

    // SAFETY: `fd` is a newly opened valid descriptor.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, 0_i32) } == -1 {
        let err = std::io::Error::last_os_error();
        unsafe {
            libc::close(fd);
        }
        return Err(PyError::from_io_error(&err, Some(&devicename)));
    }

    let mut afmts: libc::c_int = 0;
    // SAFETY: `fd` is a valid open descriptor and `afmts` is a stack `c_int`.
    if unsafe { libc::ioctl(fd, SNDCTL_DSP_GETFMTS as IoctlReq, &mut afmts) } == -1 {
        let err = std::io::Error::last_os_error();
        unsafe {
            libc::close(fd);
        }
        return Err(PyError::from_io_error(&err, Some(&devicename)));
    }

    let cls = audio_device_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(
        &inst,
        OssAudioState {
            devicename,
            fd,
            mode: imode,
            afmts: afmts as u32,
        },
    )?;
    Ok(inst)
}

fn openmixer_impl(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "openmixer() takes no keyword arguments".to_string(),
        ));
    }
    let devicename = match args.len() {
        0 => std::env::var("MIXERDEV").unwrap_or_else(|_| "/dev/mixer".to_string()),
        1 => expect_str_arg(&args[0].value, "openmixer")?,
        n => {
            return Err(PyError::named(
                "TypeError",
                format!("openmixer() takes at most 1 argument ({n} given)"),
            ));
        }
    };

    let c_dev = CString::new(devicename.as_bytes())
        .map_err(|_| PyError::named("ValueError", "embedded null character".to_string()))?;

    // SAFETY: `c_dev` is a valid NUL-terminated path string.
    let fd = unsafe { libc::open(c_dev.as_ptr(), libc::O_RDWR) };
    if fd == -1 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            Some(&devicename),
        ));
    }

    let cls = mixer_device_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, OssMixerState { fd })?;
    Ok(inst)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'ossaudiodev' is deprecated and slated for removal in Python 3.13"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let mut m = module.borrow_mut();

    // Alias `error = OSSAudioError` matching `ossaudiodev.c`.
    if let Some(err_cls) = m.attrs.get("OSSAudioError").cloned() {
        m.attrs.insert("error".to_string(), err_cls);
    }

    // Detach internal device types from the module namespace (CPython keeps them
    // private, accessible only via `type(dsp)` / `type(mixer)`).
    if let Some(cls_val) = m.attrs.shift_remove("oss_audio_device")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
    {
        AUDIO_DEVICE_CLASS.with(|slot| {
            *slot.borrow_mut() = Some(Rc::clone(cls_rc));
        });
    }
    if let Some(cls_val) = m.attrs.shift_remove("oss_mixer_device")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
    {
        MIXER_DEVICE_CLASS.with(|slot| {
            *slot.borrow_mut() = Some(Rc::clone(cls_rc));
        });
    }
    Ok(())
}

pyrust_module! {
    constants {
        "control_labels" => Value::list(
            CONTROL_LABELS.iter().map(|s| Value::string(*s)).collect()
        ),
        "control_names" => Value::list(
            CONTROL_NAMES.iter().map(|s| Value::string(*s)).collect()
        ),

        // Audio format constants
        "AFMT_QUERY" => Value::int(AFMT_QUERY),
        "AFMT_MU_LAW" => Value::int(AFMT_MU_LAW),
        "AFMT_A_LAW" => Value::int(AFMT_A_LAW),
        "AFMT_IMA_ADPCM" => Value::int(AFMT_IMA_ADPCM),
        "AFMT_U8" => Value::int(AFMT_U8),
        "AFMT_S16_LE" => Value::int(AFMT_S16_LE),
        "AFMT_S16_BE" => Value::int(AFMT_S16_BE),
        "AFMT_S8" => Value::int(AFMT_S8),
        "AFMT_U16_LE" => Value::int(AFMT_U16_LE),
        "AFMT_U16_BE" => Value::int(AFMT_U16_BE),
        "AFMT_MPEG" => Value::int(AFMT_MPEG),
        "AFMT_AC3" => Value::int(AFMT_AC3),
        "AFMT_S16_NE" => Value::int(AFMT_S16_NE),
        "AFMT_U16_NE" => Value::int(AFMT_U16_NE),

        // Sound mixer device numbers
        "SOUND_MIXER_NRDEVICES" => Value::int(SOUND_MIXER_NRDEVICES),
        "SOUND_MIXER_VOLUME" => Value::int(SOUND_MIXER_VOLUME),
        "SOUND_MIXER_BASS" => Value::int(SOUND_MIXER_BASS),
        "SOUND_MIXER_TREBLE" => Value::int(SOUND_MIXER_TREBLE),
        "SOUND_MIXER_SYNTH" => Value::int(SOUND_MIXER_SYNTH),
        "SOUND_MIXER_PCM" => Value::int(SOUND_MIXER_PCM),
        "SOUND_MIXER_SPEAKER" => Value::int(SOUND_MIXER_SPEAKER),
        "SOUND_MIXER_LINE" => Value::int(SOUND_MIXER_LINE),
        "SOUND_MIXER_MIC" => Value::int(SOUND_MIXER_MIC),
        "SOUND_MIXER_CD" => Value::int(SOUND_MIXER_CD),
        "SOUND_MIXER_IMIX" => Value::int(SOUND_MIXER_IMIX),
        "SOUND_MIXER_ALTPCM" => Value::int(SOUND_MIXER_ALTPCM),
        "SOUND_MIXER_RECLEV" => Value::int(SOUND_MIXER_RECLEV),
        "SOUND_MIXER_IGAIN" => Value::int(SOUND_MIXER_IGAIN),
        "SOUND_MIXER_OGAIN" => Value::int(SOUND_MIXER_OGAIN),
        "SOUND_MIXER_LINE1" => Value::int(SOUND_MIXER_LINE1),
        "SOUND_MIXER_LINE2" => Value::int(SOUND_MIXER_LINE2),
        "SOUND_MIXER_LINE3" => Value::int(SOUND_MIXER_LINE3),
        "SOUND_MIXER_DIGITAL1" => Value::int(SOUND_MIXER_DIGITAL1),
        "SOUND_MIXER_DIGITAL2" => Value::int(SOUND_MIXER_DIGITAL2),
        "SOUND_MIXER_DIGITAL3" => Value::int(SOUND_MIXER_DIGITAL3),
        "SOUND_MIXER_PHONEIN" => Value::int(SOUND_MIXER_PHONEIN),
        "SOUND_MIXER_PHONEOUT" => Value::int(SOUND_MIXER_PHONEOUT),
        "SOUND_MIXER_VIDEO" => Value::int(SOUND_MIXER_VIDEO),
        "SOUND_MIXER_RADIO" => Value::int(SOUND_MIXER_RADIO),
        "SOUND_MIXER_MONITOR" => Value::int(SOUND_MIXER_MONITOR),

        // ioctl constants
        "SNDCTL_COPR_HALT" => Value::int(i64::from(SNDCTL_COPR_HALT)),
        "SNDCTL_COPR_LOAD" => Value::int(i64::from(SNDCTL_COPR_LOAD)),
        "SNDCTL_COPR_RCODE" => Value::int(i64::from(SNDCTL_COPR_RCODE)),
        "SNDCTL_COPR_RCVMSG" => Value::int(i64::from(SNDCTL_COPR_RCVMSG)),
        "SNDCTL_COPR_RDATA" => Value::int(i64::from(SNDCTL_COPR_RDATA)),
        "SNDCTL_COPR_RESET" => Value::int(i64::from(SNDCTL_COPR_RESET)),
        "SNDCTL_COPR_RUN" => Value::int(i64::from(SNDCTL_COPR_RUN)),
        "SNDCTL_COPR_SENDMSG" => Value::int(i64::from(SNDCTL_COPR_SENDMSG)),
        "SNDCTL_COPR_WCODE" => Value::int(i64::from(SNDCTL_COPR_WCODE)),
        "SNDCTL_COPR_WDATA" => Value::int(i64::from(SNDCTL_COPR_WDATA)),
        "SNDCTL_DSP_BIND_CHANNEL" => Value::int(i64::from(SNDCTL_DSP_BIND_CHANNEL)),
        "SNDCTL_DSP_CHANNELS" => Value::int(i64::from(SNDCTL_DSP_CHANNELS)),
        "SNDCTL_DSP_GETBLKSIZE" => Value::int(i64::from(SNDCTL_DSP_GETBLKSIZE)),
        "SNDCTL_DSP_GETCAPS" => Value::int(i64::from(SNDCTL_DSP_GETCAPS)),
        "SNDCTL_DSP_GETCHANNELMASK" => Value::int(i64::from(SNDCTL_DSP_GETCHANNELMASK)),
        "SNDCTL_DSP_GETFMTS" => Value::int(i64::from(SNDCTL_DSP_GETFMTS)),
        "SNDCTL_DSP_GETIPTR" => Value::int(i64::from(SNDCTL_DSP_GETIPTR)),
        "SNDCTL_DSP_GETISPACE" => Value::int(i64::from(SNDCTL_DSP_GETISPACE)),
        "SNDCTL_DSP_GETODELAY" => Value::int(i64::from(SNDCTL_DSP_GETODELAY)),
        "SNDCTL_DSP_GETOPTR" => Value::int(i64::from(SNDCTL_DSP_GETOPTR)),
        "SNDCTL_DSP_GETOSPACE" => Value::int(i64::from(SNDCTL_DSP_GETOSPACE)),
        "SNDCTL_DSP_GETSPDIF" => Value::int(i64::from(SNDCTL_DSP_GETSPDIF)),
        "SNDCTL_DSP_GETTRIGGER" => Value::int(i64::from(SNDCTL_DSP_GETTRIGGER)),
        "SNDCTL_DSP_MAPINBUF" => Value::int(i64::from(SNDCTL_DSP_MAPINBUF)),
        "SNDCTL_DSP_MAPOUTBUF" => Value::int(i64::from(SNDCTL_DSP_MAPOUTBUF)),
        "SNDCTL_DSP_NONBLOCK" => Value::int(i64::from(SNDCTL_DSP_NONBLOCK)),
        "SNDCTL_DSP_POST" => Value::int(i64::from(SNDCTL_DSP_POST)),
        "SNDCTL_DSP_PROFILE" => Value::int(i64::from(SNDCTL_DSP_PROFILE)),
        "SNDCTL_DSP_RESET" => Value::int(i64::from(SNDCTL_DSP_RESET)),
        "SNDCTL_DSP_SAMPLESIZE" => Value::int(i64::from(SNDCTL_DSP_SAMPLESIZE)),
        "SNDCTL_DSP_SETDUPLEX" => Value::int(i64::from(SNDCTL_DSP_SETDUPLEX)),
        "SNDCTL_DSP_SETFMT" => Value::int(i64::from(SNDCTL_DSP_SETFMT)),
        "SNDCTL_DSP_SETFRAGMENT" => Value::int(i64::from(SNDCTL_DSP_SETFRAGMENT)),
        "SNDCTL_DSP_SETSPDIF" => Value::int(i64::from(SNDCTL_DSP_SETSPDIF)),
        "SNDCTL_DSP_SETSYNCRO" => Value::int(i64::from(SNDCTL_DSP_SETSYNCRO)),
        "SNDCTL_DSP_SETTRIGGER" => Value::int(i64::from(SNDCTL_DSP_SETTRIGGER)),
        "SNDCTL_DSP_SPEED" => Value::int(i64::from(SNDCTL_DSP_SPEED)),
        "SNDCTL_DSP_STEREO" => Value::int(i64::from(SNDCTL_DSP_STEREO)),
        "SNDCTL_DSP_SUBDIVIDE" => Value::int(i64::from(SNDCTL_DSP_SUBDIVIDE)),
        "SNDCTL_DSP_SYNC" => Value::int(i64::from(SNDCTL_DSP_SYNC)),
        "SNDCTL_FM_4OP_ENABLE" => Value::int(i64::from(SNDCTL_FM_4OP_ENABLE)),
        "SNDCTL_FM_LOAD_INSTR" => Value::int(i64::from(SNDCTL_FM_LOAD_INSTR)),
        "SNDCTL_MIDI_INFO" => Value::int(i64::from(SNDCTL_MIDI_INFO)),
        "SNDCTL_MIDI_MPUCMD" => Value::int(i64::from(SNDCTL_MIDI_MPUCMD)),
        "SNDCTL_MIDI_MPUMODE" => Value::int(i64::from(SNDCTL_MIDI_MPUMODE)),
        "SNDCTL_MIDI_PRETIME" => Value::int(i64::from(SNDCTL_MIDI_PRETIME)),
        "SNDCTL_SEQ_CTRLRATE" => Value::int(i64::from(SNDCTL_SEQ_CTRLRATE)),
        "SNDCTL_SEQ_GETINCOUNT" => Value::int(i64::from(SNDCTL_SEQ_GETINCOUNT)),
        "SNDCTL_SEQ_GETOUTCOUNT" => Value::int(i64::from(SNDCTL_SEQ_GETOUTCOUNT)),
        "SNDCTL_SEQ_GETTIME" => Value::int(i64::from(SNDCTL_SEQ_GETTIME)),
        "SNDCTL_SEQ_NRMIDIS" => Value::int(i64::from(SNDCTL_SEQ_NRMIDIS)),
        "SNDCTL_SEQ_NRSYNTHS" => Value::int(i64::from(SNDCTL_SEQ_NRSYNTHS)),
        "SNDCTL_SEQ_OUTOFBAND" => Value::int(i64::from(SNDCTL_SEQ_OUTOFBAND)),
        "SNDCTL_SEQ_PANIC" => Value::int(i64::from(SNDCTL_SEQ_PANIC)),
        "SNDCTL_SEQ_PERCMODE" => Value::int(i64::from(SNDCTL_SEQ_PERCMODE)),
        "SNDCTL_SEQ_RESET" => Value::int(i64::from(SNDCTL_SEQ_RESET)),
        "SNDCTL_SEQ_RESETSAMPLES" => Value::int(i64::from(SNDCTL_SEQ_RESETSAMPLES)),
        "SNDCTL_SEQ_SYNC" => Value::int(i64::from(SNDCTL_SEQ_SYNC)),
        "SNDCTL_SEQ_TESTMIDI" => Value::int(i64::from(SNDCTL_SEQ_TESTMIDI)),
        "SNDCTL_SEQ_THRESHOLD" => Value::int(i64::from(SNDCTL_SEQ_THRESHOLD)),
        "SNDCTL_SYNTH_CONTROL" => Value::int(i64::from(SNDCTL_SYNTH_CONTROL)),
        "SNDCTL_SYNTH_ID" => Value::int(i64::from(SNDCTL_SYNTH_ID)),
        "SNDCTL_SYNTH_INFO" => Value::int(i64::from(SNDCTL_SYNTH_INFO)),
        "SNDCTL_SYNTH_MEMAVL" => Value::int(i64::from(SNDCTL_SYNTH_MEMAVL)),
        "SNDCTL_SYNTH_REMOVESAMPLE" => Value::int(i64::from(SNDCTL_SYNTH_REMOVESAMPLE)),
        "SNDCTL_TMR_CONTINUE" => Value::int(i64::from(SNDCTL_TMR_CONTINUE)),
        "SNDCTL_TMR_METRONOME" => Value::int(i64::from(SNDCTL_TMR_METRONOME)),
        "SNDCTL_TMR_SELECT" => Value::int(i64::from(SNDCTL_TMR_SELECT)),
        "SNDCTL_TMR_SOURCE" => Value::int(i64::from(SNDCTL_TMR_SOURCE)),
        "SNDCTL_TMR_START" => Value::int(i64::from(SNDCTL_TMR_START)),
        "SNDCTL_TMR_STOP" => Value::int(i64::from(SNDCTL_TMR_STOP)),
        "SNDCTL_TMR_TEMPO" => Value::int(i64::from(SNDCTL_TMR_TEMPO)),
        "SNDCTL_TMR_TIMEBASE" => Value::int(i64::from(SNDCTL_TMR_TIMEBASE)),
    }

    exception OSSAudioError(Exception);

    fn open(args) -> Result<Value> {
        open_impl(_interp, args)
    }

    fn openmixer(args) -> Result<Value> {
        openmixer_impl(_interp, args)
    }

    class oss_audio_device {
        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| Ok(Value::string(st.devicename.clone())))
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| Ok(Value::bool_(st.fd == -1)))
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| {
                let s = match st.mode {
                    libc::O_RDONLY => "r",
                    libc::O_RDWR => "rw",
                    _ => "w",
                };
                Ok(Value::string(s))
            })
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio_mut(self_val.0, |st| {
                if st.fd >= 0 {
                    // SAFETY: closing owned descriptor once.
                    unsafe {
                        libc::close(st.fd);
                    }
                    st.fd = -1;
                }
                Ok(Value::none())
            })
        }

        fn fileno(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                Ok(Value::int(i64::from(fd)))
            })
        }

        fn read(#[positional_only] self_val: PyValueRef<'_>, size: PyIndex) -> Result<Value> {
            let _ = _interp;
            let count = size.expect_i64(FN_NAME, "size")?;
            if count < 0 {
                return Err(PyError::named(
                    "ValueError",
                    "read size must be non-negative".to_string(),
                ));
            }
            with_audio(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                let mut buf = vec![0u8; count as usize];
                // SAFETY: `fd` is open and `buf` has length `count`.
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n < 0 {
                    return Err(PyError::from_io_error(
                        &std::io::Error::last_os_error(),
                        None,
                    ));
                }
                buf.truncate(n as usize);
                Ok(Value::bytes(buf))
            })
        }

        fn write(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                let slice = data.as_bytes();
                // SAFETY: `fd` is open and `slice` is readable for `slice.len()` bytes.
                let n = unsafe { libc::write(fd, slice.as_ptr().cast(), slice.len()) };
                if n < 0 {
                    return Err(PyError::from_io_error(
                        &std::io::Error::last_os_error(),
                        None,
                    ));
                }
                Ok(Value::int(n as i64))
            })
        }

        fn writeall(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                let mut rem = data.as_bytes();
                while !rem.is_empty() {
                    // SAFETY: `fd` is open and `rem` is valid.
                    let n = unsafe { libc::write(fd, rem.as_ptr().cast(), rem.len()) };
                    if n < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.raw_os_error() == Some(libc::EAGAIN) {
                            continue;
                        }
                        return Err(PyError::from_io_error(&err, None));
                    }
                    rem = &rem[n as usize..];
                }
                Ok(Value::none())
            })
        }

        fn nonblock(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            ioctl_noarg(fd, SNDCTL_DSP_NONBLOCK)
        }

        fn setfmt(#[positional_only] self_val: PyValueRef<'_>, fmt: PyIndex) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let arg = fmt.expect_i64(FN_NAME, "fmt")? as libc::c_int;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SNDCTL_DSP_SETFMT,
                arg,
            )?)))
        }

        fn getfmts(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_audio(self_val.0, |st| {
                check_fd_valid(st.fd)?;
                Ok(Value::int(i64::from(st.afmts)))
            })
        }

        fn channels(
            #[positional_only] self_val: PyValueRef<'_>,
            nchannels: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let arg = nchannels.expect_i64(FN_NAME, "nchannels")? as libc::c_int;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SNDCTL_DSP_CHANNELS,
                arg,
            )?)))
        }

        fn speed(#[positional_only] self_val: PyValueRef<'_>, rate: PyIndex) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let arg = rate.expect_i64(FN_NAME, "rate")? as libc::c_int;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SNDCTL_DSP_SPEED,
                arg,
            )?)))
        }

        fn sync(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            ioctl_noarg(fd, SNDCTL_DSP_SYNC)
        }

        fn flush(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            ioctl_noarg(fd, SNDCTL_DSP_SYNC)
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            ioctl_noarg(fd, SNDCTL_DSP_RESET)
        }

        fn post(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            ioctl_noarg(fd, SNDCTL_DSP_POST)
        }

        fn setparameters(
            #[positional_only] self_val: PyValueRef<'_>,
            wanted_fmt: PyIndex,
            wanted_channels: PyIndex,
            wanted_rate: PyIndex,
            #[default(PyBool(false))] strict: PyBool,
        ) -> Result<Value> {
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let w_fmt = wanted_fmt.expect_i64(FN_NAME, "fmt")? as libc::c_int;
            let w_ch = wanted_channels.expect_i64(FN_NAME, "channels")? as libc::c_int;
            let w_rate = wanted_rate.expect_i64(FN_NAME, "rate")? as libc::c_int;

            let fmt = ioctl_int_inout(fd, SNDCTL_DSP_SETFMT, w_fmt)?;
            if strict.0 && fmt != w_fmt {
                return Err(raise_oss_error(
                    _interp,
                    &format!("unable to set requested format (wanted {w_fmt}, got {fmt})"),
                ));
            }
            let ch = ioctl_int_inout(fd, SNDCTL_DSP_CHANNELS, w_ch)?;
            if strict.0 && ch != w_ch {
                return Err(raise_oss_error(
                    _interp,
                    &format!("unable to set requested channels (wanted {w_ch}, got {ch})"),
                ));
            }
            let rate = ioctl_int_inout(fd, SNDCTL_DSP_SPEED, w_rate)?;
            if strict.0 && rate != w_rate {
                return Err(raise_oss_error(
                    _interp,
                    &format!("unable to set requested rate (wanted {w_rate}, got {rate})"),
                ));
            }
            Ok(Value::tuple(vec![
                Value::int(i64::from(fmt)),
                Value::int(i64::from(ch)),
                Value::int(i64::from(rate)),
            ]))
        }

        fn bufsize(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let (nchannels, ssize) = query_ssize(fd)?;
            let ai = query_ospace(fd)?;
            Ok(Value::int(
                (i64::from(ai.fragstotal) * i64::from(ai.fragsize))
                    / (i64::from(nchannels) * i64::from(ssize)),
            ))
        }

        fn obufcount(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let (nchannels, ssize) = query_ssize(fd)?;
            let ai = query_ospace(fd)?;
            Ok(Value::int(
                (i64::from(ai.fragstotal) * i64::from(ai.fragsize) - i64::from(ai.bytes))
                    / (i64::from(ssize) * i64::from(nchannels)),
            ))
        }

        fn obuffree(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_audio(self_val.0, |st| check_fd_valid(st.fd))?;
            let (nchannels, ssize) = query_ssize(fd)?;
            let ai = query_ospace(fd)?;
            Ok(Value::int(
                i64::from(ai.bytes) / (i64::from(ssize) * i64::from(nchannels)),
            ))
        }

        fn getptr(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let (fd, req) = with_audio(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                let req = if st.mode == libc::O_RDONLY {
                    SNDCTL_DSP_GETIPTR
                } else {
                    SNDCTL_DSP_GETOPTR
                };
                Ok((fd, req))
            })?;
            let mut info = CountInfo {
                bytes: 0,
                blocks: 0,
                ptr: 0,
            };
            // SAFETY: `info` is a valid `CountInfo` buffer.
            let rc = unsafe { libc::ioctl(fd, req as IoctlReq, &mut info) };
            if rc == -1 {
                return Err(PyError::from_io_error(
                    &std::io::Error::last_os_error(),
                    None,
                ));
            }
            Ok(Value::tuple(vec![
                Value::int(i64::from(info.bytes)),
                Value::int(i64::from(info.blocks)),
                Value::int(i64::from(info.ptr)),
            ]))
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            let _ = _interp;
            with_audio_mut(self_val.0, |st| {
                if st.fd >= 0 {
                    // SAFETY: closing owned descriptor once.
                    unsafe {
                        libc::close(st.fd);
                    }
                    st.fd = -1;
                }
                Ok(Value::none())
            })
        }
    }

    class oss_mixer_device {
        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_mixer_mut(self_val.0, |st| {
                if st.fd >= 0 {
                    // SAFETY: closing owned descriptor once.
                    unsafe {
                        libc::close(st.fd);
                    }
                    st.fd = -1;
                }
                Ok(Value::none())
            })
        }

        fn fileno(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            with_mixer(self_val.0, |st| {
                let fd = check_fd_valid(st.fd)?;
                Ok(Value::int(i64::from(fd)))
            })
        }

        fn controls(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SOUND_MIXER_READ_DEVMASK,
                0,
            )?)))
        }

        fn stereocontrols(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SOUND_MIXER_READ_STEREODEVS,
                0,
            )?)))
        }

        fn reccontrols(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SOUND_MIXER_READ_RECMASK,
                0,
            )?)))
        }

        fn get(#[positional_only] self_val: PyValueRef<'_>, channel: PyIndex) -> Result<Value> {
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            let ch = channel.expect_i64(FN_NAME, "channel")?;
            if !(0..=SOUND_MIXER_NRDEVICES).contains(&ch) {
                return Err(raise_oss_error(_interp, "Invalid mixer channel specified."));
            }
            let vol = ioctl_int_inout(fd, mixer_read(ch as u8), 0)?;
            Ok(Value::tuple(vec![
                Value::int(i64::from(vol & 0xff)),
                Value::int(i64::from((vol & 0xff00) >> 8)),
            ]))
        }

        fn set(
            #[positional_only] self_val: PyValueRef<'_>,
            channel: PyIndex,
            volumes: PyValueRef<'_>,
        ) -> Result<Value> {
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            let ch = channel.expect_i64(FN_NAME, "channel")?;
            let (left, right) = match volumes.0.kind() {
                ValueKind::Tuple(items) if items.len() == 2 => {
                    let l = match items[0].kind() {
                        ValueKind::Int(n) => n,
                        ValueKind::Bool(b) => i64::from(b),
                        _ => {
                            return Err(PyError::named(
                                "TypeError",
                                "an integer is required".to_string(),
                            ));
                        }
                    };
                    let r = match items[1].kind() {
                        ValueKind::Int(n) => n,
                        ValueKind::Bool(b) => i64::from(b),
                        _ => {
                            return Err(PyError::named(
                                "TypeError",
                                "an integer is required".to_string(),
                            ));
                        }
                    };
                    (l, r)
                }
                _ => {
                    return Err(PyError::named(
                        "TypeError",
                        "set() argument 2 must be a 2-tuple of ints".to_string(),
                    ));
                }
            };
            if !(0..=SOUND_MIXER_NRDEVICES).contains(&ch) {
                return Err(raise_oss_error(_interp, "Invalid mixer channel specified."));
            }
            if !(0..=100).contains(&left) || !(0..=100).contains(&right) {
                return Err(raise_oss_error(
                    _interp,
                    "Volumes must be between 0 and 100.",
                ));
            }
            let encoded = ((right as libc::c_int) << 8) | (left as libc::c_int);
            let vol = ioctl_int_inout(fd, mixer_write(ch as u8), encoded)?;
            Ok(Value::tuple(vec![
                Value::int(i64::from(vol & 0xff)),
                Value::int(i64::from((vol & 0xff00) >> 8)),
            ]))
        }

        fn get_recsrc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SOUND_MIXER_READ_RECSRC,
                0,
            )?)))
        }

        fn set_recsrc(
            #[positional_only] self_val: PyValueRef<'_>,
            mask: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let fd = with_mixer(self_val.0, |st| check_fd_valid(st.fd))?;
            let arg = mask.expect_i64(FN_NAME, "mask")? as libc::c_int;
            Ok(Value::int(i64::from(ioctl_int_inout(
                fd,
                SOUND_MIXER_WRITE_RECSRC,
                arg,
            )?)))
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            let _ = _interp;
            with_mixer_mut(self_val.0, |st| {
                if st.fd >= 0 {
                    // SAFETY: closing owned descriptor once.
                    unsafe {
                        libc::close(st.fd);
                    }
                    st.fd = -1;
                }
                Ok(Value::none())
            })
        }
    }
}
