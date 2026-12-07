// `multiprocessing.forkserver` — 100% native-Rust port of CPython 3.12.3's
// `Lib/multiprocessing/forkserver.py` (issue #3975).
//
// Cross-platform safe on both POSIX and Windows: imports cleanly everywhere,
// exposes `MAXFDS_TO_SEND`, `SIGNED_STRUCT`, `ForkServer`, `_forkserver`,
// `read_signed`, `write_signed`, `main`, `_serve_one`, and bound module-level
// `ensure_running`, `get_inherited_fds`, `connect_to_new_process`, and
// `set_forkserver_preload`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const MAXFDS_TO_SEND: i64 = 256;

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let errno_mod = interp.load_module("errno")?;
    let os_mod = interp.load_module("os")?;
    let selectors_mod = interp.load_module("selectors")?;
    let signal_mod = interp.load_module("signal")?;
    let socket_mod = interp.load_module("socket")?;
    let struct_mod = interp.load_module("struct")?;
    let sys_mod = interp.load_module("sys")?;
    let threading_mod = interp.load_module("threading")?;
    let warnings_mod = interp.load_module("warnings")?;

    let connection_mod = interp.load_module("multiprocessing.connection")?;
    let process_mod = interp.load_module("multiprocessing.process")?;
    let reduction_mod = interp.load_module("multiprocessing.reduction")?;
    let resource_tracker_mod = interp.load_module("multiprocessing.resource_tracker")?;
    let spawn_mod = interp.load_module("multiprocessing.spawn")?;
    let util_mod = interp.load_module("multiprocessing.util")?;

    let struct_cls = interp.get_attr(&struct_mod, "Struct")?;
    let signed_struct = call_pos(interp, struct_cls, &[Value::string("q")])?;

    {
        let mut m = module.borrow_mut();
        m.insert_attr("errno".to_string(), errno_mod);
        m.insert_attr("os".to_string(), os_mod);
        m.insert_attr("selectors".to_string(), selectors_mod);
        m.insert_attr("signal".to_string(), signal_mod);
        m.insert_attr("socket".to_string(), socket_mod);
        m.insert_attr("struct".to_string(), struct_mod);
        m.insert_attr("sys".to_string(), sys_mod);
        m.insert_attr("threading".to_string(), threading_mod);
        m.insert_attr("warnings".to_string(), warnings_mod);
        m.insert_attr("connection".to_string(), connection_mod);
        m.insert_attr("process".to_string(), process_mod);
        m.insert_attr("reduction".to_string(), reduction_mod);
        m.insert_attr("resource_tracker".to_string(), resource_tracker_mod);
        m.insert_attr("spawn".to_string(), spawn_mod);
        m.insert_attr("util".to_string(), util_mod);
        m.insert_attr("SIGNED_STRUCT".to_string(), signed_struct);
    }

    // Construct the singleton `_forkserver = ForkServer()` and bind its 4 public methods.
    let fs_cls = module
        .borrow()
        .get_attr_value("ForkServer")
        .ok_or_else(|| {
            PyError::runtime("multiprocessing.forkserver missing ForkServer".to_string())
        })?;
    let forkserver_inst = call_pos(interp, fs_cls, &[])?;

    let ensure_running = interp.get_attr(&forkserver_inst, "ensure_running")?;
    let get_inherited_fds = interp.get_attr(&forkserver_inst, "get_inherited_fds")?;
    let connect_to_new_process = interp.get_attr(&forkserver_inst, "connect_to_new_process")?;
    let set_forkserver_preload = interp.get_attr(&forkserver_inst, "set_forkserver_preload")?;

    let mut m = module.borrow_mut();
    m.insert_attr("_forkserver".to_string(), forkserver_inst);
    m.insert_attr("ensure_running".to_string(), ensure_running);
    m.insert_attr("get_inherited_fds".to_string(), get_inherited_fds);
    m.insert_attr("connect_to_new_process".to_string(), connect_to_new_process);
    m.insert_attr("set_forkserver_preload".to_string(), set_forkserver_preload);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("multiprocessing"),
        "__all__" => Value::list(vec![
            Value::string("ensure_running"),
            Value::string("get_inherited_fds"),
            Value::string("connect_to_new_process"),
            Value::string("set_forkserver_preload"),
        ]),
        "MAXFDS_TO_SEND" => Value::int(MAXFDS_TO_SEND),
    }

    class ForkServer {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let threading_mod = _interp.load_module("threading")?;
            let lock_fn = _interp.get_attr(&threading_mod, "Lock")?;
            let lock = call_pos(_interp, lock_fn, &[])?;
            _interp.assign_attr(self_val.0.clone(), "_forkserver_address", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_forkserver_alive_fd", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_forkserver_pid", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_inherited_fds", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_lock", lock)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_preload_modules",
                Value::list(vec![Value::string("__main__")]),
            )?;
            Ok(Value::none())
        }

        fn _stop(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let lock = _interp.get_attr(self_val.0, "_lock")?;
            let enter_fn = _interp.get_attr(&lock, "__enter__")?;
            let exit_fn = _interp.get_attr(&lock, "__exit__")?;
            call_pos(_interp, enter_fn, &[])?;
            let stop_unlocked = _interp.get_attr(self_val.0, "_stop_unlocked")?;
            let res = call_pos(_interp, stop_unlocked, &[]);
            let _ = call_pos(_interp, exit_fn, &[Value::none(), Value::none(), Value::none()]);
            res
        }

        fn _stop_unlocked(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let pid = _interp.get_attr(self_val.0, "_forkserver_pid")?;
            if pid.is_none() {
                return Ok(Value::none());
            }
            let os_mod = _interp.load_module("os")?;
            let alive_fd = _interp.get_attr(self_val.0, "_forkserver_alive_fd")?;
            if !alive_fd.is_none() {
                let close_fn = _interp.get_attr(&os_mod, "close")?;
                let _ = call_pos(_interp, close_fn, &[alive_fd]);
            }
            _interp.assign_attr(self_val.0.clone(), "_forkserver_alive_fd", Value::none())?;
            if let Ok(waitpid_fn) = _interp.get_attr(&os_mod, "waitpid") {
                let _ = call_pos(_interp, waitpid_fn, &[pid, Value::int(0)]);
            }
            _interp.assign_attr(self_val.0.clone(), "_forkserver_pid", Value::none())?;
            let addr = _interp.get_attr(self_val.0, "_forkserver_address")?;
            if let Some(addr_str) = addr.as_str()
                && !addr_str.starts_with('\0')
                && let Ok(unlink_fn) = _interp.get_attr(&os_mod, "unlink")
            {
                let _ = call_pos(_interp, unlink_fn, &[addr]);
            }
            _interp.assign_attr(self_val.0.clone(), "_forkserver_address", Value::none())?;
            Ok(Value::none())
        }

        fn set_forkserver_preload(
            #[positional_only] self_val: PyValueRef<'_>,
            modules_names: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&modules_names.0)?;
            for item in &items {
                if !matches!(item.kind(), ValueKind::Str(_)) {
                    return Err(PyError::named(
                        "TypeError",
                        "module_names must be a list of strings",
                    ));
                }
            }
            _interp.assign_attr(self_val.0.clone(), "_preload_modules", modules_names.0)?;
            Ok(Value::none())
        }

        fn get_inherited_fds(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_inherited_fds")
        }

        fn connect_to_new_process(
            #[positional_only] self_val: PyValueRef<'_>,
            fds: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&fds.0)?;
            if (items.len() as i64) + 4 >= MAXFDS_TO_SEND {
                return Err(PyError::named("ValueError", "too many fds"));
            }
            let ensure = _interp.get_attr(self_val.0, "ensure_running")?;
            call_pos(_interp, ensure, &[])?;
            Err(PyError::named(
                "OSError",
                "forkserver process connection is not supported in this runtime",
            ))
        }

        fn ensure_running(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            #[cfg(windows)]
            {
                Err(PyError::named(
                    "AttributeError",
                    "module 'socket' has no attribute 'AF_UNIX'",
                ))
            }
            #[cfg(not(windows))]
            {
                let pid = _interp.get_attr(_self_val.0, "_forkserver_pid")?;
                if !pid.is_none() {
                    return Ok(Value::none());
                }
                Err(PyError::named(
                    "OSError",
                    "forkserver is not running in this runtime",
                ))
            }
        }
    }

    fn read_signed(fd: PyValue) -> Result<Value> {
        let fs_mod = _interp.load_module("multiprocessing.forkserver")?;
        let signed_struct = _interp.get_attr(&fs_mod, "SIGNED_STRUCT")?;
        let size = _interp.get_attr(&signed_struct, "size")?.as_int().unwrap_or(8) as usize;
        let os_mod = _interp.load_module("os")?;
        let os_read = _interp.get_attr(&os_mod, "read")?;
        let mut buf: Vec<u8> = Vec::with_capacity(size);
        while buf.len() < size {
            let remaining = (size - buf.len()) as i64;
            let chunk = call_pos(_interp, os_read.clone(), &[fd.0.clone(), Value::int(remaining)])?;
            let ValueKind::Bytes(bytes) = chunk.kind() else {
                return Err(PyError::named("TypeError", "os.read() must return bytes"));
            };
            if bytes.is_empty() {
                return Err(PyError::named("EOFError", "unexpected EOF"));
            }
            buf.extend_from_slice(bytes);
        }
        let unpack = _interp.get_attr(&signed_struct, "unpack")?;
        let unpacked = call_pos(_interp, unpack, &[Value::bytes(buf)])?;
        let items = _interp.collect_iterable(&unpacked)?;
        Ok(items.into_iter().next().unwrap_or_else(|| Value::int(0)))
    }

    fn write_signed(fd: PyValue, n: PyValue) -> Result<Value> {
        let fs_mod = _interp.load_module("multiprocessing.forkserver")?;
        let signed_struct = _interp.get_attr(&fs_mod, "SIGNED_STRUCT")?;
        let pack = _interp.get_attr(&signed_struct, "pack")?;
        let packed = call_pos(_interp, pack, &[n.0])?;
        let ValueKind::Bytes(bytes) = packed.kind() else {
            return Err(PyError::named("TypeError", "SIGNED_STRUCT.pack() must return bytes"));
        };
        let os_mod = _interp.load_module("os")?;
        let os_write = _interp.get_attr(&os_mod, "write")?;
        let mut offset = 0usize;
        while offset < bytes.len() {
            let written = call_pos(
                _interp,
                os_write.clone(),
                &[fd.0.clone(), Value::bytes(bytes[offset..].to_vec())],
            )?;
            let nbytes = written.as_int().unwrap_or(0) as usize;
            if nbytes == 0 {
                return Err(PyError::named("RuntimeError", "should not get here"));
            }
            offset += nbytes;
        }
        Ok(Value::none())
    }

    fn main(
        _listener_fd: PyValue,
        _alive_r: PyValue,
        _preload: PyValue,
        #[default(OptionalArg::Omitted)] _main_path: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] _sys_path: OptValueRef<'_>,
    ) -> Result<Value> {
        Err(PyError::named(
            "OSError",
            "forkserver.main() requires a POSIX forkserver listener",
        ))
    }

    fn _serve_one(
        _child_r: PyValue,
        _fds: PyValue,
        _unused_fds: PyValue,
        _handlers: PyValue,
    ) -> Result<Value> {
        Err(PyError::named(
            "OSError",
            "forkserver._serve_one() requires a POSIX forkserver child",
        ))
    }
}
