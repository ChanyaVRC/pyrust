// `multiprocessing.popen_spawn_win32` — Windows `'spawn'` Popen module
// (issues #3264, #3953).

use std::sync::Arc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::mp_rt::proc::ProcessHandle;
use crate::builtin_modules::mp_rt::{call_pos, parse_timeout};
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyIndex, PyValueRef};
use crate::value::Value;

struct Win32PopenState {
    handle: Option<Arc<ProcessHandle>>,
    returncode: Option<i64>,
    sentinel: i64,
    closed: bool,
}

pyrust_module! {
    constants {
        "__package__" => Value::string("multiprocessing"),
        "__all__" => Value::list(vec![Value::string("Popen")]),
        "TERMINATE" => Value::int(0x10000),
        "WINEXE" => Value::bool_(false),
        "WINSERVICE" => Value::bool_(false),
        "WINENV" => Value::bool_(false),
    }

    #[native_state(Win32PopenState)]
    class Popen {
        constants {
            "method" => Value::string("spawn"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] process_obj: PyValueRef<'_>,
        ) -> Result<Value> {
            let handle = ProcessHandle::spawn(_interp, process_obj.0)?;
            let pid = handle.pid;
            let sentinel = pid;
            set_state(
                self_val.0,
                Win32PopenState {
                    handle: Some(handle),
                    returncode: None,
                    sentinel,
                    closed: false,
                },
            )?;
            _interp.assign_attr(self_val.0.clone(), "pid", Value::int(pid))?;
            _interp.assign_attr(self_val.0.clone(), "returncode", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "sentinel", Value::int(sentinel))?;
            Ok(Value::none())
        }

        fn duplicate_for_child(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] handle: PyIndex,
        ) -> Result<Value> {
            let ctx_mod = _interp.load_module("multiprocessing.context")?;
            let get_sp = _interp.get_attr(&ctx_mod, "get_spawning_popen")?;
            let cur = call_pos(_interp, get_sp, &[])?;
            if !cur.is_identical_to(self_val.0) {
                return Err(PyError::named(
                    "AssertionError",
                    "duplicate_for_child called outside spawning context",
                ));
            }
            let h = handle.expect_i64(FN_NAME, "handle")?;
            let sentinel = with_state(self_val.0, |st| Ok(st.sentinel))?;
            let red_mod = _interp.load_module("multiprocessing.reduction")?;
            let dup_fn = _interp.get_attr(&red_mod, "duplicate")?;
            call_pos(_interp, dup_fn, &[Value::int(h), Value::int(sentinel)])
        }

        fn wait(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let (existing_rc, handle_opt) = with_state(self_val.0, |st| {
                Ok((st.returncode, st.handle.clone()))
            })?;
            if let Some(code) = existing_rc {
                return Ok(Value::int(code));
            }
            let Some(handle) = handle_opt else {
                return Ok(Value::none());
            };
            let dur = parse_timeout(timeout.as_value(), false)?;
            let code_opt = handle.join(_interp, dur);
            if let Some(code) = code_opt {
                with_state_mut(self_val.0, |st| {
                    st.returncode = Some(code);
                    Ok(())
                })?;
                let _ = _interp.assign_attr(self_val.0.clone(), "returncode", Value::int(code));
                return Ok(Value::int(code));
            }
            Ok(Value::none())
        }

        fn poll(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let wait_fn = _interp.get_attr(self_val.0, "wait")?;
            call_pos(_interp, wait_fn, &[Value::int(0)])
        }

        fn terminate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (existing_rc, handle_opt) = with_state(self_val.0, |st| {
                Ok((st.returncode, st.handle.clone()))
            })?;
            if existing_rc.is_some() {
                return Ok(Value::none());
            }
            if let Some(handle) = handle_opt {
                handle.terminate()?;
            }
            Ok(Value::none())
        }

        fn kill(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let term_fn = _interp.get_attr(self_val.0, "terminate")?;
            call_pos(_interp, term_fn, &[])
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_state_mut(self_val.0, |st| {
                st.closed = true;
                st.handle = None;
                Ok(())
            })?;
            Ok(Value::none())
        }
    }
}
