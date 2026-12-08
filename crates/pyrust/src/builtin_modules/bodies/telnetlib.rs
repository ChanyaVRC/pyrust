// `telnetlib` module — 100% native-Rust Python 3.12.3 PEP 594 legacy TELNET
// client implementation built over `socket` and `selectors` (issue #3999).
//
// Reference: CPython 3.12.3 `Lib/telnetlib.py` (RFC 854).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call_kw, getattr_opt, hasattr, is_exception, swallow};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value, ValueKind};

const TELNET_PORT_VAL: i64 = 23;
const DEBUGLEVEL_VAL: i64 = 0;

// Telnet protocol bytes
const IAC_BYTE: u8 = 255;
const DONT_BYTE: u8 = 254;
const DO_BYTE: u8 = 253;
const WONT_BYTE: u8 = 252;
const WILL_BYTE: u8 = 251;
const NULL_BYTE: u8 = 0;
const SE_BYTE: u8 = 240;
const SB_BYTE: u8 = 250;
const NOOPT_BYTE: u8 = 0;
const XON_BYTE: u8 = 0o21; // b"\021" = 17

// ── Shared helpers ───────────────────────────────────────────────────────────

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn global_default_timeout(interp: &mut Interpreter) -> Result<Value> {
    let sock_mod = interp.load_module("socket")?;
    interp.get_attr(&sock_mod, "_GLOBAL_DEFAULT_TIMEOUT")
}

fn get_module_attr(interp: &mut Interpreter, attr: &str) -> Result<Value> {
    let m = interp.load_module("telnetlib")?;
    interp.get_attr(&m, attr)
}

fn monotonic_time(interp: &mut Interpreter) -> Result<Value> {
    let time_fn = get_module_attr(interp, "_time")?;
    call_pos(interp, time_fn, &[])
}

fn new_telnet_selector(interp: &mut Interpreter) -> Result<Value> {
    let sel_cls = get_module_attr(interp, "_TelnetSelector")?;
    call_pos(interp, sel_cls, &[])
}

fn selector_event_read(interp: &mut Interpreter) -> Result<Value> {
    let sel_mod = interp.load_module("selectors")?;
    interp.get_attr(&sel_mod, "EVENT_READ")
}

fn audit_event(interp: &mut Interpreter, event: &str, args: &[Value]) -> Result<()> {
    let sys_mod = interp.load_module("sys")?;
    let audit_fn = interp.get_attr(&sys_mod, "audit")?;
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push(Value::string(event));
    full.extend(args.iter().cloned());
    let _ = call_pos(interp, audit_fn, &full)?;
    Ok(())
}

fn bytes_len(interp: &mut Interpreter, v: &Value) -> Result<usize> {
    match v.kind() {
        ValueKind::Bytes(b) => Ok(b.len()),
        _ => {
            let lv = call_pos(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(v),
            )?;
            Ok(lv.as_int().unwrap_or(0).max(0) as usize)
        }
    }
}

fn slice_bytes(
    interp: &mut Interpreter,
    v: &Value,
    start: Option<i64>,
    end: Option<i64>,
) -> Result<Value> {
    if let ValueKind::Bytes(b) = v.kind() {
        let len = b.len();
        let s = start.unwrap_or(0).clamp(0, len as i64) as usize;
        let e = end.unwrap_or(len as i64).clamp(0, len as i64) as usize;
        let out = if s <= e { b[s..e].to_vec() } else { Vec::new() };
        return Ok(Value::bytes(out));
    }
    let slice_obj = call_pos(
        interp,
        Value::builtin_function("slice"),
        &[
            start.map(Value::int).unwrap_or_else(Value::none),
            end.map(Value::int).unwrap_or_else(Value::none),
        ],
    )?;
    call_method(interp, v, "__getitem__", &[slice_obj])
}

fn concat_bytes(interp: &mut Interpreter, a: Value, b: Value) -> Result<Value> {
    let fast = match (a.kind(), b.kind()) {
        (ValueKind::Bytes(ab), ValueKind::Bytes(bb)) => {
            if ab.is_empty() {
                Some(Ok(true))
            } else if bb.is_empty() {
                Some(Ok(false))
            } else {
                let mut out = Vec::with_capacity(ab.len() + bb.len());
                out.extend_from_slice(ab);
                out.extend_from_slice(bb);
                Some(Err(Value::bytes(out)))
            }
        }
        _ => None,
    };
    match fast {
        Some(Ok(true)) => Ok(b),
        Some(Ok(false)) => Ok(a),
        Some(Err(combined)) => Ok(combined),
        None => interp.eval_binary(a, BinaryOp::Add, b),
    }
}

fn single_byte_of(v: &Value) -> Option<u8> {
    match v.kind() {
        ValueKind::Bytes(b) if b.len() == 1 => Some(b[0]),
        _ => None,
    }
}

fn bytes_slice_ref(v: &Value) -> Option<Vec<u8>> {
    match v.kind() {
        ValueKind::Bytes(b) => Some(b.as_ref().clone()),
        _ => None,
    }
}

/// Escape every `IAC` (`0xff`) byte as `IAC + IAC` matching CPython's
/// `if IAC in buffer: buffer = buffer.replace(IAC, IAC+IAC)`.
fn escape_iac(interp: &mut Interpreter, buffer: Value) -> Result<Value> {
    let escaped_bytes = if let ValueKind::Bytes(b) = buffer.kind() {
        if !b.contains(&IAC_BYTE) {
            Some(None)
        } else {
            let mut out = Vec::with_capacity(b.len() + 8);
            for &byte in b.as_ref() {
                out.push(byte);
                if byte == IAC_BYTE {
                    out.push(IAC_BYTE);
                }
            }
            Some(Some(out))
        }
    } else {
        None
    };
    if let Some(opt_out) = escaped_bytes {
        return Ok(match opt_out {
            Some(out) => Value::bytes(out),
            None => buffer,
        });
    }
    let iac = Value::bytes(vec![IAC_BYTE]);
    let has_iac = interp.eval_binary(iac.clone(), BinaryOp::In, buffer.clone())?;
    if interp.truthy_value(&has_iac)? {
        let doubled = Value::bytes(vec![IAC_BYTE, IAC_BYTE]);
        call_method(interp, &buffer, "replace", &[iac, doubled])
    } else {
        Ok(buffer)
    }
}

fn with_selector<T>(
    interp: &mut Interpreter,
    self_val: &Value,
    body: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
) -> Result<T> {
    let selector = new_telnet_selector(interp)?;
    let enter_res = call_method(interp, &selector, "__enter__", &[]);
    let sel_ctx = match enter_res {
        Ok(v) => v,
        Err(e) => {
            let _ = swallow(|| call_method(interp, &selector, "close", &[]));
            return Err(e);
        }
    };
    let ev_read = match selector_event_read(interp) {
        Ok(v) => v,
        Err(e) => {
            let _ = swallow(|| {
                call_method(
                    interp,
                    &selector,
                    "__exit__",
                    &[Value::none(), Value::none(), Value::none()],
                )
            });
            return Err(e);
        }
    };
    if let Err(e) = call_method(interp, &sel_ctx, "register", &[self_val.clone(), ev_read]) {
        let _ = swallow(|| {
            call_method(
                interp,
                &selector,
                "__exit__",
                &[Value::none(), Value::none(), Value::none()],
            )
        });
        return Err(e);
    }
    let result = body(interp, &sel_ctx);
    let _ = swallow(|| {
        call_method(
            interp,
            &selector,
            "__exit__",
            &[Value::none(), Value::none(), Value::none()],
        )
    });
    result
}

// ── Post-load initialization ─────────────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3:
    //   warnings._deprecated(__name__, remove=(3, 13))
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'telnetlib' is deprecated and slated for removal in Python 3.13"),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let sys_mod = interp.load_module("sys")?;
    let socket_mod = interp.load_module("socket")?;
    let selectors_mod = interp.load_module("selectors")?;
    let time_mod = interp.load_module("time")?;
    let monotonic = interp.get_attr(&time_mod, "monotonic")?;

    let telnet_selector = match getattr_opt(interp, &selectors_mod, "PollSelector")? {
        Some(poll_sel) => poll_sel,
        None => interp.get_attr(&selectors_mod, "SelectSelector")?,
    };

    let mut dst = module.borrow_mut();
    dst.insert_attr("sys".to_string(), sys_mod);
    dst.insert_attr("socket".to_string(), socket_mod);
    dst.insert_attr("selectors".to_string(), selectors_mod);
    dst.insert_attr("_time".to_string(), monotonic);
    dst.insert_attr("warnings".to_string(), warnings);
    dst.insert_attr("_TelnetSelector".to_string(), telnet_selector);
    Ok(())
}

// ── Native module definition ─────────────────────────────────────────────────

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![Value::string("Telnet")]),
        "DEBUGLEVEL" => Value::int(DEBUGLEVEL_VAL),
        "TELNET_PORT" => Value::int(TELNET_PORT_VAL),

        // Telnet protocol characters
        "IAC" => Value::bytes(vec![255]),
        "DONT" => Value::bytes(vec![254]),
        "DO" => Value::bytes(vec![253]),
        "WONT" => Value::bytes(vec![252]),
        "WILL" => Value::bytes(vec![251]),
        "theNULL" => Value::bytes(vec![0]),

        "SE" => Value::bytes(vec![240]),
        "NOP" => Value::bytes(vec![241]),
        "DM" => Value::bytes(vec![242]),
        "BRK" => Value::bytes(vec![243]),
        "IP" => Value::bytes(vec![244]),
        "AO" => Value::bytes(vec![245]),
        "AYT" => Value::bytes(vec![246]),
        "EC" => Value::bytes(vec![247]),
        "EL" => Value::bytes(vec![248]),
        "GA" => Value::bytes(vec![249]),
        "SB" => Value::bytes(vec![250]),

        // Telnet protocol option codes
        "BINARY" => Value::bytes(vec![0]),
        "ECHO" => Value::bytes(vec![1]),
        "RCP" => Value::bytes(vec![2]),
        "SGA" => Value::bytes(vec![3]),
        "NAMS" => Value::bytes(vec![4]),
        "STATUS" => Value::bytes(vec![5]),
        "TM" => Value::bytes(vec![6]),
        "RCTE" => Value::bytes(vec![7]),
        "NAOL" => Value::bytes(vec![8]),
        "NAOP" => Value::bytes(vec![9]),
        "NAOCRD" => Value::bytes(vec![10]),
        "NAOHTS" => Value::bytes(vec![11]),
        "NAOHTD" => Value::bytes(vec![12]),
        "NAOFFD" => Value::bytes(vec![13]),
        "NAOVTS" => Value::bytes(vec![14]),
        "NAOVTD" => Value::bytes(vec![15]),
        "NAOLFD" => Value::bytes(vec![16]),
        "XASCII" => Value::bytes(vec![17]),
        "LOGOUT" => Value::bytes(vec![18]),
        "BM" => Value::bytes(vec![19]),
        "DET" => Value::bytes(vec![20]),
        "SUPDUP" => Value::bytes(vec![21]),
        "SUPDUPOUTPUT" => Value::bytes(vec![22]),
        "SNDLOC" => Value::bytes(vec![23]),
        "TTYPE" => Value::bytes(vec![24]),
        "EOR" => Value::bytes(vec![25]),
        "TUID" => Value::bytes(vec![26]),
        "OUTMRK" => Value::bytes(vec![27]),
        "TTYLOC" => Value::bytes(vec![28]),
        "VT3270REGIME" => Value::bytes(vec![29]),
        "X3PAD" => Value::bytes(vec![30]),
        "NAWS" => Value::bytes(vec![31]),
        "TSPEED" => Value::bytes(vec![32]),
        "LFLOW" => Value::bytes(vec![33]),
        "LINEMODE" => Value::bytes(vec![34]),
        "XDISPLOC" => Value::bytes(vec![35]),
        "OLD_ENVIRON" => Value::bytes(vec![36]),
        "AUTHENTICATION" => Value::bytes(vec![37]),
        "ENCRYPT" => Value::bytes(vec![38]),
        "NEW_ENVIRON" => Value::bytes(vec![39]),
        "TN3270E" => Value::bytes(vec![40]),
        "XAUTH" => Value::bytes(vec![41]),
        "CHARSET" => Value::bytes(vec![42]),
        "RSP" => Value::bytes(vec![43]),
        "COM_PORT_OPTION" => Value::bytes(vec![44]),
        "SUPPRESS_LOCAL_ECHO" => Value::bytes(vec![45]),
        "TLS" => Value::bytes(vec![46]),
        "KERMIT" => Value::bytes(vec![47]),
        "SEND_URL" => Value::bytes(vec![48]),
        "FORWARD_X" => Value::bytes(vec![49]),
        "PRAGMA_LOGON" => Value::bytes(vec![138]),
        "SSPI_LOGON" => Value::bytes(vec![139]),
        "PRAGMA_HEARTBEAT" => Value::bytes(vec![140]),
        "EXOPL" => Value::bytes(vec![255]),
        "NOOPT" => Value::bytes(vec![0]),
    }

    class Telnet {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] host: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] port: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let debuglevel = get_module_attr(_interp, "DEBUGLEVEL")
                .unwrap_or_else(|_| Value::int(DEBUGLEVEL_VAL));
            let host_val = match host.as_value() {
                Some(v) => v.clone(),
                None => Value::none(),
            };
            let port_val = match port.as_value() {
                Some(v) => v.clone(),
                None => Value::int(0),
            };
            let timeout_val = match timeout.as_value() {
                Some(v) => v.clone(),
                None => global_default_timeout(_interp)?,
            };

            _interp.assign_attr(self_val.0.clone(), "debuglevel", debuglevel)?;
            _interp.assign_attr(self_val.0.clone(), "host", host_val.clone())?;
            _interp.assign_attr(self_val.0.clone(), "port", port_val.clone())?;
            _interp.assign_attr(self_val.0.clone(), "timeout", timeout_val.clone())?;
            _interp.assign_attr(self_val.0.clone(), "sock", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "rawq", Value::bytes(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "irawq", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "cookedq", Value::bytes(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "eof", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "iacseq", Value::bytes(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "sb", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "sbdataq", Value::bytes(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "option_callback", Value::none())?;

            if !host_val.is_none() {
                call_method(_interp, self_val.0, "open", &[host_val, port_val, timeout_val])?;
            }
            Ok(Value::none())
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            #[default(OptionalArg::Omitted)] port: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "eof", Value::int(0))?;
            let mut port_val = match port.as_value() {
                Some(v) => v.clone(),
                None => Value::int(0),
            };
            if !_interp.truthy_value(&port_val)? {
                port_val = get_module_attr(_interp, "TELNET_PORT")
                    .unwrap_or_else(|_| Value::int(TELNET_PORT_VAL));
            }
            let timeout_val = match timeout.as_value() {
                Some(v) => v.clone(),
                None => global_default_timeout(_interp)?,
            };
            _interp.assign_attr(self_val.0.clone(), "host", host.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "port", port_val.clone())?;
            _interp.assign_attr(self_val.0.clone(), "timeout", timeout_val.clone())?;
            audit_event(
                _interp,
                "telnetlib.Telnet.open",
                &[self_val.0.clone(), host.0.clone(), port_val.clone()],
            )?;
            let sock_mod = _interp.load_module("socket")?;
            let create_conn = _interp.get_attr(&sock_mod, "create_connection")?;
            let sock = call_pos(
                _interp,
                create_conn,
                &[Value::tuple(vec![host.0, port_val]), timeout_val],
            )?;
            _interp.assign_attr(self_val.0.clone(), "sock", sock)?;
            Ok(Value::none())
        }

        fn __del__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "close", &[])
        }

        fn msg(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let dbg = _interp.get_attr(self_val.0, "debuglevel")?;
            let gt = _interp.eval_binary(dbg, BinaryOp::Gt, Value::int(0))?;
            if _interp.truthy_value(&gt)? {
                let host = _interp.get_attr(self_val.0, "host")?;
                let port = _interp.get_attr(self_val.0, "port")?;
                let prefix = _interp.eval_binary(
                    Value::string("Telnet(%s,%s):"),
                    BinaryOp::Mod,
                    Value::tuple(vec![host, port]),
                )?;
                call_kw(
                    _interp,
                    Value::builtin_function("print"),
                    &[prefix],
                    &[("end", Value::string(" "))],
                )?;
                if !args.is_empty() {
                    let formatted = _interp.eval_binary(
                        msg.0,
                        BinaryOp::Mod,
                        Value::tuple(args.to_vec()),
                    )?;
                    call_pos(_interp, Value::builtin_function("print"), &[formatted])?;
                } else {
                    call_pos(_interp, Value::builtin_function("print"), &[msg.0])?;
                }
            }
            Ok(Value::none())
        }

        fn set_debuglevel(
            #[positional_only] self_val: PyValueRef<'_>,
            debuglevel: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "debuglevel", debuglevel.0)?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sock = _interp.get_attr(self_val.0, "sock")?;
            _interp.assign_attr(self_val.0.clone(), "sock", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "eof", Value::bool_(true))?;
            _interp.assign_attr(self_val.0.clone(), "iacseq", Value::bytes(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "sb", Value::int(0))?;
            if _interp.truthy_value(&sock)? {
                call_method(_interp, &sock, "close", &[])?;
            }
            Ok(Value::none())
        }

        fn get_socket(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "sock")
        }

        fn fileno(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sock = _interp.get_attr(self_val.0, "sock")?;
            call_method(_interp, &sock, "fileno", &[])
        }

        fn write(
            #[positional_only] self_val: PyValueRef<'_>,
            buffer: PyValue,
        ) -> Result<Value> {
            let escaped = escape_iac(_interp, buffer.0)?;
            audit_event(
                _interp,
                "telnetlib.Telnet.write",
                &[self_val.0.clone(), escaped.clone()],
            )?;
            call_method(
                _interp,
                self_val.0,
                "msg",
                &[Value::string("send %r"), escaped.clone()],
            )?;
            let sock = _interp.get_attr(self_val.0, "sock")?;
            call_method(_interp, &sock, "sendall", &[escaped])?;
            Ok(Value::none())
        }

        fn read_until(
            #[positional_only] self_val: PyValueRef<'_>,
            r#match: PyValue,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let match_val = r#match.0;
            let n = bytes_len(_interp, &match_val)? as i64;
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            let cookedq = _interp.get_attr(self_val.0, "cookedq")?;
            let idx_val = call_method(_interp, &cookedq, "find", std::slice::from_ref(&match_val))?;
            let i = idx_val.as_int().unwrap_or(-1);
            if i >= 0 {
                let end = i + n;
                let buf = slice_bytes(_interp, &cookedq, None, Some(end))?;
                let rest = slice_bytes(_interp, &cookedq, Some(end), None)?;
                _interp.assign_attr(self_val.0.clone(), "cookedq", rest)?;
                return Ok(buf);
            }

            let mut cur_timeout = match timeout.as_value() {
                Some(v) => v.clone(),
                None => Value::none(),
            };
            let deadline = if !cur_timeout.is_none() {
                let now = monotonic_time(_interp)?;
                Some(_interp.eval_binary(now, BinaryOp::Add, cur_timeout.clone())?)
            } else {
                None
            };

            let found = with_selector(_interp, self_val.0, |interp, selector| {
                loop {
                    let eof = interp.get_attr(self_val.0, "eof")?;
                    if interp.truthy_value(&eof)? {
                        break;
                    }
                    let ready = call_method(
                        interp,
                        selector,
                        "select",
                        std::slice::from_ref(&cur_timeout),
                    )?;
                    if interp.truthy_value(&ready)? {
                        let cooked_before = interp.get_attr(self_val.0, "cookedq")?;
                        let start_idx = (bytes_len(interp, &cooked_before)? as i64 - n).max(0);
                        call_method(interp, self_val.0, "fill_rawq", &[])?;
                        call_method(interp, self_val.0, "process_rawq", &[])?;
                        let cooked_after = interp.get_attr(self_val.0, "cookedq")?;
                        let found_idx = call_method(
                            interp,
                            &cooked_after,
                            "find",
                            &[match_val.clone(), Value::int(start_idx)],
                        )?;
                        let pos = found_idx.as_int().unwrap_or(-1);
                        if pos >= 0 {
                            let end = pos + n;
                            let buf = slice_bytes(interp, &cooked_after, None, Some(end))?;
                            let rest = slice_bytes(interp, &cooked_after, Some(end), None)?;
                            interp.assign_attr(self_val.0.clone(), "cookedq", rest)?;
                            return Ok(Some(buf));
                        }
                    }
                    if let Some(ref dl) = deadline {
                        let now = monotonic_time(interp)?;
                        cur_timeout = interp.eval_binary(dl.clone(), BinaryOp::Sub, now)?;
                        let neg = interp.eval_binary(
                            cur_timeout.clone(),
                            BinaryOp::Lt,
                            Value::int(0),
                        )?;
                        if interp.truthy_value(&neg)? {
                            break;
                        }
                    }
                }
                Ok(None)
            })?;

            if let Some(buf) = found {
                return Ok(buf);
            }
            call_method(_interp, self_val.0, "read_very_lazy", &[])
        }

        fn read_all(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            loop {
                let eof = _interp.get_attr(self_val.0, "eof")?;
                if _interp.truthy_value(&eof)? {
                    break;
                }
                call_method(_interp, self_val.0, "fill_rawq", &[])?;
                call_method(_interp, self_val.0, "process_rawq", &[])?;
            }
            let buf = _interp.get_attr(self_val.0, "cookedq")?;
            _interp.assign_attr(self_val.0.clone(), "cookedq", Value::bytes(Vec::new()))?;
            Ok(buf)
        }

        fn read_some(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            loop {
                let cookedq = _interp.get_attr(self_val.0, "cookedq")?;
                let eof = _interp.get_attr(self_val.0, "eof")?;
                if _interp.truthy_value(&cookedq)? || _interp.truthy_value(&eof)? {
                    break;
                }
                call_method(_interp, self_val.0, "fill_rawq", &[])?;
                call_method(_interp, self_val.0, "process_rawq", &[])?;
            }
            let buf = _interp.get_attr(self_val.0, "cookedq")?;
            _interp.assign_attr(self_val.0.clone(), "cookedq", Value::bytes(Vec::new()))?;
            Ok(buf)
        }

        fn read_very_eager(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            loop {
                let eof = _interp.get_attr(self_val.0, "eof")?;
                if _interp.truthy_value(&eof)? {
                    break;
                }
                let avail = call_method(_interp, self_val.0, "sock_avail", &[])?;
                if !_interp.truthy_value(&avail)? {
                    break;
                }
                call_method(_interp, self_val.0, "fill_rawq", &[])?;
                call_method(_interp, self_val.0, "process_rawq", &[])?;
            }
            call_method(_interp, self_val.0, "read_very_lazy", &[])
        }

        fn read_eager(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            loop {
                let cookedq = _interp.get_attr(self_val.0, "cookedq")?;
                if _interp.truthy_value(&cookedq)? {
                    break;
                }
                let eof = _interp.get_attr(self_val.0, "eof")?;
                if _interp.truthy_value(&eof)? {
                    break;
                }
                let avail = call_method(_interp, self_val.0, "sock_avail", &[])?;
                if !_interp.truthy_value(&avail)? {
                    break;
                }
                call_method(_interp, self_val.0, "fill_rawq", &[])?;
                call_method(_interp, self_val.0, "process_rawq", &[])?;
            }
            call_method(_interp, self_val.0, "read_very_lazy", &[])
        }

        fn read_lazy(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "process_rawq", &[])?;
            call_method(_interp, self_val.0, "read_very_lazy", &[])
        }

        fn read_very_lazy(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let buf = _interp.get_attr(self_val.0, "cookedq")?;
            _interp.assign_attr(self_val.0.clone(), "cookedq", Value::bytes(Vec::new()))?;
            let eof = _interp.get_attr(self_val.0, "eof")?;
            let rawq = _interp.get_attr(self_val.0, "rawq")?;
            if !_interp.truthy_value(&buf)?
                && _interp.truthy_value(&eof)?
                && !_interp.truthy_value(&rawq)?
            {
                return Err(PyError::named("EOFError", "telnet connection closed"));
            }
            Ok(buf)
        }

        fn read_sb_data(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let buf = _interp.get_attr(self_val.0, "sbdataq")?;
            _interp.assign_attr(self_val.0.clone(), "sbdataq", Value::bytes(Vec::new()))?;
            Ok(buf)
        }

        fn set_option_negotiation_callback(
            #[positional_only] self_val: PyValueRef<'_>,
            callback: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "option_callback", callback.0)?;
            Ok(Value::none())
        }

        fn process_rawq(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut buf0: Vec<u8> = Vec::new();
            let mut buf1: Vec<u8> = Vec::new();

            loop {
                let rawq = _interp.get_attr(self_val.0, "rawq")?;
                if !_interp.truthy_value(&rawq)? {
                    break;
                }
                let c = match call_method(_interp, self_val.0, "rawq_getchar", &[]) {
                    Ok(v) => v,
                    Err(err) if is_exception(_interp, &err, "EOFError") => {
                        _interp.assign_attr(
                            self_val.0.clone(),
                            "iacseq",
                            Value::bytes(Vec::new()),
                        )?;
                        _interp.assign_attr(self_val.0.clone(), "sb", Value::int(0))?;
                        break;
                    }
                    Err(err) => return Err(err),
                };

                let iacseq = _interp.get_attr(self_val.0, "iacseq")?;
                let iac_bytes = bytes_slice_ref(&iacseq).unwrap_or_default();
                let c_byte = single_byte_of(&c);

                if iac_bytes.is_empty() {
                    if c_byte == Some(NULL_BYTE) || c_byte == Some(XON_BYTE) {
                        continue;
                    }
                    if c_byte != Some(IAC_BYTE) {
                        let sb = _interp.get_attr(self_val.0, "sb")?.as_int().unwrap_or(0);
                        if let Some(b) = c_byte {
                            if sb != 0 {
                                buf1.push(b);
                            } else {
                                buf0.push(b);
                            }
                        } else if let Some(bs) = bytes_slice_ref(&c) {
                            if sb != 0 {
                                buf1.extend_from_slice(&bs);
                            } else {
                                buf0.extend_from_slice(&bs);
                            }
                        }
                        continue;
                    } else {
                        let next_seq = concat_bytes(_interp, iacseq, c)?;
                        _interp.assign_attr(self_val.0.clone(), "iacseq", next_seq)?;
                    }
                } else if iac_bytes.len() == 1 {
                    if matches!(
                        c_byte,
                        Some(DO_BYTE | DONT_BYTE | WILL_BYTE | WONT_BYTE)
                    ) {
                        let next_seq = concat_bytes(_interp, iacseq, c)?;
                        _interp.assign_attr(self_val.0.clone(), "iacseq", next_seq)?;
                        continue;
                    }

                    _interp.assign_attr(
                        self_val.0.clone(),
                        "iacseq",
                        Value::bytes(Vec::new()),
                    )?;
                    if c_byte == Some(IAC_BYTE) {
                        let sb = _interp.get_attr(self_val.0, "sb")?.as_int().unwrap_or(0);
                        if sb != 0 {
                            buf1.push(IAC_BYTE);
                        } else {
                            buf0.push(IAC_BYTE);
                        }
                    } else {
                        if c_byte == Some(SB_BYTE) {
                            _interp.assign_attr(self_val.0.clone(), "sb", Value::int(1))?;
                            _interp.assign_attr(
                                self_val.0.clone(),
                                "sbdataq",
                                Value::bytes(Vec::new()),
                            )?;
                        } else if c_byte == Some(SE_BYTE) {
                            _interp.assign_attr(self_val.0.clone(), "sb", Value::int(0))?;
                            let old_sb = _interp.get_attr(self_val.0, "sbdataq")?;
                            let merged = concat_bytes(
                                _interp,
                                old_sb,
                                Value::bytes(std::mem::take(&mut buf1)),
                            )?;
                            _interp.assign_attr(self_val.0.clone(), "sbdataq", merged)?;
                        }
                        let cb = _interp.get_attr(self_val.0, "option_callback")?;
                        if _interp.truthy_value(&cb)? {
                            let sock = _interp.get_attr(self_val.0, "sock")?;
                            call_pos(
                                _interp,
                                cb,
                                &[sock, c, Value::bytes(vec![NOOPT_BYTE])],
                            )?;
                        } else {
                            let ord_val = c_byte.map(i64::from).unwrap_or(0);
                            call_method(
                                _interp,
                                self_val.0,
                                "msg",
                                &[Value::string(format!("IAC {ord_val} not recognized"))],
                            )?;
                        }
                    }
                } else if iac_bytes.len() == 2 {
                    let cmd_byte = iac_bytes[1];
                    let cmd_val = Value::bytes(vec![cmd_byte]);
                    _interp.assign_attr(
                        self_val.0.clone(),
                        "iacseq",
                        Value::bytes(Vec::new()),
                    )?;
                    let opt = c;
                    let opt_ord = c_byte.map(i64::from).unwrap_or(0);
                    if cmd_byte == DO_BYTE || cmd_byte == DONT_BYTE {
                        let label = if cmd_byte == DO_BYTE { "DO" } else { "DONT" };
                        call_method(
                            _interp,
                            self_val.0,
                            "msg",
                            &[
                                Value::string("IAC %s %d"),
                                Value::string(label),
                                Value::int(opt_ord),
                            ],
                        )?;
                        let cb = _interp.get_attr(self_val.0, "option_callback")?;
                        let sock = _interp.get_attr(self_val.0, "sock")?;
                        if _interp.truthy_value(&cb)? {
                            call_pos(_interp, cb, &[sock, cmd_val, opt])?;
                        } else {
                            let mut reply = vec![IAC_BYTE, WONT_BYTE];
                            if let Some(b) = c_byte {
                                reply.push(b);
                            } else if let Some(bs) = bytes_slice_ref(&opt) {
                                reply.extend_from_slice(&bs);
                            }
                            call_method(_interp, &sock, "sendall", &[Value::bytes(reply)])?;
                        }
                    } else if cmd_byte == WILL_BYTE || cmd_byte == WONT_BYTE {
                        let label = if cmd_byte == WILL_BYTE { "WILL" } else { "WONT" };
                        call_method(
                            _interp,
                            self_val.0,
                            "msg",
                            &[
                                Value::string("IAC %s %d"),
                                Value::string(label),
                                Value::int(opt_ord),
                            ],
                        )?;
                        let cb = _interp.get_attr(self_val.0, "option_callback")?;
                        let sock = _interp.get_attr(self_val.0, "sock")?;
                        if _interp.truthy_value(&cb)? {
                            call_pos(_interp, cb, &[sock, cmd_val, opt])?;
                        } else {
                            let mut reply = vec![IAC_BYTE, DONT_BYTE];
                            if let Some(b) = c_byte {
                                reply.push(b);
                            } else if let Some(bs) = bytes_slice_ref(&opt) {
                                reply.extend_from_slice(&bs);
                            }
                            call_method(_interp, &sock, "sendall", &[Value::bytes(reply)])?;
                        }
                    }
                }
            }

            if !buf0.is_empty() {
                let cookedq = _interp.get_attr(self_val.0, "cookedq")?;
                let merged = concat_bytes(_interp, cookedq, Value::bytes(buf0))?;
                _interp.assign_attr(self_val.0.clone(), "cookedq", merged)?;
            }
            if !buf1.is_empty() {
                let sbdataq = _interp.get_attr(self_val.0, "sbdataq")?;
                let merged = concat_bytes(_interp, sbdataq, Value::bytes(buf1))?;
                _interp.assign_attr(self_val.0.clone(), "sbdataq", merged)?;
            }
            Ok(Value::none())
        }

        fn rawq_getchar(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut rawq = _interp.get_attr(self_val.0, "rawq")?;
            if !_interp.truthy_value(&rawq)? {
                call_method(_interp, self_val.0, "fill_rawq", &[])?;
                let eof = _interp.get_attr(self_val.0, "eof")?;
                if _interp.truthy_value(&eof)? {
                    return Err(PyError::named("EOFError", ""));
                }
                rawq = _interp.get_attr(self_val.0, "rawq")?;
            }
            let irawq = _interp.get_attr(self_val.0, "irawq")?.as_int().unwrap_or(0);
            let c = slice_bytes(_interp, &rawq, Some(irawq), Some(irawq + 1))?;
            let next_irawq = irawq + 1;
            let rawq_len = bytes_len(_interp, &rawq)? as i64;
            if next_irawq >= rawq_len {
                _interp.assign_attr(self_val.0.clone(), "rawq", Value::bytes(Vec::new()))?;
                _interp.assign_attr(self_val.0.clone(), "irawq", Value::int(0))?;
            } else {
                _interp.assign_attr(self_val.0.clone(), "irawq", Value::int(next_irawq))?;
            }
            Ok(c)
        }

        fn fill_rawq(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let irawq = _interp.get_attr(self_val.0, "irawq")?.as_int().unwrap_or(0);
            let rawq = _interp.get_attr(self_val.0, "rawq")?;
            let rawq_len = bytes_len(_interp, &rawq)? as i64;
            if irawq >= rawq_len {
                _interp.assign_attr(self_val.0.clone(), "rawq", Value::bytes(Vec::new()))?;
                _interp.assign_attr(self_val.0.clone(), "irawq", Value::int(0))?;
            }
            let sock = _interp.get_attr(self_val.0, "sock")?;
            let buf = call_method(_interp, &sock, "recv", &[Value::int(50)])?;
            call_method(
                _interp,
                self_val.0,
                "msg",
                &[Value::string("recv %r"), buf.clone()],
            )?;
            let is_eof = !_interp.truthy_value(&buf)?;
            _interp.assign_attr(self_val.0.clone(), "eof", Value::bool_(is_eof))?;
            let cur_rawq = _interp.get_attr(self_val.0, "rawq")?;
            let merged = concat_bytes(_interp, cur_rawq, buf)?;
            _interp.assign_attr(self_val.0.clone(), "rawq", merged)?;
            Ok(Value::none())
        }

        fn sock_avail(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_selector(_interp, self_val.0, |interp, selector| {
                let ready = call_method(interp, selector, "select", &[Value::int(0)])?;
                Ok(Value::bool_(interp.truthy_value(&ready)?))
            })
        }

        fn interact(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sys_mod = _interp.load_module("sys")?;
            let platform = _interp.get_attr(&sys_mod, "platform")?;
            if platform.as_str() == Some("win32") {
                return call_method(_interp, self_val.0, "mt_interact", &[]);
            }
            let stdin = _interp.get_attr(&sys_mod, "stdin")?;
            let stdout = _interp.get_attr(&sys_mod, "stdout")?;
            let ev_read = selector_event_read(_interp)?;
            with_selector(_interp, self_val.0, |interp, selector| {
                call_method(interp, selector, "register", &[stdin.clone(), ev_read])?;
                loop {
                    let events = call_method(interp, selector, "select", &[])?;
                    let items = interp.collect_iterable(&events)?;
                    for pair in items {
                        let pair_items = interp.collect_iterable(&pair)?;
                        if pair_items.is_empty() {
                            continue;
                        }
                        let fileobj = interp.get_attr(&pair_items[0], "fileobj")?;
                        let is_self = interp.eval_binary(
                            fileobj.clone(),
                            BinaryOp::Is,
                            self_val.0.clone(),
                        )?;
                        if interp.truthy_value(&is_self)? {
                            let text = match call_method(interp, self_val.0, "read_eager", &[]) {
                                Ok(v) => v,
                                Err(err) if is_exception(interp, &err, "EOFError") => {
                                    call_pos(
                                        interp,
                                        Value::builtin_function("print"),
                                        &[Value::string(
                                            "*** Connection closed by remote host ***",
                                        )],
                                    )?;
                                    return Ok(Value::none());
                                }
                                Err(err) => return Err(err),
                            };
                            if interp.truthy_value(&text)? {
                                let decoded = call_method(
                                    interp,
                                    &text,
                                    "decode",
                                    &[Value::string("ascii")],
                                )?;
                                call_method(interp, &stdout, "write", &[decoded])?;
                                call_method(interp, &stdout, "flush", &[])?;
                            }
                        } else {
                            let is_stdin = interp.eval_binary(
                                fileobj,
                                BinaryOp::Is,
                                stdin.clone(),
                            )?;
                            if interp.truthy_value(&is_stdin)? {
                                let line_str = call_method(interp, &stdin, "readline", &[])?;
                                let line = call_method(
                                    interp,
                                    &line_str,
                                    "encode",
                                    &[Value::string("ascii")],
                                )?;
                                if !interp.truthy_value(&line)? {
                                    return Ok(Value::none());
                                }
                                call_method(interp, self_val.0, "write", &[line])?;
                            }
                        }
                    }
                }
            })
        }

        fn mt_interact(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let thread_mod = _interp.load_module("_thread")?;
            let start_new = _interp.get_attr(&thread_mod, "start_new_thread")?;
            let listener_m = _interp.get_attr(self_val.0, "listener")?;
            call_pos(_interp, start_new, &[listener_m, Value::tuple(Vec::new())])?;
            let sys_mod = _interp.load_module("sys")?;
            let stdin = _interp.get_attr(&sys_mod, "stdin")?;
            loop {
                let line = call_method(_interp, &stdin, "readline", &[])?;
                if !_interp.truthy_value(&line)? {
                    break;
                }
                let encoded =
                    call_method(_interp, &line, "encode", &[Value::string("ascii")])?;
                call_method(_interp, self_val.0, "write", &[encoded])?;
            }
            Ok(Value::none())
        }

        fn listener(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sys_mod = _interp.load_module("sys")?;
            let stdout = _interp.get_attr(&sys_mod, "stdout")?;
            loop {
                let data = match call_method(_interp, self_val.0, "read_eager", &[]) {
                    Ok(v) => v,
                    Err(err) if is_exception(_interp, &err, "EOFError") => {
                        call_pos(
                            _interp,
                            Value::builtin_function("print"),
                            &[Value::string("*** Connection closed by remote host ***")],
                        )?;
                        return Ok(Value::none());
                    }
                    Err(err) => return Err(err),
                };
                if _interp.truthy_value(&data)? {
                    let decoded =
                        call_method(_interp, &data, "decode", &[Value::string("ascii")])?;
                    call_method(_interp, &stdout, "write", &[decoded])?;
                } else {
                    call_method(_interp, &stdout, "flush", &[])?;
                }
            }
        }

        fn expect(
            #[positional_only] self_val: PyValueRef<'_>,
            list: PyValue,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&list.0)?;
            let mut compiled = Vec::with_capacity(items.len());
            let mut re_compile: Option<Value> = None;
            for item in items {
                let has_search = hasattr(_interp, &item, "search")?;
                if has_search {
                    compiled.push(item);
                } else {
                    if re_compile.is_none() {
                        let re_mod = _interp.load_module("re")?;
                        re_compile = Some(_interp.get_attr(&re_mod, "compile")?);
                    }
                    let pat = call_pos(_interp, re_compile.clone().unwrap(), &[item])?;
                    compiled.push(pat);
                }
            }

            let mut cur_timeout = match timeout.as_value() {
                Some(v) => v.clone(),
                None => Value::none(),
            };
            let deadline = if !cur_timeout.is_none() {
                let now = monotonic_time(_interp)?;
                Some(_interp.eval_binary(now, BinaryOp::Add, cur_timeout.clone())?)
            } else {
                None
            };

            let matched = with_selector(_interp, self_val.0, |interp, selector| {
                loop {
                    let eof = interp.get_attr(self_val.0, "eof")?;
                    if interp.truthy_value(&eof)? {
                        break;
                    }
                    call_method(interp, self_val.0, "process_rawq", &[])?;
                    let cookedq = interp.get_attr(self_val.0, "cookedq")?;
                    for (i, pat) in compiled.iter().enumerate() {
                        let m = call_method(interp, pat, "search", std::slice::from_ref(&cookedq))?;
                        if interp.truthy_value(&m)? {
                            let end_val = call_method(interp, &m, "end", &[])?;
                            let e = end_val.as_int().unwrap_or(0);
                            let text = slice_bytes(interp, &cookedq, None, Some(e))?;
                            let rest = slice_bytes(interp, &cookedq, Some(e), None)?;
                            interp.assign_attr(self_val.0.clone(), "cookedq", rest)?;
                            return Ok(Some(Value::tuple(vec![
                                Value::int(i as i64),
                                m,
                                text,
                            ])));
                        }
                    }
                    if let Some(ref dl) = deadline {
                        let ready = call_method(
                            interp,
                            selector,
                            "select",
                            std::slice::from_ref(&cur_timeout),
                        )?;
                        let now = monotonic_time(interp)?;
                        cur_timeout = interp.eval_binary(dl.clone(), BinaryOp::Sub, now)?;
                        if !interp.truthy_value(&ready)? {
                            let neg = interp.eval_binary(
                                cur_timeout.clone(),
                                BinaryOp::Lt,
                                Value::int(0),
                            )?;
                            if interp.truthy_value(&neg)? {
                                break;
                            } else {
                                continue;
                            }
                        }
                    }
                    call_method(interp, self_val.0, "fill_rawq", &[])?;
                }
                Ok(None)
            })?;

            if let Some(res) = matched {
                return Ok(res);
            }

            let text = call_method(_interp, self_val.0, "read_very_lazy", &[])?;
            let eof = _interp.get_attr(self_val.0, "eof")?;
            if !_interp.truthy_value(&text)? && _interp.truthy_value(&eof)? {
                return Err(PyError::named("EOFError", ""));
            }
            Ok(Value::tuple(vec![Value::int(-1), Value::none(), text]))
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
    }

    fn test() -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let argv = _interp.get_attr(&sys_mod, "argv")?;
        let mut debuglevel: i64 = 0;
        loop {
            let items = _interp.collect_iterable(&argv)?;
            if items.len() > 1 && items[1].as_str() == Some("-d") {
                debuglevel += 1;
                call_method(_interp, &argv, "__delitem__", &[Value::int(1)])?;
            } else {
                break;
            }
        }
        let items = _interp.collect_iterable(&argv)?;
        let host = if items.len() > 1 {
            items[1].clone()
        } else {
            Value::string("localhost")
        };
        let port = if items.len() > 2 {
            let portstr = items[2].clone();
            match call_pos(_interp, Value::builtin_function("int"), std::slice::from_ref(&portstr)) {
                Ok(v) => v,
                Err(err) if is_exception(_interp, &err, "ValueError") => {
                    let sock_mod = _interp.load_module("socket")?;
                    let getserv = _interp.get_attr(&sock_mod, "getservbyname")?;
                    call_pos(_interp, getserv, &[portstr, Value::string("tcp")])?
                }
                Err(err) => return Err(err),
            }
        } else {
            Value::int(0)
        };
        let telnet_cls = get_module_attr(_interp, "Telnet")?;
        let tn = call_pos(_interp, telnet_cls, &[])?;
        let _ = call_method(_interp, &tn, "__enter__", &[])?;
        let run_res: Result<()> = (|| {
            call_method(_interp, &tn, "set_debuglevel", &[Value::int(debuglevel)])?;
            let open_m = _interp.get_attr(&tn, "open")?;
            call_kw(
                _interp,
                open_m,
                &[host, port],
                &[("timeout", Value::float(0.5))],
            )?;
            call_method(_interp, &tn, "interact", &[])?;
            Ok(())
        })();
        let _ = swallow(|| {
            call_method(
                _interp,
                &tn,
                "__exit__",
                &[Value::none(), Value::none(), Value::none()],
            )
        });
        run_res?;
        Ok(Value::none())
    }
}
