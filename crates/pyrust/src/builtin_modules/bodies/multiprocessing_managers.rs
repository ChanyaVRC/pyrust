// `multiprocessing.managers` — 100% native-Rust Python 3.12 shared-object
// managers (`BaseManager`, `SyncManager`, `SharedMemoryManager`, `BaseProxy`,
// `Token`, `RemoteError`, `Namespace`, `DictProxy`, `ListProxy`, `ValueProxy`,
// `ArrayProxy`, `NamespaceProxy`, `AcquirerProxy`, `EventProxy`,
// `ConditionProxy`, `BarrierProxy`, `QueueProxy`, `AutoProxy`, `MakeProxyType`,
// `RebuildProxy`) (issue #3264).
//
// Starts a real authenticated loopback TCP RPC server in a Python daemon thread
// (spawning one daemon Python handler thread per connected client so blocking
// proxy methods like `Queue.get()` or `Lock.acquire()` never starve other
// clients). Works seamlessly across both `'spawn'` (Windows & Unix) and
// `'fork'` (Unix) child processes!

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::builtin_modules::mp_rt::ipc::{
    ConnectionCore, answer_challenge_core, deliver_challenge_core,
};
use crate::builtin_modules::mp_rt::{
    SHUTDOWN_POLL_SLICE, call_pos, call_pos_kw, current_authkey, indexmap_to_pydict, os_error,
    pickle_dumps, pickle_loads, py_contains, py_delitem, py_eq, py_getitem, py_setitem,
    raise_context_error, random_hex,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBytesLike, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, NativeIterFrame, current_thread_is_daemon_worker,
    render_value_repr,
};
use crate::value::{InstanceAttrs, PyDict, PyInstance, PyKey, PyModule, Value, ValueKind};

const RPC_OP_CALL: u8 = 1;
const RPC_OP_CREATE: u8 = 2;

struct RegistryEntry {
    callable: Option<Value>,
    proxytype: Option<Value>,
    method_to_typeid: Option<HashMap<String, String>>,
}

struct ManagerRegistry {
    /// Registered factory entries: `typeid -> RegistryEntry`
    factories: HashMap<String, RegistryEntry>,
}

struct ManagerStore {
    next_id: u64,
    /// `obj_id -> (typeid, object)`
    objects: HashMap<String, (String, Value)>,
}

struct ManagerShared {
    addr: String,
    token: Vec<u8>,
    stop: AtomicBool,
    listener: Mutex<Option<TcpListener>>,
    /// Incoming accepted client streams are popped by the Python server loop.
    accepted: Mutex<Vec<TcpStream>>,
}

struct ManagerState {
    authkey: Vec<u8>,
    raw_address: Option<Value>,
    address_hint: Option<String>,
    serializer: String,
    registry: Rc<RefCell<ManagerRegistry>>,
    store: Rc<RefCell<ManagerStore>>,
    shared: Option<Arc<ManagerShared>>,
    server_thread: Option<Value>,
    has_process: bool,
    started: bool,
    shutdown: bool,
    /// Tracked SharedMemory objects for `SharedMemoryManager`.
    shms: Vec<Value>,
}

struct ServerRunnerState {
    shared: Arc<ManagerShared>,
    store: Rc<RefCell<ManagerStore>>,
    registry: Rc<RefCell<ManagerRegistry>>,
}

struct ConnHandlerState {
    stream: Mutex<Option<TcpStream>>,
    token: Vec<u8>,
    store: Rc<RefCell<ManagerStore>>,
    registry: Rc<RefCell<ManagerRegistry>>,
    stop: Arc<ManagerShared>,
}

struct TokenState {
    typeid: String,
    address: Value,
    id: String,
}

struct ProxyState {
    typeid: String,
    address: String,
    id: String,
    authkey: Vec<u8>,
}

struct ValueBoxState {
    typecode: Value,
    value: Value,
}

fn write_rpc_frame(stream: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    let hdr = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "RPC frame is too large"))?
        .to_be_bytes();
    stream.write_all(&hdr)?;
    if !data.is_empty() {
        stream.write_all(data)?;
    }
    stream.flush()
}

fn read_rpc_frame(
    stream: &mut TcpStream,
    stop: Option<&AtomicBool>,
    gil_shutting_down: impl Fn() -> bool,
) -> io::Result<Option<Vec<u8>>> {
    let _ = stream.set_read_timeout(Some(SHUTDOWN_POLL_SLICE));
    let mut hdr = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        if stop.is_some_and(|s| s.load(Ordering::Acquire)) || gil_shutting_down() {
            return Ok(None);
        }
        match stream.read(&mut hdr[got..]) {
            Ok(0) => return Ok(None),
            Ok(n) => got += n,
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    let mut read_n = 0usize;
    while read_n < len {
        if stop.is_some_and(|s| s.load(Ordering::Acquire)) || gil_shutting_down() {
            return Ok(None);
        }
        match stream.read(&mut buf[read_n..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated RPC frame",
                ));
            }
            Ok(n) => read_n += n,
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(Some(buf))
}

thread_local! {
    /// Per-OS-thread persistent RPC connections to manager servers, keyed by
    /// `(addr, authkey)`. Keeping one connection per client thread ensures
    /// thread-owned server primitives (`RLock`, `Condition`) run every call
    /// from the same client thread on the same server handler thread, matching
    /// CPython's `BaseProxy._tls.connection`.
    static CLIENT_RPC_CONNS: RefCell<HashMap<(String, Vec<u8>), TcpStream>> =
        RefCell::new(HashMap::new());
}

fn read_rpc_op_byte(
    stream: &mut TcpStream,
    stop: Option<&AtomicBool>,
    gil_shutting_down: impl Fn() -> bool,
) -> io::Result<Option<u8>> {
    let _ = stream.set_read_timeout(Some(SHUTDOWN_POLL_SLICE));
    let mut op = [0u8; 1];
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Acquire)) || gil_shutting_down() {
            return Ok(None);
        }
        match stream.read(&mut op) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(op[0])),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}

fn client_rpc_call(
    interp: &mut Interpreter,
    addr: &str,
    authkey: &[u8],
    op: u8,
    req_val: Value,
) -> Result<Value> {
    let req_bytes = pickle_dumps(interp, req_val)?;
    let addr_owned = addr.to_string();
    let key_owned = authkey.to_vec();
    let cache_key = (addr_owned.clone(), key_owned.clone());
    let cached_stream = CLIENT_RPC_CONNS.with(|c| c.borrow_mut().remove(&cache_key));
    let gil = Arc::clone(&interp.cold.gil_state);

    let should_abort = || gil.is_shutting_down() && current_thread_is_daemon_worker();
    let cached_reply = interp.release_gil_during(|| {
        if let Some(mut stream) = cached_stream
            && stream.write_all(&[op]).is_ok()
            && write_rpc_frame(&mut stream, &req_bytes).is_ok()
            && let Ok(Some(reply)) = read_rpc_frame(&mut stream, None, should_abort)
        {
            return Some((stream, reply));
        }
        None
    });
    let io_err = |e: io::Error| PyError::from_io_error(&e, None);
    let (ret_stream, reply_opt) = match cached_reply {
        Some((stream, reply)) => (Some(stream), Some(reply)),
        None => {
            let mut stream = interp
                .release_gil_during(|| TcpStream::connect(&addr_owned))
                .map_err(io_err)?;
            let _ = stream.set_nodelay(true);
            // Mutual HMAC challenge on a fresh connection: the key never crosses the wire.
            let conn = ConnectionCore::from_stream(stream.try_clone().map_err(io_err)?, true, true)
                .map_err(io_err)?;
            answer_challenge_core(interp, &conn, authkey)?;
            deliver_challenge_core(interp, &conn, authkey)?;
            let reply = interp
                .release_gil_during(|| {
                    stream.write_all(&[op])?;
                    write_rpc_frame(&mut stream, &req_bytes)?;
                    read_rpc_frame(&mut stream, None, should_abort)
                })
                .map_err(io_err)?;
            (reply.is_some().then_some(stream), reply)
        }
    };
    if let Some(s) = ret_stream {
        CLIENT_RPC_CONNS.with(|c| {
            c.borrow_mut().insert(cache_key, s);
        });
    }
    let Some(reply_bytes) = reply_opt else {
        return Err(PyError::named("EOFError", "manager connection closed"));
    };

    let reply_val = pickle_loads(interp, &reply_bytes)?;
    let ValueKind::Tuple(items) = reply_val.kind() else {
        return Err(PyError::named("RuntimeError", "invalid manager reply"));
    };
    if items.len() != 2 {
        return Err(PyError::named(
            "RuntimeError",
            "invalid manager reply tuple",
        ));
    }
    let ok = interp.truthy_value(&items[0])?;
    if ok {
        Ok(items[1].clone())
    } else {
        let exc = items[1].clone();
        let is_inst = matches!(exc.kind(), ValueKind::PyInstance(_));
        if is_inst {
            Err(PyError::raised(exc))
        } else {
            Err(PyError::named(
                "RemoteError",
                exc.as_str().unwrap_or("remote error").to_string(),
            ))
        }
    }
}

fn proxy_callmethod(
    interp: &mut Interpreter,
    proxy_val: &Value,
    method: &str,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let (addr, id, authkey) = with_native_state::<ProxyState, _>(proxy_val, "BaseProxy", |st| {
        Ok((st.address.clone(), st.id.clone(), st.authkey.clone()))
    })?;
    let kw_dict = Value::dict(PyDict::default());
    for (k, v) in kwargs {
        kw_dict.dict_insert(PyKey::str_from(k), v.clone())?;
    }
    let req = Value::tuple(vec![
        Value::string(&id),
        Value::string(method),
        Value::tuple(args.to_vec()),
        kw_dict,
    ]);
    client_rpc_call(interp, &addr, &authkey, RPC_OP_CALL, req)
}

fn create_remote_object_on_server(
    interp: &mut Interpreter,
    store: &Rc<RefCell<ManagerStore>>,
    registry: &Rc<RefCell<ManagerRegistry>>,
    typeid: &str,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<String> {
    // Built-in SyncManager types or custom registered callables.
    let custom_factory = registry
        .borrow()
        .factories
        .get(typeid)
        .and_then(|e| e.callable.clone());

    let obj = if let Some(factory) = custom_factory {
        call_pos_kw(interp, factory, args, kwargs)?
    } else {
        match typeid {
            "dict" => {
                let d_cls = Value::builtin_function("dict");
                call_pos_kw(interp, d_cls, args, kwargs)?
            }
            "list" => {
                let l_cls = Value::builtin_function("list");
                call_pos_kw(interp, l_cls, args, kwargs)?
            }
            "Namespace" => {
                let m = interp.load_module("multiprocessing.managers")?;
                let cls = interp.get_attr(&m, "Namespace")?;
                call_pos_kw(interp, cls, args, kwargs)?
            }
            "Value" => {
                let m = interp.load_module("multiprocessing.managers")?;
                let cls = interp.get_attr(&m, "Value")?;
                call_pos_kw(interp, cls, args, kwargs)?
            }
            "Array" => {
                let m = interp.load_module("multiprocessing.managers")?;
                let func = interp.get_attr(&m, "Array")?;
                call_pos_kw(interp, func, args, kwargs)?
            }
            "Pool" => {
                let pool_mod = interp.load_module("multiprocessing.pool")?;
                let pool_cls = interp.get_attr(&pool_mod, "Pool")?;
                call_pos_kw(interp, pool_cls, args, kwargs)?
            }
            "Queue" | "JoinableQueue" => {
                let q_mod = interp.load_module("queue")?;
                let q_cls = interp.get_attr(&q_mod, "Queue")?;
                call_pos_kw(interp, q_cls, args, kwargs)?
            }
            "Lock" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "Lock")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "RLock" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "RLock")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "Semaphore" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "Semaphore")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "BoundedSemaphore" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "BoundedSemaphore")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "Event" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "Event")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "Condition" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "Condition")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            "Barrier" => {
                let th = interp.load_module("threading")?;
                let f = interp.get_attr(&th, "Barrier")?;
                call_pos_kw(interp, f, args, kwargs)?
            }
            other => {
                return Err(PyError::named(
                    "KeyError",
                    format!("unregistered manager typeid '{other}'"),
                ));
            }
        }
    };

    let mut st = store.borrow_mut();
    st.next_id += 1;
    let id = format!("obj_{}", st.next_id);
    st.objects.insert(id.clone(), (typeid.to_string(), obj));
    Ok(id)
}

fn default_proxy_cls_name_for_typeid(typeid: &str) -> &'static str {
    match typeid {
        "dict" => "DictProxy",
        "list" => "ListProxy",
        "Namespace" => "NamespaceProxy",
        "Value" => "ValueProxy",
        "Array" => "ArrayProxy",
        "Queue" | "JoinableQueue" => "QueueProxy",
        "Lock" | "RLock" | "Semaphore" | "BoundedSemaphore" => "AcquirerProxy",
        "Event" => "EventProxy",
        "Condition" => "ConditionProxy",
        "Barrier" => "BarrierProxy",
        "Pool" => "PoolProxy",
        "Iterator" => "IteratorProxy",
        _ => "BaseProxy",
    }
}

struct ServerDispatchCtx<'a> {
    store: &'a Rc<RefCell<ManagerStore>>,
    registry: &'a Rc<RefCell<ManagerRegistry>>,
    shared: &'a Arc<ManagerShared>,
}

fn dispatch_server_method(
    interp: &mut Interpreter,
    ctx: &ServerDispatchCtx<'_>,
    obj_id: &str,
    method: &str,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let store = ctx.store;
    let registry = ctx.registry;
    let shared = ctx.shared;
    let (typeid, target) = {
        let st = store.borrow();
        st.objects.get(obj_id).cloned()
    }
    .ok_or_else(|| PyError::named("KeyError", format!("unknown managed object '{obj_id}'")))?;

    let result = match method {
        "__getattribute__" => {
            let attr = args
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| PyError::named("TypeError", "attribute name must be str"))?;
            interp.get_attr(&target, attr)?
        }
        "__setattr__" => {
            let attr = args
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| PyError::named("TypeError", "attribute name must be str"))?;
            let val = args.get(1).cloned().unwrap_or_else(Value::none);
            interp.assign_attr(target, attr, val)?;
            Value::none()
        }
        "__delattr__" => {
            let attr = args
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| PyError::named("TypeError", "attribute name must be str"))?;
            interp.delete_attr(target, attr)?;
            Value::none()
        }
        "__repr__" => Value::string(&render_value_repr(interp, &target)?),
        "__str__" => call_pos(interp, Value::builtin_function("str"), &[target])?,
        "__len__" => call_pos(interp, Value::builtin_function("len"), &[target])?,
        "__contains__" => {
            let item = args.first().cloned().unwrap_or_else(Value::none);
            let b = py_contains(interp, target, item)?;
            Value::bool_(b)
        }
        "__getitem__" => {
            let key = args.first().cloned().unwrap_or_else(Value::none);
            py_getitem(interp, target, key)?
        }
        "__setitem__" => {
            let key = args.first().cloned().unwrap_or_else(Value::none);
            let val = args.get(1).cloned().unwrap_or_else(Value::none);
            py_setitem(interp, target, key, val)?;
            Value::none()
        }
        "__delitem__" => {
            let key = args.first().cloned().unwrap_or_else(Value::none);
            py_delitem(interp, target, key)?;
            Value::none()
        }
        "__eq__" => {
            let other = args.first().cloned().unwrap_or_else(Value::none);
            let eq = py_eq(interp, target, other)?;
            Value::bool_(eq)
        }
        "__next__" if args.is_empty() && kwargs.is_empty() => {
            call_pos(interp, Value::builtin_function("next"), &[target])?
        }
        "_iter_snapshot" => {
            let items = interp.collect_iterable(&target)?;
            Value::list(items)
        }
        "_dict_copy" => {
            if let Ok(copy_fn) = interp.get_attr(&target, "copy") {
                call_pos(interp, copy_fn, &[])?
            } else {
                target
            }
        }
        "_get_value_attr" => interp.get_attr(&target, "value")?,
        "_set_value_attr" => {
            let val = args.first().cloned().unwrap_or_else(Value::none);
            interp.assign_attr(target, "value", val)?;
            Value::none()
        }
        _ => {
            let meth = interp.get_attr(&target, method)?;
            call_pos_kw(interp, meth, args, kwargs)?
        }
    };

    // Wrap return values that correspond to server-side proxy objects
    // (e.g. PoolProxy.apply_async -> AsyncResult, PoolProxy.imap -> Iterator,
    // or custom method_to_typeid registrations).
    let ret_typeid: Option<String> = match (typeid.as_str(), method) {
        ("Pool", "apply_async" | "map_async" | "starmap_async") => Some("AsyncResult".to_string()),
        ("Pool", "imap" | "imap_unordered") => Some("Iterator".to_string()),
        _ => registry
            .borrow()
            .factories
            .get(&typeid)
            .and_then(|e| e.method_to_typeid.as_ref())
            .and_then(|m| m.get(method))
            .cloned(),
    };

    if let Some(rtid) = ret_typeid {
        let new_id = {
            let mut st = store.borrow_mut();
            st.next_id += 1;
            let id = format!("obj_{}", st.next_id);
            st.objects.insert(id.clone(), (rtid.clone(), result));
            id
        };
        let custom_cls = registry
            .borrow()
            .factories
            .get(&rtid)
            .and_then(|e| e.proxytype.clone());
        let proxy_cls_name = custom_cls
            .as_ref()
            .and_then(|v| match v.kind() {
                ValueKind::PyClass(rc) => Some(rc.borrow().name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| default_proxy_cls_name_for_typeid(&rtid).to_string());
        return make_proxy_instance(
            interp,
            &proxy_cls_name,
            rtid,
            shared.addr.clone(),
            new_id,
            shared.token.clone(),
        );
    }

    Ok(result)
}

fn encode_server_reply(interp: &mut Interpreter, res: Result<Value>) -> Vec<u8> {
    let tuple = match res {
        Ok(val) => Value::tuple(vec![Value::bool_(true), val]),
        Err(err) => {
            let exc_val = interp
                .materialize_pyerror(err)
                .unwrap_or_else(|e| Value::string(e.to_string()));
            Value::tuple(vec![Value::bool_(false), exc_val])
        }
    };
    match pickle_dumps(interp, tuple) {
        Ok(b) => b,
        Err(err) => {
            let fallback = Value::tuple(vec![Value::bool_(false), Value::string(err.to_string())]);
            pickle_dumps(interp, fallback).unwrap_or_default()
        }
    }
}

fn make_proxy_instance(
    interp: &mut Interpreter,
    proxy_cls_name: &str,
    typeid: String,
    address: String,
    id: String,
    authkey: Vec<u8>,
) -> Result<Value> {
    let m = interp.load_module("multiprocessing.managers")?;
    let cls = interp.get_attr(&m, proxy_cls_name)?;
    let ValueKind::PyClass(cls_rc) = cls.kind() else {
        return Err(PyError::named("TypeError", "invalid proxy class"));
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(
        &inst,
        ProxyState {
            typeid,
            address,
            id,
            authkey,
        },
    )?;
    Ok(inst)
}

fn manager_create_proxy(
    interp: &mut Interpreter,
    mgr_val: &Value,
    typeid: &str,
    proxy_cls_name: &str,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let (addr, authkey, started) =
        with_native_state::<ManagerState, _>(mgr_val, "BaseManager", |st| {
            let addr = st
                .shared
                .as_ref()
                .map(|s| s.addr.clone())
                .or_else(|| st.address_hint.clone())
                .unwrap_or_default();
            Ok((addr, st.authkey.clone(), st.started))
        })?;
    if !started || addr.is_empty() {
        return Err(PyError::named(
            "AssertionError",
            "manager has not been started",
        ));
    }
    let kw_dict = indexmap_to_pydict(kwargs)?;
    let req = Value::tuple(vec![
        Value::string(typeid),
        Value::tuple(args.to_vec()),
        kw_dict,
    ]);
    let id_val = client_rpc_call(interp, &addr, &authkey, RPC_OP_CREATE, req)?;
    let id = id_val
        .as_str()
        .ok_or_else(|| PyError::named("RuntimeError", "manager did not return object id"))?
        .to_string();
    make_proxy_instance(
        interp,
        proxy_cls_name,
        typeid.to_string(),
        addr,
        id,
        authkey,
    )
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ctx_mod = interp.load_module("multiprocessing.context")?;
    let proc_err = interp.get_attr(&ctx_mod, "ProcessError")?;
    let conn_mod = interp.load_module("multiprocessing.connection")?;
    let listener = interp.get_attr(&conn_mod, "Listener")?;
    let client = interp.get_attr(&conn_mod, "Client")?;
    let xml_listener = interp.get_attr(&conn_mod, "XmlListener")?;
    let xml_client = interp.get_attr(&conn_mod, "XmlClient")?;

    let lc_dict = Value::dict(PyDict::default());
    lc_dict.dict_insert(
        PyKey::str_from("pickle"),
        Value::tuple(vec![listener, client]),
    )?;
    lc_dict.dict_insert(
        PyKey::str_from("xmlrpclib"),
        Value::tuple(vec![xml_listener, xml_client]),
    )?;

    let (
        server_cls,
        shm_server_cls,
        base_mgr_cls,
        sync_mgr_cls,
        shm_mgr_cls,
        vp,
        list_proxy,
        base_pool_proxy,
        dict_proxy,
        val_cls,
        arr_fn,
        ns_cls,
        event_p,
        acq_p,
        cond_p,
        bar_p,
        pool_p,
        val_p,
        arr_p,
        ns_p,
        iter_p,
    ) = {
        let m = module.borrow();
        (
            m.get_attr_value("Server"),
            m.get_attr_value("SharedMemoryServer"),
            m.get_attr_value("BaseManager"),
            m.get_attr_value("SyncManager"),
            m.get_attr_value("SharedMemoryManager"),
            m.get_attr_value("ValueProxy"),
            m.get_attr_value("ListProxy"),
            m.get_attr_value("BasePoolProxy"),
            m.get_attr_value("DictProxy"),
            m.get_attr_value("Value"),
            m.get_attr_value("Array"),
            m.get_attr_value("Namespace"),
            m.get_attr_value("EventProxy"),
            m.get_attr_value("AcquirerProxy"),
            m.get_attr_value("ConditionProxy"),
            m.get_attr_value("BarrierProxy"),
            m.get_attr_value("PoolProxy"),
            m.get_attr_value("ValueProxy"),
            m.get_attr_value("ArrayProxy"),
            m.get_attr_value("NamespaceProxy"),
            m.get_attr_value("IteratorProxy"),
        )
    };

    {
        let mut m = module.borrow_mut();
        m.insert_attr("ProcessError".to_string(), proc_err);
        m.insert_attr("listener_client".to_string(), lc_dict);
        if let Some(ref lp) = list_proxy {
            m.insert_attr("BaseListProxy".to_string(), lp.clone());
        }
    }

    if let Some(vp) = vp
        && let ValueKind::PyClass(vp_rc) = vp.kind()
    {
        crate::interpreter::install_classmethod_generic_alias(vp_rc);
    }

    if let Some(ref srv) = server_cls
        && let ValueKind::PyClass(srv_rc) = srv.kind()
    {
        let fb = Value::dict(PyDict::default());
        for (k, attr) in [
            ("__str__", "fallback_str"),
            ("__repr__", "fallback_repr"),
            ("#GETVALUE", "fallback_getvalue"),
        ] {
            if let Some(f) = srv_rc.borrow().attrs.get(attr).cloned() {
                let _ = fb.dict_insert(PyKey::str_from(k), f);
            }
        }
        srv_rc
            .borrow_mut()
            .attrs
            .insert("fallback_mapping".to_string(), fb);
    }

    if let Some(ref dp) = dict_proxy
        && let ValueKind::PyClass(dp_rc) = dp.kind()
    {
        let m2t = Value::dict(PyDict::default());
        let _ = m2t.dict_insert(PyKey::str_from("__iter__"), Value::string("Iterator"));
        dp_rc
            .borrow_mut()
            .attrs
            .insert("_method_to_typeid_".to_string(), m2t);
    }

    if let Some(ref bpp) = base_pool_proxy
        && let ValueKind::PyClass(bpp_rc) = bpp.kind()
    {
        let m2t = Value::dict(PyDict::default());
        for (meth, tid) in [
            ("apply_async", "AsyncResult"),
            ("map_async", "AsyncResult"),
            ("starmap_async", "AsyncResult"),
            ("imap", "Iterator"),
            ("imap_unordered", "Iterator"),
        ] {
            let _ = m2t.dict_insert(PyKey::str_from(meth), Value::string(tid));
        }
        bpp_rc
            .borrow_mut()
            .attrs
            .insert("_method_to_typeid_".to_string(), m2t);
    }

    if let Some(ref bm) = base_mgr_cls
        && let ValueKind::PyClass(bm_rc) = bm.kind()
    {
        let mut bm_mut = bm_rc.borrow_mut();
        if let Some(ref srv) = server_cls {
            bm_mut.attrs.insert("_Server".to_string(), srv.clone());
        }
        bm_mut
            .attrs
            .insert("_registry".to_string(), Value::dict(PyDict::default()));
    }

    if let Some(ref smm) = shm_mgr_cls
        && let ValueKind::PyClass(smm_rc) = smm.kind()
        && let Some(ref shmsrv) = shm_server_cls
    {
        smm_rc
            .borrow_mut()
            .attrs
            .insert("_Server".to_string(), shmsrv.clone());
    }

    if let Some(ref sm) = sync_mgr_cls
        && let ValueKind::PyClass(sm_rc) = sm.kind()
    {
        let reg = Value::dict(PyDict::default());
        let q_mod = interp.load_module("queue").ok();
        let q_cls = q_mod
            .as_ref()
            .and_then(|m| interp.get_attr(m, "Queue").ok());
        let th_mod = interp.load_module("threading").ok();
        let pool_mod = interp.load_module("multiprocessing.pool").ok();
        let pool_cls = pool_mod
            .as_ref()
            .and_then(|m| interp.get_attr(m, "Pool").ok());
        let auto_proxy = module.borrow().get_attr_value("AutoProxy");

        let add_entry = |tid: &str, callable: Option<Value>, ptype: Option<Value>| {
            let c_val = callable.unwrap_or_else(Value::none);
            let p_val = ptype
                .or_else(|| auto_proxy.clone())
                .unwrap_or_else(Value::none);
            let _ = reg.dict_insert(
                PyKey::str_from(tid),
                Value::tuple(vec![c_val, Value::none(), Value::none(), p_val]),
            );
        };
        add_entry("Queue", q_cls.clone(), auto_proxy.clone());
        add_entry("JoinableQueue", q_cls, auto_proxy.clone());
        if let Some(ref th) = th_mod {
            add_entry("Event", interp.get_attr(th, "Event").ok(), event_p);
            add_entry("Lock", interp.get_attr(th, "Lock").ok(), acq_p.clone());
            add_entry("RLock", interp.get_attr(th, "RLock").ok(), acq_p.clone());
            add_entry(
                "Semaphore",
                interp.get_attr(th, "Semaphore").ok(),
                acq_p.clone(),
            );
            add_entry(
                "BoundedSemaphore",
                interp.get_attr(th, "BoundedSemaphore").ok(),
                acq_p,
            );
            add_entry("Condition", interp.get_attr(th, "Condition").ok(), cond_p);
            add_entry("Barrier", interp.get_attr(th, "Barrier").ok(), bar_p);
        }
        add_entry("Pool", pool_cls, pool_p);
        add_entry("list", Some(Value::builtin_function("list")), list_proxy);
        add_entry("dict", Some(Value::builtin_function("dict")), dict_proxy);
        add_entry("Value", val_cls, val_p);
        add_entry("Array", arr_fn, arr_p);
        add_entry("Namespace", ns_cls, ns_p);
        add_entry("Iterator", None, iter_p);
        add_entry("AsyncResult", None, auto_proxy.clone());
        sm_rc
            .borrow_mut()
            .attrs
            .insert("_registry".to_string(), reg);
    }

    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("multiprocessing"),
        "__all__" => Value::list(vec![
            Value::string("BaseManager"),
            Value::string("SyncManager"),
            Value::string("BaseProxy"),
            Value::string("Token"),
            Value::string("SharedMemoryManager"),
        ]),
        "HAS_SHMEM" => Value::bool_(true),
    }

    exception RemoteError;

    #[native_state(ValueBoxState)]
    class Value {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            typecode: PyValueRef<'_>,
            value: PyValueRef<'_>,
            #[default(true.into())] lock: crate::interpreter::builtin_args::PyBool,
        ) -> Result<Value> {
            let _ = lock;
            set_state(
                self_val.0,
                ValueBoxState {
                    typecode: typecode.0.clone(),
                    value: value.0.clone(),
                },
            )?;
            _interp.assign_attr(self_val.0.clone(), "_typecode", typecode.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "_value", value.0.clone())?;
            Ok(Value::none())
        }

        #[getter]
        fn value(#[state] st: &ValueBoxState) -> Result<Value> {
            Ok(st.value.clone())
        }

        #[setter("value")]
        fn set_value(
            #[positional_only] self_val: PyValueRef<'_>,
            v: PyValue,
        ) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.value = v.0.clone();
                Ok(())
            })?;
            let _ = _interp.assign_attr(self_val.0.clone(), "_value", v.0);
            Ok(Value::none())
        }

        fn get(#[state] st: &ValueBoxState) -> Result<Value> {
            Ok(st.value.clone())
        }

        fn set(
            #[positional_only] self_val: PyValueRef<'_>,
            v: PyValue,
        ) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.value = v.0.clone();
                Ok(())
            })?;
            let _ = _interp.assign_attr(self_val.0.clone(), "_value", v.0);
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (tc, v) = with_state(self_val.0, |st| Ok((st.typecode.clone(), st.value.clone())))?;
            let cls_name = match self_val.0.kind() {
                ValueKind::PyInstance(rc) => rc.borrow().class.borrow().name.clone(),
                _ => "Value".to_string(),
            };
            let tcr = render_value_repr(_interp, &tc)?;
            let vr = render_value_repr(_interp, &v)?;
            Ok(Value::string(format!("{cls_name}({tcr}, {vr})")))
        }
    }

    #[py_name = "Array"]
    fn array_fn(
        typecode: PyValueRef<'_>,
        sequence: PyValueRef<'_>,
        #[default(true.into())] lock: crate::interpreter::builtin_args::PyBool,
    ) -> Result<Value> {
        let _ = lock;
        let arr_mod = _interp.load_module("array")?;
        let arr_cls = _interp.get_attr(&arr_mod, "array")?;
        call_pos(_interp, arr_cls, &[typecode.0.clone(), sequence.0.clone()])
    }

    fn all_methods(#[positional_only] obj: PyValueRef<'_>) -> Result<Value> {
        let dir_val = call_pos(
            _interp,
            Value::builtin_function("dir"),
            std::slice::from_ref(obj.0),
        )?;
        let names = _interp.collect_iterable(&dir_val)?;
        let callable_fn = Value::builtin_function("callable");
        let mut out = Vec::new();
        for name in names {
            if let Some(s) = name.as_str()
                && let Ok(attr) = _interp.get_attr(obj.0, s)
                && let Ok(is_c) = call_pos(_interp, callable_fn.clone(), &[attr])
                && _interp.truthy_value(&is_c).unwrap_or(false)
            {
                out.push(name);
            }
        }
        Ok(Value::list(out))
    }

    fn public_methods(#[positional_only] obj: PyValueRef<'_>) -> Result<Value> {
        let m = _interp.load_module("multiprocessing.managers")?;
        let all_fn = _interp.get_attr(&m, "all_methods")?;
        let all = call_pos(_interp, all_fn, std::slice::from_ref(obj.0))?;
        let names = _interp.collect_iterable(&all)?;
        let out: Vec<Value> = names
            .into_iter()
            .filter(|v| v.as_str().is_some_and(|s| !s.starts_with('_')))
            .collect();
        Ok(Value::list(out))
    }

    fn convert_to_error(
        #[positional_only] kind: PyStr<'_>,
        #[positional_only] result: PyValueRef<'_>,
    ) -> Result<Value> {
        let m = _interp.load_module("multiprocessing.managers")?;
        let remote_err = _interp.get_attr(&m, "RemoteError")?;
        match kind.0.as_ref() {
            "#ERROR" => Ok(result.0.clone()),
            "#TRACEBACK" | "#UNSERIALIZABLE" => {
                let Some(s) = result.0.as_str() else {
                    return Err(PyError::named(
                        "TypeError",
                        format!("Result for kind '{}' must be str", kind.0),
                    ));
                };
                if kind.0.as_ref() == "#UNSERIALIZABLE" {
                    call_pos(
                        _interp,
                        remote_err,
                        &[Value::string(format!("Unserializable message: {s}\n"))],
                    )
                } else {
                    call_pos(_interp, remote_err, &[Value::string(s)])
                }
            }
            other => {
                let ve_cls = Value::builtin_function("ValueError");
                call_pos(
                    _interp,
                    ve_cls,
                    &[Value::string(format!("Unrecognized message type {other:?}"))],
                )
            }
        }
    }

    fn dispatch(
        #[positional_only] c: PyValueRef<'_>,
        #[positional_only] id: PyValueRef<'_>,
        #[positional_only] methodname: PyValueRef<'_>,
        #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] kwds: OptValueRef<'_>,
    ) -> Result<Value> {
        let args_val = args
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::tuple(Vec::new()));
        let kwds_val = kwds
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::dict(PyDict::default()));
        let send_fn = _interp.get_attr(c.0, "send")?;
        call_pos(
            _interp,
            send_fn,
            &[Value::tuple(vec![
                id.0.clone(),
                methodname.0.clone(),
                args_val,
                kwds_val,
            ])],
        )?;
        let recv_fn = _interp.get_attr(c.0, "recv")?;
        let reply = call_pos(_interp, recv_fn, &[])?;
        let items = _interp.collect_iterable(&reply)?;
        if items.len() != 2 {
            return Err(PyError::named("ValueError", "invalid manager dispatch reply"));
        }
        if items[0].as_str() == Some("#RETURN") {
            return Ok(items[1].clone());
        }
        let m = _interp.load_module("multiprocessing.managers")?;
        let conv = _interp.get_attr(&m, "convert_to_error")?;
        let exc = call_pos(_interp, conv, &[items[0].clone(), items[1].clone()])?;
        Err(PyError::raised(exc))
    }

    #[slots("value")]
    class State {
        constants {
            "INITIAL" => Value::int(0),
            "STARTED" => Value::int(1),
            "SHUTDOWN" => Value::int(2),
        }
    }

    class Server {
        constants {
            "public" => Value::list(vec![
                Value::string("shutdown"),
                Value::string("create"),
                Value::string("accept_connection"),
                Value::string("get_methods"),
                Value::string("debug_info"),
                Value::string("number_of_objects"),
                Value::string("dummy"),
                Value::string("incref"),
                Value::string("decref"),
            ]),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            registry: PyValueRef<'_>,
            address: PyValueRef<'_>,
            authkey: PyValueRef<'_>,
            serializer: PyStr<'_>,
        ) -> Result<Value> {
            let auth_bytes = match authkey.0.kind() {
                ValueKind::Bytes(b) => b.as_slice().to_vec(),
                _ => {
                    if let Some(backing) = crate::interpreter::builtin_data_backing(authkey.0)
                        && let ValueKind::Bytes(b) = backing.kind()
                    {
                        b.as_slice().to_vec()
                    } else {
                        return Err(PyError::named(
                            "TypeError",
                            "Authkey must be bytes",
                        ));
                    }
                }
            };
            let proc_mod = _interp.load_module("multiprocessing.process")?;
            let auth_cls = _interp.get_attr(&proc_mod, "AuthenticationString")?;
            let auth_str = call_pos(_interp, auth_cls, &[Value::bytes(auth_bytes)])?;

            let mgr_mod = _interp.load_module("multiprocessing.managers")?;
            let lc = _interp.get_attr(&mgr_mod, "listener_client")?;
            let pair = py_getitem(_interp, lc, Value::string(serializer.0.as_ref()))?;
            let pair_items = _interp.collect_iterable(&pair)?;
            let listener_cls = pair_items
                .first()
                .cloned()
                .ok_or_else(|| PyError::named("KeyError", serializer.0.as_ref()))?;
            let listener = call_pos_kw(
                _interp,
                listener_cls,
                &[],
                &[
                    ("address".to_string(), address.0.clone()),
                    ("backlog".to_string(), Value::int(128)),
                ],
            )?;
            let bound_addr = _interp.get_attr(&listener, "address")?;

            let id_to_obj = Value::dict(PyDict::default());
            id_to_obj.dict_insert(
                PyKey::str_from("0"),
                Value::tuple(vec![Value::none(), Value::tuple(Vec::new())]),
            )?;
            let th_mod = _interp.load_module("threading")?;
            let lock_fn = _interp.get_attr(&th_mod, "Lock")?;
            let mutex = call_pos(_interp, lock_fn, &[])?;

            _interp.assign_attr(self_val.0.clone(), "registry", registry.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "authkey", auth_str)?;
            _interp.assign_attr(self_val.0.clone(), "listener", listener)?;
            _interp.assign_attr(self_val.0.clone(), "address", bound_addr)?;
            _interp.assign_attr(self_val.0.clone(), "id_to_obj", id_to_obj)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "id_to_refcount",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "id_to_local_proxy_obj",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(self_val.0.clone(), "mutex", mutex)?;
            Ok(Value::none())
        }

        fn serve_forever(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let th_mod = _interp.load_module("threading")?;
            let ev_cls = _interp.get_attr(&th_mod, "Event")?;
            let stop_event = call_pos(_interp, ev_cls, &[])?;
            _interp.assign_attr(self_val.0.clone(), "stop_event", stop_event.clone())?;

            let proc_mod = _interp.load_module("multiprocessing.process")?;
            let cur_fn = _interp.get_attr(&proc_mod, "current_process")?;
            if let Ok(cur) = call_pos(_interp, cur_fn, &[]) {
                let _ = _interp.assign_attr(cur, "_manager_server", self_val.0.clone());
            }

            let accepter_meth = _interp.get_attr(self_val.0, "accepter")?;
            let th_cls = _interp.get_attr(&th_mod, "Thread")?;
            let th = call_pos_kw(
                _interp,
                th_cls,
                &[],
                &[
                    ("target".to_string(), accepter_meth),
                    ("daemon".to_string(), Value::bool_(true)),
                ],
            )?;
            let start_fn = _interp.get_attr(&th, "start")?;
            call_pos(_interp, start_fn, &[])?;

            let is_set_fn = _interp.get_attr(&stop_event, "is_set")?;
            let wait_fn = _interp.get_attr(&stop_event, "wait")?;
            loop {
                let done = call_pos(_interp, is_set_fn.clone(), &[])?;
                if _interp.truthy_value(&done)? {
                    break;
                }
                let _ = call_pos(_interp, wait_fn.clone(), &[Value::float(0.1)]);
            }
            if let Ok(listener) = _interp.get_attr(self_val.0, "listener")
                && let Ok(close_fn) = _interp.get_attr(&listener, "close")
            {
                let _ = call_pos(_interp, close_fn, &[]);
            }
            let sys_mod = _interp.load_module("sys")?;
            let exit_fn = _interp.get_attr(&sys_mod, "exit")?;
            call_pos(_interp, exit_fn, &[Value::int(0)])
        }

        fn accepter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let listener = _interp.get_attr(self_val.0, "listener")?;
            let accept_fn = _interp.get_attr(&listener, "accept")?;
            let handle_fn = _interp.get_attr(self_val.0, "handle_request")?;
            let th_mod = _interp.load_module("threading")?;
            let th_cls = _interp.get_attr(&th_mod, "Thread")?;
            loop {
                if let Ok(ev) = _interp.get_attr(self_val.0, "stop_event")
                    && let Ok(is_set) = _interp.get_attr(&ev, "is_set")
                    && let Ok(v) = call_pos(_interp, is_set, &[])
                    && _interp.truthy_value(&v).unwrap_or(false)
                {
                    break;
                }
                match call_pos(_interp, accept_fn.clone(), &[]) {
                    Ok(c) => {
                        let th = call_pos_kw(
                            _interp,
                            th_cls.clone(),
                            &[],
                            &[
                                ("target".to_string(), handle_fn.clone()),
                                ("args".to_string(), Value::tuple(vec![c])),
                                ("daemon".to_string(), Value::bool_(true)),
                            ],
                        )?;
                        let start_fn = _interp.get_attr(&th, "start")?;
                        let _ = call_pos(_interp, start_fn, &[]);
                    }
                    Err(_) => {
                        if let Ok(ev) = _interp.get_attr(self_val.0, "stop_event")
                            && let Ok(is_set) = _interp.get_attr(&ev, "is_set")
                            && let Ok(v) = call_pos(_interp, is_set, &[])
                            && _interp.truthy_value(&v).unwrap_or(false)
                        {
                            break;
                        }
                        break;
                    }
                }
            }
            Ok(Value::none())
        }

        fn _handle_request(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] c: PyValueRef<'_>,
        ) -> Result<Value> {
            let conn_mod = _interp.load_module("multiprocessing.connection")?;
            let deliver = _interp.get_attr(&conn_mod, "deliver_challenge")?;
            let answer = _interp.get_attr(&conn_mod, "answer_challenge")?;
            let authkey = _interp.get_attr(self_val.0, "authkey")?;

            let msg = match (|| -> Result<Value> {
                call_pos(_interp, deliver, &[c.0.clone(), authkey.clone()])?;
                call_pos(_interp, answer, &[c.0.clone(), authkey])?;
                let recv_fn = _interp.get_attr(c.0, "recv")?;
                let req = call_pos(_interp, recv_fn, &[])?;
                let items = _interp.collect_iterable(&req)?;
                if items.len() != 4 {
                    return Err(PyError::named("ValueError", "malformed server request"));
                }
                let funcname = items[1]
                    .as_str()
                    .ok_or_else(|| PyError::named("TypeError", "funcname must be str"))?;
                let public = _interp.get_attr(self_val.0, "public")?;
                if !py_contains(_interp, public, Value::string(funcname))? {
                    return Err(PyError::named(
                        "AssertionError",
                        format!("{funcname:?} unrecognized"),
                    ));
                }
                let func = _interp.get_attr(self_val.0, funcname)?;
                let mut call_args = vec![c.0.clone()];
                call_args.extend(_interp.collect_iterable(&items[2])?);
                let mut kw = Vec::new();
                if let Some(d) = items[3].as_dict() {
                    for (k, v) in d.iter() {
                        if let PyKey::Str(s) = k {
                            kw.push((s.to_string(), v.clone()));
                        }
                    }
                }
                let res = call_pos_kw(_interp, func, &call_args, &kw)?;
                Ok(Value::tuple(vec![Value::string("#RETURN"), res]))
            })() {
                Ok(m) => m,
                Err(e) => Value::tuple(vec![Value::string("#TRACEBACK"), Value::string(e.to_string())]),
            };

            if let Ok(send_fn) = _interp.get_attr(c.0, "send") {
                let _ = call_pos(_interp, send_fn, &[msg]);
            }
            Ok(Value::none())
        }

        fn handle_request(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] conn: PyValueRef<'_>,
        ) -> Result<Value> {
            let hr = _interp.get_attr(self_val.0, "_handle_request")?;
            let _ = call_pos(_interp, hr, std::slice::from_ref(conn.0));
            if let Ok(close_fn) = _interp.get_attr(conn.0, "close") {
                let _ = call_pos(_interp, close_fn, &[]);
            }
            Ok(Value::none())
        }

        fn serve_client(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] conn: PyValueRef<'_>,
        ) -> Result<Value> {
            let recv_fn = _interp.get_attr(conn.0, "recv")?;
            let send_fn = _interp.get_attr(conn.0, "send")?;
            let id_to_obj = _interp.get_attr(self_val.0, "id_to_obj")?;
            loop {
                if let Ok(ev) = _interp.get_attr(self_val.0, "stop_event")
                    && let Ok(is_set) = _interp.get_attr(&ev, "is_set")
                    && let Ok(v) = call_pos(_interp, is_set, &[])
                    && _interp.truthy_value(&v).unwrap_or(false)
                {
                    break;
                }
                let req = match call_pos(_interp, recv_fn.clone(), &[]) {
                    Ok(r) => r,
                    Err(_) => break,
                };
                let items = match _interp.collect_iterable(&req) {
                    Ok(it) if it.len() == 4 => it,
                    _ => break,
                };
                let ident = items[0].clone();
                let methodname = items[1].as_str().unwrap_or("").to_string();
                let args = _interp.collect_iterable(&items[2]).unwrap_or_default();
                let mut kw = Vec::new();
                if let Some(d) = items[3].as_dict() {
                    for (k, v) in d.iter() {
                        if let PyKey::Str(s) = k {
                            kw.push((s.to_string(), v.clone()));
                        }
                    }
                }
                let msg = match py_getitem(_interp, id_to_obj.clone(), ident.clone()) {
                    Ok(entry) => {
                        let parts = _interp.collect_iterable(&entry).unwrap_or_default();
                        if parts.len() >= 2 {
                            let obj = &parts[0];
                            match _interp.get_attr(obj, &methodname) {
                                Ok(func) => match call_pos_kw(_interp, func, &args, &kw) {
                                    Ok(res) => Value::tuple(vec![Value::string("#RETURN"), res]),
                                    Err(err) => {
                                        let exc = _interp
                                            .materialize_pyerror(err)
                                            .unwrap_or_else(|e| Value::string(e.to_string()));
                                        Value::tuple(vec![Value::string("#ERROR"), exc])
                                    }
                                },
                                Err(_) => match methodname.as_str() {
                                    "#GETVALUE" => {
                                        Value::tuple(vec![Value::string("#RETURN"), obj.clone()])
                                    }
                                    "__str__" => {
                                        let s = call_pos(
                                            _interp,
                                            Value::builtin_function("str"),
                                            std::slice::from_ref(obj),
                                        )
                                        .unwrap_or_else(|_| Value::string(""));
                                        Value::tuple(vec![Value::string("#RETURN"), s])
                                    }
                                    "__repr__" => {
                                        let r = render_value_repr(_interp, obj)
                                            .unwrap_or_else(|_| String::new());
                                        Value::tuple(vec![
                                            Value::string("#RETURN"),
                                            Value::string(r),
                                        ])
                                    }
                                    _ => Value::tuple(vec![
                                        Value::string("#TRACEBACK"),
                                        Value::string(format!("AttributeError: {methodname}")),
                                    ]),
                                },
                            }
                        } else {
                            Value::tuple(vec![
                                Value::string("#TRACEBACK"),
                                Value::string("invalid object entry"),
                            ])
                        }
                    }
                    Err(e) => Value::tuple(vec![
                        Value::string("#TRACEBACK"),
                        Value::string(e.to_string()),
                    ]),
                };
                if call_pos(_interp, send_fn.clone(), &[msg]).is_err() {
                    break;
                }
            }
            Ok(Value::none())
        }

        fn fallback_getvalue(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[positional_only] _conn: PyValueRef<'_>,
            #[positional_only] _ident: PyValueRef<'_>,
            #[positional_only] obj: PyValueRef<'_>,
        ) -> Result<Value> {
            Ok(obj.0.clone())
        }

        fn fallback_str(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[positional_only] _conn: PyValueRef<'_>,
            #[positional_only] _ident: PyValueRef<'_>,
            #[positional_only] obj: PyValueRef<'_>,
        ) -> Result<Value> {
            call_pos(_interp, Value::builtin_function("str"), std::slice::from_ref(obj.0))
        }

        fn fallback_repr(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[positional_only] _conn: PyValueRef<'_>,
            #[positional_only] _ident: PyValueRef<'_>,
            #[positional_only] obj: PyValueRef<'_>,
        ) -> Result<Value> {
            Ok(Value::string(render_value_repr(_interp, obj.0)?))
        }

        fn dummy(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
        ) -> Result<Value> {
            Ok(Value::none())
        }

        fn debug_info(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
        ) -> Result<Value> {
            let refcounts = _interp.get_attr(self_val.0, "id_to_refcount")?;
            let id_to_obj = _interp.get_attr(self_val.0, "id_to_obj")?;
            let mut keys: Vec<String> = Vec::new();
            if let Some(d) = refcounts.as_dict() {
                for (k, _) in d.iter() {
                    if let PyKey::Str(s) = k
                        && s.as_str() != Some("0")
                    {
                        keys.push(s.to_string());
                    }
                }
            }
            keys.sort();
            let mut lines = Vec::new();
            for ident in keys {
                let rc = py_getitem(_interp, refcounts.clone(), Value::string(&ident))
                    .ok()
                    .and_then(|v| v.as_int())
                    .unwrap_or(0);
                let obj_str = py_getitem(_interp, id_to_obj.clone(), Value::string(&ident))
                    .ok()
                    .and_then(|e| _interp.collect_iterable(&e).ok())
                    .and_then(|v| v.into_iter().next())
                    .and_then(|o| call_pos(_interp, Value::builtin_function("str"), &[o]).ok())
                    .and_then(|s| s.as_str().map(|x| x.chars().take(75).collect::<String>()))
                    .unwrap_or_default();
                lines.push(format!("  {ident}:       refcount={rc}\n    {obj_str}"));
            }
            Ok(Value::string(lines.join("\n")))
        }

        fn number_of_objects(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
        ) -> Result<Value> {
            let refcounts = _interp.get_attr(self_val.0, "id_to_refcount")?;
            call_pos(_interp, Value::builtin_function("len"), &[refcounts])
        }

        fn shutdown(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] c: PyValueRef<'_>,
        ) -> Result<Value> {
            if let Ok(send_fn) = _interp.get_attr(c.0, "send") {
                let _ = call_pos(
                    _interp,
                    send_fn,
                    &[Value::tuple(vec![Value::string("#RETURN"), Value::none()])],
                );
            }
            if let Ok(ev) = _interp.get_attr(self_val.0, "stop_event")
                && let Ok(set_fn) = _interp.get_attr(&ev, "set")
            {
                let _ = call_pos(_interp, set_fn, &[]);
            }
            Ok(Value::none())
        }

        fn create(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] c: PyValueRef<'_>,
            #[positional_only] typeid: PyStr<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let reg = _interp.get_attr(self_val.0, "registry")?;
            let entry = py_getitem(_interp, reg, Value::string(typeid.0))?;
            let parts = _interp.collect_iterable(&entry)?;
            if parts.len() < 4 {
                return Err(PyError::named("ValueError", "invalid registry entry"));
            }
            let callable = &parts[0];
            let exposed_raw = &parts[1];
            let method_to_typeid = &parts[2];

            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            let obj = if callable.is_none() {
                if !kw.is_empty() || args.len() != 1 {
                    return Err(PyError::named(
                        "ValueError",
                        "Without callable, must have one non-keyword argument",
                    ));
                }
                args[0].clone()
            } else {
                call_pos_kw(_interp, callable.clone(), args, &kw)?
            };

            let mut exposed_list = if exposed_raw.is_none() {
                let mgr_mod = _interp.load_module("multiprocessing.managers")?;
                let pm = _interp.get_attr(&mgr_mod, "public_methods")?;
                let l = call_pos(_interp, pm, std::slice::from_ref(&obj))?;
                _interp.collect_iterable(&l)?
            } else {
                _interp.collect_iterable(exposed_raw)?
            };
            if !method_to_typeid.is_none() {
                let extra = _interp.collect_iterable(method_to_typeid)?;
                exposed_list.extend(extra);
            }

            let id_val = call_pos(_interp, Value::builtin_function("id"), std::slice::from_ref(&obj))?;
            let ident = format!("{:x}", id_val.as_int().unwrap_or(0));

            let exposed_tuple = Value::tuple(exposed_list.clone());
            let exposed_set = call_pos(
                _interp,
                Value::builtin_function("set"),
                &[Value::list(exposed_list)],
            )?;
            let id_to_obj = _interp.get_attr(self_val.0, "id_to_obj")?;
            id_to_obj.dict_insert(
                PyKey::str_from(&ident),
                Value::tuple(vec![obj, exposed_set, method_to_typeid.clone()]),
            )?;
            let refcounts = _interp.get_attr(self_val.0, "id_to_refcount")?;
            if !py_contains(_interp, refcounts.clone(), Value::string(&ident))? {
                refcounts.dict_insert(PyKey::str_from(&ident), Value::int(0))?;
            }
            let incref_fn = _interp.get_attr(self_val.0, "incref")?;
            call_pos(_interp, incref_fn, &[c.0.clone(), Value::string(&ident)])?;
            Ok(Value::tuple(vec![Value::string(&ident), exposed_tuple]))
        }

        fn get_methods(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
            #[positional_only] token: PyValueRef<'_>,
        ) -> Result<Value> {
            let tid = _interp.get_attr(token.0, "id")?;
            let id_to_obj = _interp.get_attr(self_val.0, "id_to_obj")?;
            let entry = py_getitem(_interp, id_to_obj, tid)?;
            let parts = _interp.collect_iterable(&entry)?;
            let methods = _interp.collect_iterable(&parts[1])?;
            Ok(Value::tuple(methods))
        }

        fn accept_connection(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] c: PyValueRef<'_>,
            #[positional_only] name: PyValueRef<'_>,
        ) -> Result<Value> {
            let th_mod = _interp.load_module("threading")?;
            let cur_fn = _interp.get_attr(&th_mod, "current_thread")?;
            if let Ok(cur) = call_pos(_interp, cur_fn, &[]) {
                let _ = _interp.assign_attr(cur, "name", name.0.clone());
            }
            let send_fn = _interp.get_attr(c.0, "send")?;
            call_pos(
                _interp,
                send_fn,
                &[Value::tuple(vec![Value::string("#RETURN"), Value::none()])],
            )?;
            let sc = _interp.get_attr(self_val.0, "serve_client")?;
            call_pos(_interp, sc, std::slice::from_ref(c.0))
        }

        fn incref(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
            #[positional_only] ident: PyValueRef<'_>,
        ) -> Result<Value> {
            let refcounts = _interp.get_attr(self_val.0, "id_to_refcount")?;
            let cur = py_getitem(_interp, refcounts.clone(), ident.0.clone())?
                .as_int()
                .unwrap_or(0);
            py_setitem(_interp, refcounts, ident.0.clone(), Value::int(cur + 1))?;
            Ok(Value::none())
        }

        fn decref(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
            #[positional_only] ident: PyValueRef<'_>,
        ) -> Result<Value> {
            let refcounts = _interp.get_attr(self_val.0, "id_to_refcount")?;
            let cur = py_getitem(_interp, refcounts.clone(), ident.0.clone())?
                .as_int()
                .unwrap_or(0);
            if cur <= 0 {
                return Err(PyError::named("AssertionError", "refcount must be >= 1"));
            }
            if cur == 1 {
                py_delitem(_interp, refcounts, ident.0.clone())?;
                let id_to_obj = _interp.get_attr(self_val.0, "id_to_obj")?;
                let _ = py_delitem(_interp, id_to_obj, ident.0.clone());
            } else {
                py_setitem(_interp, refcounts, ident.0.clone(), Value::int(cur - 1))?;
            }
            Ok(Value::none())
        }
    }

    class SharedMemoryServer : "Server" {
        constants {
            "public" => Value::list(vec![
                Value::string("shutdown"),
                Value::string("create"),
                Value::string("accept_connection"),
                Value::string("get_methods"),
                Value::string("debug_info"),
                Value::string("number_of_objects"),
                Value::string("dummy"),
                Value::string("incref"),
                Value::string("decref"),
                Value::string("track_segment"),
                Value::string("release_segment"),
                Value::string("list_segments"),
            ]),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let m = _interp.load_module("multiprocessing.managers")?;
            let srv_cls = _interp.get_attr(&m, "Server")?;
            let init_fn = _interp.get_attr(&srv_cls, "__init__")?;
            let mut full_args = vec![self_val.0.clone()];
            full_args.extend_from_slice(args);
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            call_pos_kw(_interp, init_fn, &full_args, &kw)?;
            _interp.assign_attr(self_val.0.clone(), "_segments", Value::list(Vec::new()))?;
            Ok(Value::none())
        }

        fn track_segment(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
            #[positional_only] segment_name: PyValueRef<'_>,
        ) -> Result<Value> {
            let segs = _interp.get_attr(self_val.0, "_segments")?;
            let append = _interp.get_attr(&segs, "append")?;
            call_pos(_interp, append, std::slice::from_ref(segment_name.0))
        }

        fn release_segment(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
            #[positional_only] segment_name: PyValueRef<'_>,
        ) -> Result<Value> {
            let segs = _interp.get_attr(self_val.0, "_segments")?;
            let remove = _interp.get_attr(&segs, "remove")?;
            call_pos(_interp, remove, std::slice::from_ref(segment_name.0))?;
            let sm = _interp.load_module("multiprocessing.shared_memory")?;
            let cls = _interp.get_attr(&sm, "SharedMemory")?;
            if let Ok(seg) = call_pos(_interp, cls, std::slice::from_ref(segment_name.0)) {
                if let Ok(close_fn) = _interp.get_attr(&seg, "close") {
                    let _ = call_pos(_interp, close_fn, &[]);
                }
                if let Ok(unlink_fn) = _interp.get_attr(&seg, "unlink") {
                    let _ = call_pos(_interp, unlink_fn, &[]);
                }
            }
            Ok(Value::none())
        }

        fn list_segments(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] _c: PyValueRef<'_>,
        ) -> Result<Value> {
            _interp.get_attr(self_val.0, "_segments")
        }
    }

    class Namespace {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            for (k, v) in kwds {
                _interp.assign_attr(self_val.0.clone(), &k, v)?;
            }
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut items: Vec<(String, Value)> = Vec::new();
            if let ValueKind::PyInstance(rc) = self_val.0.kind() {
                for (k, v) in rc.borrow().attrs.iter() {
                    if !k.starts_with('_') {
                        items.push((k.to_string(), v.clone()));
                    }
                }
            }
            items.sort_by(|a, b| a.0.cmp(&b.0));
            let mut parts = Vec::with_capacity(items.len());
            for (k, v) in items {
                parts.push(format!("{k}={}", render_value_repr(_interp, &v)?));
            }
            Ok(Value::string(format!("Namespace({})", parts.join(", "))))
        }
    }

    #[native_state(TokenState)]
    class Token {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            typeid: PyStr<'_>,
            address: PyValueRef<'_>,
            id: PyValueRef<'_>,
        ) -> Result<Value> {
            let id_s = id.0.as_str().unwrap_or("").to_string();
            set_state(
                self_val.0,
                TokenState {
                    typeid: typeid.0.to_string(),
                    address: address.0.clone(),
                    id: id_s,
                },
            )?;
            Ok(Value::none())
        }

        #[getter]
        fn typeid(#[state] st: &TokenState) -> Result<Value> {
            Ok(Value::string(&st.typeid))
        }

        #[getter]
        fn address(#[state] st: &TokenState) -> Result<Value> {
            Ok(st.address.clone())
        }

        #[setter("address")]
        fn set_address(#[state_mut] st: &mut TokenState, val: PyValue) -> Result<Value> {
            st.address = val.0;
            Ok(Value::none())
        }

        #[getter]
        fn id(#[state] st: &TokenState) -> Result<Value> {
            Ok(Value::string(&st.id))
        }

        fn __getstate__(#[state] st: &TokenState) -> Result<Value> {
            Ok(Value::tuple(vec![
                Value::string(&st.typeid),
                st.address.clone(),
                Value::string(&st.id),
            ]))
        }

        fn __setstate__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] state: PyValueRef<'_>,
        ) -> Result<Value> {
            let parts = _interp.collect_iterable(state.0)?;
            if parts.len() != 3 {
                return Err(PyError::named("ValueError", "invalid Token state"));
            }
            let typeid = parts[0].as_str().unwrap_or("").to_string();
            let address = parts[1].clone();
            let id = parts[2].as_str().unwrap_or("").to_string();
            set_state(self_val.0, TokenState { typeid, address, id })?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (tid, addr, id) = with_state(self_val.0, |st| {
                Ok((st.typeid.clone(), st.address.clone(), st.id.clone()))
            })?;
            let cls_name = match self_val.0.kind() {
                ValueKind::PyInstance(rc) => rc.borrow().class.borrow().name.clone(),
                _ => "Token".to_string(),
            };
            let ar = render_value_repr(_interp, &addr)?;
            Ok(Value::string(format!(
                "{cls_name}(typeid={tid:?}, address={ar}, id={id:?})"
            )))
        }
    }

    #[native_state(ConnHandlerState)]
    class _ManagerConnHandler {
        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (stream_opt, expected_token, store, registry, shared) =
                with_state(self_val.0, |st| {
                    let s = st
                        .stream
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    Ok((
                        s,
                        st.token.clone(),
                        Rc::clone(&st.store),
                        Rc::clone(&st.registry),
                        Arc::clone(&st.stop),
                    ))
                })?;
            let Some(mut stream) = stream_opt else {
                return Ok(Value::none());
            };
            let gil = Arc::clone(&_interp.cold.gil_state);

            // Mutual HMAC challenge; a failed handshake just drops the connection.
            let Ok(conn) = stream
                .try_clone()
                .and_then(|s| ConnectionCore::from_stream(s, true, true))
            else {
                return Ok(Value::none());
            };
            if deliver_challenge_core(_interp, &conn, &expected_token).is_err()
                || answer_challenge_core(_interp, &conn, &expected_token).is_err()
            {
                return Ok(Value::none());
            }

            // Serve persistent RPC requests on this connection until EOF or shutdown.
            loop {
                let req_read = _interp.release_gil_during(|| -> io::Result<Option<(u8, Vec<u8>)>> {
                    let should_abort =
                        || gil.is_shutting_down() && current_thread_is_daemon_worker();
                    let Some(op) =
                        read_rpc_op_byte(&mut stream, Some(&shared.stop), should_abort)?
                    else {
                        return Ok(None);
                    };
                    let Some(payload) =
                        read_rpc_frame(&mut stream, Some(&shared.stop), should_abort)?
                    else {
                        return Ok(None);
                    };
                    Ok(Some((op, payload)))
                });

                let Ok(Some((op, payload))) = req_read else {
                    break;
                };

                let result = (|| -> Result<Value> {
                    let req_val = pickle_loads(_interp, &payload)?;
                    let ValueKind::Tuple(items) = req_val.kind() else {
                        return Err(PyError::named("ValueError", "malformed manager request"));
                    };
                    match op {
                        RPC_OP_CREATE => {
                            if items.len() != 3 {
                                return Err(PyError::named(
                                    "ValueError",
                                    "malformed create request",
                                ));
                            }
                            let typeid = items[0]
                                .as_str()
                                .ok_or_else(|| PyError::named("TypeError", "typeid must be str"))?;
                            let args = _interp.collect_iterable(&items[1])?;
                            let mut kw = Vec::new();
                            if let Some(d) = items[2].as_dict() {
                                for (k, v) in d.iter() {
                                    if let PyKey::Str(s) = k {
                                        kw.push((s.to_string(), v.clone()));
                                    }
                                }
                            }
                            let id = create_remote_object_on_server(
                                _interp, &store, &registry, typeid, &args, &kw,
                            )?;
                            Ok(Value::string(&id))
                        }
                        RPC_OP_CALL => {
                            if items.len() != 4 {
                                return Err(PyError::named(
                                    "ValueError",
                                    "malformed call request",
                                ));
                            }
                            let obj_id = items[0]
                                .as_str()
                                .ok_or_else(|| PyError::named("TypeError", "obj_id must be str"))?;
                            let meth = items[1]
                                .as_str()
                                .ok_or_else(|| PyError::named("TypeError", "method must be str"))?;
                            let args = _interp.collect_iterable(&items[2])?;
                            let mut kw = Vec::new();
                            if let Some(d) = items[3].as_dict() {
                                for (k, v) in d.iter() {
                                    if let PyKey::Str(s) = k {
                                        kw.push((s.to_string(), v.clone()));
                                    }
                                }
                            }
                            let ctx = ServerDispatchCtx {
                                store: &store,
                                registry: &registry,
                                shared: &shared,
                            };
                            dispatch_server_method(_interp, &ctx, obj_id, meth, &args, &kw)
                        }
                        _ => Err(PyError::named("ValueError", "unknown RPC opcode")),
                    }
                })();

                let reply_bytes = encode_server_reply(_interp, result);
                let write_ok = _interp
                    .release_gil_during(|| write_rpc_frame(&mut stream, &reply_bytes))
                    .is_ok();
                if !write_ok {
                    break;
                }
            }
            Ok(Value::none())
        }
    }

    #[native_state(ServerRunnerState)]
    class _ManagerServerRunner {
        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (shared, store, registry) = with_state(self_val.0, |st| {
                Ok((
                    Arc::clone(&st.shared),
                    Rc::clone(&st.store),
                    Rc::clone(&st.registry),
                ))
            })?;
            let gil = Arc::clone(&_interp.cold.gil_state);

            loop {
                let incoming_stream: Option<TcpStream> = _interp.release_gil_during(|| {
                    loop {
                        if shared.stop.load(Ordering::Acquire) {
                            return None;
                        }
                        if gil.is_shutting_down() && current_thread_is_daemon_worker() {
                            return None;
                        }
                        let guard = shared
                            .listener
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let listener = (*guard).as_ref()?;
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                return Some(stream);
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                                drop(guard);
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(_) => return None,
                        }
                    }
                });

                let Some(stream) = incoming_stream else {
                    break;
                };

                // Spawn a daemon Python handler thread per RPC client so
                // blocking proxy operations (e.g. Queue.get, Lock.acquire)
                // never block concurrent clients.
                let mgr_mod = _interp.load_module("multiprocessing.managers")?;
                let handler_cls = _interp.get_attr(&mgr_mod, "_ManagerConnHandler")?;
                let handler = call_pos(_interp, handler_cls, &[])?;
                set_native_state(
                    &handler,
                    ConnHandlerState {
                        stream: Mutex::new(Some(stream)),
                        token: shared.token.clone(),
                        store: Rc::clone(&store),
                        registry: Rc::clone(&registry),
                        stop: Arc::clone(&shared),
                    },
                )?;
                let th_mod = _interp.load_module("threading")?;
                let th_cls = _interp.get_attr(&th_mod, "Thread")?;
                let th = _interp.call_function_expanded(
                    th_cls,
                    &[
                        ExpandedCallArg {
                            name: Some("target".to_string()),
                            value: handler,
                        },
                        ExpandedCallArg {
                            name: Some("daemon".to_string()),
                            value: Value::bool_(true),
                        },
                    ],
                )?;
                let start_fn = _interp.get_attr(&th, "start")?;
                let _ = call_pos(_interp, start_fn, &[]);
            }

            shared
                .accepted
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            Ok(Value::none())
        }
    }

    #[py_name = "RebuildProxy"]
    fn rebuild_proxy(
        #[positional_only] proxy_cls_name: PyStr<'_>,
        #[positional_only] typeid: PyStr<'_>,
        #[positional_only] address: PyStr<'_>,
        #[positional_only] id: PyStr<'_>,
        #[positional_only] authkey: PyBytesLike<'_>,
    ) -> Result<Value> {
        make_proxy_instance(
            _interp,
            &proxy_cls_name.0,
            typeid.0.to_string(),
            address.0.to_string(),
            id.0.to_string(),
            authkey.as_bytes().to_vec(),
        )
    }

    #[py_name = "AutoProxy"]
    fn auto_proxy(
        #[positional_only] token: PyValueRef<'_>,
        #[varargs] _args: &[Value],
        #[varkwargs] _kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        let (typeid, address, id) =
            with_native_state::<TokenState, _>(token.0, "Token", |st| {
                let addr_s = match st.address.kind() {
                    ValueKind::Str(s) => s.to_string(),
                    ValueKind::Tuple(t) if t.len() == 2 => {
                        let h = t[0].as_str().unwrap_or("127.0.0.1");
                        let p = t[1].as_int().unwrap_or(0);
                        format!("{h}:{p}")
                    }
                    _ => String::new(),
                };
                Ok((st.typeid.clone(), addr_s, st.id.clone()))
            })?;
        make_proxy_instance(
            _interp,
            "BaseProxy",
            typeid,
            address,
            id,
            current_authkey()?,
        )
    }

    #[py_name = "MakeProxyType"]
    fn make_proxy_type(
        #[positional_only] _name: PyStr<'_>,
        #[positional_only] _exposed: PyValueRef<'_>,
    ) -> Result<Value> {
        let m = _interp.load_module("multiprocessing.managers")?;
        _interp.get_attr(&m, "BaseProxy")
    }

    #[native_state(ProxyState)]
    class BaseProxy {
        fn _callmethod(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] methodname: PyStr<'_>,
            #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] kwds: OptValueRef<'_>,
        ) -> Result<Value> {
            let arg_vec = match args.as_value() {
                Some(v) if !v.is_none() => _interp.collect_iterable(v)?,
                _ => Vec::new(),
            };
            let mut kw_vec = Vec::new();
            if let Some(kv) = kwds.as_value()
                && let Some(d) = kv.as_dict()
            {
                for (k, v) in d.iter() {
                    if let PyKey::Str(s) = k {
                        kw_vec.push((s.to_string(), v.clone()));
                    }
                }
            }
            proxy_callmethod(_interp, self_val.0, &methodname.0, &arg_vec, &kw_vec)
        }

        fn _getvalue(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "_dict_copy", &[], &[])
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
        ) -> Result<Value> {
            let attr = name.0;
            if attr.starts_with("__") && attr.ends_with("__") {
                return Err(PyError::named("AttributeError", attr));
            }
            // Return a bound proxy method callable for arbitrary remote methods.
            let m = _interp.load_module("multiprocessing.managers")?;
            let mcls = _interp.get_attr(&m, "_BoundProxyMethod")?;
            call_pos(_interp, mcls, &[self_val.0.clone(), Value::string(attr)])
        }

        fn __reduce__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls_name = match self_val.0.kind() {
                ValueKind::PyInstance(rc) => rc.borrow().class.borrow().name.clone(),
                _ => "BaseProxy".to_string(),
            };
            let (typeid, address, id, authkey) = with_state(self_val.0, |st| {
                Ok((
                    st.typeid.clone(),
                    st.address.clone(),
                    st.id.clone(),
                    st.authkey.clone(),
                ))
            })?;
            let m = _interp.load_module("multiprocessing.managers")?;
            let rebuild = _interp.get_attr(&m, "RebuildProxy")?;
            Ok(Value::tuple(vec![
                rebuild,
                Value::tuple(vec![
                    Value::string(&cls_name),
                    Value::string(&typeid),
                    Value::string(&address),
                    Value::string(&id),
                    Value::bytes(authkey),
                ]),
            ]))
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__repr__", &[], &[])
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__str__", &[], &[])
        }

        fn __deepcopy__(
            #[positional_only] self_val: PyValueRef<'_>,
            _memo: PyValueRef<'_>,
        ) -> Result<Value> {
            let getvalue = _interp.get_attr(self_val.0, "_getvalue")?;
            call_pos(_interp, getvalue, &[])
        }
    }

    class _BoundProxyMethod {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] proxy: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_proxy", proxy.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "_name", Value::string(name.0))?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let proxy = _interp.get_attr(self_val.0, "_proxy")?;
            let name_val = _interp.get_attr(self_val.0, "_name")?;
            let method = name_val
                .as_str()
                .ok_or_else(|| PyError::named("TypeError", "invalid proxy method name"))?;
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, &proxy, method, args, &kw)
        }
    }

    #[native_state(ProxyState)]
    class DictProxy : "BaseProxy" {
        constants {
            "_exposed_" => Value::tuple(vec![
                Value::string("__contains__"),
                Value::string("__delitem__"),
                Value::string("__getitem__"),
                Value::string("__iter__"),
                Value::string("__len__"),
                Value::string("__setitem__"),
                Value::string("clear"),
                Value::string("copy"),
                Value::string("get"),
                Value::string("items"),
                Value::string("keys"),
                Value::string("pop"),
                Value::string("popitem"),
                Value::string("setdefault"),
                Value::string("update"),
                Value::string("values"),
            ]),
        }

        fn __len__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__len__", &[], &[])
        }

        fn __getitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getitem__", &[key.0], &[])
        }

        fn __setitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
            #[positional_only] val: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__setitem__", &[key.0, val.0], &[])
        }

        fn __delitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__delitem__", &[key.0], &[])
        }

        fn __contains__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__contains__", &[key.0], &[])
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let snap = proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])?;
            let items = _interp.collect_iterable(&snap)?;
            Ok(Value::generator(Box::new(NativeIterFrame::generator(items))))
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] other: PyValue,
        ) -> Result<Value> {
            let rhs = if with_native_state::<ProxyState, _>(&other.0, "BaseProxy", |_| Ok(())).is_ok() {
                proxy_callmethod(_interp, &other.0, "_dict_copy", &[], &[])?
            } else {
                other.0
            };
            proxy_callmethod(_interp, self_val.0, "__eq__", &[rhs], &[])
        }

        fn keys(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let snap = proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])?;
            Ok(snap)
        }

        fn values(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let copied = proxy_callmethod(_interp, self_val.0, "_dict_copy", &[], &[])?;
            let vfn = _interp.get_attr(&copied, "values")?;
            let vals = call_pos(_interp, vfn, &[])?;
            Ok(Value::list(_interp.collect_iterable(&vals)?))
        }

        fn items(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let copied = proxy_callmethod(_interp, self_val.0, "_dict_copy", &[], &[])?;
            let ifn = _interp.get_attr(&copied, "items")?;
            let its = call_pos(_interp, ifn, &[])?;
            Ok(Value::list(_interp.collect_iterable(&its)?))
        }

        fn copy(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "_dict_copy", &[], &[])
        }

        fn get(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "get", args, &[])
        }

        fn pop(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "pop", args, &[])
        }

        fn popitem(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "popitem", &[], &[])
        }

        fn setdefault(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "setdefault", args, &[])
        }

        fn update(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "update", args, &kw)
        }

        fn clear(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "clear", &[], &[])
        }
    }

    #[native_state(ProxyState)]
    class ListProxy : "BaseProxy" {
        fn __len__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__len__", &[], &[])
        }

        fn __getitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getitem__", &[key.0], &[])
        }

        fn __setitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
            #[positional_only] val: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__setitem__", &[key.0, val.0], &[])
        }

        fn __delitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__delitem__", &[key.0], &[])
        }

        fn __contains__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__contains__", &[item.0], &[])
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let snap = proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])?;
            let items = _interp.collect_iterable(&snap)?;
            Ok(Value::generator(Box::new(NativeIterFrame::generator(items))))
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] other: PyValue,
        ) -> Result<Value> {
            let rhs = if with_native_state::<ProxyState, _>(&other.0, "BaseProxy", |_| Ok(())).is_ok() {
                proxy_callmethod(_interp, &other.0, "_iter_snapshot", &[], &[])?
            } else {
                other.0
            };
            proxy_callmethod(_interp, self_val.0, "__eq__", &[rhs], &[])
        }

        fn __add__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] other: PyValue,
        ) -> Result<Value> {
            let snap = proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])?;
            let mut items = _interp.collect_iterable(&snap)?;
            items.extend(_interp.collect_iterable(&other.0)?);
            Ok(Value::list(items))
        }

        fn __iadd__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] other: PyValue,
        ) -> Result<Value> {
            let items = Value::list(_interp.collect_iterable(&other.0)?);
            proxy_callmethod(_interp, self_val.0, "extend", &[items], &[])?;
            Ok(self_val.0.clone())
        }

        fn append(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "append", &[item.0], &[])
        }

        fn extend(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] iterable: PyValue,
        ) -> Result<Value> {
            let items = Value::list(_interp.collect_iterable(&iterable.0)?);
            proxy_callmethod(_interp, self_val.0, "extend", &[items], &[])
        }

        fn insert(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] idx: PyValue,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "insert", &[idx.0, item.0], &[])
        }

        fn pop(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "pop", args, &[])
        }

        fn remove(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "remove", &[item.0], &[])
        }

        fn sort(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "sort", &[], &kw)
        }

        fn reverse(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "reverse", &[], &[])
        }

        fn count(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "count", &[item.0], &[])
        }

        fn index(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "index", args, &[])
        }

        fn clear(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "clear", &[], &[])
        }

        fn copy(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])
        }
    }

    #[native_state(ProxyState)]
    class NamespaceProxy : "BaseProxy" {
        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
        ) -> Result<Value> {
            let attr = name.0;
            if attr.starts_with('_') {
                return Err(PyError::named("AttributeError", attr));
            }
            proxy_callmethod(
                _interp,
                self_val.0,
                "__getattribute__",
                &[Value::string(attr)],
                &[],
            )
        }

        fn __setattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
            #[positional_only] val: PyValue,
        ) -> Result<Value> {
            let attr = name.0;
            if attr.starts_with('_') {
                if let ValueKind::PyInstance(rc) = self_val.0.kind() {
                    rc.borrow_mut().attrs.insert(&attr, val.0);
                }
                return Ok(Value::none());
            }
            proxy_callmethod(
                _interp,
                self_val.0,
                "__setattr__",
                &[Value::string(attr), val.0],
                &[],
            )
        }

        fn __delattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
        ) -> Result<Value> {
            proxy_callmethod(
                _interp,
                self_val.0,
                "__delattr__",
                &[Value::string(name.0)],
                &[],
            )
        }
    }

    #[native_state(ProxyState)]
    class ValueProxy : "BaseProxy" {
        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "_get_value_attr", &[], &[])
        }

        #[setter("value")]
        fn set_value(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "_set_value_attr", &[val.0], &[])
        }

        fn get(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "get", &[], &[])
        }

        fn set(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] val: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "set", &[val.0], &[])
        }
    }

    #[native_state(ProxyState)]
    class ArrayProxy : "BaseProxy" {
        fn __len__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__len__", &[], &[])
        }

        fn __getitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getitem__", &[key.0], &[])
        }

        fn __setitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] key: PyValue,
            #[positional_only] val: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__setitem__", &[key.0, val.0], &[])
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let snap = proxy_callmethod(_interp, self_val.0, "_iter_snapshot", &[], &[])?;
            let items = _interp.collect_iterable(&snap)?;
            Ok(Value::generator(Box::new(NativeIterFrame::generator(items))))
        }
    }

    #[native_state(ProxyState)]
    class AcquirerProxy : "BaseProxy" {
        fn acquire(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "acquire", args, &kw)
        }

        fn release(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "release", &[], &[])
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "acquire", &[], &[])
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "release", &[], &[])?;
            Ok(Value::none())
        }
    }

    #[native_state(ProxyState)]
    class EventProxy : "BaseProxy" {
        fn is_set(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "is_set", &[], &[])
        }

        fn set(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "set", &[], &[])
        }

        fn clear(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "clear", &[], &[])
        }

        fn wait(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "wait", args, &[])
        }
    }

    #[native_state(ProxyState)]
    class ConditionProxy : "AcquirerProxy" {
        constants {
            "_exposed_" => Value::tuple(vec![
                Value::string("acquire"),
                Value::string("release"),
                Value::string("wait"),
                Value::string("notify"),
                Value::string("notify_all"),
            ]),
        }

        fn wait(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "wait", args, &[])
        }

        fn notify(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "notify", args, &[])
        }

        fn notify_all(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "notify_all", &[], &[])
        }

        fn wait_for(
            #[positional_only] self_val: PyValueRef<'_>,
            predicate: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let mut result = call_pos(_interp, predicate.0.clone(), &[])?;
            if _interp.truthy_value(&result)? {
                return Ok(result);
            }
            let timeout_secs: Option<f64> = match timeout.as_value() {
                None => None,
                Some(v) if v.is_none() => None,
                Some(v) => {
                    if let Some(f) = v.as_float() {
                        Some(f)
                    } else if let Some(i) = v.as_int() {
                        Some(i as f64)
                    } else {
                        return Err(PyError::named(
                            "TypeError",
                            "timeout must be a number or None",
                        ));
                    }
                }
            };
            let start = Instant::now();
            while !_interp.truthy_value(&result)? {
                let wait_arg = if let Some(t) = timeout_secs {
                    let remaining = t - start.elapsed().as_secs_f64();
                    if remaining <= 0.0 {
                        break;
                    }
                    Value::float(remaining)
                } else {
                    Value::none()
                };
                let wait_fn = _interp.get_attr(self_val.0, "wait")?;
                call_pos(_interp, wait_fn, &[wait_arg])?;
                result = call_pos(_interp, predicate.0.clone(), &[])?;
            }
            Ok(result)
        }
    }

    #[native_state(ProxyState)]
    class IteratorProxy : "BaseProxy" {
        constants {
            "_exposed_" => Value::tuple(vec![
                Value::string("__next__"),
                Value::string("send"),
                Value::string("throw"),
                Value::string("close"),
            ]),
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __next__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__next__", args, &[])
        }

        fn send(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "send", args, &[])
        }

        fn throw(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "throw", args, &[])
        }

        fn close(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "close", args, &[])
        }
    }

    #[native_state(ProxyState)]
    class BasePoolProxy : "BaseProxy" {
        constants {
            "_exposed_" => Value::tuple(vec![
                Value::string("apply"),
                Value::string("apply_async"),
                Value::string("close"),
                Value::string("imap"),
                Value::string("imap_unordered"),
                Value::string("join"),
                Value::string("map"),
                Value::string("map_async"),
                Value::string("starmap"),
                Value::string("starmap_async"),
                Value::string("terminate"),
            ]),
        }

        fn apply(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "apply", args, &kw)
        }

        fn apply_async(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "apply_async", args, &kw)
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "close", &[], &[])
        }

        fn imap(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "imap", args, &kw)
        }

        fn imap_unordered(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "imap_unordered", args, &kw)
        }

        fn join(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "join", &[], &[])
        }

        fn map(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "map", args, &kw)
        }

        fn map_async(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "map_async", args, &kw)
        }

        fn starmap(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "starmap", args, &kw)
        }

        fn starmap_async(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "starmap_async", args, &kw)
        }

        fn terminate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "terminate", &[], &[])
        }
    }

    #[native_state(ProxyState)]
    class PoolProxy : "BasePoolProxy" {
        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            let term = _interp.get_attr(self_val.0, "terminate")?;
            let _ = call_pos(_interp, term, &[]);
            let j = _interp.get_attr(self_val.0, "join")?;
            let _ = call_pos(_interp, j, &[]);
            Ok(Value::none())
        }
    }

    #[native_state(ProxyState)]
    class BarrierProxy : "BaseProxy" {
        fn wait(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "wait", args, &[])
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "reset", &[], &[])
        }

        fn abort(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "abort", &[], &[])
        }

        #[getter]
        fn parties(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getattribute__", &[Value::string("parties")], &[])
        }

        #[getter]
        fn n_waiting(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getattribute__", &[Value::string("n_waiting")], &[])
        }

        #[getter]
        fn broken(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "__getattribute__", &[Value::string("broken")], &[])
        }
    }

    #[native_state(ProxyState)]
    class QueueProxy : "BaseProxy" {
        fn put(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "put", args, &kw)
        }

        fn put_nowait(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] item: PyValue,
        ) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "put_nowait", &[item.0], &[])
        }

        fn get(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwargs.into_iter().collect();
            proxy_callmethod(_interp, self_val.0, "get", args, &kw)
        }

        fn get_nowait(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "get_nowait", &[], &[])
        }

        fn qsize(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "qsize", &[], &[])
        }

        fn empty(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "empty", &[], &[])
        }

        fn full(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "full", &[], &[])
        }

        fn task_done(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "task_done", &[], &[])
        }

        fn join(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            proxy_callmethod(_interp, self_val.0, "join", &[], &[])
        }
    }

    #[native_state(ManagerState)]
    class BaseManager {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] address: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] authkey: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] serializer: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] ctx: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] shutdown_timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = (ctx, shutdown_timeout);
            let key = match authkey.as_value() {
                Some(v) if !v.is_none() => match v.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => {
                        if let Some(backing) = crate::interpreter::builtin_data_backing(v)
                            && let ValueKind::Bytes(b) = backing.kind()
                        {
                            b.as_slice().to_vec()
                        } else {
                            current_authkey()?
                        }
                    }
                },
                _ => current_authkey()?,
            };
            let ser = match serializer.as_value() {
                Some(v) if !v.is_none() => v
                    .as_str()
                    .ok_or_else(|| PyError::named("KeyError", "invalid serializer"))?
                    .to_string(),
                _ => "pickle".to_string(),
            };
            if ser != "pickle" && ser != "xmlrpclib" {
                return Err(PyError::named("KeyError", ser));
            }
            let raw_address = address.as_value().cloned();
            let addr_hint = match address.as_value() {
                Some(v) if !v.is_none() => match v.kind() {
                    ValueKind::Tuple(t) if t.len() == 2 => {
                        let h = t[0].as_str().unwrap_or("127.0.0.1");
                        let h = if h.is_empty() { "127.0.0.1" } else { h };
                        let p = t[1].as_int().unwrap_or(0);
                        Some(format!("{h}:{p}"))
                    }
                    ValueKind::Str(s) => Some(s.to_string()),
                    _ => None,
                },
                _ => None,
            };
            // Copy any class-level registered factories from `_cls_registry` dict if set.
            let mut factories = HashMap::new();
            if let Ok(reg_val) = _interp.get_attr(self_val.0, "_cls_registry")
                && let Some(d) = reg_val.as_dict()
            {
                for (k, v) in d.iter() {
                    if let PyKey::Str(s) = k
                        && let ValueKind::Tuple(parts) = v.kind()
                        && parts.len() >= 2
                    {
                        let callable = if parts[0].is_none() {
                            None
                        } else {
                            Some(parts[0].clone())
                        };
                        let proxytype = if parts[1].is_none() {
                            None
                        } else {
                            Some(parts[1].clone())
                        };
                        let mut m2t = None;
                        if let Some(mval) = parts.get(2)
                            && let Some(md) = mval.as_dict()
                        {
                            let mut map = HashMap::new();
                            for (mk, mv) in md.iter() {
                                if let (PyKey::Str(ms), Some(vs)) = (mk, mv.as_str()) {
                                    map.insert(ms.to_string(), vs.to_string());
                                }
                            }
                            if !map.is_empty() {
                                m2t = Some(map);
                            }
                        }
                        factories.insert(
                            s.to_string(),
                            RegistryEntry {
                                callable,
                                proxytype,
                                method_to_typeid: m2t,
                            },
                        );
                    }
                }
            }
            set_state(
                self_val.0,
                ManagerState {
                    authkey: key,
                    raw_address,
                    address_hint: addr_hint,
                    serializer: ser,
                    registry: Rc::new(RefCell::new(ManagerRegistry { factories })),
                    store: Rc::new(RefCell::new(ManagerStore {
                        next_id: 0,
                        objects: HashMap::new(),
                    })),
                    shared: None,
                    server_thread: None,
                    has_process: false,
                    started: false,
                    shutdown: false,
                    shms: Vec::new(),
                },
            )?;
            Ok(Value::none())
        }

        #[classmethod]
        fn register(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] typeid: PyStr<'_>,
            #[default(OptionalArg::Omitted)] callable: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] proxytype: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] exposed: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] method_to_typeid: OptValueRef<'_>,
            #[default(true.into())] create_method: crate::interpreter::builtin_args::PyBool,
        ) -> Result<Value> {
            let _ = create_method;
            let ValueKind::PyClass(cls_rc) = cls.0.kind() else {
                return Err(PyError::named("TypeError", "register expects a class"));
            };
            let reg_dict = {
                let existing = cls_rc.borrow().attrs.get("_cls_registry").cloned();
                match existing {
                    Some(d) => d,
                    None => {
                        let d = Value::dict(PyDict::default());
                        cls_rc
                            .borrow_mut()
                            .attrs
                            .insert("_cls_registry".to_string(), d.clone());
                        d
                    }
                }
            };
            let py_reg_dict = {
                let existing = cls_rc.borrow().attrs.get("_registry").cloned();
                match existing {
                    Some(d) => d,
                    None => {
                        let d = Value::dict(PyDict::default());
                        cls_rc
                            .borrow_mut()
                            .attrs
                            .insert("_registry".to_string(), d.clone());
                        d
                    }
                }
            };
            let f_val = callable
                .as_value()
                .cloned()
                .unwrap_or_else(Value::none);
            let p_val = proxytype
                .as_value()
                .cloned()
                .unwrap_or_else(Value::none);
            let exp_val = exposed.as_value().cloned().unwrap_or_else(Value::none);
            let m2t_val = method_to_typeid
                .as_value()
                .cloned()
                .unwrap_or_else(Value::none);
            reg_dict.dict_insert(
                PyKey::str_from(typeid.0.as_ref()),
                Value::tuple(vec![f_val.clone(), p_val.clone(), m2t_val.clone()]),
            )?;
            py_reg_dict.dict_insert(
                PyKey::str_from(typeid.0.as_ref()),
                Value::tuple(vec![f_val, exp_val, m2t_val, p_val]),
            )?;
            Ok(Value::none())
        }

        fn get_server(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (started, shutdown, raw_address, authkey, serializer) =
                with_state(self_val.0, |st| {
                    Ok((
                        st.started,
                        st.shutdown,
                        st.raw_address.clone(),
                        st.authkey.clone(),
                        st.serializer.clone(),
                    ))
                })?;
            if shutdown {
                return Err(raise_context_error(
                    _interp,
                    "ProcessError",
                    "Manager has shut down",
                ));
            }
            if started {
                return Err(raise_context_error(
                    _interp,
                    "ProcessError",
                    "Already started server",
                ));
            }
            let reg = _interp
                .get_attr(self_val.0, "_registry")
                .unwrap_or_else(|_| Value::dict(PyDict::default()));
            let mgr_mod = _interp.load_module("multiprocessing.managers")?;
            let server_cls = _interp.get_attr(&mgr_mod, "Server")?;
            let addr_val = raw_address.unwrap_or_else(Value::none);
            call_pos(
                _interp,
                server_cls,
                &[reg, addr_val, Value::bytes(authkey), Value::string(serializer)],
            )
        }

        fn join(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let (has_proc, th_opt) = with_state(self_val.0, |st| {
                Ok((st.has_process, st.server_thread.clone()))
            })?;
            if !has_proc {
                let cls_name = match self_val.0.kind() {
                    ValueKind::PyInstance(rc) => rc.borrow().class.borrow().name.clone(),
                    _ => "BaseManager".to_string(),
                };
                return Err(PyError::named(
                    "AttributeError",
                    format!("'{cls_name}' object has no attribute '_process'"),
                ));
            }
            if let Some(th) = th_opt {
                let join_fn = _interp.get_attr(&th, "join")?;
                match timeout.as_value() {
                    Some(t) => {
                        call_pos(_interp, join_fn, std::slice::from_ref(t))?;
                    }
                    None => {
                        call_pos(_interp, join_fn, &[])?;
                    }
                }
                let alive_fn = _interp.get_attr(&th, "is_alive")?;
                let alive = call_pos(_interp, alive_fn, &[])?;
                if !_interp.truthy_value(&alive)? {
                    with_state_mut(self_val.0, |st| {
                        st.server_thread = None;
                        Ok(())
                    })?;
                }
            }
            Ok(Value::none())
        }

        fn start(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] initializer: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] initargs: OptValueRef<'_>,
        ) -> Result<Value> {
            if let Some(init_fn) = initializer.as_value()
                && !init_fn.is_none()
            {
                let args = match initargs.as_value() {
                    Some(v) if !v.is_none() => _interp.collect_iterable(v)?,
                    _ => Vec::new(),
                };
                call_pos(_interp, init_fn.clone(), &args)?;
            }

            let (bind_addr, authkey, store, registry) = with_state(self_val.0, |st| {
                if st.started {
                    return Err(PyError::named("AssertionError", "manager already started"));
                }
                let a = st
                    .address_hint
                    .clone()
                    .unwrap_or_else(|| "127.0.0.1:0".to_string());
                Ok((
                    a,
                    st.authkey.clone(),
                    Rc::clone(&st.store),
                    Rc::clone(&st.registry),
                ))
            })?;

            let listener = TcpListener::bind(&bind_addr)
                .map_err(|e| PyError::from_io_error(&e, None))?;
            let _ = listener.set_nonblocking(true);
            let local_addr = listener
                .local_addr()
                .map_err(|e| PyError::from_io_error(&e, None))?
                .to_string();

            let shared = Arc::new(ManagerShared {
                addr: local_addr,
                token: authkey,
                stop: AtomicBool::new(false),
                listener: Mutex::new(Some(listener)),
                accepted: Mutex::new(Vec::new()),
            });

            let m = _interp.load_module("multiprocessing.managers")?;
            let runner_cls = _interp.get_attr(&m, "_ManagerServerRunner")?;
            let runner = call_pos(_interp, runner_cls, &[])?;
            set_native_state(
                &runner,
                ServerRunnerState {
                    shared: Arc::clone(&shared),
                    store,
                    registry,
                },
            )?;

            let th_mod = _interp.load_module("threading")?;
            let th_cls = _interp.get_attr(&th_mod, "Thread")?;
            let th = _interp.call_function_expanded(
                th_cls,
                &[
                    ExpandedCallArg {
                        name: Some("name".to_string()),
                        value: Value::string(format!("ManagerServer-{}", random_hex(3).map_err(os_error)?)),
                    },
                    ExpandedCallArg {
                        name: Some("target".to_string()),
                        value: runner,
                    },
                    ExpandedCallArg {
                        name: Some("daemon".to_string()),
                        value: Value::bool_(true),
                    },
                ],
            )?;
            let start_fn = _interp.get_attr(&th, "start")?;
            call_pos(_interp, start_fn, &[])?;

            with_state_mut(self_val.0, |st| {
                st.shared = Some(shared);
                st.server_thread = Some(th);
                st.has_process = true;
                st.started = true;
                st.shutdown = false;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn connect(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.started = true;
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn shutdown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (shared_opt, th_opt, shms, pools) = with_state_mut(self_val.0, |st| {
                st.shutdown = true;
                let s = st.shared.take();
                let t = st.server_thread.take();
                let sh = std::mem::take(&mut st.shms);
                let mut pool_objs = Vec::new();
                for (tid, obj) in st.store.borrow().objects.values() {
                    if tid == "Pool" {
                        pool_objs.push(obj.clone());
                    }
                }
                Ok((s, t, sh, pool_objs))
            })?;
            for pool_obj in pools {
                if let Ok(term_fn) = _interp.get_attr(&pool_obj, "terminate") {
                    let _ = call_pos(_interp, term_fn, &[]);
                }
                if let Ok(join_fn) = _interp.get_attr(&pool_obj, "join") {
                    let _ = call_pos(_interp, join_fn, &[]);
                }
            }
            for shm_val in shms {
                if let Ok(close_fn) = _interp.get_attr(&shm_val, "close") {
                    let _ = call_pos(_interp, close_fn, &[]);
                }
                if let Ok(unlink_fn) = _interp.get_attr(&shm_val, "unlink") {
                    let _ = call_pos(_interp, unlink_fn, &[]);
                }
            }
            if let Some(shared) = shared_opt {
                shared.stop.store(true, Ordering::Release);
                let _ = shared
                    .listener
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
            }
            if let Some(th) = th_opt {
                let join_fn = _interp.get_attr(&th, "join")?;
                let _ = call_pos(_interp, join_fn, &[Value::float(2.0)]);
            }
            Ok(Value::none())
        }

        #[getter]
        fn address(#[state] st: &ManagerState) -> Result<Value> {
            if let Some(ref s) = st.shared {
                if matches!(
                    st.raw_address.as_ref().map(|v| v.kind()),
                    Some(ValueKind::Tuple(_))
                ) && let Some((h, p_str)) = s.addr.rsplit_once(':')
                    && let Ok(port) = p_str.parse::<i64>()
                {
                    return Ok(Value::tuple(vec![Value::string(h), Value::int(port)]));
                }
                return Ok(Value::string(&s.addr));
            }
            if let Some(ref raw) = st.raw_address {
                return Ok(raw.clone());
            }
            Ok(st
                .address_hint
                .as_deref()
                .map(Value::string)
                .unwrap_or_else(Value::none))
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] name: PyStr<'_>,
        ) -> Result<Value> {
            let attr: &str = &name.0;
            let has_reg = with_state(self_val.0, |st| {
                Ok(st.registry.borrow().factories.contains_key(attr))
            })?;
            if has_reg {
                let m = _interp.load_module("multiprocessing.managers")?;
                let factory_cls = _interp.get_attr(&m, "_RegisteredFactory")?;
                return call_pos(_interp, factory_cls, &[self_val.0.clone(), Value::string(attr)]);
            }
            Err(PyError::named("AttributeError", attr))
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let already = with_state(self_val.0, |st| Ok(st.started))?;
            if !already {
                let start_fn = _interp.get_attr(self_val.0, "start")?;
                call_pos(_interp, start_fn, &[])?;
            }
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            let shut = _interp.get_attr(self_val.0, "shutdown")?;
            let _ = call_pos(_interp, shut, &[]);
            Ok(Value::none())
        }
    }

    class _RegisteredFactory {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] mgr: PyValueRef<'_>,
            #[positional_only] typeid: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_mgr", mgr.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "_typeid", Value::string(typeid.0))?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let mgr = _interp.get_attr(self_val.0, "_mgr")?;
            let tid = _interp.get_attr(self_val.0, "_typeid")?;
            let typeid = tid
                .as_str()
                .ok_or_else(|| PyError::named("TypeError", "typeid must be str"))?;
            let proxy_cls_name = with_native_state::<ManagerState, _>(&mgr, "BaseManager", |st| {
                let reg = st.registry.borrow();
                let cname = reg
                    .factories
                    .get(typeid)
                    .and_then(|e| e.proxytype.as_ref())
                    .and_then(|v| match v.kind() {
                        ValueKind::PyClass(rc) => Some(rc.borrow().name.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "BaseProxy".to_string());
                Ok(cname)
            })?;
            manager_create_proxy(_interp, &mgr, typeid, &proxy_cls_name, args, kwargs)
        }
    }

    #[native_state(ManagerState)]
    class SyncManager : "BaseManager" {
        fn dict(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "dict", "DictProxy", args, kwargs)
        }

        fn list(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "list", "ListProxy", args, kwargs)
        }

        #[py_name = "Namespace"]
        fn namespace(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(
                _interp,
                self_val.0,
                "Namespace",
                "NamespaceProxy",
                args,
                kwargs,
            )
        }

        #[py_name = "Value"]
        fn value(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Value", "ValueProxy", args, kwargs)
        }

        #[py_name = "Array"]
        fn array(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Array", "ArrayProxy", args, kwargs)
        }

        #[py_name = "Queue"]
        fn queue(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Queue", "QueueProxy", args, kwargs)
        }

        #[py_name = "JoinableQueue"]
        fn joinable_queue(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(
                _interp,
                self_val.0,
                "JoinableQueue",
                "QueueProxy",
                args,
                kwargs,
            )
        }

        #[py_name = "Lock"]
        fn lock(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Lock", "AcquirerProxy", args, kwargs)
        }

        #[py_name = "RLock"]
        fn rlock(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "RLock", "AcquirerProxy", args, kwargs)
        }

        #[py_name = "Semaphore"]
        fn semaphore(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(
                _interp,
                self_val.0,
                "Semaphore",
                "AcquirerProxy",
                args,
                kwargs,
            )
        }

        #[py_name = "BoundedSemaphore"]
        fn bounded_semaphore(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(
                _interp,
                self_val.0,
                "BoundedSemaphore",
                "AcquirerProxy",
                args,
                kwargs,
            )
        }

        #[py_name = "Event"]
        fn event(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Event", "EventProxy", args, kwargs)
        }

        #[py_name = "Condition"]
        fn condition(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(
                _interp,
                self_val.0,
                "Condition",
                "ConditionProxy",
                args,
                kwargs,
            )
        }

        #[py_name = "Barrier"]
        fn barrier(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Barrier", "BarrierProxy", args, kwargs)
        }

        #[py_name = "Pool"]
        fn pool(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            manager_create_proxy(_interp, self_val.0, "Pool", "PoolProxy", args, kwargs)
        }
    }

    #[native_state(ManagerState)]
    class SharedMemoryManager : "BaseManager" {
        fn get_server(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (started, shutdown, raw_address, authkey, serializer) =
                with_state(self_val.0, |st| {
                    Ok((
                        st.started,
                        st.shutdown,
                        st.raw_address.clone(),
                        st.authkey.clone(),
                        st.serializer.clone(),
                    ))
                })?;
            if shutdown {
                return Err(raise_context_error(
                    _interp,
                    "ProcessError",
                    "SharedMemoryManager has shut down",
                ));
            }
            if started {
                return Err(raise_context_error(
                    _interp,
                    "ProcessError",
                    "Already started SharedMemoryServer",
                ));
            }
            let reg = _interp
                .get_attr(self_val.0, "_registry")
                .unwrap_or_else(|_| Value::dict(PyDict::default()));
            let mgr_mod = _interp.load_module("multiprocessing.managers")?;
            let server_cls = _interp.get_attr(&mgr_mod, "SharedMemoryServer")?;
            let addr_val = raw_address.unwrap_or_else(Value::none);
            call_pos(
                _interp,
                server_cls,
                &[reg, addr_val, Value::bytes(authkey), Value::string(serializer)],
            )
        }

        #[py_name = "SharedMemory"]
        fn shared_memory(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] size: crate::interpreter::builtin_args::PyIndex,
        ) -> Result<Value> {
            let sz = size.expect_i64(FN_NAME, "size")?;
            let sm = _interp.load_module("multiprocessing.shared_memory")?;
            let cls = _interp.get_attr(&sm, "SharedMemory")?;
            let shm_obj = call_pos(_interp, cls, &[Value::none(), Value::bool_(true), Value::int(sz)])?;
            with_state_mut(self_val.0, |st| {
                st.shms.push(shm_obj.clone());
                Ok(())
            })?;
            Ok(shm_obj)
        }

        #[py_name = "ShareableList"]
        fn shareable_list(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] sequence: PyValueRef<'_>,
        ) -> Result<Value> {
            let sm = _interp.load_module("multiprocessing.shared_memory")?;
            let cls = _interp.get_attr(&sm, "ShareableList")?;
            let sl = call_pos(_interp, cls, std::slice::from_ref(sequence.0))?;
            let shm_obj = _interp.get_attr(&sl, "shm")?;
            with_state_mut(self_val.0, |st| {
                st.shms.push(shm_obj);
                Ok(())
            })?;
            Ok(sl)
        }
    }
}
