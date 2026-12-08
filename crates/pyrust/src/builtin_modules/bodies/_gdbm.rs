// `_gdbm` module — 100% pure-Rust implementation of Python 3.12.3's GNU DBM
// interface (issue #3982), with zero external C `libgdbm` linkage.
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs` (raises
// `ModuleNotFoundError` on Windows, matching CPython 3.12.3).
//
// On-disk format starts with the native-endian 4-byte GDBM magic `0x13579ACE`
// so `dbm.whichdb()` recognizes files created here as `"dbm.gnu"`, followed by
// a `b"PGDB"` header, version 1, entry count, and length-prefixed key/value
// records.

use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::set_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyIndex, PyPath, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

const GDBM_MAGIC: u32 = 0x1357_9ACE;
const FORMAT_TAG: &[u8; 4] = b"PGDB";
const FORMAT_VERSION: u32 = 1;

thread_local! {
    static GDBM_CLASS: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn raise_gdbm_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("_gdbm")
        && let Ok(err_cls) = interp.get_attr(&m, "error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("OSError", msg)
}

fn raise_gdbm_io_error(interp: &mut Interpreter, err: &std::io::Error, path: &Path) -> PyError {
    let msg = format!("{err}: '{}'", path.display());
    raise_gdbm_error(interp, &msg)
}

fn raise_key_error(interp: &mut Interpreter, key: Value) -> PyError {
    if let Some(cls) = lookup_exc_class("KeyError")
        && let Ok(inst) = call_pos(interp, Value::py_class(cls), &[key])
    {
        return PyError::raised(inst);
    }
    PyError::named("KeyError", "key not found")
}

fn apply_umask(mode: u32) -> u32 {
    // SAFETY: `umask` is always safe; immediately restored to previous value.
    unsafe {
        let um = libc::umask(0);
        libc::umask(um);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let mask = u32::from(um);
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let mask = um;
        mode & !mask
    }
}

fn chmod_file(path: &Path, mode: u32) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777));
}

fn coerce_bytes(v: &Value, what: &str) -> Result<Vec<u8>> {
    if let Some(snap) = pyrust_builtins::bytearray::as_bytearray_snapshot(v) {
        return Ok(snap);
    }
    match v.kind() {
        ValueKind::Str(s) => Ok(s.as_bytes().to_vec()),
        ValueKind::Bytes(b) => Ok(b.as_slice().to_vec()),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "gdbm {what} must be bytes or string, not {}",
                value_type_name_str(v)
            ),
        )),
    }
}

fn read_u64_le(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn load_entries(interp: &mut Interpreter, path: &Path) -> Result<IndexMap<Vec<u8>, Vec<u8>>> {
    let mut f = File::open(path).map_err(|e| raise_gdbm_io_error(interp, &e, path))?;
    let mut header = [0u8; 12];
    f.read_exact(&mut header)
        .map_err(|_| raise_gdbm_error(interp, "Bad magic number"))?;
    let magic = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]);
    if !matches!(magic, 0x1357_9ACD..=0x1357_9ACF) || &header[4..8] != FORMAT_TAG {
        return Err(raise_gdbm_error(interp, "Bad magic number"));
    }
    let version = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if version != FORMAT_VERSION {
        return Err(raise_gdbm_error(interp, "Unsupported gdbm file version"));
    }
    let count =
        read_u64_le(&mut f).map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm database"))?;
    let mut entries = IndexMap::with_capacity(usize::try_from(count).unwrap_or(0));
    for _ in 0..count {
        let klen =
            read_u64_le(&mut f).map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm key length"))?;
        let klen_usize = usize::try_from(klen)
            .map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm key length"))?;
        let mut key = vec![0u8; klen_usize];
        f.read_exact(&mut key)
            .map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm key data"))?;
        let vlen = read_u64_le(&mut f)
            .map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm value length"))?;
        let vlen_usize = usize::try_from(vlen)
            .map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm value length"))?;
        let mut val = vec![0u8; vlen_usize];
        f.read_exact(&mut val)
            .map_err(|_| raise_gdbm_error(interp, "Corrupt gdbm value data"))?;
        entries.insert(key, val);
    }
    Ok(entries)
}

fn write_entries_raw(
    path: &Path,
    mode: u32,
    entries: &IndexMap<Vec<u8>, Vec<u8>>,
) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    chmod_file(path, mode);
    f.write_all(&GDBM_MAGIC.to_ne_bytes())?;
    f.write_all(FORMAT_TAG)?;
    f.write_all(&FORMAT_VERSION.to_le_bytes())?;
    f.write_all(&(entries.len() as u64).to_le_bytes())?;
    for (k, v) in entries {
        f.write_all(&(k.len() as u64).to_le_bytes())?;
        f.write_all(k)?;
        f.write_all(&(v.len() as u64).to_le_bytes())?;
        f.write_all(v)?;
    }
    f.flush()?;
    Ok(())
}

struct GdbmState {
    path: PathBuf,
    mode: u32,
    readonly: bool,
    fast: bool,
    sync_mode: bool,
    closed: bool,
    dirty: bool,
    entries: IndexMap<Vec<u8>, Vec<u8>>,
}

impl GdbmState {
    fn check_open(&self, interp: &mut Interpreter) -> Result<()> {
        if self.closed {
            return Err(raise_gdbm_error(
                interp,
                "GDBM object has already been closed",
            ));
        }
        Ok(())
    }

    fn check_writable(&self, interp: &mut Interpreter) -> Result<()> {
        self.check_open(interp)?;
        if self.readonly {
            return Err(raise_gdbm_error(
                interp,
                "GDBM database opened in read-only mode",
            ));
        }
        Ok(())
    }

    fn flush(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.readonly {
            return Ok(());
        }
        write_entries_raw(&self.path, self.mode, &self.entries)
            .map_err(|e| raise_gdbm_io_error(interp, &e, &self.path))?;
        self.dirty = false;
        Ok(())
    }

    fn maybe_flush_after_write(&mut self, interp: &mut Interpreter) -> Result<()> {
        self.dirty = true;
        if !self.fast || self.sync_mode {
            self.flush(interp)?;
        }
        Ok(())
    }

    fn close_internal(&mut self, interp: Option<&mut Interpreter>) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let res = if !self.readonly && self.dirty {
            match interp {
                Some(i) => self.flush(i),
                None => {
                    let _ = write_entries_raw(&self.path, self.mode, &self.entries);
                    self.dirty = false;
                    Ok(())
                }
            }
        } else {
            Ok(())
        };
        self.closed = true;
        self.entries.clear();
        res
    }
}

impl Drop for GdbmState {
    fn drop(&mut self) {
        let _ = self.close_internal(None);
    }
}

pub(crate) fn prepare_module(_interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    let mut m = mod_rc.borrow_mut();
    if let Some(cls_val) = m.remove_attr("gdbm")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
    {
        GDBM_CLASS.with(|slot| {
            *slot.borrow_mut() = Some(Rc::clone(cls_rc));
        });
    }
}

fn gdbm_class() -> Result<Rc<RefCell<PyClass>>> {
    GDBM_CLASS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(Rc::clone)
            .ok_or_else(|| PyError::runtime("_gdbm.gdbm class is not initialized".into()))
    })
}

fn parse_gdbm_flags(interp: &mut Interpreter, flags: &str) -> Result<(char, bool, bool)> {
    let mut chars = flags.chars();
    let Some(mode_char) = chars.next() else {
        return Err(raise_gdbm_error(
            interp,
            "First flag must be one of 'r', 'w', 'c' or 'n'",
        ));
    };
    if !matches!(mode_char, 'r' | 'w' | 'c' | 'n') {
        return Err(raise_gdbm_error(
            interp,
            "First flag must be one of 'r', 'w', 'c' or 'n'",
        ));
    }
    let mut fast = false;
    let mut sync_mode = false;
    for ch in chars {
        match ch {
            'f' => fast = true,
            's' => sync_mode = true,
            'u' => {}
            other => {
                return Err(raise_gdbm_error(
                    interp,
                    &format!("Flag '{other}' is not supported"),
                ));
            }
        }
    }
    Ok((mode_char, fast, sync_mode))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("This module provides an interface to the GNU DBM (GDBM) library."),
        "open_flags" => Value::string("rwcnfsu"),
    }

    exception error(OSError);

    #[native_state(GdbmState)]
    class gdbm {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_gdbm.gdbm' instances",
            ))
        }

        fn __getitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let found = with_state(self_val.0, |st| Ok(st.entries.get(&key_bytes).cloned()))?;
            match found {
                Some(v) => Ok(Value::bytes(v)),
                None => Err(raise_key_error(_interp, key.0)),
            }
        }

        fn __setitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            val: PyValue,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_writable(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let val_bytes = coerce_bytes(&val.0, "values")?;
            with_state_mut(self_val.0, |st| {
                st.entries.insert(key_bytes, val_bytes);
                st.maybe_flush_after_write(_interp)
            })?;
            Ok(Value::none())
        }

        fn __delitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_writable(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let removed = with_state_mut(self_val.0, |st| {
                let r = st.entries.shift_remove(&key_bytes).is_some();
                if r {
                    st.maybe_flush_after_write(_interp)?;
                }
                Ok(r)
            })?;
            if !removed {
                return Err(raise_key_error(_interp, key.0));
            }
            Ok(Value::none())
        }

        fn __contains__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let present = with_state(self_val.0, |st| Ok(st.entries.contains_key(&key_bytes)))?;
            Ok(Value::bool_(present))
        }

        fn __len__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let n = with_state(self_val.0, |st| {
                st.check_open(_interp)?;
                Ok(st.entries.len() as i64)
            })?;
            Ok(Value::int(n))
        }

        fn get(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let found = with_state(self_val.0, |st| Ok(st.entries.get(&key_bytes).cloned()))?;
            match found {
                Some(v) => Ok(Value::bytes(v)),
                None => Ok(default.as_value().cloned().unwrap_or_else(Value::none)),
            }
        }

        fn setdefault(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let existing = with_state(self_val.0, |st| Ok(st.entries.get(&key_bytes).cloned()))?;
            if let Some(v) = existing {
                return Ok(Value::bytes(v));
            }
            let default_bytes = match default.as_value() {
                Some(v) => coerce_bytes(v, "values")?,
                None => Vec::new(),
            };
            with_state_mut(self_val.0, |st| {
                st.check_writable(_interp)?;
                st.entries.insert(key_bytes, default_bytes.clone());
                st.maybe_flush_after_write(_interp)
            })?;
            Ok(Value::bytes(default_bytes))
        }

        fn keys(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let keys = with_state(self_val.0, |st| {
                st.check_open(_interp)?;
                Ok(st
                    .entries
                    .keys()
                    .map(|k| Value::bytes(k.clone()))
                    .collect::<Vec<_>>())
            })?;
            Ok(Value::list(keys))
        }

        fn firstkey(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let first = with_state(self_val.0, |st| {
                st.check_open(_interp)?;
                Ok(st.entries.keys().next().cloned())
            })?;
            Ok(match first {
                Some(k) => Value::bytes(k),
                None => Value::none(),
            })
        }

        fn nextkey(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            let key_bytes = coerce_bytes(&key.0, "indices")?;
            let next = with_state(self_val.0, |st| {
                if let Some(idx) = st.entries.get_index_of(&key_bytes)
                    && let Some((k, _)) = st.entries.get_index(idx + 1)
                {
                    return Ok(Some(k.clone()));
                }
                Ok(None)
            })?;
            Ok(match next {
                Some(k) => Value::bytes(k),
                None => Value::none(),
            })
        }

        fn reorganize(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.check_writable(_interp)?;
                st.flush(_interp)
            })?;
            Ok(Value::none())
        }

        fn sync(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.check_open(_interp)?;
                st.flush(_interp)
            })?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| st.close_internal(Some(_interp)))?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state(self_val.0, |st| st.check_open(_interp))?;
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            with_state_mut(self_val.0, |st| st.close_internal(Some(_interp)))?;
            Ok(Value::none())
        }
    }

    fn open(
        filename: PyPath,
        #[default("r".into())] flags: PyStr<'_>,
        #[default(0o666i64.into())] mode: PyIndex,
    ) -> Result<Value> {
        let (mode_char, fast, sync_mode) = parse_gdbm_flags(_interp, &flags)?;
        let raw_mode = mode.expect_i64(FN_NAME, "mode")? as u32;
        let effective_mode = apply_umask(raw_mode);
        let path = filename.as_path().to_path_buf();
        let readonly = mode_char == 'r';

        let entries = match mode_char {
            'r' => load_entries(_interp, &path)?,
            'w' => {
                // Verify file exists and is writable.
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .map_err(|e| raise_gdbm_io_error(_interp, &e, &path))?;
                load_entries(_interp, &path)?
            }
            'c' => {
                if path.exists() {
                    OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&path)
                        .map_err(|e| raise_gdbm_io_error(_interp, &e, &path))?;
                    load_entries(_interp, &path)?
                } else {
                    let empty = IndexMap::new();
                    write_entries_raw(&path, effective_mode, &empty)
                        .map_err(|e| raise_gdbm_io_error(_interp, &e, &path))?;
                    empty
                }
            }
            'n' => {
                let empty = IndexMap::new();
                write_entries_raw(&path, effective_mode, &empty)
                    .map_err(|e| raise_gdbm_io_error(_interp, &e, &path))?;
                empty
            }
            _ => unreachable!(),
        };

        let cls = gdbm_class()?;
        let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: cls,
            attrs: InstanceAttrs::new(),
        })));
        set_native_state(
            &inst,
            GdbmState {
                path,
                mode: effective_mode,
                readonly,
                fast,
                sync_mode,
                closed: false,
                dirty: false,
                entries,
            },
        )?;
        Ok(inst)
    }
}
