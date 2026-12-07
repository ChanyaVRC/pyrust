// `multiprocessing.reduction` — 100% native-Rust Python 3.12 cross-process
// pickling/reduction utilities (`ForkingPickler`, `register`, `dump`,
// `send_handle`, `recv_handle`, Windows `DupHandle`/`duplicate`/`steal_handle`,
// Unix `DupFd`/`sendfds`/`recvfds`, `AbstractReducer`) (issues #3264, #3953).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::mp_rt::{call_pos, call_pos_kw};
use crate::error::{PyError, Result};
#[cfg(windows)]
use crate::interpreter::builtin_args::PyBool;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyIndex, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value, ValueKind};

fn platform_all() -> Value {
    #[cfg(windows)]
    {
        Value::list(vec![
            Value::string("send_handle"),
            Value::string("recv_handle"),
            Value::string("ForkingPickler"),
            Value::string("register"),
            Value::string("dump"),
            Value::string("DupHandle"),
            Value::string("duplicate"),
            Value::string("steal_handle"),
        ])
    }
    #[cfg(not(windows))]
    {
        Value::list(vec![
            Value::string("send_handle"),
            Value::string("recv_handle"),
            Value::string("ForkingPickler"),
            Value::string("register"),
            Value::string("dump"),
            Value::string("DupFd"),
            Value::string("sendfds"),
            Value::string("recvfds"),
        ])
    }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let pickle = interp.load_module("pickle")?;
    let pickler = interp.get_attr(&pickle, "Pickler")?;
    let abc_mod = interp.load_module("abc")?;
    let abc_meta = interp.get_attr(&abc_mod, "ABCMeta")?;

    {
        let mut m = module.borrow_mut();
        m.insert_attr("__all__".to_string(), platform_all());
        m.insert_attr("ABCMeta".to_string(), abc_meta.clone());
        #[cfg(unix)]
        m.insert_attr(
            "ACKNOWLEDGE".to_string(),
            Value::bool_(cfg!(target_os = "macos")),
        );
    }

    if let Some(fp_val) = module.borrow().get_attr_value("ForkingPickler")
        && let ValueKind::PyClass(fp_rc) = fp_val.kind()
    {
        if let ValueKind::PyClass(base_rc) = pickler.kind() {
            crate::builtin_modules::macros::link_class_bases(fp_rc, vec![Rc::clone(base_rc)]);
        }
        fp_rc
            .borrow_mut()
            .attrs
            .insert("_extra_reducers".to_string(), Value::dict(PyDict::default()));
    }

    // Populate AbstractReducer with ABCMeta metaclass and exact CPython 3.12.3
    // reducer attributes (`ForkingPickler`, `register`, `dump`, `send_handle`,
    // `recv_handle`, platform handle/fd helpers, and `_reduce_*`/`_rebuild_*`).
    if let Some(ar_val) = module.borrow().get_attr_value("AbstractReducer")
        && let ValueKind::PyClass(ar_rc) = ar_val.kind()
    {
        #[cfg(windows)]
        const ATTR_NAMES: &[&str] = &[
            "ForkingPickler",
            "register",
            "dump",
            "send_handle",
            "recv_handle",
            "steal_handle",
            "duplicate",
            "DupHandle",
            "_reduce_method",
            "_reduce_method_descriptor",
            "_rebuild_partial",
            "_reduce_socket",
            "_rebuild_socket",
        ];
        #[cfg(not(windows))]
        const ATTR_NAMES: &[&str] = &[
            "ForkingPickler",
            "register",
            "dump",
            "send_handle",
            "recv_handle",
            "sendfds",
            "recvfds",
            "DupFd",
            "_reduce_method",
            "_reduce_method_descriptor",
            "_rebuild_partial",
            "_reduce_socket",
            "_rebuild_socket",
        ];

        let mut pairs = Vec::with_capacity(ATTR_NAMES.len());
        {
            let m = module.borrow();
            for &name in ATTR_NAMES {
                if let Some(v) = m.get_attr_value(name) {
                    pairs.push((name, v));
                }
            }
        }
        let mut cls = ar_rc.borrow_mut();
        if let ValueKind::PyClass(meta_rc) = abc_meta.kind() {
            cls.metatype = Some(Rc::clone(meta_rc));
        }
        cls.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        cls.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        for (name, val) in pairs {
            cls.attrs.insert(name.to_string(), val);
        }
        cls.bump_mutation_version();
    }

    Ok(())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn sendfds_unix(sock_fd: libc::c_int, fds: &[libc::c_int]) -> Result<()> {
    let msg_byte = [(fds.len() % 256) as u8];
    let mut iov = libc::iovec {
        iov_base: msg_byte.as_ptr().cast_mut().cast::<libc::c_void>(),
        iov_len: 1,
    };
    let payload_len = std::mem::size_of_val(fds);
    // SAFETY: `CMSG_SPACE` and `CMSG_LEN` compute buffer sizes for `SCM_RIGHTS`.
    let cmsg_space = unsafe { libc::CMSG_SPACE(payload_len as u32) as usize };
    let mut cmsg_buf = vec![0u8; cmsg_space];

    // SAFETY: zeroed `msghdr` populated with valid pointers into local stack/vec buffers.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.as_mut_ptr().cast::<libc::c_void>();
        msg.msg_controllen = cmsg_space as _;

        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(PyError::named("OSError", "CMSG_FIRSTHDR returned null"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(payload_len as u32) as _;
        std::ptr::copy_nonoverlapping(
            fds.as_ptr().cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            payload_len,
        );

        let sent = libc::sendmsg(sock_fd, &msg, 0);
        if sent < 0 {
            let err = std::io::Error::last_os_error();
            return Err(PyError::from_io_error(&err, None));
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut ack = [0u8; 1];
        // SAFETY: reading 1-byte ack from valid connected unix socket fd.
        let n = unsafe { libc::recv(sock_fd, ack.as_mut_ptr().cast::<libc::c_void>(), 1, 0) };
        if n != 1 || ack[0] != b'A' {
            return Err(PyError::named(
                "RuntimeError",
                "did not receive acknowledgement of fd",
            ));
        }
    }

    Ok(())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn recvfds_unix(sock_fd: libc::c_int, size: usize) -> Result<Vec<libc::c_int>> {
    let mut msg_byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: msg_byte.as_mut_ptr().cast::<libc::c_void>(),
        iov_len: 1,
    };
    let bytes_size = size * std::mem::size_of::<libc::c_int>();
    // SAFETY: `CMSG_SPACE` computes control buffer size for `size` ints.
    let cmsg_space = unsafe { libc::CMSG_SPACE(bytes_size as u32) as usize };
    let mut cmsg_buf = vec![0u8; cmsg_space.max(64)];

    // SAFETY: zeroed `msghdr` with valid local buffers.
    let received = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.as_mut_ptr().cast::<libc::c_void>();
        msg.msg_controllen = cmsg_buf.len() as _;

        let n = libc::recvmsg(sock_fd, &mut msg, 0);
        if n < 0 {
            let err = std::io::Error::last_os_error();
            return Err(PyError::from_io_error(&err, None));
        }
        if n == 0 && msg.msg_controllen == 0 {
            return Err(PyError::named("EOFError", ""));
        }

        #[cfg(target_os = "macos")]
        {
            let ack = [b'A'];
            let _ = libc::send(sock_fd, ack.as_ptr().cast::<libc::c_void>(), 1, 0);
        }

        let mut out = Vec::new();
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let hdr_len = (data_ptr as usize).saturating_sub(cmsg as usize);
                let data_len = ((*cmsg).cmsg_len as usize).saturating_sub(hdr_len);
                let count = data_len / std::mem::size_of::<libc::c_int>();
                for i in 0..count {
                    let mut fd_val: libc::c_int = 0;
                    std::ptr::copy_nonoverlapping(
                        data_ptr.add(i * std::mem::size_of::<libc::c_int>()),
                        std::ptr::from_mut(&mut fd_val).cast::<u8>(),
                        std::mem::size_of::<libc::c_int>(),
                    );
                    out.push(fd_val);
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
        out
    };

    if received.is_empty() && msg_byte[0] != 0 {
        return Err(PyError::named("RuntimeError", "Invalid data received"));
    }
    Ok(received)
}

pyrust_module! {
    constants {
        "__package__" => Value::string("multiprocessing"),
        "HAVE_SEND_HANDLE" => Value::bool_(true),
    }

    class ForkingPickler {
        #[classmethod]
        fn register(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] type_obj: PyValueRef<'_>,
            #[positional_only] reduce: PyValueRef<'_>,
        ) -> Result<Value> {
            if let Ok(extra) = _interp.get_attr(cls.0, "_extra_reducers") {
                let _ = crate::builtin_modules::mp_rt::py_setitem(
                    _interp,
                    extra,
                    type_obj.0.clone(),
                    reduce.0.clone(),
                );
            }
            let copyreg = _interp.load_module("copyreg")?;
            let pickle_fn = _interp.get_attr(&copyreg, "pickle")?;
            call_pos(_interp, pickle_fn, &[type_obj.0.clone(), reduce.0.clone()])
        }

        #[classmethod]
        fn dumps(
            #[positional_only] _cls: PyValueRef<'_>,
            #[positional_only] obj: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] protocol: OptValueRef<'_>,
        ) -> Result<Value> {
            let pickle = _interp.load_module("pickle")?;
            let dumps_fn = _interp.get_attr(&pickle, "dumps")?;
            match protocol.as_value() {
                Some(p) if !p.is_none() => call_pos(_interp, dumps_fn, &[obj.0.clone(), p.clone()]),
                _ => call_pos(_interp, dumps_fn, std::slice::from_ref(obj.0)),
            }
        }

        #[staticmethod]
        fn loads(#[positional_only] data: PyValueRef<'_>) -> Result<Value> {
            let pickle = _interp.load_module("pickle")?;
            let loads_fn = _interp.get_attr(&pickle, "loads")?;
            call_pos(_interp, loads_fn, std::slice::from_ref(data.0))
        }
    }

    fn register(
        #[positional_only] type_obj: PyValueRef<'_>,
        #[positional_only] reduce: PyValueRef<'_>,
    ) -> Result<Value> {
        let m = _interp.load_module("multiprocessing.reduction")?;
        let fp = _interp.get_attr(&m, "ForkingPickler")?;
        let reg = _interp.get_attr(&fp, "register")?;
        call_pos(_interp, reg, &[type_obj.0.clone(), reduce.0.clone()])
    }

    fn dump(
        #[positional_only] obj: PyValueRef<'_>,
        #[positional_only] file: PyValueRef<'_>,
        #[default(OptionalArg::Omitted)] protocol: OptValueRef<'_>,
    ) -> Result<Value> {
        let pickle = _interp.load_module("pickle")?;
        let dump_fn = _interp.get_attr(&pickle, "dump")?;
        match protocol.as_value() {
            Some(p) if !p.is_none() => {
                call_pos(_interp, dump_fn, &[obj.0.clone(), file.0.clone(), p.clone()])
            }
            _ => call_pos(_interp, dump_fn, &[obj.0.clone(), file.0.clone()]),
        }
    }

    fn send_handle(
        #[positional_only] conn: PyValueRef<'_>,
        #[positional_only] handle: PyIndex,
        #[positional_only] _destination_pid: PyIndex,
    ) -> Result<Value> {
        let send_fn = _interp.get_attr(conn.0, "send")?;
        call_pos(
            _interp,
            send_fn,
            &[Value::int(handle.expect_i64(FN_NAME, "handle")?)],
        )
    }

    fn recv_handle(#[positional_only] conn: PyValueRef<'_>) -> Result<Value> {
        let recv_fn = _interp.get_attr(conn.0, "recv")?;
        call_pos(_interp, recv_fn, &[])
    }

    #[cfg(windows)]
    fn duplicate(
        handle: PyIndex,
        #[default(OptionalArg::Omitted)] target_process: OptValueRef<'_>,
        #[default(false.into())] inheritable: PyBool,
        #[keyword_only] #[default(OptionalArg::Omitted)] source_process: OptValueRef<'_>,
    ) -> Result<Value> {
        let h = handle.expect_i64(FN_NAME, "handle")?;
        let winapi = _interp.load_module("_winapi")?;
        let get_cur = _interp.get_attr(&winapi, "GetCurrentProcess")?;
        let cur_proc = call_pos(_interp, get_cur, &[])?;
        let src = match source_process.as_value() {
            Some(v) if !v.is_none() => v.clone(),
            _ => cur_proc.clone(),
        };
        let dst = match target_process.as_value() {
            Some(v) if !v.is_none() => v.clone(),
            _ => cur_proc,
        };
        let dup_fn = _interp.get_attr(&winapi, "DuplicateHandle")?;
        let dup_same = _interp.get_attr(&winapi, "DUPLICATE_SAME_ACCESS")?;
        call_pos(
            _interp,
            dup_fn,
            &[
                src,
                Value::int(h),
                dst,
                Value::int(0),
                Value::bool_(inheritable.0),
                dup_same,
            ],
        )
    }

    #[cfg(windows)]
    fn steal_handle(source_pid: PyIndex, handle: PyIndex) -> Result<Value> {
        let pid = source_pid.expect_i64(FN_NAME, "source_pid")?;
        let h = handle.expect_i64(FN_NAME, "handle")?;
        let winapi = _interp.load_module("_winapi")?;
        let open_proc = _interp.get_attr(&winapi, "OpenProcess")?;
        let dup_flag = _interp.get_attr(&winapi, "PROCESS_DUP_HANDLE")?;
        let src_proc = call_pos(
            _interp,
            open_proc,
            &[dup_flag, Value::bool_(false), Value::int(pid)],
        )?;
        let get_cur = _interp.get_attr(&winapi, "GetCurrentProcess")?;
        let cur_proc = call_pos(_interp, get_cur, &[])?;
        let dup_fn = _interp.get_attr(&winapi, "DuplicateHandle")?;
        let dup_same = _interp
            .get_attr(&winapi, "DUPLICATE_SAME_ACCESS")?
            .as_int()
            .unwrap_or(2);
        let dup_close = _interp
            .get_attr(&winapi, "DUPLICATE_CLOSE_SOURCE")?
            .as_int()
            .unwrap_or(1);
        let res = call_pos(
            _interp,
            dup_fn,
            &[
                src_proc.clone(),
                Value::int(h),
                cur_proc,
                Value::int(0),
                Value::bool_(false),
                Value::int(dup_same | dup_close),
            ],
        );
        let close_fn = _interp.get_attr(&winapi, "CloseHandle")?;
        let _ = call_pos(_interp, close_fn, &[src_proc]);
        res
    }

    #[cfg(windows)]
    class DupHandle {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            access: PyIndex,
            #[default(OptionalArg::Omitted)] pid: OptValueRef<'_>,
        ) -> Result<Value> {
            let h = handle.expect_i64(FN_NAME, "handle")?;
            let acc = access.expect_i64(FN_NAME, "access")?;
            let target_pid = match pid.as_value() {
                Some(v) if !v.is_none() => v
                    .as_int()
                    .ok_or_else(|| PyError::named("TypeError", "pid must be int"))?,
                _ => std::process::id() as i64,
            };
            let winapi = _interp.load_module("_winapi")?;
            let open_proc = _interp.get_attr(&winapi, "OpenProcess")?;
            let dup_flag = _interp.get_attr(&winapi, "PROCESS_DUP_HANDLE")?;
            let proc = call_pos(
                _interp,
                open_proc,
                &[dup_flag, Value::bool_(false), Value::int(target_pid)],
            )?;
            let get_cur = _interp.get_attr(&winapi, "GetCurrentProcess")?;
            let cur_proc = call_pos(_interp, get_cur, &[])?;
            let dup_fn = _interp.get_attr(&winapi, "DuplicateHandle")?;
            let dup_res = call_pos(
                _interp,
                dup_fn,
                &[
                    cur_proc,
                    Value::int(h),
                    proc.clone(),
                    Value::int(acc),
                    Value::bool_(false),
                    Value::int(0),
                ],
            );
            let close_fn = _interp.get_attr(&winapi, "CloseHandle")?;
            let _ = call_pos(_interp, close_fn, &[proc]);
            let duped = dup_res?;
            _interp.assign_attr(self_val.0.clone(), "_handle", duped)?;
            _interp.assign_attr(self_val.0.clone(), "_access", Value::int(acc))?;
            _interp.assign_attr(self_val.0.clone(), "_pid", Value::int(target_pid))?;
            Ok(Value::none())
        }

        fn detach(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let h = _interp
                .get_attr(self_val.0, "_handle")
                .map_err(|_| PyError::named("ValueError", "handle already detached"))?;
            let pid = _interp
                .get_attr(self_val.0, "_pid")
                .ok()
                .and_then(|v| v.as_int())
                .unwrap_or_else(|| std::process::id() as i64);
            if pid == std::process::id() as i64 {
                return Ok(h);
            }
            let access = _interp
                .get_attr(self_val.0, "_access")
                .ok()
                .and_then(|v| v.as_int())
                .unwrap_or(0);
            let winapi = _interp.load_module("_winapi")?;
            let open_proc = _interp.get_attr(&winapi, "OpenProcess")?;
            let dup_flag = _interp.get_attr(&winapi, "PROCESS_DUP_HANDLE")?;
            let proc = call_pos(
                _interp,
                open_proc,
                &[dup_flag, Value::bool_(false), Value::int(pid)],
            )?;
            let get_cur = _interp.get_attr(&winapi, "GetCurrentProcess")?;
            let cur_proc = call_pos(_interp, get_cur, &[])?;
            let dup_fn = _interp.get_attr(&winapi, "DuplicateHandle")?;
            let dup_close = _interp.get_attr(&winapi, "DUPLICATE_CLOSE_SOURCE")?;
            let res = call_pos(
                _interp,
                dup_fn,
                &[
                    proc.clone(),
                    h,
                    cur_proc,
                    Value::int(access),
                    Value::bool_(false),
                    dup_close,
                ],
            );
            let close_fn = _interp.get_attr(&winapi, "CloseHandle")?;
            let _ = call_pos(_interp, close_fn, &[proc]);
            res
        }
    }

    #[cfg(unix)]
    fn sendfds(sock: PyValueRef<'_>, fds: PyValueRef<'_>) -> Result<Value> {
        let fileno_fn = _interp.get_attr(sock.0, "fileno")?;
        let sock_fd = call_pos(_interp, fileno_fn, &[])?
            .as_int()
            .ok_or_else(|| PyError::named("TypeError", "fileno() must return int"))?
            as libc::c_int;
        let items = _interp.collect_iterable(fds.0)?;
        let mut raw_fds = Vec::with_capacity(items.len());
        for it in items {
            let fd = it
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "fds must be integers"))?;
            raw_fds.push(fd as libc::c_int);
        }
        sendfds_unix(sock_fd, &raw_fds)?;
        Ok(Value::none())
    }

    #[cfg(unix)]
    fn recvfds(sock: PyValueRef<'_>, size: PyIndex) -> Result<Value> {
        let fileno_fn = _interp.get_attr(sock.0, "fileno")?;
        let sock_fd = call_pos(_interp, fileno_fn, &[])?
            .as_int()
            .ok_or_else(|| PyError::named("TypeError", "fileno() must return int"))?
            as libc::c_int;
        let sz = size.expect_i64(FN_NAME, "size")?;
        if sz < 0 {
            return Err(PyError::named("ValueError", "negative size"));
        }
        let received = recvfds_unix(sock_fd, sz as usize)?;
        Ok(Value::list(
            received.into_iter().map(|fd| Value::int(fd as i64)).collect(),
        ))
    }

    #[cfg(unix)]
    class _DupFdWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] fd: PyIndex,
        ) -> Result<Value> {
            let raw = fd.expect_i64(FN_NAME, "fd")? as libc::c_int;
            // SAFETY: duplicating an open POSIX file descriptor.
            let duped = unsafe { libc::dup(raw) };
            if duped < 0 {
                let err = std::io::Error::last_os_error();
                return Err(PyError::from_io_error(&err, None));
            }
            _interp.assign_attr(self_val.0.clone(), "_fd", Value::int(duped as i64))?;
            Ok(Value::none())
        }

        fn detach(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let fd_val = _interp.get_attr(self_val.0, "_fd")?;
            if fd_val.is_none() {
                return Err(PyError::named("ValueError", "fd already detached"));
            }
            _interp.assign_attr(self_val.0.clone(), "_fd", Value::none())?;
            Ok(fd_val)
        }
    }

    #[cfg(unix)]
    #[py_name = "DupFd"]
    fn dup_fd(fd: PyIndex) -> Result<Value> {
        let raw = fd.expect_i64(FN_NAME, "fd")?;
        let m = _interp.load_module("multiprocessing.reduction")?;
        let cls = _interp.get_attr(&m, "_DupFdWrapper")?;
        call_pos(_interp, cls, &[Value::int(raw)])
    }

    fn _reduce_method(#[positional_only] m: PyValueRef<'_>) -> Result<Value> {
        let self_obj = _interp.get_attr(m.0, "__self__")?;
        let func = _interp.get_attr(m.0, "__func__")?;
        let name = _interp.get_attr(&func, "__name__")?;
        let target = if self_obj.is_none() {
            _interp.get_attr(m.0, "__class__")?
        } else {
            self_obj
        };
        Ok(Value::tuple(vec![
            Value::builtin_function("getattr"),
            Value::tuple(vec![target, name]),
        ]))
    }

    fn _reduce_method_descriptor(#[positional_only] m: PyValueRef<'_>) -> Result<Value> {
        let objclass = _interp.get_attr(m.0, "__objclass__")?;
        let name = _interp.get_attr(m.0, "__name__")?;
        Ok(Value::tuple(vec![
            Value::builtin_function("getattr"),
            Value::tuple(vec![objclass, name]),
        ]))
    }

    fn _reduce_partial(#[positional_only] p: PyValueRef<'_>) -> Result<Value> {
        let func = _interp.get_attr(p.0, "func")?;
        let args = _interp.get_attr(p.0, "args")?;
        let kw = _interp
            .get_attr(p.0, "keywords")
            .ok()
            .filter(|v| !v.is_none())
            .unwrap_or_else(|| Value::dict(PyDict::default()));
        let m = _interp.load_module("multiprocessing.reduction")?;
        let rebuild = _interp.get_attr(&m, "_rebuild_partial")?;
        Ok(Value::tuple(vec![rebuild, Value::tuple(vec![func, args, kw])]))
    }

    fn _rebuild_partial(
        #[positional_only] func: PyValueRef<'_>,
        #[positional_only] args: PyValueRef<'_>,
        #[positional_only] keywords: PyValueRef<'_>,
    ) -> Result<Value> {
        let functools = _interp.load_module("functools")?;
        let partial_cls = _interp.get_attr(&functools, "partial")?;
        let mut call_args = vec![func.0.clone()];
        call_args.extend(_interp.collect_iterable(args.0)?);
        let mut kw = Vec::new();
        if let Some(d) = keywords.0.as_dict() {
            for (k, v) in d.iter() {
                if let PyKey::Str(s) = k {
                    kw.push((s.to_string(), v.clone()));
                }
            }
        }
        call_pos_kw(_interp, partial_cls, &call_args, &kw)
    }

    #[cfg(windows)]
    fn _reduce_socket(#[positional_only] s: PyValueRef<'_>) -> Result<Value> {
        let rs = _interp.load_module("multiprocessing.resource_sharer")?;
        let dup_sock = _interp.get_attr(&rs, "DupSocket")?;
        let ds = call_pos(_interp, dup_sock, std::slice::from_ref(s.0))?;
        let m = _interp.load_module("multiprocessing.reduction")?;
        let rebuild = _interp.get_attr(&m, "_rebuild_socket")?;
        Ok(Value::tuple(vec![rebuild, Value::tuple(vec![ds])]))
    }

    #[cfg(windows)]
    fn _rebuild_socket(#[positional_only] ds: PyValueRef<'_>) -> Result<Value> {
        let detach = _interp.get_attr(ds.0, "detach")?;
        call_pos(_interp, detach, &[])
    }

    #[cfg(not(windows))]
    fn _reduce_socket(#[positional_only] s: PyValueRef<'_>) -> Result<Value> {
        let fileno_fn = _interp.get_attr(s.0, "fileno")?;
        let fd = call_pos(_interp, fileno_fn, &[])?;
        let m = _interp.load_module("multiprocessing.reduction")?;
        let dup_fd_fn = _interp.get_attr(&m, "DupFd")?;
        let df = call_pos(_interp, dup_fd_fn, &[fd])?;
        let family = _interp.get_attr(s.0, "family")?;
        let stype = _interp.get_attr(s.0, "type")?;
        let proto = _interp.get_attr(s.0, "proto")?;
        let rebuild = _interp.get_attr(&m, "_rebuild_socket")?;
        Ok(Value::tuple(vec![
            rebuild,
            Value::tuple(vec![df, family, stype, proto]),
        ]))
    }

    #[cfg(not(windows))]
    fn _rebuild_socket(
        #[positional_only] df: PyValueRef<'_>,
        #[positional_only] family: PyValueRef<'_>,
        #[positional_only] stype: PyValueRef<'_>,
        #[positional_only] proto: PyValueRef<'_>,
    ) -> Result<Value> {
        let detach = _interp.get_attr(df.0, "detach")?;
        let fd = call_pos(_interp, detach, &[])?;
        let sock_mod = _interp.load_module("socket")?;
        let sock_cls = _interp.get_attr(&sock_mod, "socket")?;
        call_pos_kw(
            _interp,
            sock_cls,
            &[family.0.clone(), stype.0.clone(), proto.0.clone()],
            &[("fileno".to_string(), fd)],
        )
    }

    class AbstractReducer {
        fn __init__(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            Ok(Value::none())
        }
    }
}
