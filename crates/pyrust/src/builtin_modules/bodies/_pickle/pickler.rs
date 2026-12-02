//! The pickler: `PicklerObject` and the `save()` family of CPython 3.12's
//! `Modules/_pickle.c`, writing the exact same bytes.
//!
//! `save()` follows the C dispatch order: the persistent id hook, the atoms
//! (`None`, `bool`, `int`, `float`, which are never memoized), the memo,
//! `bytes` / `str`, the exact container types, `PickleBuffer`, then
//! `reducer_override`, `type` / function objects, the dispatch tables, and
//! finally `__reduce_ex__` / `__reduce__`.  The output is buffered and
//! framed as `_Pickler_Write` / `_Pickler_CommitFrame` do; a pickler with a
//! file flushes each full frame and streams large `bytes` / `str` payloads
//! directly, so even the sequence of `write()` calls matches.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use num_bigint::BigInt;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::buffer::{buffer_parts, exporter_bytes, exporter_is_contiguous, is_pickle_buffer};
use super::opcodes::*;
use super::support::{
    builtin, call, call_kw, dict_get, dict_len, dict_pairs, identity, int_value,
    is_builtin_function, is_callable, is_dict_like, is_exact_frozenset, is_exact_type_instance,
    is_function, is_iterator, is_module, is_type, is_type_subclass_instance, iterate, lookup_attr,
    mapping_get, module_attr, next_item, pickling_error, recursion_guard, repr, set_elements,
    str_of, str_text, tp_name, tuple_items, type_error,
};

/// The pickler memo: `id(obj) -> (index, obj)`, plus the canonical module
/// name strings `save_global` writes (CPython hands every global of a module
/// the same interned `__module__` string, which the identity memo turns into
/// `BINGET`s; equal names are canonicalized to reproduce those payloads).
#[derive(Default)]
pub(crate) struct Memo {
    entries: HashMap<i64, (i64, Value)>,
    module_names: HashMap<String, Value>,
}

impl Memo {
    fn get(&self, id: i64) -> Option<i64> {
        self.entries.get(&id).map(|(idx, _)| *idx)
    }

    /// `PyMemoTable_Size`.
    fn len(&self) -> i64 {
        self.entries.len() as i64
    }

    /// `PyMemoTable_Set`.
    pub(crate) fn set(&mut self, obj: Value, idx: i64) {
        self.entries.insert(identity(&obj), (idx, obj));
    }

    /// `PyMemoTable_Clear`.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.module_names.clear();
    }

    /// The entries as `(id, index, obj)`, by index.
    pub(crate) fn snapshot(&self) -> Vec<(i64, i64, Value)> {
        let mut items: Vec<(i64, i64, Value)> = self
            .entries
            .iter()
            .map(|(id, (idx, obj))| (*id, *idx, obj.clone()))
            .collect();
        items.sort_by_key(|(_, idx, _)| *idx);
        items
    }

    /// A copy (`PyMemoTable_Copy`).
    pub(crate) fn copy(&self) -> Memo {
        Memo {
            entries: self.entries.clone(),
            module_names: self.module_names.clone(),
        }
    }
}

/// The state of one `_pickle.Pickler` object.
#[derive(Default)]
pub(crate) struct PicklerState {
    /// `file.write`; `None` until `__init__` ran.
    pub(crate) write: Option<Value>,
    pub(crate) proto: i64,
    pub(crate) bin: i64,
    pub(crate) fast: i64,
    pub(crate) fix_imports: bool,
    pub(crate) buffer_callback: Option<Value>,
    /// The `dispatch_table` member.
    pub(crate) dispatch_table: Option<Value>,
    /// A `persistent_id` assigned through the attribute setter.
    pub(crate) pers_func: Option<Value>,
    pub(crate) memo: Memo,
}

/// The native slot of a `Pickler` instance.
pub(crate) struct PicklerHandle(pub(crate) Rc<RefCell<PicklerState>>);

/// `_Pickler_SetProtocol`: `(proto, fix_imports)` from the arguments.
pub(crate) fn resolve_protocol(
    interp: &mut Interpreter,
    protocol: Option<&Value>,
    fix_imports: bool,
) -> Result<(i64, bool)> {
    let proto = match protocol {
        None => DEFAULT_PROTOCOL,
        Some(value) if value.is_none() => DEFAULT_PROTOCOL,
        Some(value) => {
            let proto = super::support::as_c_long(interp, value)?;
            if proto < 0 {
                HIGHEST_PROTOCOL
            } else if proto > HIGHEST_PROTOCOL {
                return Err(PyError::named(
                    "ValueError",
                    format!("pickle protocol must be <= {HIGHEST_PROTOCOL}"),
                ));
            } else {
                proto
            }
        }
    };
    Ok((proto, fix_imports && proto < 3))
}

/// `_Pickler_SetBufferCallback`.
pub(crate) fn resolve_buffer_callback(
    proto: i64,
    buffer_callback: Option<Value>,
) -> Result<Option<Value>> {
    let callback = buffer_callback.filter(|cb| !cb.is_none());
    if callback.is_some() && proto < 5 {
        return Err(PyError::named(
            "ValueError",
            "buffer_callback needs protocol >= 5",
        ));
    }
    Ok(callback)
}

/// The configuration of one `dump()`.
pub(crate) struct DumpConfig {
    pub(crate) proto: i64,
    pub(crate) bin: bool,
    pub(crate) fast: bool,
    pub(crate) fix_imports: bool,
    pub(crate) write: Option<Value>,
    pub(crate) buffer_callback: Option<Value>,
    pub(crate) pers_func: Option<Value>,
    pub(crate) reducer_override: Option<Value>,
    pub(crate) dispatch_table: Option<Value>,
}

/// Values a dump looks up at most once.
#[derive(Default)]
struct Cache {
    copyreg_dispatch: Option<Value>,
    extension_registry: Option<Value>,
    codecs_encode: Option<Value>,
    latin1: Option<Value>,
    builtins: HashMap<&'static str, Value>,
    compat: HashMap<&'static str, Value>,
}

/// One running `dump()`.
pub(crate) struct Dumper {
    cfg: DumpConfig,
    proto: u8,
    pub(crate) memo: Memo,
    out: Vec<u8>,
    framing: bool,
    frame_start: Option<usize>,
    fast_nesting: i64,
    fast_memo: HashSet<i64>,
    cache: Cache,
}

impl Dumper {
    pub(crate) fn new(cfg: DumpConfig, memo: Memo) -> Self {
        let proto = cfg.proto as u8;
        Dumper {
            cfg,
            proto,
            memo,
            out: Vec::with_capacity(256),
            framing: false,
            frame_start: None,
            fast_nesting: 0,
            fast_memo: HashSet::new(),
            cache: Cache::default(),
        }
    }

    /// The pickle written so far (`_Pickler_GetString`).
    pub(crate) fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    // ── Output buffer and framing ───────────────────────────────────────────

    /// `_Pickler_Write`.
    fn write(&mut self, data: &[u8]) {
        if self.framing && self.frame_start.is_none() {
            self.frame_start = Some(self.out.len());
            self.out.extend_from_slice(&[0xFE; FRAME_HEADER_SIZE]);
        }
        self.out.extend_from_slice(data);
    }

    fn write_op(&mut self, op: u8) {
        self.write(&[op]);
    }

    /// `_Pickler_CommitFrame`.
    fn commit_frame(&mut self) {
        if !self.framing {
            return;
        }
        let Some(start) = self.frame_start.take() else {
            return;
        };
        let frame_len = self.out.len() - start - FRAME_HEADER_SIZE;
        if frame_len >= FRAME_SIZE_MIN {
            self.out[start] = FRAME;
            self.out[start + 1..start + FRAME_HEADER_SIZE]
                .copy_from_slice(&(frame_len as u64).to_le_bytes());
        } else {
            self.out.drain(start..start + FRAME_HEADER_SIZE);
        }
    }

    /// `_Pickler_FlushToFile` + `_Pickler_ClearBuffer`.
    pub(crate) fn flush_to_file(&mut self, interp: &mut Interpreter) -> Result<()> {
        let Some(write) = self.cfg.write.clone() else {
            return Ok(());
        };
        let data = Value::bytes(std::mem::take(&mut self.out));
        call(interp, &write, &[data])?;
        Ok(())
    }

    /// `_Pickler_OpcodeBoundary`: commit (and flush) a full frame.
    fn opcode_boundary(&mut self, interp: &mut Interpreter) -> Result<()> {
        if !self.framing {
            return Ok(());
        }
        let Some(start) = self.frame_start else {
            return Ok(());
        };
        if self.out.len() - start - FRAME_HEADER_SIZE >= FRAME_SIZE_TARGET {
            self.commit_frame();
            if self.cfg.write.is_some() {
                self.flush_to_file(interp)?;
            }
        }
        Ok(())
    }

    /// `_Pickler_write_bytes`: a header and a payload, streaming payloads of
    /// at least a frame's size outside of any frame (and directly to the
    /// file when there is one).
    fn write_bytes(
        &mut self,
        interp: &mut Interpreter,
        header: &[u8],
        data: &[u8],
        payload: Option<&Value>,
    ) -> Result<()> {
        let bypass = data.len() >= FRAME_SIZE_TARGET;
        let framing = self.framing;
        if bypass {
            self.commit_frame();
            self.framing = false;
        }
        self.write(header);
        if bypass && self.cfg.write.is_some() {
            self.flush_to_file(interp)?;
            let payload = match payload {
                Some(payload) => payload.clone(),
                None => Value::bytes(data.to_vec()),
            };
            let write = self.cfg.write.clone().unwrap_or_else(Value::none);
            call(interp, &write, &[payload])?;
        } else {
            self.write(data);
        }
        self.framing = framing;
        Ok(())
    }

    // ── Memo ────────────────────────────────────────────────────────────────

    /// `memo_put`.
    fn memo_put(&mut self, obj: &Value) -> Result<()> {
        if self.cfg.fast {
            return Ok(());
        }
        let idx = self.memo.len();
        self.memo.set(obj.clone(), idx);
        if self.proto >= 4 {
            self.write_op(MEMOIZE);
        } else if !self.cfg.bin {
            self.write(format!("p{idx}\n").as_bytes());
        } else if (0..256).contains(&idx) {
            self.write(&[BINPUT, idx as u8]);
        } else if idx <= 0xffff_ffff {
            let mut op = vec![LONG_BINPUT];
            op.extend_from_slice(&(idx as u32).to_le_bytes());
            self.write(&op);
        } else {
            return Err(pickling_error("memo id too large for LONG_BINPUT"));
        }
        Ok(())
    }

    /// `memo_get`.
    fn memo_get(&mut self, idx: i64) -> Result<()> {
        if !self.cfg.bin {
            self.write(format!("g{idx}\n").as_bytes());
        } else if idx < 256 {
            self.write(&[BINGET, idx as u8]);
        } else if idx <= 0xffff_ffff {
            let mut op = vec![LONG_BINGET];
            op.extend_from_slice(&(idx as u32).to_le_bytes());
            self.write(&op);
        } else {
            return Err(pickling_error("memo id too large for LONG_BINGET"));
        }
        Ok(())
    }

    fn memo_has(&self, obj: &Value) -> Option<i64> {
        self.memo.get(identity(obj))
    }

    /// `fast_save_enter`.
    fn fast_save_enter(&mut self, obj: &Value) -> Result<()> {
        self.fast_nesting += 1;
        if self.fast_nesting >= FAST_NESTING_LIMIT {
            let key = identity(obj);
            if !self.fast_memo.insert(key) {
                self.fast_nesting = -1;
                return Err(PyError::named(
                    "ValueError",
                    format!(
                        "fast mode: can't pickle cyclic objects including object type {} at {:#x}",
                        tp_name(obj),
                        key
                    ),
                ));
            }
        }
        Ok(())
    }

    /// `fast_save_leave`.
    fn fast_save_leave(&mut self, obj: &Value) {
        let nesting = self.fast_nesting;
        self.fast_nesting -= 1;
        if nesting >= FAST_NESTING_LIMIT {
            self.fast_memo.remove(&identity(obj));
        }
    }

    // ── Cached globals ──────────────────────────────────────────────────────

    fn builtin(&mut self, interp: &mut Interpreter, name: &'static str) -> Result<Value> {
        if let Some(value) = self.cache.builtins.get(name) {
            return Ok(value.clone());
        }
        let value = builtin(interp, name)?;
        self.cache.builtins.insert(name, value.clone());
        Ok(value)
    }

    fn copyreg_dispatch(&mut self, interp: &mut Interpreter) -> Result<Value> {
        if let Some(value) = &self.cache.copyreg_dispatch {
            return Ok(value.clone());
        }
        let value = module_attr(interp, "copyreg", "dispatch_table")?;
        self.cache.copyreg_dispatch = Some(value.clone());
        Ok(value)
    }

    fn extension_registry(&mut self, interp: &mut Interpreter) -> Result<Value> {
        if let Some(value) = &self.cache.extension_registry {
            return Ok(value.clone());
        }
        let value = module_attr(interp, "copyreg", "_extension_registry")?;
        self.cache.extension_registry = Some(value.clone());
        Ok(value)
    }

    fn codecs_encode(&mut self, interp: &mut Interpreter) -> Result<Value> {
        if let Some(value) = &self.cache.codecs_encode {
            return Ok(value.clone());
        }
        let value = module_attr(interp, "_codecs", "encode")?;
        self.cache.codecs_encode = Some(value.clone());
        Ok(value)
    }

    fn compat(&mut self, interp: &mut Interpreter, name: &'static str) -> Result<Value> {
        if let Some(value) = self.cache.compat.get(name) {
            return Ok(value.clone());
        }
        let value = module_attr(interp, "_compat_pickle", name)?;
        self.cache.compat.insert(name, value.clone());
        Ok(value)
    }

    // ── dump / save ─────────────────────────────────────────────────────────

    /// `dump()`: the protocol header, the object, `STOP`, the last frame.
    pub(crate) fn dump(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.proto >= 2 {
            self.write(&[PROTO, self.proto]);
            if self.proto >= 4 {
                self.framing = true;
            }
        }
        let result = self.save(interp, obj, false).map(|()| {
            self.write_op(STOP);
            self.commit_frame();
        });
        self.framing = false;
        result
    }

    /// `save()`, on a stack segment with room for the next nesting level
    /// (the C recursion budget allows thousands of levels).
    fn save(&mut self, interp: &mut Interpreter, obj: &Value, pers_save: bool) -> Result<()> {
        crate::builtin_modules::json::support::with_stack(|| {
            self.save_inner(interp, obj, pers_save)
        })
    }

    fn save_inner(&mut self, interp: &mut Interpreter, obj: &Value, pers_save: bool) -> Result<()> {
        self.opcode_boundary(interp)?;
        if !pers_save && self.cfg.pers_func.is_some() && self.save_pers(interp, obj)? {
            return Ok(());
        }
        match obj.kind() {
            ValueKind::None => {
                self.write_op(NONE);
                return Ok(());
            }
            ValueKind::Bool(b) => {
                self.save_bool(b);
                return Ok(());
            }
            ValueKind::Int(n) => return self.save_long(interp, obj, Some(n)),
            ValueKind::BigInt(_) => return self.save_long(interp, obj, None),
            ValueKind::Float(f) => return self.save_float(interp, obj, f),
            _ => {}
        }
        if let Some(idx) = self.memo_has(obj) {
            return self.memo_get(idx);
        }
        if let ValueKind::Bytes(data) = obj.kind() {
            let data = Rc::clone(data);
            return self.save_bytes(interp, obj, &data);
        }
        if obj.is_str() {
            return self.save_unicode(interp, obj);
        }

        let _frame = recursion_guard()?;
        enum Exact {
            Dict,
            Set,
            List,
            Tuple,
            Other,
        }
        let exact = match obj.kind() {
            ValueKind::Dict(_) => Exact::Dict,
            ValueKind::Set(_) => Exact::Set,
            ValueKind::List(_) => Exact::List,
            ValueKind::Tuple(_) => Exact::Tuple,
            _ if pyrust_builtins::instance_dict::is_instance_dict(obj) => Exact::Dict,
            _ => Exact::Other,
        };
        match exact {
            Exact::Dict => return self.save_dict(interp, obj),
            Exact::Set => return self.save_set(interp, obj),
            Exact::List => return self.save_list(interp, obj),
            Exact::Tuple => return self.save_tuple(interp, obj),
            Exact::Other => {}
        }
        if is_exact_frozenset(obj) {
            return self.save_frozenset(interp, obj);
        }
        if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(obj) {
            return self.save_bytearray(interp, obj, data);
        }
        if is_pickle_buffer(obj) {
            return self.save_picklebuffer(interp, obj);
        }

        let mut reduce_value = None;
        if let Some(reducer_override) = self.cfg.reducer_override.clone() {
            let value = call(interp, &reducer_override, std::slice::from_ref(obj))?;
            if !value.is_not_implemented() {
                reduce_value = Some(value);
            }
        }
        let reduce_value = match reduce_value {
            Some(value) => value,
            None => {
                if is_exact_type_instance(obj) {
                    return self.save_type(interp, obj);
                }
                if is_function(obj) {
                    return self.save_global(interp, obj, None);
                }
                match self.reduce_func(interp, obj)? {
                    Some(reduce_func) => call(interp, &reduce_func, std::slice::from_ref(obj))?,
                    None => {
                        if is_type_subclass_instance(obj) {
                            return self.save_global(interp, obj, None);
                        }
                        self.default_reduce(interp, obj)?
                    }
                }
            }
        };
        if str_text(&reduce_value).is_some() {
            return self.save_global(interp, obj, Some(reduce_value));
        }
        let Some(items) = tuple_items(&reduce_value) else {
            return Err(pickling_error("__reduce__ must return a string or tuple"));
        };
        self.save_reduce(interp, &items, Some(obj))
    }

    /// The reducer registered for `type(obj)` in the pickler's
    /// `dispatch_table` or in `copyreg.dispatch_table`.
    fn reduce_func(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<Option<Value>> {
        let ty = crate::interpreter::value_class(obj);
        match self.cfg.dispatch_table.clone() {
            Some(table) => mapping_get(interp, &table, &ty),
            None => {
                let table = self.copyreg_dispatch(interp)?;
                dict_get(interp, &table, &ty)
            }
        }
    }

    /// `obj.__reduce_ex__(proto)`, else `obj.__reduce__()`.  The reductions
    /// CPython's own types provide where pyrust's objects lack them
    /// (`builtin_function_or_method`, `method`, `slice`, `memoryview`) are
    /// computed here as CPython computes them.
    fn default_reduce(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<Value> {
        let type_name = crate::interpreter::value_type_name_str(obj);
        if is_builtin_function(obj) {
            // `meth_reduce`: a builtin bound to an object (other than a
            // module) is `getattr(obj, name)`; the others pickle by name.
            let name = interp.get_attr(obj, "__name__")?;
            let owner = lookup_attr(interp, obj, "__self__")?;
            return Ok(match owner {
                Some(owner) if !owner.is_none() && !is_module(&owner) => {
                    let getattr = self.builtin(interp, "getattr")?;
                    Value::tuple(vec![getattr, Value::tuple(vec![owner, name])])
                }
                _ => name,
            });
        }
        match type_name.as_ref() {
            "method" => {
                // `method_reduce`: `getattr(self.__self__, self.__func__.__name__)`.
                let owner = interp.get_attr(obj, "__self__")?;
                let func = interp.get_attr(obj, "__func__")?;
                let name = interp.get_attr(&func, "__name__")?;
                let getattr = self.builtin(interp, "getattr")?;
                return Ok(Value::tuple(vec![getattr, Value::tuple(vec![owner, name])]));
            }
            "slice" => {
                let slice = self.builtin(interp, "slice")?;
                let start = interp.get_attr(obj, "start")?;
                let stop = interp.get_attr(obj, "stop")?;
                let step = interp.get_attr(obj, "step")?;
                return Ok(Value::tuple(vec![
                    slice,
                    Value::tuple(vec![start, stop, step]),
                ]));
            }
            // `object.__reduce_ex__`: `reduce_newobj`'s getstate rejects the
            // variable-size type from protocol 2 on, `copyreg._reduce_ex`
            // before.
            "memoryview" => {
                return Err(type_error(if self.cfg.proto >= 2 {
                    "cannot pickle memoryview objects"
                } else {
                    "cannot pickle 'memoryview' object"
                }));
            }
            _ => {}
        }
        if let Some(reduce_ex) = lookup_attr(interp, obj, "__reduce_ex__")? {
            return call(interp, &reduce_ex, &[Value::int(self.cfg.proto)]);
        }
        if let Some(reduce) = lookup_attr(interp, obj, "__reduce__")? {
            return call(interp, &reduce, &[]);
        }
        let shown = repr(interp, obj)?;
        Err(pickling_error(format!(
            "can't pickle '{}' object: {shown}",
            tp_name(obj)
        )))
    }

    /// `save_pers`: `True` when the persistent id hook claimed the object.
    fn save_pers(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<bool> {
        let pers_func = self.cfg.pers_func.clone().unwrap_or_else(Value::none);
        let pid = call(interp, &pers_func, std::slice::from_ref(obj))?;
        if pid.is_none() {
            return Ok(false);
        }
        if self.cfg.bin {
            self.save(interp, &pid, true)?;
            self.write_op(BINPERSID);
        } else {
            let text = str_of(interp, &pid)?;
            if !text.is_ascii() {
                return Err(pickling_error(
                    "persistent IDs in protocol 0 must be ASCII strings",
                ));
            }
            self.write_op(PERSID);
            self.write(text.as_bytes());
            self.write(b"\n");
        }
        Ok(true)
    }

    // ── Atoms ───────────────────────────────────────────────────────────────

    fn save_bool(&mut self, value: bool) {
        if self.proto >= 2 {
            self.write_op(if value { NEWTRUE } else { NEWFALSE });
        } else {
            self.write(if value { b"I01\n" } else { b"I00\n" });
        }
    }

    /// `save_long`.
    fn save_long(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        small: Option<i64>,
    ) -> Result<()> {
        if let Some(n) = small
            && (-0x8000_0000..=0x7fff_ffff).contains(&n)
        {
            if self.cfg.bin {
                let bytes = (n as i32).to_le_bytes();
                if bytes[2] != 0 || bytes[3] != 0 {
                    self.write(&[BININT, bytes[0], bytes[1], bytes[2], bytes[3]]);
                } else if bytes[1] != 0 {
                    self.write(&[BININT2, bytes[0], bytes[1]]);
                } else {
                    self.write(&[BININT1, bytes[0]]);
                }
            } else {
                self.write(format!("I{n}\n").as_bytes());
            }
            return Ok(());
        }
        if self.proto >= 2 {
            let n = int_value(obj).unwrap_or_default();
            let data = encode_long(&n);
            if data.len() < 256 {
                self.write(&[LONG1, data.len() as u8]);
            } else {
                let len = i32::try_from(data.len())
                    .map_err(|_| PyError::named("OverflowError", "int too large to pickle"))?;
                let mut header = vec![LONG4];
                header.extend_from_slice(&len.to_le_bytes());
                self.write(&header);
            }
            self.write(&data);
        } else {
            let text = repr(interp, obj)?;
            self.write_op(LONG);
            self.write(text.as_bytes());
            self.write(b"L\n");
        }
        Ok(())
    }

    /// `save_float`.
    fn save_float(&mut self, interp: &mut Interpreter, obj: &Value, value: f64) -> Result<()> {
        if self.cfg.bin {
            let mut op = vec![BINFLOAT];
            op.extend_from_slice(&value.to_be_bytes());
            self.write(&op);
        } else {
            let text = repr(interp, obj)?;
            self.write_op(FLOAT);
            self.write(text.as_bytes());
            self.write(b"\n");
        }
        Ok(())
    }

    // ── bytes / bytearray / PickleBuffer ────────────────────────────────────

    /// `save_bytes`.
    fn save_bytes(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        data: &Rc<Vec<u8>>,
    ) -> Result<()> {
        if self.proto < 3 {
            // Older protocols have no bytes opcode: `codecs.encode(text,
            // 'latin1')` rebuilds the value on both Python 2 and 3.
            let reduce_value = if data.is_empty() {
                vec![self.builtin(interp, "bytes")?, Value::tuple(Vec::new())]
            } else {
                let text: String = data.iter().map(|&b| char::from(b)).collect();
                let latin1 = match &self.cache.latin1 {
                    Some(latin1) => latin1.clone(),
                    None => {
                        let latin1 = Value::string("latin1");
                        self.cache.latin1 = Some(latin1.clone());
                        latin1
                    }
                };
                vec![
                    self.codecs_encode(interp)?,
                    Value::tuple(vec![Value::string(text), latin1]),
                ]
            };
            return self.save_reduce(interp, &reduce_value, Some(obj));
        }
        self.save_bytes_data(interp, obj, data, Some(obj))
    }

    /// `_save_bytes_data`.
    fn save_bytes_data(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        data: &[u8],
        payload: Option<&Value>,
    ) -> Result<()> {
        let size = data.len();
        let mut header = Vec::with_capacity(9);
        if size <= 0xff {
            header.extend_from_slice(&[SHORT_BINBYTES, size as u8]);
        } else if size as u64 <= 0xffff_ffff {
            header.push(BINBYTES);
            header.extend_from_slice(&(size as u32).to_le_bytes());
        } else if self.proto >= 4 {
            header.push(BINBYTES8);
            header.extend_from_slice(&(size as u64).to_le_bytes());
        } else {
            return Err(pickling_error(
                "serializing a bytes object larger than 4 GiB requires pickle protocol 4 or higher",
            ));
        }
        self.write_bytes(interp, &header, data, payload)?;
        self.memo_put(obj)
    }

    /// `_save_bytearray_data`.
    fn save_bytearray_data(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        data: &[u8],
    ) -> Result<()> {
        let mut header = vec![BYTEARRAY8];
        header.extend_from_slice(&(data.len() as u64).to_le_bytes());
        self.write_bytes(interp, &header, data, None)?;
        self.memo_put(obj)
    }

    /// `save_bytearray`.
    fn save_bytearray(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        data: Vec<u8>,
    ) -> Result<()> {
        if self.proto < 5 {
            let bytearray = self.builtin(interp, "bytearray")?;
            let args = if data.is_empty() {
                Value::tuple(Vec::new())
            } else {
                Value::tuple(vec![Value::bytes(data)])
            };
            return self.save_reduce(interp, &[bytearray, args], Some(obj));
        }
        self.save_bytearray_data(interp, obj, &data)
    }

    /// `save_picklebuffer`.
    fn save_picklebuffer(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.proto < 5 {
            return Err(pickling_error(
                "PickleBuffer can only pickled with protocol >= 5",
            ));
        }
        let (base, readonly) = match buffer_parts(obj) {
            Some(parts) => parts?,
            None => return Err(type_error("expected a PickleBuffer")),
        };
        if !exporter_is_contiguous(interp, &base)? {
            return Err(pickling_error(
                "PickleBuffer can not be pickled when pointing to a non-contiguous buffer",
            ));
        }
        let mut in_band = true;
        if let Some(callback) = self.cfg.buffer_callback.clone() {
            let ret = call(interp, &callback, std::slice::from_ref(obj))?;
            in_band = interp.truthy_value(&ret)?;
        }
        if in_band {
            let data = exporter_bytes(interp, &base)?;
            if readonly {
                let payload = Value::bytes(data.as_ref().clone());
                self.save_bytes_data(interp, obj, &data, Some(&payload))
            } else {
                self.save_bytearray_data(interp, obj, &data)
            }
        } else {
            self.write_op(NEXT_BUFFER);
            if readonly {
                self.write_op(READONLY_BUFFER);
            }
            Ok(())
        }
    }

    // ── str ─────────────────────────────────────────────────────────────────

    /// `save_unicode`.
    fn save_unicode(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let text = obj.as_str().unwrap_or_default().to_string();
        if self.cfg.bin {
            // pyrust stores lone surrogates as their 3-byte encoding, so the
            // string's bytes are exactly its `surrogatepass` UTF-8 encoding.
            let encoded = text.as_bytes();
            let size = encoded.len();
            let mut header = Vec::with_capacity(9);
            if size <= 0xff && self.proto >= 4 {
                header.extend_from_slice(&[SHORT_BINUNICODE, size as u8]);
            } else if size as u64 <= 0xffff_ffff {
                header.push(BINUNICODE);
                header.extend_from_slice(&(size as u32).to_le_bytes());
            } else if self.proto >= 4 {
                header.push(BINUNICODE8);
                header.extend_from_slice(&(size as u64).to_le_bytes());
            } else {
                return Err(pickling_error(
                    "serializing a string larger than 4 GiB requires pickle protocol 4 or higher",
                ));
            }
            self.write_bytes(interp, &header, encoded, None)?;
        } else {
            let escaped = raw_unicode_escape(&text);
            self.write_op(UNICODE);
            self.write(&escaped);
            self.write(b"\n");
        }
        self.memo_put(obj)
    }

    // ── Containers ──────────────────────────────────────────────────────────

    /// `save_tuple`.
    fn save_tuple(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let items = obj.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        let len = items.len();
        if len == 0 {
            if self.proto != 0 {
                self.write_op(EMPTY_TUPLE);
            } else {
                self.write(&[MARK, TUPLE]);
            }
            return Ok(());
        }
        if len <= 3 && self.proto >= 2 {
            for item in &items {
                self.save(interp, item, false)?;
            }
            if let Some(idx) = self.memo_has(obj) {
                for _ in 0..len {
                    self.write_op(POP);
                }
                return self.memo_get(idx);
            }
            self.write_op([EMPTY_TUPLE, TUPLE1, TUPLE2, TUPLE3][len]);
            return self.memo_put(obj);
        }
        self.write_op(MARK);
        for item in &items {
            self.save(interp, item, false)?;
        }
        if let Some(idx) = self.memo_has(obj) {
            if self.cfg.bin {
                self.write_op(POP_MARK);
            } else {
                for _ in 0..=len {
                    self.write_op(POP);
                }
            }
            return self.memo_get(idx);
        }
        self.write_op(TUPLE);
        self.memo_put(obj)
    }

    /// `save_list`.
    fn save_list(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.cfg.fast {
            self.fast_save_enter(obj)?;
        }
        let status = self.save_list_body(interp, obj);
        if self.cfg.fast {
            self.fast_save_leave(obj);
        }
        status
    }

    fn save_list_body(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.cfg.bin {
            self.write_op(EMPTY_LIST);
        } else {
            self.write(&[MARK, LIST]);
        }
        let len = obj.list_len().unwrap_or_default();
        self.memo_put(obj)?;
        if len == 0 {
            return Ok(());
        }
        let _frame = recursion_guard()?;
        if self.proto > 0 {
            self.batch_list_exact(interp, obj)
        } else {
            let iterator = iterate(interp, obj)?;
            self.batch_list(interp, &iterator)
        }
    }

    /// `batch_list_exact`.
    fn batch_list_exact(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let item_at = |i: usize| obj.list_with(|items| items.get(i).cloned()).flatten();
        if obj.list_len() == Some(1) {
            let item = item_at(0).unwrap_or_else(Value::none);
            self.save(interp, &item, false)?;
            self.write_op(APPEND);
            return Ok(());
        }
        let mut total = 0usize;
        loop {
            let mut this_batch = 0usize;
            self.write_op(MARK);
            while total < obj.list_len().unwrap_or_default() {
                let item = item_at(total).unwrap_or_else(Value::none);
                self.save(interp, &item, false)?;
                total += 1;
                this_batch += 1;
                if this_batch == BATCHSIZE {
                    break;
                }
            }
            self.write_op(APPENDS);
            if total >= obj.list_len().unwrap_or_default() {
                return Ok(());
            }
        }
    }

    /// `batch_list`: `APPEND`s / batched `APPENDS` from an iterator.
    fn batch_list(&mut self, interp: &mut Interpreter, iterator: &Value) -> Result<()> {
        if self.proto == 0 {
            while let Some(item) = next_item(interp, iterator)? {
                self.save(interp, &item, false)?;
                self.write_op(APPEND);
            }
            return Ok(());
        }
        loop {
            let Some(first) = next_item(interp, iterator)? else {
                return Ok(());
            };
            let Some(mut item) = next_item(interp, iterator)? else {
                self.save(interp, &first, false)?;
                self.write_op(APPEND);
                return Ok(());
            };
            self.write_op(MARK);
            self.save(interp, &first, false)?;
            let mut n = 1;
            loop {
                self.save(interp, &item, false)?;
                n += 1;
                if n == BATCHSIZE {
                    break;
                }
                match next_item(interp, iterator)? {
                    Some(next) => item = next,
                    None => break,
                }
            }
            self.write_op(APPENDS);
            if n != BATCHSIZE {
                return Ok(());
            }
        }
    }

    /// `save_dict`.
    fn save_dict(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.cfg.fast {
            self.fast_save_enter(obj)?;
        }
        let status = self.save_dict_body(interp, obj);
        if self.cfg.fast {
            self.fast_save_leave(obj);
        }
        status
    }

    fn save_dict_body(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.cfg.bin {
            self.write_op(EMPTY_DICT);
        } else {
            self.write(&[MARK, DICT]);
        }
        self.memo_put(obj)?;
        if dict_len(obj) == 0 {
            return Ok(());
        }
        let _frame = recursion_guard()?;
        if self.proto > 0 {
            self.batch_dict_exact(interp, obj)
        } else {
            let items = super::support::call_method(interp, obj, "items", &[])?;
            let iterator = iterate(interp, &items)?;
            self.batch_dict(interp, &iterator)
        }
    }

    /// `batch_dict_exact`.
    fn batch_dict_exact(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let size = dict_len(obj);
        let pairs = dict_pairs(obj);
        if size == 1 {
            let (key, value) = pairs
                .into_iter()
                .next()
                .unwrap_or((Value::none(), Value::none()));
            self.save(interp, &key, false)?;
            self.save(interp, &value, false)?;
            self.write_op(SETITEM);
            return Ok(());
        }
        let mut pairs = pairs.into_iter();
        loop {
            let mut i = 0usize;
            self.write_op(MARK);
            for (key, value) in pairs.by_ref() {
                self.save(interp, &key, false)?;
                self.save(interp, &value, false)?;
                i += 1;
                if i == BATCHSIZE {
                    break;
                }
            }
            self.write_op(SETITEMS);
            if dict_len(obj) != size {
                return Err(PyError::named(
                    "RuntimeError",
                    "dictionary changed size during iteration",
                ));
            }
            if i != BATCHSIZE {
                return Ok(());
            }
        }
    }

    /// `batch_dict`: `SETITEM`s / batched `SETITEMS` from an iterator of
    /// `(key, value)` pairs.
    fn batch_dict(&mut self, interp: &mut Interpreter, iterator: &Value) -> Result<()> {
        let pair = |item: &Value| -> Result<(Value, Value)> {
            match item.as_tuple() {
                Some([key, value]) => Ok((key.clone(), value.clone())),
                _ => Err(type_error("dict items iterator must return 2-tuples")),
            }
        };
        if self.proto == 0 {
            while let Some(item) = next_item(interp, iterator)? {
                let (key, value) = pair(&item)?;
                self.save(interp, &key, false)?;
                self.save(interp, &value, false)?;
                self.write_op(SETITEM);
            }
            return Ok(());
        }
        loop {
            let Some(first) = next_item(interp, iterator)? else {
                return Ok(());
            };
            let (key, value) = pair(&first)?;
            let Some(mut item) = next_item(interp, iterator)? else {
                self.save(interp, &key, false)?;
                self.save(interp, &value, false)?;
                self.write_op(SETITEM);
                return Ok(());
            };
            self.write_op(MARK);
            self.save(interp, &key, false)?;
            self.save(interp, &value, false)?;
            let mut n = 1;
            loop {
                let (key, value) = pair(&item)?;
                self.save(interp, &key, false)?;
                self.save(interp, &value, false)?;
                n += 1;
                if n == BATCHSIZE {
                    break;
                }
                match next_item(interp, iterator)? {
                    Some(next) => item = next,
                    None => break,
                }
            }
            self.write_op(SETITEMS);
            if n != BATCHSIZE {
                return Ok(());
            }
        }
    }

    /// `save_set`.
    fn save_set(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let elements = set_elements(obj).unwrap_or_default();
        if self.proto < 4 {
            let set = self.builtin(interp, "set")?;
            let args = Value::tuple(vec![Value::list(elements)]);
            return self.save_reduce(interp, &[set, args], Some(obj));
        }
        self.write_op(EMPTY_SET);
        self.memo_put(obj)?;
        let size = elements.len();
        if size == 0 {
            return Ok(());
        }
        let mut elements = elements.into_iter();
        loop {
            let mut i = 0usize;
            self.write_op(MARK);
            for item in elements.by_ref() {
                self.save(interp, &item, false)?;
                i += 1;
                if i == BATCHSIZE {
                    break;
                }
            }
            self.write_op(ADDITEMS);
            if obj.set_with(|s| s.len()).unwrap_or(size) != size {
                return Err(PyError::named(
                    "RuntimeError",
                    "set changed size during iteration",
                ));
            }
            if i != BATCHSIZE {
                return Ok(());
            }
        }
    }

    /// `save_frozenset`.
    fn save_frozenset(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        if self.cfg.fast {
            self.fast_save_enter(obj)?;
        }
        let elements = set_elements(obj).unwrap_or_default();
        if self.proto < 4 {
            let frozenset = self.builtin(interp, "frozenset")?;
            let args = Value::tuple(vec![Value::list(elements)]);
            return self.save_reduce(interp, &[frozenset, args], Some(obj));
        }
        self.write_op(MARK);
        for item in &elements {
            self.save(interp, item, false)?;
        }
        if let Some(idx) = self.memo_has(obj) {
            self.write_op(POP_MARK);
            return self.memo_get(idx);
        }
        self.write_op(FROZENSET);
        self.memo_put(obj)
    }

    // ── Reductions ──────────────────────────────────────────────────────────

    /// `save_reduce`: write a `__reduce__` tuple.
    fn save_reduce(
        &mut self,
        interp: &mut Interpreter,
        items: &[Value],
        obj: Option<&Value>,
    ) -> Result<()> {
        if !(2..=6).contains(&items.len()) {
            return Err(pickling_error(
                "tuple returned by __reduce__ must contain 2 through 6 elements",
            ));
        }
        let callable = items[0].clone();
        let argtup = items[1].clone();
        let state = items.get(2).filter(|v| !v.is_none()).cloned();
        let listitems = items.get(3).filter(|v| !v.is_none()).cloned();
        let dictitems = items.get(4).filter(|v| !v.is_none()).cloned();
        let state_setter = items.get(5).filter(|v| !v.is_none()).cloned();

        if !is_callable(interp, &callable)? {
            return Err(pickling_error(
                "first item of the tuple returned by __reduce__ must be callable",
            ));
        }
        let Some(args) = tuple_items(&argtup) else {
            return Err(pickling_error(
                "second item of the tuple returned by __reduce__ must be a tuple",
            ));
        };
        if let Some(listitems) = &listitems
            && !is_iterator(interp, listitems)?
        {
            return Err(pickling_error(format!(
                "fourth element of the tuple returned by __reduce__ must be an iterator, not {}",
                tp_name(listitems)
            )));
        }
        if let Some(dictitems) = &dictitems
            && !is_iterator(interp, dictitems)?
        {
            return Err(pickling_error(format!(
                "fifth element of the tuple returned by __reduce__ must be an iterator, not {}",
                tp_name(dictitems)
            )));
        }
        if let Some(state_setter) = &state_setter
            && !is_callable(interp, state_setter)?
        {
            return Err(pickling_error(format!(
                "sixth element of the tuple returned by __reduce__ must be a function, not {}",
                tp_name(state_setter)
            )));
        }

        let (mut use_newobj, mut use_newobj_ex) = (false, false);
        if self.proto >= 2
            && let Some(name) = lookup_attr(interp, &callable, "__name__")?
            && let Some(name) = name.as_str()
        {
            use_newobj_ex = name == "__newobj_ex__";
            use_newobj = !use_newobj_ex && name == "__newobj__";
        }

        if use_newobj_ex {
            if args.len() != 3 {
                return Err(pickling_error(format!(
                    "length of the NEWOBJ_EX argument tuple must be exactly 3, not {}",
                    args.len()
                )));
            }
            let (cls, cls_args, kwargs) = (&args[0], &args[1], &args[2]);
            if !is_type(cls) {
                return Err(pickling_error(format!(
                    "first item from NEWOBJ_EX argument tuple must be a class, not {}",
                    tp_name(cls)
                )));
            }
            let Some(positional) = tuple_items(cls_args) else {
                return Err(pickling_error(format!(
                    "second item from NEWOBJ_EX argument tuple must be a tuple, not {}",
                    tp_name(cls_args)
                )));
            };
            if !is_dict_like(kwargs) {
                return Err(pickling_error(format!(
                    "third item from NEWOBJ_EX argument tuple must be a dict, not {}",
                    tp_name(kwargs)
                )));
            }
            if self.proto >= 4 {
                self.save(interp, cls, false)?;
                self.save(interp, cls_args, false)?;
                self.save(interp, kwargs, false)?;
                self.write_op(NEWOBJ_EX);
            } else {
                // `functools.partial(cls.__new__, cls, *args, **kwargs)()`.
                let cls_new = interp.get_attr(cls, "__new__")?;
                let mut newargs = vec![cls_new, cls.clone()];
                newargs.extend(positional);
                let keywords: Vec<(String, Value)> = super::support::dict_pairs(kwargs)
                    .into_iter()
                    .map(|(k, v)| (k.as_str().unwrap_or_default().to_string(), v))
                    .collect();
                let partial = module_attr(interp, "functools", "partial")?;
                let callable = call_kw(interp, &partial, &newargs, &keywords)?;
                self.save(interp, &callable, false)?;
                self.save(interp, &Value::tuple(Vec::new()), false)?;
                self.write_op(REDUCE);
            }
        } else if use_newobj {
            let Some(cls) = args.first() else {
                return Err(pickling_error("__newobj__ arglist is empty"));
            };
            if !is_type(cls) {
                return Err(pickling_error("args[0] from __newobj__ args is not a type"));
            }
            if let Some(obj) = obj {
                let obj_class = interp.get_attr(obj, "__class__")?;
                if !obj_class.is_identical_to(cls) {
                    return Err(pickling_error(
                        "args[0] from __newobj__ args has the wrong class",
                    ));
                }
            }
            self.save(interp, cls, false)?;
            self.save(interp, &Value::tuple(args[1..].to_vec()), false)?;
            self.write_op(NEWOBJ);
        } else {
            self.save(interp, &callable, false)?;
            self.save(interp, &argtup, false)?;
            self.write_op(REDUCE);
        }

        if let Some(obj) = obj {
            if let Some(idx) = self.memo_has(obj) {
                self.write_op(POP);
                return self.memo_get(idx);
            }
            self.memo_put(obj)?;
        }
        if let Some(listitems) = &listitems {
            self.batch_list(interp, listitems)?;
        }
        if let Some(dictitems) = &dictitems {
            self.batch_dict(interp, dictitems)?;
        }
        if let Some(state) = &state {
            match &state_setter {
                None => {
                    self.save(interp, state, false)?;
                    self.write_op(BUILD);
                }
                Some(state_setter) => {
                    self.save(interp, state_setter, false)?;
                    self.save(interp, obj.unwrap_or(&Value::none()), false)?;
                    self.save(interp, state, false)?;
                    self.write(&[TUPLE2, REDUCE, POP]);
                }
            }
        }
        Ok(())
    }

    /// `save_type`: the singleton types reduce to `type(singleton)`.
    fn save_type(&mut self, interp: &mut Interpreter, obj: &Value) -> Result<()> {
        let singleton = match obj.kind() {
            ValueKind::PyClass(class) => {
                let is = |name: &str| {
                    crate::interpreter::primitive_class_by_name(name)
                        .is_some_and(|c| Rc::ptr_eq(&c, class))
                };
                if is("NoneType") {
                    Some(Value::none())
                } else if is("ellipsis") {
                    Some(Value::ellipsis())
                } else if is("NotImplementedType") {
                    Some(Value::not_implemented())
                } else {
                    None
                }
            }
            _ => None,
        };
        match singleton {
            Some(singleton) => {
                let type_class = self.builtin(interp, "type")?;
                let reduce_value = [type_class, Value::tuple(vec![singleton])];
                self.save_reduce(interp, &reduce_value, Some(obj))
            }
            None => self.save_global(interp, obj, None),
        }
    }

    /// `save_global`: a reference to a module-level object (or a nested
    /// attribute of one) by name.
    fn save_global(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        name: Option<Value>,
    ) -> Result<()> {
        let codecs_encode = self.codecs_encode(interp)?;
        let is_default_encode_name = match &name {
            None => true,
            Some(n) => str_text(n).as_deref() == Some("encode"),
        };
        let (module_name, global_name, parent_is_module, parent, lastname) =
            if is_default_encode_name && obj.is_identical_to(&codecs_encode) {
                // pyrust's `_codecs.encode` is re-exported from the native
                // `codecs` module so its `__module__` is `"codecs"`; CPython's
                // is the C builtin `_codecs.encode`.
                let module_name = Value::string("_codecs");
                let global_name = Value::string("encode");
                (module_name, global_name.clone(), true, None, global_name)
            } else {
                self.resolve_global(interp, obj, name)?
            };

        if self.proto >= 2 {
            let registry = self.extension_registry(interp)?;
            let key = Value::tuple(vec![module_name.clone(), global_name.clone()]);
            if let Some(code_obj) = dict_get(interp, &registry, &key)? {
                return self.write_extension(interp, obj, &code_obj);
            }
        }

        let global_name = if parent_is_module {
            lastname.clone()
        } else {
            global_name
        };
        if self.proto >= 4 {
            let module_name = self.canonical_module_name(interp, &module_name)?;
            self.save(interp, &module_name, false)?;
            self.save(interp, &global_name, false)?;
            self.write_op(STACK_GLOBAL);
        } else if !parent_is_module {
            let getattr = self.builtin(interp, "getattr")?;
            let parent = parent.unwrap_or_else(Value::none);
            let reduce_value = [getattr, Value::tuple(vec![parent, lastname])];
            self.save_reduce(interp, &reduce_value, None)?;
        } else {
            let (mut module_text, mut global_text) =
                (str_of(interp, &module_name)?, str_of(interp, &global_name)?);
            if self.proto < 3 && self.cfg.fix_imports {
                (module_text, global_text) = self.fix_imports(interp, module_text, global_text)?;
            }
            self.write_op(GLOBAL);
            self.write_identifier(&module_text, "module")?;
            self.write_identifier(&global_text, "global")?;
        }
        self.memo_put(obj)
    }

    /// The `(module_name, global_name, parent is module, parent, lastname)`
    /// of a global, after checking that the name really leads back to `obj`.
    fn resolve_global(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        name: Option<Value>,
    ) -> Result<(Value, Value, bool, Option<Value>, Value)> {
        let global_name = match name {
            Some(name) => name,
            None => match lookup_attr(interp, obj, "__qualname__")? {
                Some(qualname) => qualname,
                None => interp.get_attr(obj, "__name__")?,
            },
        };
        let Some(global_text) = str_text(&global_name) else {
            return Err(type_error(format!(
                "must be str, not {}",
                crate::interpreter::value_type_name_str(&global_name)
            )));
        };
        let dotted: Vec<String> = global_text.split('.').map(str::to_string).collect();
        if dotted.iter().any(|part| part == "<locals>") {
            let shown = repr(interp, &global_name)?;
            return Err(PyError::named(
                "AttributeError",
                format!("Can't pickle local object {shown}"),
            ));
        }
        let module_name = whichmodule(interp, obj, &dotted)?;
        let module = match import_module(interp, &module_name) {
            Ok(module) => module,
            Err(_) => {
                let (obj_repr, module_repr) = (repr(interp, obj)?, repr(interp, &module_name)?);
                return Err(pickling_error(format!(
                    "Can't pickle {obj_repr}: import of module {module_repr} failed"
                )));
            }
        };
        let lastname = Value::string(dotted.last().map(String::as_str).unwrap_or_default());
        let found = get_deep_attribute(interp, &module, &dotted)?;
        let Some((cls, parent)) = found else {
            let obj_repr = repr(interp, obj)?;
            let module_text = str_of(interp, &module_name)?;
            return Err(pickling_error(format!(
                "Can't pickle {obj_repr}: attribute lookup {global_text} on {module_text} failed"
            )));
        };
        if !cls.is_identical_to(obj) {
            let obj_repr = repr(interp, obj)?;
            let module_text = str_of(interp, &module_name)?;
            return Err(pickling_error(format!(
                "Can't pickle {obj_repr}: it's not the same object as {module_text}.{global_text}"
            )));
        }
        let parent_is_module = parent.is_identical_to(&module);
        Ok((
            module_name,
            global_name,
            parent_is_module,
            Some(parent),
            lastname,
        ))
    }

    /// The canonical string object for a module name (see [`Memo`]).
    fn canonical_module_name(
        &mut self,
        interp: &mut Interpreter,
        module_name: &Value,
    ) -> Result<Value> {
        let Some(text) = module_name.as_str() else {
            return Ok(module_name.clone());
        };
        let _ = interp;
        Ok(self
            .memo
            .module_names
            .entry(text.to_string())
            .or_insert_with(|| module_name.clone())
            .clone())
    }

    /// Write an `EXT1` / `EXT2` / `EXT4` opcode for a registered extension.
    fn write_extension(
        &mut self,
        interp: &mut Interpreter,
        obj: &Value,
        code_obj: &Value,
    ) -> Result<()> {
        let Some(code) = int_value(code_obj) else {
            let (obj_repr, code_repr) = (repr(interp, obj)?, repr(interp, code_obj)?);
            return Err(pickling_error(format!(
                "Can't pickle {obj_repr}: extension code {code_repr} isn't an integer"
            )));
        };
        let code = match i64::try_from(&code) {
            Ok(code) if code > 0 && code <= 0x7fff_ffff => code,
            _ => {
                let obj_repr = repr(interp, obj)?;
                return Err(pickling_error(format!(
                    "Can't pickle {obj_repr}: extension code {code} is out of range"
                )));
            }
        };
        let bytes = (code as u32).to_le_bytes();
        if code <= 0xff {
            self.write(&[EXT1, bytes[0]]);
        } else if code <= 0xffff {
            self.write(&[EXT2, bytes[0], bytes[1]]);
        } else {
            self.write(&[EXT4, bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        Ok(())
    }

    /// `fix_imports`: map Python 3 names to their Python 2 spelling.
    fn fix_imports(
        &mut self,
        interp: &mut Interpreter,
        module_text: String,
        global_text: String,
    ) -> Result<(String, String)> {
        let name_mapping = self.compat(interp, "REVERSE_NAME_MAPPING")?;
        let key = Value::tuple(vec![
            Value::string(&module_text),
            Value::string(&global_text),
        ]);
        if let Some(item) = dict_get(interp, &name_mapping, &key)? {
            let Some(pair) = tuple_items(&item).filter(|p| p.len() == 2) else {
                return Err(PyError::named(
                    "RuntimeError",
                    format!(
                        "_compat_pickle.REVERSE_NAME_MAPPING values should be 2-tuples, not {}",
                        tp_name(&item)
                    ),
                ));
            };
            let (Some(module), Some(global)) = (str_text(&pair[0]), str_text(&pair[1])) else {
                return Err(PyError::named(
                    "RuntimeError",
                    format!(
                        "_compat_pickle.REVERSE_NAME_MAPPING values should be pairs of str, not ({}, {})",
                        tp_name(&pair[0]),
                        tp_name(&pair[1])
                    ),
                ));
            };
            return Ok((module, global));
        }
        let import_mapping = self.compat(interp, "REVERSE_IMPORT_MAPPING")?;
        if let Some(item) = dict_get(interp, &import_mapping, &Value::string(&module_text))? {
            let Some(module) = str_text(&item) else {
                return Err(PyError::named(
                    "RuntimeError",
                    format!(
                        "_compat_pickle.REVERSE_IMPORT_MAPPING values should be strings, not {}",
                        tp_name(&item)
                    ),
                ));
            };
            return Ok((module, global_text));
        }
        Ok((module_text, global_text))
    }

    /// One `GLOBAL` line: UTF-8 for protocol 3, ASCII before.
    fn write_identifier(&mut self, text: &str, kind: &str) -> Result<()> {
        if self.proto != 3 && !text.is_ascii() {
            return Err(pickling_error(format!(
                "can't pickle {kind} identifier '{text}' using pickle protocol {}",
                self.proto
            )));
        }
        self.write(text.as_bytes());
        self.write(b"\n");
        Ok(())
    }
}

/// `encode_long`: two's-complement little-endian, as short as possible
/// (empty for zero).
pub(crate) fn encode_long(n: &BigInt) -> Vec<u8> {
    if n.sign() == num_bigint::Sign::NoSign {
        return Vec::new();
    }
    n.to_signed_bytes_le()
}

/// `raw_unicode_escape`: `raw-unicode-escape` plus `\uXXXX` escapes for
/// `\`, NUL, `\n`, `\r` and `\x1a`.
fn raw_unicode_escape(text: &str) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(text.len());
    for ch in code_points(text.as_bytes()) {
        if ch >= 0x10000 {
            out.extend_from_slice(b"\\U");
            for shift in (0..8).rev() {
                out.push(HEX[((ch >> (shift * 4)) & 0xf) as usize]);
            }
        } else if ch >= 256 || matches!(ch, 0x5c | 0 | 0x0a | 0x0d | 0x1a) {
            out.extend_from_slice(b"\\u");
            for shift in (0..4).rev() {
                out.push(HEX[((ch >> (shift * 4)) & 0xf) as usize]);
            }
        } else {
            out.push(ch as u8);
        }
    }
    out
}

/// The code points of pyrust string bytes (UTF-8, with lone surrogates in
/// their 3-byte form).
pub(crate) fn code_points(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let mut i = 0usize;
    std::iter::from_fn(move || {
        let b0 = *bytes.get(i)?;
        let (len, init) = match b0 {
            0x00..=0x7f => (1, u32::from(b0)),
            0xc0..=0xdf => (2, u32::from(b0 & 0x1f)),
            0xe0..=0xef => (3, u32::from(b0 & 0x0f)),
            _ => (4, u32::from(b0 & 0x07)),
        };
        let mut cp = init;
        for k in 1..len {
            cp = (cp << 6) | u32::from(bytes.get(i + k).copied().unwrap_or(0x80) & 0x3f);
        }
        i += len;
        Some(cp)
    })
}

/// `whichmodule`: `obj.__module__`, else the first `sys.modules` entry
/// (other than `__main__`) holding `obj` under its dotted name, else
/// `'__main__'`.
pub(crate) fn whichmodule(
    interp: &mut Interpreter,
    obj: &Value,
    dotted: &[String],
) -> Result<Value> {
    if let Some(module_name) = lookup_attr(interp, obj, "__module__")?
        && !module_name.is_none()
    {
        return Ok(module_name);
    }
    let modules = module_attr(interp, "sys", "modules")?;
    let entries: Vec<(Value, Value)> = if matches!(modules.kind(), ValueKind::Dict(_)) {
        dict_pairs(&modules)
    } else {
        let items = super::support::call_method(interp, &modules, "items", &[])?;
        let iterator = iterate(interp, &items)?;
        let mut entries = Vec::new();
        while let Some(item) = next_item(interp, &iterator)? {
            if let Some([name, module]) = item.as_tuple() {
                entries.push((name.clone(), module.clone()));
            }
        }
        entries
    };
    for (name, module) in entries {
        if matches!(name.as_str(), Some("__main__" | "__mp_main__")) || module.is_none() {
            continue;
        }
        if let Some((candidate, _)) = get_deep_attribute(interp, &module, dotted)?
            && candidate.is_identical_to(obj)
        {
            return Ok(name);
        }
    }
    Ok(Value::string("__main__"))
}

/// `get_deep_attribute`: follow a dotted path, returning the attribute and
/// its parent, or `None` when some step raises `AttributeError`.
pub(crate) fn get_deep_attribute(
    interp: &mut Interpreter,
    obj: &Value,
    dotted: &[String],
) -> Result<Option<(Value, Value)>> {
    let mut parent = obj.clone();
    let mut current = obj.clone();
    for name in dotted {
        parent = current;
        match lookup_attr(interp, &parent, name)? {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some((current, parent)))
}

/// `PyImport_Import(name)`: the module from `sys.modules`, importing it
/// first when needed.
pub(crate) fn import_module(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let Some(text) = str_text(name) else {
        return Err(type_error(format!(
            "module name must be str, not {}",
            crate::interpreter::value_type_name_str(name)
        )));
    };
    let modules = module_attr(interp, "sys", "modules")?;
    if let Some(module) = mapping_get(interp, &modules, &Value::string(&text))?
        && !module.is_none()
    {
        return Ok(module);
    }
    interp.load_module(&text)
}
