//! `io.FileIO`: CPython 3.12.3's `_io.FileIO` (`Modules/_io/fileio.c`).
//!
//! The OS handle is a `std::fs::File`.  A file opened by name owns its
//! handle; a file opened from an integer descriptor holds a duplicate of the
//! descriptor's handle (`os::clone_fd`) and, when `closefd` is true, closes
//! the descriptor itself on `close()`.  `fileno()` reports the descriptor
//! (on Windows a path-opened file is given a synthetic descriptor the first
//! time it is asked for one, as the rest of the runtime does).
//!
//! Every operation is plain Rust: the buffered classes call [`FileIoState`]
//! directly when their raw stream is an exact `FileIO`.

use std::io::{Read, Seek, SeekFrom, Write};

use crate::builtin_modules::bz2::support::{
    call, int_i64, repr_of, str_text, type_error, unsupported,
};
use crate::builtin_modules::macros::native_state::{
    set_native_state, try_with_native_state, with_native_state, with_native_state_mut,
};
use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::iobase::{c_int, clinic_args, no_args};

pub(super) const TP_NAME: &str = "_io.FileIO";

/// `DEFAULT_BUFFER_SIZE`, the block size reported when the OS has none.
const DEFAULT_BUFFER_SIZE: i64 = 8192;

/// The descriptor behind a [`FileIoState`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fd {
    /// Opened by name; on Windows no descriptor number is assigned until
    /// `fileno()` asks for one.
    Path(Option<i64>),
    /// Opened from (or through an opener returning) this descriptor.
    Table(i64),
}

/// The native state of an `io.FileIO`.
pub(crate) struct FileIoState {
    /// `None` once closed (CPython's `fd < 0`).
    file: Option<std::fs::File>,
    fd: Fd,
    created: bool,
    readable: bool,
    writable: bool,
    appending: bool,
    /// `-1` unknown, `0` / `1` once probed.
    seekable: i8,
    closefd: bool,
    pub(super) blksize: i64,
    /// Whether the handle is a character device: `-1` until `isatty()`
    /// first asks (a handle's file type never changes, like the CRT's
    /// `FDEV` flag `_Py_isatty` reads on Windows).
    #[cfg(windows)]
    char_device: i8,
}

impl FileIoState {
    /// The state of a `FileIO` whose `__init__` has not run (`fd == -1`).
    fn unopened() -> Self {
        Self {
            file: None,
            fd: Fd::Path(None),
            created: false,
            readable: false,
            writable: false,
            appending: false,
            seekable: -1,
            closefd: true,
            blksize: 0,
            #[cfg(windows)]
            char_device: -1,
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.file.is_none()
    }

    fn open_file(&mut self) -> Result<&mut std::fs::File> {
        self.file.as_mut().ok_or_else(err_closed)
    }

    /// `mode_string()`.
    fn mode_string(&self) -> &'static str {
        if self.created {
            if self.readable { "xb+" } else { "xb" }
        } else if self.appending {
            if self.readable { "ab+" } else { "ab" }
        } else if self.readable {
            if self.writable { "rb+" } else { "rb" }
        } else {
            "wb"
        }
    }

    /// `portable_lseek(self, pos, whence)`.
    pub(crate) fn lseek(&mut self, pos: i64, whence: i64) -> Result<i64> {
        let probe = self.seekable < 0;
        let file = self.open_file()?;
        let target = match whence {
            0 => {
                if pos < 0 {
                    return Err(einval());
                }
                SeekFrom::Start(pos as u64)
            }
            1 => {
                if pos < 0 {
                    let current = file.stream_position().map_err(|e| os_error(&e))? as i64;
                    if current + pos < 0 {
                        return Err(einval());
                    }
                }
                SeekFrom::Current(pos)
            }
            2 => {
                if pos < 0 {
                    let end = file.metadata().map_err(|e| os_error(&e))?.len() as i64;
                    if end + pos < 0 {
                        return Err(einval());
                    }
                }
                SeekFrom::End(pos)
            }
            _ => return Err(einval()),
        };
        let result = file.seek(target);
        if probe {
            self.seekable = i8::from(result.is_ok());
        }
        result.map(|n| n as i64).map_err(|e| os_error(&e))
    }

    pub(crate) fn tell(&mut self) -> Result<i64> {
        self.lseek(0, 1)
    }

    pub(crate) fn seekable(&mut self) -> Result<bool> {
        self.open_file()?;
        if self.seekable < 0 {
            let _ = self.lseek(0, 1);
        }
        Ok(self.seekable > 0)
    }

    /// One `read()` system call into `buf` (`_Py_read`).
    pub(crate) fn read_into(&mut self, buf: &mut [u8]) -> Result<usize> {
        let file = self.open_file()?;
        loop {
            match file.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(os_error(&e)),
            }
        }
    }

    /// `readall()`.
    pub(crate) fn read_all(&mut self) -> Result<Vec<u8>> {
        let file = self.open_file()?;
        let mut data = Vec::new();
        if let (Ok(meta), Ok(pos)) = (file.metadata(), file.stream_position()) {
            let end = meta.len();
            if end > pos {
                let _ = data.try_reserve_exact((end - pos + 1) as usize);
            }
        }
        loop {
            match file.read_to_end(&mut data) {
                Ok(_) => return Ok(data),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(os_error(&e)),
            }
        }
    }

    /// One `write()` system call (`_Py_write`).
    pub(crate) fn write_some(&mut self, data: &[u8]) -> Result<usize> {
        let file = self.open_file()?;
        loop {
            match file.write(data) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(os_error(&e)),
            }
        }
    }

    /// `ftruncate(fd, size)`.
    pub(crate) fn truncate_to(&mut self, size: i64) -> Result<()> {
        let file = self.open_file()?;
        if size < 0 {
            return Err(einval());
        }
        file.set_len(size as u64).map_err(|e| os_error(&e))
    }

    /// `fileno()`: the descriptor, assigning one on first use for a file
    /// opened by name on Windows.
    pub(crate) fn fileno(&mut self) -> Result<i64> {
        let file = self.file.as_ref().ok_or_else(err_closed)?;
        match self.fd {
            Fd::Table(fd) | Fd::Path(Some(fd)) => Ok(fd),
            Fd::Path(None) => {
                let fd = path_fd(file);
                self.fd = Fd::Path(Some(fd));
                Ok(fd)
            }
        }
    }

    /// `isatty()`, with `os.isatty`'s rule: on Windows a console handle (only
    /// character devices are asked, and a file's type is probed once).
    pub(crate) fn isatty(&mut self) -> Result<bool> {
        let file = self.file.as_ref().ok_or_else(err_closed)?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};
            use windows_sys::Win32::System::Console::GetConsoleMode;

            let handle = file.as_raw_handle();
            if self.char_device < 0 {
                // SAFETY: `handle` belongs to the open `file`.
                let file_type = unsafe { GetFileType(handle) };
                self.char_device = i8::from(file_type == FILE_TYPE_CHAR);
            }
            if self.char_device == 0 {
                return Ok(false);
            }
            let mut mode: u32 = 0;
            // SAFETY: as above; `mode` is a valid out pointer.
            Ok(unsafe { GetConsoleMode(handle, &mut mode) } != 0)
        }
        #[cfg(not(windows))]
        {
            use std::io::IsTerminal;
            Ok(file.is_terminal())
        }
    }

    /// `internal_close()`: release the handle (and the descriptor when the
    /// file owns it).
    pub(crate) fn internal_close(&mut self) -> Result<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        drop(file);
        match self.fd {
            Fd::Path(fd) => {
                if let Some(fd) = fd {
                    pyrust_builtins::file::unregister_path_fd(fd);
                }
                Ok(())
            }
            Fd::Table(fd) => {
                if self.closefd {
                    crate::builtin_modules::os::close_fd_raw(fd).map_err(|e| os_error(&e))
                } else {
                    Ok(())
                }
            }
        }
    }

    /// `close()` for a file whose descriptor must stay open (`closefd=False`):
    /// only this object's duplicate handle is released.
    fn forget(&mut self) {
        if let Some(file) = self.file.take() {
            drop(file);
            if let Fd::Path(Some(fd)) = self.fd {
                pyrust_builtins::file::unregister_path_fd(fd);
            }
        }
    }
}

impl Drop for FileIoState {
    fn drop(&mut self) {
        if self.closefd {
            let _ = self.internal_close();
        } else {
            self.forget();
        }
    }
}

/// The descriptor number of a file opened by name.
#[cfg(unix)]
fn path_fd(file: &std::fs::File) -> i64 {
    use std::os::unix::io::AsRawFd;
    i64::from(file.as_raw_fd())
}

#[cfg(windows)]
fn path_fd(file: &std::fs::File) -> i64 {
    pyrust_builtins::file::register_path_fd(file)
}

#[cfg(not(any(unix, windows)))]
fn path_fd(_file: &std::fs::File) -> i64 {
    -1
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// `err_closed()`: note the missing period, unlike the other classes.
fn err_closed() -> PyError {
    PyError::named("ValueError", "I/O operation on closed file".to_string())
}

/// `err_mode(action)`.
fn err_mode(interp: &mut Interpreter, action: &str) -> PyError {
    unsupported(interp, &format!("File not open for {action}"))
}

/// `OSError(EINVAL)`, what `lseek()` reports for a negative position.
fn einval() -> PyError {
    PyError::new(PyErrorKind::OsError {
        class_name: "OSError",
        errno: 22,
        strerror: "Invalid argument".to_string(),
        filename: None,
        filename2: None,
        winerror: None,
    })
}

fn os_error(e: &std::io::Error) -> PyError {
    PyError::from_io_error(e, None)
}

// ── Receivers ────────────────────────────────────────────────────────────────

fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(type_error(format!(
            "unbound method FileIO.{name}() needs an argument"
        )));
    };
    if !super::classes::is_instance(&first.value, super::classes::IoClass::FileIO) {
        return Err(type_error(format!(
            "descriptor '{name}' for '{TP_NAME}' objects doesn't apply to a '{}' object",
            error_type_name_str(&first.value)
        )));
    }
    Ok(first.value.clone())
}

pub(crate) fn with_file<R>(
    this: &Value,
    f: impl FnOnce(&mut FileIoState) -> Result<R>,
) -> Result<R> {
    with_native_state_mut(this, TP_NAME, f)
}

/// Whether `value`'s `FileIO` state is closed, without running Python code;
/// `None` for anything that is not an initialized `FileIO`.
pub(crate) fn fast_closed(value: &Value) -> Option<bool> {
    try_with_native_state(value, |st: &FileIoState| st.is_closed())
}

// ── Construction ─────────────────────────────────────────────────────────────

/// The parsed `mode` of `FileIO.__init__`.
struct RawMode {
    created: bool,
    readable: bool,
    writable: bool,
    appending: bool,
    truncate: bool,
}

const BAD_MODE: &str =
    "Must have exactly one of create/read/write/append mode and at most one plus";

fn parse_raw_mode(mode: &str) -> Result<RawMode> {
    let mut parsed = RawMode {
        created: false,
        readable: false,
        writable: false,
        appending: false,
        truncate: false,
    };
    let mut rwa = false;
    let mut plus = false;
    let bad_mode = || PyError::named("ValueError", BAD_MODE.to_string());
    for c in mode.chars() {
        match c {
            'x' | 'r' | 'w' | 'a' => {
                if rwa {
                    return Err(bad_mode());
                }
                rwa = true;
                match c {
                    'x' => {
                        parsed.created = true;
                        parsed.writable = true;
                    }
                    'r' => parsed.readable = true,
                    'w' => {
                        parsed.writable = true;
                        parsed.truncate = true;
                    }
                    _ => {
                        parsed.writable = true;
                        parsed.appending = true;
                    }
                }
            }
            'b' => {}
            '+' => {
                if plus {
                    return Err(bad_mode());
                }
                parsed.readable = true;
                parsed.writable = true;
                plus = true;
            }
            _ => {
                return Err(PyError::named(
                    "ValueError",
                    format!("invalid mode: {mode}"),
                ));
            }
        }
    }
    if !rwa {
        return Err(bad_mode());
    }
    Ok(parsed)
}

/// The `os.open()` flags `FileIO` computes for `mode`.
fn open_flags(mode: &RawMode) -> i64 {
    use crate::builtin_modules::os::{
        O_APPEND, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
    };
    let mut flags = 0;
    if mode.created {
        flags |= O_EXCL | O_CREAT;
    }
    if mode.truncate {
        flags |= O_CREAT | O_TRUNC;
    }
    if mode.appending {
        flags |= O_APPEND | O_CREAT;
    }
    flags |= if mode.readable && mode.writable {
        O_RDWR
    } else if mode.readable {
        O_RDONLY
    } else {
        O_WRONLY
    };
    #[cfg(windows)]
    {
        // O_BINARY | O_NOINHERIT
        flags |= 0x8000 | 0x0080;
    }
    #[cfg(unix)]
    {
        flags |= i64::from(libc::O_CLOEXEC);
    }
    flags
}

/// `_PyLong_AsInt(nameobj)` for the descriptor form: `Ok(None)` when the
/// object is no integer (it is then a path).
fn descriptor_of(interp: &mut Interpreter, value: &Value) -> Result<Option<i64>> {
    let is_number = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => true,
        ValueKind::Str(_) | ValueKind::Bytes(_) | ValueKind::None | ValueKind::Float(_) => false,
        _ => {
            crate::builtin_modules::bz2::support::is_int(value)
                || matches!(value.kind(), ValueKind::PyInstance(instance)
                if crate::interpreter::lookup_class_attr(&instance.borrow().class, "__index__").is_some())
        }
    };
    if !is_number {
        return Ok(None);
    }
    let Ok(index) = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            error_type_name_str(v)
        ))
    }) else {
        return Ok(None);
    };
    match int_i64(&index) {
        Some(fd) if i32::try_from(fd).is_ok() => {
            if fd < 0 {
                return Err(PyError::named(
                    "ValueError",
                    "negative file descriptor".to_string(),
                ));
            }
            Ok(Some(fd))
        }
        _ => Ok(None),
    }
}

/// `PyUnicode_FSDecoder` / `PyUnicode_FSConverter`: the path text of `value`.
fn fs_path_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let path = super::open::fspath(interp, value)?;
    let text = match path.kind() {
        ValueKind::Str(s) => {
            if s.as_bytes().contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            s.to_string()
        }
        ValueKind::Bytes(b) => {
            if b.contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null byte".to_string(),
                ));
            }
            String::from_utf8_lossy(b).into_owned()
        }
        _ => match str_text(&path) {
            Some(text) => text,
            None => {
                return Err(type_error(format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    error_type_name_str(value)
                )));
            }
        },
    };
    Ok(text)
}

/// `FileIO.__init__(file, mode='r', closefd=True, opener=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__init__")?;
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "FileIO",
        &["file", "mode", "closefd", "opener"],
        1,
        &args[1..],
    )?;
    let nameobj = slots[0].take().unwrap_or_else(Value::none);
    let mode = match slots[1].take() {
        None => "r".to_string(),
        Some(v) => str_text(&v).ok_or_else(|| {
            type_error(format!(
                "FileIO() argument 'mode' must be str, not {}",
                bad_type(&v)
            ))
        })?,
    };
    let closefd = match slots[2].take() {
        None => true,
        Some(v) => interp.truthy_value(&v)?,
    };
    let opener = slots[3].take().filter(|v| !v.is_none());

    // Re-initializing an open FileIO closes it first.
    if try_with_native_state(&this, |_: &FileIoState| ()).is_some() {
        with_file(&this, |st| {
            if st.closefd {
                st.internal_close()
            } else {
                st.forget();
                Ok(())
            }
        })?;
    } else {
        set_native_state(&this, FileIoState::unopened())?;
    }

    let fd = descriptor_of(interp, &nameobj)?;
    let path = match fd {
        Some(_) => None,
        None => Some(fs_path_text(interp, &nameobj)?),
    };
    if mode.as_bytes().contains(&0) {
        return Err(PyError::named(
            "ValueError",
            "embedded null character".to_string(),
        ));
    }
    let parsed = parse_raw_mode(&mode)?;

    /// `mode_string()` without `'b'` for the PEP 578 `open` audit event
    /// (`Modules/_io/fileio.c`: `fileio_init`).
    fn audit_mode_str(parsed: &RawMode) -> &'static str {
        if parsed.created {
            if parsed.readable { "x+" } else { "x" }
        } else if parsed.appending {
            if parsed.readable { "a+" } else { "a" }
        } else if parsed.truncate {
            if parsed.readable { "w+" } else { "w" }
        } else if parsed.readable {
            if parsed.writable { "r+" } else { "r" }
        } else {
            "w"
        }
    }

    if fd.is_none() && !closefd {
        return Err(PyError::named(
            "ValueError",
            "Cannot use closefd=False with file name".to_string(),
        ));
    }

    interp.emit_audit_event_with("open", |_| {
        Ok([
            nameobj.clone(),
            Value::string(audit_mode_str(&parsed)),
            Value::int(open_flags(&parsed)),
        ])
    })?;

    let (file, fd_kind, closefd, fd_is_own) = match (fd, path) {
        (Some(fd), _) => {
            let file = crate::builtin_modules::os::clone_fd(fd).map_err(|e| os_error(&e))?;
            (file, Fd::Table(fd), closefd, false)
        }
        (None, Some(path)) => match opener {
            None => {
                let file = open_path(&path, &parsed)?;
                let fd = cfg!(unix).then(|| path_fd(&file));
                (file, Fd::Path(fd), true, true)
            }
            Some(opener) => {
                let flags = open_flags(&parsed);
                let fdobj = call(interp, opener, &[nameobj.clone(), Value::int(flags)])?;
                if !crate::builtin_modules::bz2::support::is_int(&fdobj) {
                    return Err(type_error("expected integer from opener"));
                }
                let fd = int_i64(&fdobj)
                    .filter(|n| i32::try_from(*n).is_ok())
                    .ok_or_else(|| {
                        PyError::named(
                            "OverflowError",
                            "Python int too large to convert to C int".to_string(),
                        )
                    })?;
                if fd < 0 {
                    return Err(PyError::named(
                        "ValueError",
                        format!("opener returned {fd}"),
                    ));
                }
                let file = match crate::builtin_modules::os::clone_fd(fd) {
                    Ok(file) => file,
                    Err(e) => {
                        let _ = crate::builtin_modules::os::close_fd_raw(fd);
                        return Err(os_error(&e));
                    }
                };
                (file, Fd::Table(fd), true, true)
            }
        },
        (None, None) => unreachable!("a path is computed whenever there is no descriptor"),
    };

    let blksize = block_size(&file);
    with_file(&this, |st| {
        *st = FileIoState {
            file: Some(file),
            fd: fd_kind,
            created: parsed.created,
            readable: parsed.readable,
            writable: parsed.writable,
            appending: parsed.appending,
            seekable: -1,
            closefd,
            blksize,
            #[cfg(windows)]
            char_device: -1,
        };
        Ok(())
    })?;

    let finish = (|| -> Result<()> {
        #[cfg(unix)]
        if with_file(&this, |st| {
            Ok(st
                .file
                .as_ref()
                .and_then(|f| f.metadata().ok())
                .is_some_and(|m| m.is_dir()))
        })? {
            let name = repr_free_name(&nameobj);
            return Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(libc::EISDIR),
                name.as_deref(),
            ));
        }
        interp.assign_attr(this.clone(), "name", nameobj.clone())?;
        if parsed.appending {
            // Seek to the end so that `tell()` is right before the first
            // write; a pipe (ESPIPE) is fine.
            let _ = with_file(&this, |st| st.lseek(0, 2));
        }
        Ok(())
    })();
    if let Err(error) = finish {
        // A descriptor the caller passed in is never closed here.
        let _ = with_file(&this, |st| {
            if !fd_is_own || !st.closefd {
                st.forget();
                Ok(())
            } else {
                st.internal_close()
            }
        });
        return Err(error);
    }
    interp.arm_finalizers();
    Ok(Value::none())
}

/// The file name an `OSError` carries for a `str` / `bytes` name.
#[cfg(unix)]
fn repr_free_name(name: &Value) -> Option<String> {
    match name.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        ValueKind::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

fn open_path(path: &str, mode: &RawMode) -> Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(mode.readable);
    if mode.appending {
        opts.append(true).create(true);
    } else if mode.writable {
        opts.write(true);
    }
    if mode.created {
        opts.create_new(true);
    } else if mode.truncate {
        opts.create(true).truncate(true);
    }
    opts.open(path)
        .map_err(|e| PyError::from_crt_io_error(&e, Some(path)))
}

#[cfg(unix)]
fn block_size(file: &std::fs::File) -> i64 {
    use std::os::unix::fs::MetadataExt;
    match file.metadata() {
        Ok(meta) if meta.blksize() > 1 => meta.blksize() as i64,
        _ => DEFAULT_BUFFER_SIZE,
    }
}

#[cfg(not(unix))]
fn block_size(_file: &std::fs::File) -> i64 {
    DEFAULT_BUFFER_SIZE
}

/// The type name `_PyArg_BadArgument` reports.
fn bad_type(value: &Value) -> std::borrow::Cow<'static, str> {
    if value.is_none() {
        "None".into()
    } else {
        error_type_name_str(value)
    }
}

// ── Methods ──────────────────────────────────────────────────────────────────

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "read")?;
    let values = clinic_args(args, "read", 0, 1)?;
    let size = match values.first() {
        Some(v) => super::buffered::optional_ssize_arg(interp, v)?,
        None => -1,
    };
    let readable = with_file(&this, |st| {
        st.open_file()?;
        Ok(st.readable)
    })?;
    if !readable {
        return Err(err_mode(interp, "reading"));
    }
    if size < 0 {
        return with_file(&this, |st| st.read_all()).map(Value::bytes);
    }
    let size = usize::try_from(size)
        .unwrap_or(usize::MAX)
        .min(isize::MAX as usize);
    let mut buf = Vec::new();
    buf.try_reserve_exact(size)
        .map_err(|_| PyError::named("MemoryError", String::new()))?;
    buf.resize(size, 0);
    let n = with_file(&this, |st| st.read_into(&mut buf))?;
    buf.truncate(n);
    Ok(Value::bytes(buf))
}

pub(super) fn readall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "readall")?;
    no_args(args, "FileIO.readall")?;
    with_file(&this, |st| st.read_all()).map(Value::bytes)
}

pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readinto")?;
    let values = clinic_args(args, "readinto", 1, 1)?;
    let readable = with_file(&this, |st| {
        st.open_file()?;
        Ok(st.readable)
    })?;
    let target = crate::interpreter::acquire_writable_buffer(interp, &values[0]).map_err(|_| {
        type_error(format!(
            "readinto() argument must be read-write bytes-like object, not {}",
            bad_type(&values[0])
        ))
    })?;
    if !readable {
        let _ = target.release(interp);
        return Err(err_mode(interp, "reading"));
    }
    let result = {
        let mut data = target.data.borrow_mut();
        let start = target.offset.min(data.len());
        let end = (target.offset + target.len).min(data.len());
        with_file(&this, |st| st.read_into(&mut data[start..end]))
    };
    target.release(interp)?;
    Ok(Value::int(result? as i64))
}

pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "write")?;
    let values = clinic_args(args, "write", 1, 1)?;
    let data = crate::builtin_modules::_bz2::buffer_arg(interp, &values[0])?;
    let writable = with_file(&this, |st| {
        st.open_file()?;
        Ok(st.writable)
    })?;
    if !writable {
        return Err(err_mode(interp, "writing"));
    }
    let n = with_file(&this, |st| st.write_some(&data))?;
    Ok(Value::int(n as i64))
}

/// `PyLong_AsLongLong(pos)` for `seek()` / `truncate()`.
fn off_t(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            error_type_name_str(v)
        ))
    })?;
    int_i64(&index).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C long".to_string(),
        )
    })
}

pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "seek")?;
    let values = clinic_args(args, "seek", 1, 2)?;
    let whence = match values.get(1) {
        Some(v) => c_int(interp, v)?,
        None => 0,
    };
    with_file(&this, |st| {
        st.open_file()?;
        Ok(())
    })?;
    let pos = off_t(interp, &values[0])?;
    with_file(&this, |st| st.lseek(pos, whence)).map(Value::int)
}

pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "tell")?;
    no_args(args, "FileIO.tell")?;
    with_file(&this, |st| st.tell()).map(Value::int)
}

pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "truncate")?;
    let values = clinic_args(args, "truncate", 0, 1)?;
    let writable = with_file(&this, |st| {
        st.open_file()?;
        Ok(st.writable)
    })?;
    if !writable {
        return Err(err_mode(interp, "writing"));
    }
    let posobj = match values.first() {
        Some(v) if !v.is_none() => v.clone(),
        _ => Value::int(with_file(&this, |st| st.tell())?),
    };
    let pos = off_t(interp, &posobj)?;
    with_file(&this, |st| st.truncate_to(pos))?;
    Ok(posobj)
}

/// `close()`: `RawIOBase.close(self)` (flush and mark closed), then release
/// the descriptor.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "close")?;
    no_args(args, "FileIO.close")?;
    let base_close = super::iobase::close(
        interp,
        &[ExpandedCallArg {
            name: None,
            value: this.clone(),
        }],
    );
    // The finalizer of a forgotten raw file (`IOBase.__del__` records
    // `_finalizing`) warns before the descriptor goes (issue #4044).
    if is_finalizing(interp, &this) {
        warn_unclosed(interp, &this, &this);
    }
    let released = with_file(&this, |st| {
        if st.closefd {
            st.internal_close()
        } else {
            st.forget();
            Ok(())
        }
    });
    match (base_close, released) {
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
    }
}

/// `self->finalizing`: whether `IOBase.__del__` set `_finalizing` before
/// calling `close()`.  Read without running Python code beyond the lookup;
/// any failure reads as `False`.
pub(super) fn is_finalizing(interp: &mut Interpreter, this: &Value) -> bool {
    match crate::builtin_modules::_pickle::support::lookup_attr(interp, this, "_finalizing") {
        Ok(Some(value)) => interp.truthy_value(&value).unwrap_or(false),
        Ok(None) | Err(_) => false,
    }
}

pub(super) fn seekable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "seekable")?;
    no_args(args, "FileIO.seekable")?;
    with_file(&this, |st| st.seekable()).map(Value::bool_)
}

pub(super) fn readable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "readable")?;
    no_args(args, "FileIO.readable")?;
    with_file(&this, |st| {
        st.open_file()?;
        Ok(Value::bool_(st.readable))
    })
}

pub(super) fn writable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "writable")?;
    no_args(args, "FileIO.writable")?;
    with_file(&this, |st| {
        st.open_file()?;
        Ok(Value::bool_(st.writable))
    })
}

pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "fileno")?;
    no_args(args, "FileIO.fileno")?;
    with_file(&this, |st| st.fileno()).map(Value::int)
}

pub(super) fn isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = receiver(args, "isatty")?;
    no_args(args, "FileIO.isatty")?;
    with_file(&this, |st| st.isatty()).map(Value::bool_)
}

/// `_dealloc_warn(source)`: the `ResourceWarning` of an unclosed file, which
/// CPython's default filters ignore.
pub(super) fn dealloc_warn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "_dealloc_warn")?;
    let values = clinic_args(args, "_dealloc_warn", 1, 1)?;
    warn_unclosed(interp, &this, &values[0]);
    Ok(Value::none())
}

/// `fileio_dealloc_warn(self, source)`: while this file still owns an open
/// descriptor, warn `ResourceWarning: unclosed file {source!r}` with
/// `source` attached (issue #4044).  Nothing propagates: a warning turned
/// into an error goes to `sys.unraisablehook` with this file as the object,
/// any other failure is dropped, as CPython restores the pending exception.
pub(super) fn warn_unclosed(interp: &mut Interpreter, this: &Value, source: &Value) {
    let owns_fd =
        try_with_native_state(this, |st: &FileIoState| !st.is_closed() && st.closefd)
            .unwrap_or(false);
    if !owns_fd {
        return;
    }
    let warned = repr_of(interp, source).and_then(|shown| {
        crate::builtin_modules::warnings::emit_resource_warning(
            interp,
            format!("unclosed file {shown}"),
            source.clone(),
        )
    });
    let Err(error) = warned else {
        return;
    };
    let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
    let Ok(exception) = interp.materialize_pyerror(error.clone()) else {
        return;
    };
    let is_warning = exception.as_py_instance_rc().is_some_and(|instance| {
        let class = std::rc::Rc::clone(&instance.borrow().class);
        crate::interpreter::lookup_exc_class("Warning")
            .is_some_and(|warning| crate::interpreter::class_is_subclass_of(&class, &warning))
    });
    if is_warning {
        interp.report_unraisable(error, &frames, None, this.clone());
    }
}

/// `fileio_repr`: the `_io.FileIO` prefix is literal in 3.12.3; only the
/// reentrancy error names the actual type.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__repr__")?;
    let tp_name = super::classes::tp_name_of(&this);
    let state = try_with_native_state(&this, |st: &FileIoState| {
        (st.is_closed(), st.mode_string(), st.closefd, st.fd)
    });
    let Some((false, mode, closefd, fd)) = state else {
        return Ok(Value::string(format!("<{TP_NAME} [closed]>")));
    };
    let closefd = if closefd { "True" } else { "False" };
    let name = crate::builtin_modules::_pickle::support::lookup_attr(interp, &this, "name")?;
    match name {
        Some(name) => super::open::with_repr_guard(interp, &this, &tp_name, |interp| {
            let shown = repr_of(interp, &name)?;
            Ok(Value::string(format!(
                "<{TP_NAME} name={shown} mode='{mode}' closefd={closefd}>"
            )))
        }),
        None => {
            let fd = match fd {
                Fd::Table(fd) | Fd::Path(Some(fd)) => fd,
                Fd::Path(None) => with_file(&this, |st| st.fileno())?,
            };
            Ok(Value::string(format!(
                "<{TP_NAME} fd={fd} mode='{mode}' closefd={closefd}>"
            )))
        }
    }
}

pub(super) fn closed_get(this: &Value) -> Result<Value> {
    Ok(Value::bool_(fast_closed(this).unwrap_or(true)))
}

pub(super) fn closefd_get(this: &Value) -> Result<Value> {
    with_native_state(this, TP_NAME, |st: &FileIoState| {
        Ok(Value::bool_(st.closefd))
    })
    .or_else(|_| Ok(Value::bool_(true)))
}

pub(super) fn mode_get(this: &Value) -> Result<Value> {
    with_native_state(this, TP_NAME, |st: &FileIoState| {
        Ok(Value::string(st.mode_string()))
    })
    .or_else(|_| Ok(Value::string("wb")))
}

pub(super) fn blksize_get(this: &Value) -> Result<Value> {
    with_native_state(this, TP_NAME, |st: &FileIoState| Ok(Value::int(st.blksize)))
        .or_else(|_| Ok(Value::int(0)))
}

pub(super) fn blksize_set(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<Value> {
    let n = c_int(interp, value)?;
    with_file(this, |st| {
        st.blksize = n;
        Ok(Value::none())
    })
}

/// `__reduce__` / `__reduce_ex__` of the concrete `_io` classes:
/// `_PyIOBase_cannot_pickle` (`_PyType_Name`, so no module prefix).
pub(super) fn cannot_pickle(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(first) = args.first() else {
        return Err(type_error("cannot pickle object"));
    };
    let tp_name = super::classes::tp_name_of(&first.value);
    let short = tp_name.rsplit('.').next().unwrap_or(&tp_name);
    Err(type_error(format!("cannot pickle '{short}' instances")))
}
