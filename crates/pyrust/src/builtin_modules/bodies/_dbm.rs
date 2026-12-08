// `_dbm` module — 100% pure-Rust implementation of Python 3.12.3's NDBM
// interface (issue #3982), with zero external C `libndbm`/`libgdbm` linkage.
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs` (raises
// `ModuleNotFoundError` on Windows, matching CPython 3.12.3).
//
// On-disk format writes `<filename>.dir` and `<filename>.pag` so `dbm.whichdb()`
// recognizes databases created here as `"dbm.ndbm"` without colliding with
// `dbm.dumb` (which uses `.dir` + `.dat`).

use std::cell::RefCell;
use std::ffi::OsString;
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

const NDBM_HEADER: &[u8; 8] = b"PNDB\x01\x00\x00\x00";

thread_local! {
    static NDBM_CLASS: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn append_suffix(base: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn raise_dbm_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("_dbm")
        && let Ok(err_cls) = interp.get_attr(&m, "error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("OSError", msg)
}

fn raise_dbm_io_error(interp: &mut Interpreter, err: &std::io::Error, path: &Path) -> PyError {
    let msg = format!("{err}: '{}'", path.display());
    raise_dbm_error(interp, &msg)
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
                "dbm {what} must be bytes or string, not {}",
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

fn load_ndbm_entries(
    interp: &mut Interpreter,
    dir_path: &Path,
    pag_path: &Path,
) -> Result<IndexMap<Vec<u8>, Vec<u8>>> {
    let mut df = File::open(dir_path).map_err(|e| raise_dbm_io_error(interp, &e, dir_path))?;
    let mut dir_hdr = [0u8; 8];
    df.read_exact(&mut dir_hdr)
        .map_err(|_| raise_dbm_error(interp, "cannot open ndbm database"))?;
    if &dir_hdr != NDBM_HEADER {
        return Err(raise_dbm_error(interp, "cannot open ndbm database"));
    }

    let mut pf = File::open(pag_path).map_err(|e| raise_dbm_io_error(interp, &e, pag_path))?;
    let mut pag_hdr = [0u8; 8];
    pf.read_exact(&mut pag_hdr)
        .map_err(|_| raise_dbm_error(interp, "cannot open ndbm database"))?;
    if &pag_hdr != NDBM_HEADER {
        return Err(raise_dbm_error(interp, "cannot open ndbm database"));
    }
    let count =
        read_u64_le(&mut pf).map_err(|_| raise_dbm_error(interp, "Corrupt ndbm database"))?;
    let mut entries = IndexMap::with_capacity(usize::try_from(count).unwrap_or(0));
    for _ in 0..count {
        let klen =
            read_u64_le(&mut pf).map_err(|_| raise_dbm_error(interp, "Corrupt ndbm key length"))?;
        let klen_usize = usize::try_from(klen)
            .map_err(|_| raise_dbm_error(interp, "Corrupt ndbm key length"))?;
        let mut key = vec![0u8; klen_usize];
        pf.read_exact(&mut key)
            .map_err(|_| raise_dbm_error(interp, "Corrupt ndbm key data"))?;
        let vlen = read_u64_le(&mut pf)
            .map_err(|_| raise_dbm_error(interp, "Corrupt ndbm value length"))?;
        let vlen_usize = usize::try_from(vlen)
            .map_err(|_| raise_dbm_error(interp, "Corrupt ndbm value length"))?;
        let mut val = vec![0u8; vlen_usize];
        pf.read_exact(&mut val)
            .map_err(|_| raise_dbm_error(interp, "Corrupt ndbm value data"))?;
        entries.insert(key, val);
    }
    Ok(entries)
}

fn write_ndbm_raw(
    dir_path: &Path,
    pag_path: &Path,
    mode: u32,
    entries: &IndexMap<Vec<u8>, Vec<u8>>,
) -> std::io::Result<()> {
    let mut df = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dir_path)?;
    chmod_file(dir_path, mode);
    df.write_all(NDBM_HEADER)?;
    df.flush()?;

    let mut pf = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(pag_path)?;
    chmod_file(pag_path, mode);
    pf.write_all(NDBM_HEADER)?;
    pf.write_all(&(entries.len() as u64).to_le_bytes())?;
    for (k, v) in entries {
        pf.write_all(&(k.len() as u64).to_le_bytes())?;
        pf.write_all(k)?;
        pf.write_all(&(v.len() as u64).to_le_bytes())?;
        pf.write_all(v)?;
    }
    pf.flush()?;
    Ok(())
}

struct NdbmState {
    dir_path: PathBuf,
    pag_path: PathBuf,
    mode: u32,
    readonly: bool,
    closed: bool,
    dirty: bool,
    entries: IndexMap<Vec<u8>, Vec<u8>>,
}

impl NdbmState {
    fn check_open(&self, interp: &mut Interpreter) -> Result<()> {
        if self.closed {
            return Err(raise_dbm_error(
                interp,
                "DBM object has already been closed",
            ));
        }
        Ok(())
    }

    fn check_writable(&self, interp: &mut Interpreter) -> Result<()> {
        self.check_open(interp)?;
        if self.readonly {
            return Err(raise_dbm_error(
                interp,
                "cannot modify a read-only database",
            ));
        }
        Ok(())
    }

    fn flush(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.readonly {
            return Ok(());
        }
        write_ndbm_raw(&self.dir_path, &self.pag_path, self.mode, &self.entries)
            .map_err(|e| raise_dbm_io_error(interp, &e, &self.pag_path))?;
        self.dirty = false;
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
                    let _ =
                        write_ndbm_raw(&self.dir_path, &self.pag_path, self.mode, &self.entries);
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

impl Drop for NdbmState {
    fn drop(&mut self) {
        let _ = self.close_internal(None);
    }
}

pub(crate) fn prepare_module(_interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    let mut m = mod_rc.borrow_mut();
    if let Some(cls_val) = m.remove_attr("dbm")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
    {
        NDBM_CLASS.with(|slot| {
            *slot.borrow_mut() = Some(Rc::clone(cls_rc));
        });
    }
}

fn ndbm_class() -> Result<Rc<RefCell<PyClass>>> {
    NDBM_CLASS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(Rc::clone)
            .ok_or_else(|| PyError::runtime("_dbm.dbm class is not initialized".into()))
    })
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("This module provides an interface to the NDBM library."),
        "library" => Value::string("PyRust ndbm"),
    }

    exception error(OSError);

    #[native_state(NdbmState)]
    class dbm {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_dbm.dbm' instances",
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
                st.dirty = true;
                st.flush(_interp)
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
                    st.dirty = true;
                    st.flush(_interp)?;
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
                st.dirty = true;
                st.flush(_interp)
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
        let mode_char = match flags.chars().next() {
            Some(c @ ('r' | 'w' | 'c' | 'n')) if flags.len() == 1 => c,
            _ => {
                return Err(raise_dbm_error(
                    _interp,
                    "arg 2 to open should be 'r', 'w', 'c', or 'n'",
                ));
            }
        };
        let raw_mode = mode.expect_i64(FN_NAME, "mode")? as u32;
        let effective_mode = apply_umask(raw_mode);
        let dir_path = append_suffix(filename.as_path(), ".dir");
        let pag_path = append_suffix(filename.as_path(), ".pag");
        let readonly = mode_char == 'r';

        let entries = match mode_char {
            'r' => load_ndbm_entries(_interp, &dir_path, &pag_path)?,
            'w' => {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&pag_path)
                    .map_err(|e| raise_dbm_io_error(_interp, &e, &pag_path))?;
                load_ndbm_entries(_interp, &dir_path, &pag_path)?
            }
            'c' => {
                if dir_path.exists() && pag_path.exists() {
                    OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&pag_path)
                        .map_err(|e| raise_dbm_io_error(_interp, &e, &pag_path))?;
                    load_ndbm_entries(_interp, &dir_path, &pag_path)?
                } else {
                    let empty = IndexMap::new();
                    write_ndbm_raw(&dir_path, &pag_path, effective_mode, &empty)
                        .map_err(|e| raise_dbm_io_error(_interp, &e, &pag_path))?;
                    empty
                }
            }
            'n' => {
                let empty = IndexMap::new();
                write_ndbm_raw(&dir_path, &pag_path, effective_mode, &empty)
                    .map_err(|e| raise_dbm_io_error(_interp, &e, &pag_path))?;
                empty
            }
            _ => unreachable!(),
        };

        let cls = ndbm_class()?;
        let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: cls,
            attrs: InstanceAttrs::new(),
        })));
        set_native_state(
            &inst,
            NdbmState {
                dir_path,
                pag_path,
                mode: effective_mode,
                readonly,
                closed: false,
                dirty: false,
                entries,
            },
        )?;
        Ok(inst)
    }
}
