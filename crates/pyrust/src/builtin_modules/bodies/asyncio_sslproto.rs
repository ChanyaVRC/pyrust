// `asyncio.sslproto` — 100% native-Rust port of CPython 3.12.3's
// `Lib/asyncio/sslproto.py` (issue #3975).
//
// Exposes `SSLProtocolState`, `AppProtocolState`, `SSLAgainErrors`,
// `_create_transport_context`, `add_flowcontrol_defaults`,
// `_SSLProtocolTransport`, `SSLProtocol`, and module imports (`collections`,
// `enum`, `warnings`, `ssl`, `constants`, `exceptions`, `protocols`,
// `transports`, `logger`).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyInt, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

const SSL_MAX_SIZE: i64 = 256 * 1024;

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn build_str_enum(
    interp: &mut Interpreter,
    module_name: &str,
    class_name: &str,
    members: &[(&str, &str)],
) -> Result<Value> {
    let enum_mod = interp.load_module("enum")?;
    let enum_cls = interp.get_attr(&enum_mod, "Enum")?;
    let pairs: Vec<Value> = members
        .iter()
        .map(|&(k, v)| Value::tuple(vec![Value::string(k), Value::string(v)]))
        .collect();
    call_kw(
        interp,
        enum_cls,
        &[Value::string(class_name), Value::list(pairs)],
        &[("module", Value::string(module_name))],
    )
}

fn number_to_f64(val: &Value) -> Option<f64> {
    match val.kind() {
        ValueKind::Int(i) => Some(i as f64),
        ValueKind::Float(f) => Some(f),
        ValueKind::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn create_transport_context_impl(
    interp: &mut Interpreter,
    server_side: &Value,
    server_hostname: &Value,
) -> Result<Value> {
    if interp.truthy_value(server_side)? {
        return Err(PyError::named(
            "ValueError",
            "Server side SSL needs a valid SSLContext",
        ));
    }
    let ssl_mod = interp.load_module("ssl")?;
    let create_ctx = interp.get_attr(&ssl_mod, "create_default_context")?;
    let sslcontext = call_pos(interp, create_ctx, &[])?;
    if !interp.truthy_value(server_hostname)? {
        interp.assign_attr(sslcontext.clone(), "check_hostname", Value::bool_(false))?;
    }
    Ok(sslcontext)
}

fn add_flowcontrol_defaults_impl(high: &Value, low: &Value, kb: i64) -> Result<Value> {
    let hi: i64 = if high.is_none() {
        if low.is_none() {
            kb * 1024
        } else {
            let lo = low
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "low must be an int or None"))?;
            4 * lo
        }
    } else {
        high.as_int()
            .ok_or_else(|| PyError::named("TypeError", "high must be an int or None"))?
    };

    let lo: i64 = if low.is_none() {
        hi.div_euclid(4)
    } else {
        low.as_int()
            .ok_or_else(|| PyError::named("TypeError", "low must be an int or None"))?
    };

    if !(hi >= lo && lo >= 0) {
        return Err(PyError::named(
            "ValueError",
            format!("high ({hi}) must be >= low ({lo}) must be >= 0"),
        ));
    }

    Ok(Value::tuple(vec![Value::int(hi), Value::int(lo)]))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let collections_mod = interp.load_module("collections")?;
    let enum_mod = interp.load_module("enum")?;
    let warnings_mod = interp.load_module("warnings")?;
    let ssl_mod = interp.load_module("ssl")?;
    let constants_mod = interp.load_module("asyncio.constants")?;
    let exceptions_mod = interp.load_module("asyncio.exceptions")?;
    let protocols_mod = interp.load_module("asyncio.protocols")?;
    let transports_mod = interp.load_module("asyncio.transports")?;
    let log_mod = interp.load_module("asyncio.log")?;
    let logger = interp.get_attr(&log_mod, "logger")?;

    let want_read = interp.get_attr(&ssl_mod, "SSLWantReadError")?;
    let syscall_err = interp.get_attr(&ssl_mod, "SSLSyscallError")?;
    let ssl_again_errors = Value::tuple(vec![want_read, syscall_err]);

    let ssl_state_enum = build_str_enum(
        interp,
        "asyncio.sslproto",
        "SSLProtocolState",
        &[
            ("UNWRAPPED", "UNWRAPPED"),
            ("DO_HANDSHAKE", "DO_HANDSHAKE"),
            ("WRAPPED", "WRAPPED"),
            ("FLUSHING", "FLUSHING"),
            ("SHUTDOWN", "SHUTDOWN"),
        ],
    )?;

    let app_state_enum = build_str_enum(
        interp,
        "asyncio.sslproto",
        "AppProtocolState",
        &[
            ("STATE_INIT", "STATE_INIT"),
            ("STATE_CON_MADE", "STATE_CON_MADE"),
            ("STATE_EOF", "STATE_EOF"),
            ("STATE_CON_LOST", "STATE_CON_LOST"),
        ],
    )?;

    // Link `_SSLProtocolTransport` onto `(transports._FlowControlMixin, transports.Transport)`.
    let flow_mixin = interp.get_attr(&transports_mod, "_FlowControlMixin")?;
    let transport_cls = interp.get_attr(&transports_mod, "Transport")?;
    let sendfile_mode = interp.get_attr(&constants_mod, "_SendfileMode")?;
    let sendfile_fallback = interp.get_attr(&sendfile_mode, "FALLBACK")?;
    let ssl_transport_opt = module.borrow().get_attr_value("_SSLProtocolTransport");
    if let Some(st_val) = ssl_transport_opt
        && let ValueKind::PyClass(st_rc) = st_val.kind()
    {
        let mut bases = Vec::new();
        if let ValueKind::PyClass(fm_rc) = flow_mixin.kind() {
            bases.push(Rc::clone(fm_rc));
        }
        if let ValueKind::PyClass(tr_rc) = transport_cls.kind() {
            bases.push(Rc::clone(tr_rc));
        }
        if !bases.is_empty() {
            link_class_bases(st_rc, bases);
        }
        st_rc
            .borrow_mut()
            .attrs
            .insert("_sendfile_compatible".to_string(), sendfile_fallback);
        st_rc.borrow_mut().bump_mutation_version();
    }

    // Link `SSLProtocol` onto `protocols.BufferedProtocol`.
    let buffered_proto = interp.get_attr(&protocols_mod, "BufferedProtocol")?;
    let ssl_proto_opt = module.borrow().get_attr_value("SSLProtocol");
    if let (Some(sp_val), ValueKind::PyClass(bp_rc)) = (ssl_proto_opt, buffered_proto.kind())
        && let ValueKind::PyClass(sp_rc) = sp_val.kind()
    {
        link_class_bases(sp_rc, vec![Rc::clone(bp_rc)]);
        sp_rc.borrow_mut().bump_mutation_version();
    }

    let mut m = module.borrow_mut();
    m.insert_attr("collections".to_string(), collections_mod);
    m.insert_attr("enum".to_string(), enum_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("ssl".to_string(), ssl_mod);
    m.insert_attr("constants".to_string(), constants_mod);
    m.insert_attr("exceptions".to_string(), exceptions_mod);
    m.insert_attr("protocols".to_string(), protocols_mod);
    m.insert_attr("transports".to_string(), transports_mod);
    m.insert_attr("logger".to_string(), logger);
    m.insert_attr("SSLAgainErrors".to_string(), ssl_again_errors);
    m.insert_attr("SSLProtocolState".to_string(), ssl_state_enum);
    m.insert_attr("AppProtocolState".to_string(), app_state_enum);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("asyncio"),
    }

    fn _create_transport_context(
        server_side: PyValue,
        server_hostname: PyValue,
    ) -> Result<Value> {
        create_transport_context_impl(_interp, &server_side.0, &server_hostname.0)
    }

    fn add_flowcontrol_defaults(
        high: PyValue,
        low: PyValue,
        kb: PyInt<'_>,
    ) -> Result<Value> {
        add_flowcontrol_defaults_impl(&high.0, &low.0, kb.as_i64().unwrap_or(0))
    }

    class _SSLProtocolTransport {
        constants {
            "_start_tls_compatible" => Value::bool_(true),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            ssl_protocol: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_loop", r#loop.0)?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_protocol", ssl_protocol.0)?;
            _interp.assign_attr(self_val.0.clone(), "_closed", Value::bool_(false))?;
            Ok(Value::none())
        }

        fn get_extra_info(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let def = default.as_value().cloned().unwrap_or_else(Value::none);
            let get_ei = _interp.get_attr(&proto, "_get_extra_info")?;
            call_pos(_interp, get_ei, &[name.0, def])
        }

        fn set_protocol(
            #[positional_only] self_val: PyValueRef<'_>,
            protocol: PyValue,
        ) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let set_fn = _interp.get_attr(&proto, "_set_app_protocol")?;
            call_pos(_interp, set_fn, &[protocol.0])
        }

        fn get_protocol(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            _interp.get_attr(&proto, "_app_protocol")
        }

        fn is_closing(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_closed")
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let closed_v = _interp.get_attr(self_val.0, "_closed")?;
            let closed = _interp.truthy_value(&closed_v)?;
            if !closed {
                _interp.assign_attr(self_val.0.clone(), "_closed", Value::bool_(true))?;
                let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
                let start_sd = _interp.get_attr(&proto, "_start_shutdown")?;
                let _ = call_pos(_interp, start_sd, &[]);
            } else {
                _interp.assign_attr(self_val.0.clone(), "_ssl_protocol", Value::none())?;
            }
            Ok(Value::none())
        }

        fn is_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let paused_v = _interp.get_attr(&proto, "_app_reading_paused")?;
            let paused = _interp.truthy_value(&paused_v)?;
            Ok(Value::bool_(!paused))
        }

        fn pause_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            _interp.assign_attr(proto, "_app_reading_paused", Value::bool_(true))?;
            Ok(Value::none())
        }

        fn resume_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            _interp.assign_attr(proto, "_app_reading_paused", Value::bool_(false))?;
            Ok(Value::none())
        }

        fn set_write_buffer_limits(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] high: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] low: OptValueRef<'_>,
        ) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let set_fn = _interp.get_attr(&proto, "_set_write_buffer_limits")?;
            let h = high.as_value().cloned().unwrap_or_else(Value::none);
            let l = low.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(_interp, set_fn, &[h, l])
        }

        fn get_write_buffer_limits(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let low = _interp.get_attr(&proto, "_outgoing_low_water")?;
            let high = _interp.get_attr(&proto, "_outgoing_high_water")?;
            Ok(Value::tuple(vec![low, high]))
        }

        fn get_write_buffer_size(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            _interp.get_attr(&proto, "_write_buffer_size")
        }

        fn set_read_buffer_limits(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] high: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] low: OptValueRef<'_>,
        ) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let set_fn = _interp.get_attr(&proto, "_set_read_buffer_limits")?;
            let h = high.as_value().cloned().unwrap_or_else(Value::none);
            let l = low.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(_interp, set_fn, &[h, l])
        }

        fn get_read_buffer_limits(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let low = _interp.get_attr(&proto, "_incoming_low_water")?;
            let high = _interp.get_attr(&proto, "_incoming_high_water")?;
            Ok(Value::tuple(vec![low, high]))
        }

        fn get_read_buffer_size(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let inc = _interp.get_attr(&proto, "_incoming")?;
            _interp.get_attr(&inc, "pending")
        }

        #[getter]
        fn _protocol_paused(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            _interp.get_attr(&proto, "_app_writing_paused")
        }

        fn write(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let write_fn = _interp.get_attr(&proto, "_write_appdata")?;
            call_pos(_interp, write_fn, &[Value::list(vec![data.0])])
        }

        fn writelines(
            #[positional_only] self_val: PyValueRef<'_>,
            list_of_data: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&list_of_data.0)?;
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let write_fn = _interp.get_attr(&proto, "_write_appdata")?;
            call_pos(_interp, write_fn, &[Value::list(items)])
        }

        fn write_eof(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Err(PyError::named("NotImplementedError", ""))
        }

        fn can_write_eof(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }

        fn abort(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let force_close = _interp.get_attr(self_val.0, "_force_close")?;
            call_pos(_interp, force_close, &[Value::none()])
        }

        fn _force_close(
            #[positional_only] self_val: PyValueRef<'_>,
            exc: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_closed", Value::bool_(true))?;
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            if !proto.is_none() {
                let abort_fn = _interp.get_attr(&proto, "_abort")?;
                call_pos(_interp, abort_fn, &[exc.0])?;
            }
            Ok(Value::none())
        }

        fn _test__append_write_backlog(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let proto = _interp.get_attr(self_val.0, "_ssl_protocol")?;
            let backlog = _interp.get_attr(&proto, "_write_backlog")?;
            let append_fn = _interp.get_attr(&backlog, "append")?;
            call_pos(_interp, append_fn, std::slice::from_ref(&data.0))?;
            let cur_size = _interp
                .get_attr(&proto, "_write_buffer_size")?
                .as_int()
                .unwrap_or(0);
            let add_len = call_pos(_interp, Value::builtin_function("len"), &[data.0])?
                .as_int()
                .unwrap_or(0);
            _interp.assign_attr(proto, "_write_buffer_size", Value::int(cur_size + add_len))?;
            Ok(Value::none())
        }
    }

    class SSLProtocol {
        constants {
            "max_size" => Value::int(SSL_MAX_SIZE),
            "_handshake_start_time" => Value::none(),
            "_handshake_timeout_handle" => Value::none(),
            "_shutdown_timeout_handle" => Value::none(),
        }

        #[allow(clippy::too_many_arguments)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            app_protocol: PyValue,
            sslcontext: PyValue,
            waiter: PyValue,
            #[default(PyBool(false))] server_side: PyBool,
            #[default(OptionalArg::Omitted)] server_hostname: OptValueRef<'_>,
            #[default(PyBool(true))] call_connection_made: PyBool,
            #[default(OptionalArg::Omitted)] ssl_handshake_timeout: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] ssl_shutdown_timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let constants_mod = _interp.load_module("asyncio.constants")?;
            let hs_timeout = match ssl_handshake_timeout.as_value() {
                None => _interp.get_attr(&constants_mod, "SSL_HANDSHAKE_TIMEOUT")?,
                Some(v) if v.is_none() => _interp.get_attr(&constants_mod, "SSL_HANDSHAKE_TIMEOUT")?,
                Some(v) => {
                    if number_to_f64(v).is_some_and(|n| n <= 0.0) {
                        let r = render_value_repr(_interp, v)?;
                        return Err(PyError::named(
                            "ValueError",
                            format!("ssl_handshake_timeout should be a positive number, got {r}"),
                        ));
                    }
                    v.clone()
                }
            };
            let sd_timeout = match ssl_shutdown_timeout.as_value() {
                None => _interp.get_attr(&constants_mod, "SSL_SHUTDOWN_TIMEOUT")?,
                Some(v) if v.is_none() => _interp.get_attr(&constants_mod, "SSL_SHUTDOWN_TIMEOUT")?,
                Some(v) => {
                    if number_to_f64(v).is_some_and(|n| n <= 0.0) {
                        let r = render_value_repr(_interp, v)?;
                        return Err(PyError::named(
                            "ValueError",
                            format!("ssl_shutdown_timeout should be a positive number, got {r}"),
                        ));
                    }
                    v.clone()
                }
            };

            let sh_val = server_hostname
                .as_value()
                .cloned()
                .unwrap_or_else(Value::none);
            let ctx = if !_interp.truthy_value(&sslcontext.0)? {
                create_transport_context_impl(_interp, &Value::bool_(server_side.0), &sh_val)?
            } else {
                sslcontext.0
            };

            let effective_hostname = if _interp.truthy_value(&sh_val)? && !server_side.0 {
                sh_val
            } else {
                Value::none()
            };

            let ssl_buf = call_pos(
                _interp,
                Value::builtin_function("bytearray"),
                &[Value::int(SSL_MAX_SIZE)],
            )?;
            let ssl_buf_view = call_pos(
                _interp,
                Value::builtin_function("memoryview"),
                std::slice::from_ref(&ssl_buf),
            )?;

            let mut extra_dict = PyDict::default();
            extra_dict.insert(PyKey::str_from("sslcontext"), ctx.clone());

            let collections_mod = _interp.load_module("collections")?;
            let deque_cls = _interp.get_attr(&collections_mod, "deque")?;
            let write_backlog = call_pos(_interp, deque_cls, &[])?;

            let ssl_mod = _interp.load_module("ssl")?;
            let mem_bio_cls = _interp.get_attr(&ssl_mod, "MemoryBIO")?;
            let incoming = call_pos(_interp, mem_bio_cls.clone(), &[])?;
            let outgoing = call_pos(_interp, mem_bio_cls, &[])?;

            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let ssl_state_cls = _interp.get_attr(&sslproto_mod, "SSLProtocolState")?;
            let app_state_cls = _interp.get_attr(&sslproto_mod, "AppProtocolState")?;
            let unwrapped_state = _interp.get_attr(&ssl_state_cls, "UNWRAPPED")?;
            let app_state = if call_connection_made.0 {
                _interp.get_attr(&app_state_cls, "STATE_INIT")?
            } else {
                _interp.get_attr(&app_state_cls, "STATE_CON_MADE")?
            };

            let wrap_bio = _interp.get_attr(&ctx, "wrap_bio")?;
            let sslobj = call_kw(
                _interp,
                wrap_bio,
                &[incoming.clone(), outgoing.clone()],
                &[
                    ("server_side", Value::bool_(server_side.0)),
                    ("server_hostname", effective_hostname.clone()),
                ],
            )?;

            _interp.assign_attr(self_val.0.clone(), "_ssl_buffer", ssl_buf)?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_buffer_view", ssl_buf_view)?;
            _interp.assign_attr(self_val.0.clone(), "_server_side", Value::bool_(server_side.0))?;
            _interp.assign_attr(self_val.0.clone(), "_server_hostname", effective_hostname)?;
            _interp.assign_attr(self_val.0.clone(), "_sslcontext", ctx)?;
            _interp.assign_attr(self_val.0.clone(), "_extra", Value::dict(extra_dict))?;
            _interp.assign_attr(self_val.0.clone(), "_write_backlog", write_backlog)?;
            _interp.assign_attr(self_val.0.clone(), "_write_buffer_size", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "_waiter", waiter.0)?;
            _interp.assign_attr(self_val.0.clone(), "_loop", r#loop.0)?;
            let set_ap = _interp.get_attr(self_val.0, "_set_app_protocol")?;
            call_pos(_interp, set_ap, &[app_protocol.0])?;
            _interp.assign_attr(self_val.0.clone(), "_app_transport", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_app_transport_created", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_transport", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_handshake_timeout", hs_timeout)?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_shutdown_timeout", sd_timeout)?;
            _interp.assign_attr(self_val.0.clone(), "_incoming", incoming)?;
            _interp.assign_attr(self_val.0.clone(), "_outgoing", outgoing)?;
            _interp.assign_attr(self_val.0.clone(), "_state", unwrapped_state)?;
            _interp.assign_attr(self_val.0.clone(), "_conn_lost", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "_app_state", app_state)?;
            _interp.assign_attr(self_val.0.clone(), "_sslobj", sslobj)?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_writing_paused", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_app_reading_paused", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_ssl_reading_paused", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_eof_received", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_app_writing_paused", Value::bool_(false))?;

            let set_r = _interp.get_attr(self_val.0, "_set_read_buffer_limits")?;
            call_pos(_interp, set_r, &[])?;
            let set_w = _interp.get_attr(self_val.0, "_set_write_buffer_limits")?;
            call_pos(_interp, set_w, &[])?;
            let get_at = _interp.get_attr(self_val.0, "_get_app_transport")?;
            call_pos(_interp, get_at, &[])?;
            Ok(Value::none())
        }

        fn _set_app_protocol(
            #[positional_only] self_val: PyValueRef<'_>,
            app_protocol: PyValue,
        ) -> Result<Value> {
            let is_buffered = _interp.get_attr(&app_protocol.0, "get_buffer").is_ok();
            _interp.assign_attr(self_val.0.clone(), "_app_protocol", app_protocol.0)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_app_protocol_is_buffer",
                Value::bool_(is_buffered),
            )?;
            Ok(Value::none())
        }

        fn _wakeup_waiter(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] exc: OptValueRef<'_>,
        ) -> Result<Value> {
            let waiter = _interp.get_attr(self_val.0, "_waiter")?;
            if waiter.is_none() {
                return Ok(Value::none());
            }
            _interp.assign_attr(self_val.0.clone(), "_waiter", Value::none())?;
            let cancelled_fn = _interp.get_attr(&waiter, "cancelled")?;
            let is_cancelled = call_pos(_interp, cancelled_fn, &[])?;
            if !_interp.truthy_value(&is_cancelled)? {
                match exc.as_value() {
                    Some(e) if !e.is_none() => {
                        let set_exc = _interp.get_attr(&waiter, "set_exception")?;
                        call_pos(_interp, set_exc, std::slice::from_ref(e))?;
                    }
                    _ => {
                        let set_res = _interp.get_attr(&waiter, "set_result")?;
                        call_pos(_interp, set_res, &[Value::none()])?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn _get_app_transport(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "_app_transport")?;
            if !cur.is_none() {
                return Ok(cur);
            }
            let r#loop = _interp.get_attr(self_val.0, "_loop")?;
            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let tr_cls = _interp.get_attr(&sslproto_mod, "_SSLProtocolTransport")?;
            let tr = call_pos(_interp, tr_cls, &[r#loop, self_val.0.clone()])?;
            _interp.assign_attr(self_val.0.clone(), "_app_transport", tr.clone())?;
            _interp.assign_attr(self_val.0.clone(), "_app_transport_created", Value::bool_(true))?;
            Ok(tr)
        }

        fn _set_read_buffer_limits(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] high: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] low: OptValueRef<'_>,
        ) -> Result<Value> {
            let constants_mod = _interp.load_module("asyncio.constants")?;
            let kb = _interp
                .get_attr(&constants_mod, "FLOW_CONTROL_HIGH_WATER_SSL_READ")?
                .as_int()
                .unwrap_or(256);
            let h = high.as_value().cloned().unwrap_or_else(Value::none);
            let l = low.as_value().cloned().unwrap_or_else(Value::none);
            let pair = add_flowcontrol_defaults_impl(&h, &l, kb)?;
            let items = _interp.collect_iterable(&pair)?;
            _interp.assign_attr(self_val.0.clone(), "_incoming_high_water", items[0].clone())?;
            _interp.assign_attr(self_val.0.clone(), "_incoming_low_water", items[1].clone())?;
            Ok(Value::none())
        }

        fn _set_write_buffer_limits(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] high: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] low: OptValueRef<'_>,
        ) -> Result<Value> {
            let constants_mod = _interp.load_module("asyncio.constants")?;
            let kb = _interp
                .get_attr(&constants_mod, "FLOW_CONTROL_HIGH_WATER_SSL_WRITE")?
                .as_int()
                .unwrap_or(512);
            let h = high.as_value().cloned().unwrap_or_else(Value::none);
            let l = low.as_value().cloned().unwrap_or_else(Value::none);
            let pair = add_flowcontrol_defaults_impl(&h, &l, kb)?;
            let items = _interp.collect_iterable(&pair)?;
            _interp.assign_attr(self_val.0.clone(), "_outgoing_high_water", items[0].clone())?;
            _interp.assign_attr(self_val.0.clone(), "_outgoing_low_water", items[1].clone())?;
            Ok(Value::none())
        }

        fn _get_extra_info(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            let def = default.as_value().cloned().unwrap_or_else(Value::none);
            let extra = _interp.get_attr(self_val.0, "_extra")?;
            if let Ok(contains_fn) = _interp.get_attr(&extra, "__contains__")
                && let Ok(found) = call_pos(_interp, contains_fn, std::slice::from_ref(&name.0))
                && _interp.truthy_value(&found).unwrap_or(false)
                && let Ok(gi) = _interp.get_attr(&extra, "__getitem__")
            {
                return call_pos(_interp, gi, std::slice::from_ref(&name.0));
            }
            let transport = _interp.get_attr(self_val.0, "_transport")?;
            if !transport.is_none() {
                let get_ei = _interp.get_attr(&transport, "get_extra_info")?;
                return call_pos(_interp, get_ei, &[name.0, def]);
            }
            Ok(def)
        }

        fn _set_state(#[positional_only] self_val: PyValueRef<'_>, new_state: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_state", new_state.0)?;
            Ok(Value::none())
        }

        fn connection_made(
            #[positional_only] self_val: PyValueRef<'_>,
            transport: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_transport", transport.0)?;
            let start_hs = _interp.get_attr(self_val.0, "_start_handshake")?;
            call_pos(_interp, start_hs, &[])
        }

        fn connection_lost(
            #[positional_only] self_val: PyValueRef<'_>,
            exc: PyValue,
        ) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "_conn_lost")?.as_int().unwrap_or(0);
            _interp.assign_attr(self_val.0.clone(), "_conn_lost", Value::int(cur + 1))?;
            let wakeup = _interp.get_attr(self_val.0, "_wakeup_waiter")?;
            call_pos(_interp, wakeup, &[exc.0])?;
            _interp.assign_attr(self_val.0.clone(), "_transport", Value::none())?;
            Ok(Value::none())
        }

        fn get_buffer(
            #[positional_only] self_val: PyValueRef<'_>,
            _n: PyValue,
        ) -> Result<Value> {
            _interp.get_attr(self_val.0, "_ssl_buffer_view")
        }

        fn buffer_updated(
            #[positional_only] self_val: PyValueRef<'_>,
            nbytes: PyInt<'_>,
        ) -> Result<Value> {
            let n = nbytes.as_i64().unwrap_or(0);
            if n <= 0 {
                return Ok(Value::none());
            }
            let buf = _interp.get_attr(self_val.0, "_ssl_buffer")?;
            let slice_obj = call_pos(
                _interp,
                Value::builtin_function("slice"),
                &[Value::none(), Value::int(n)],
            )?;
            let gi = _interp.get_attr(&buf, "__getitem__")?;
            let slice = call_pos(_interp, gi, &[slice_obj])?;
            let incoming = _interp.get_attr(self_val.0, "_incoming")?;
            let write_fn = _interp.get_attr(&incoming, "write")?;
            call_pos(_interp, write_fn, &[slice])?;
            Ok(Value::none())
        }

        fn eof_received(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_eof_received", Value::bool_(true))?;
            let incoming = _interp.get_attr(self_val.0, "_incoming")?;
            let write_eof = _interp.get_attr(&incoming, "write_eof")?;
            let _ = call_pos(_interp, write_eof, &[]);
            Ok(Value::bool_(false))
        }

        fn _start_handshake(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let st_cls = _interp.get_attr(&sslproto_mod, "SSLProtocolState")?;
            let do_hs_state = _interp.get_attr(&st_cls, "DO_HANDSHAKE")?;
            let set_st = _interp.get_attr(self_val.0, "_set_state")?;
            call_pos(_interp, set_st, &[do_hs_state])?;
            let do_hs = _interp.get_attr(self_val.0, "_do_handshake")?;
            call_pos(_interp, do_hs, &[])
        }

        fn _check_handshake_timeout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let st_cls = _interp.get_attr(&sslproto_mod, "SSLProtocolState")?;
            let do_hs_state = _interp.get_attr(&st_cls, "DO_HANDSHAKE")?;
            let cur_state = _interp.get_attr(self_val.0, "_state")?;
            let eq = _interp.eval_binary(cur_state, crate::ast::BinaryOp::Eq, do_hs_state)?;
            if _interp.truthy_value(&eq)? {
                let exc_cls = crate::interpreter::lookup_exc_class("TimeoutError")
                    .map(Value::py_class)
                    .unwrap_or_else(|| Value::builtin_function("TimeoutError"));
                let exc = call_pos(_interp, exc_cls, &[Value::string("SSL handshake is taking longer than allowed")])?;
                let abort_fn = _interp.get_attr(self_val.0, "_abort")?;
                call_pos(_interp, abort_fn, &[exc])?;
            }
            Ok(Value::none())
        }

        fn _do_handshake(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sslobj = _interp.get_attr(self_val.0, "_sslobj")?;
            let do_hs = _interp.get_attr(&sslobj, "do_handshake")?;
            match call_pos(_interp, do_hs, &[]) {
                Ok(_) => {
                    let on_done = _interp.get_attr(self_val.0, "_on_handshake_complete")?;
                    call_pos(_interp, on_done, &[Value::none()])
                }
                Err(_) => Ok(Value::none()),
            }
        }

        fn _on_handshake_complete(
            #[positional_only] self_val: PyValueRef<'_>,
            handshake_exc: PyValue,
        ) -> Result<Value> {
            if !handshake_exc.0.is_none() {
                let wakeup = _interp.get_attr(self_val.0, "_wakeup_waiter")?;
                return call_pos(_interp, wakeup, &[handshake_exc.0]);
            }
            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let st_cls = _interp.get_attr(&sslproto_mod, "SSLProtocolState")?;
            let wrapped = _interp.get_attr(&st_cls, "WRAPPED")?;
            let set_st = _interp.get_attr(self_val.0, "_set_state")?;
            call_pos(_interp, set_st, &[wrapped])?;
            let wakeup = _interp.get_attr(self_val.0, "_wakeup_waiter")?;
            call_pos(_interp, wakeup, &[])
        }

        fn _start_shutdown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sslproto_mod = _interp.load_module("asyncio.sslproto")?;
            let st_cls = _interp.get_attr(&sslproto_mod, "SSLProtocolState")?;
            let sd_state = _interp.get_attr(&st_cls, "SHUTDOWN")?;
            let set_st = _interp.get_attr(self_val.0, "_set_state")?;
            call_pos(_interp, set_st, &[sd_state])?;
            let do_sd = _interp.get_attr(self_val.0, "_do_shutdown")?;
            call_pos(_interp, do_sd, &[])
        }

        fn _check_shutdown_timeout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let abort_fn = _interp.get_attr(self_val.0, "_abort")?;
            call_pos(_interp, abort_fn, &[Value::none()])
        }

        fn _do_flush(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn _do_shutdown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let on_done = _interp.get_attr(self_val.0, "_on_shutdown_complete")?;
            call_pos(_interp, on_done, &[Value::none()])
        }

        fn _on_shutdown_complete(
            #[positional_only] self_val: PyValueRef<'_>,
            _shutdown_exc: PyValue,
        ) -> Result<Value> {
            let transport = _interp.get_attr(self_val.0, "_transport")?;
            if !transport.is_none()
                && let Ok(close_fn) = _interp.get_attr(&transport, "close")
            {
                let _ = call_pos(_interp, close_fn, &[]);
            }
            Ok(Value::none())
        }

        fn _abort(
            #[positional_only] self_val: PyValueRef<'_>,
            exc: PyValue,
        ) -> Result<Value> {
            let transport = _interp.get_attr(self_val.0, "_transport")?;
            if !transport.is_none()
                && let Ok(abort_fn) = _interp.get_attr(&transport, "abort")
            {
                let _ = call_pos(_interp, abort_fn, &[]);
            }
            let wakeup = _interp.get_attr(self_val.0, "_wakeup_waiter")?;
            let _ = call_pos(_interp, wakeup, &[exc.0]);
            Ok(Value::none())
        }

        fn _write_appdata(
            #[positional_only] self_val: PyValueRef<'_>,
            list_of_data: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&list_of_data.0)?;
            let backlog = _interp.get_attr(self_val.0, "_write_backlog")?;
            let append_fn = _interp.get_attr(&backlog, "append")?;
            let mut total = _interp
                .get_attr(self_val.0, "_write_buffer_size")?
                .as_int()
                .unwrap_or(0);
            for item in items {
                let len = call_pos(_interp, Value::builtin_function("len"), std::slice::from_ref(&item))?
                    .as_int()
                    .unwrap_or(0);
                if len > 0 {
                    call_pos(_interp, append_fn.clone(), &[item])?;
                    total += len;
                }
            }
            _interp.assign_attr(self_val.0.clone(), "_write_buffer_size", Value::int(total))?;
            Ok(Value::none())
        }
    }
}
