// `sys.monitoring` (PEP 669) event dispatch (issue #3859).
//
// Performance contract: the VM reaches this file only while
// `VM_HOOK_MONITOR` is armed, i.e. while some tool has an event enabled *and*
// a callback registered for it (`MonitoringRuntimeState::armed`). With no
// monitoring the hot loop pays nothing beyond the single hook-byte test it
// already makes for `sys.settrace` / `sys.setprofile`.
//
// Model. CPython 3.12 instruments its bytecode; this register VM instead
// derives the instruction-level events from the sequence of instructions a
// frame executes, observed by the per-instruction step hook:
//
// - `LINE`: the line of the instruction about to run differs from the line
//   of the previous one in the same activation, or the activation just
//   started / resumed (CPython's `RESUME` rule).
// - `BRANCH` / `JUMP`: the previous instruction was a conditional /
//   unconditional source-level jump; its destination is the current pc. A
//   rotated `for` back-edge (`ForIterBack`) stands for `JUMP` to the header
//   plus the header's `BRANCH`, both reported at the header.
// - `CALL` fires before a call instruction runs; `C_RETURN` at the next step
//   of the activation and `C_RAISE` from the raise path, for any callable
//   that is not a Python function.
// - `STOP_ITERATION`: a `yield from` / `await` on a generator or coroutine
//   finished, or a `for` loop exhausted a plain generator.
//
// Frame-level events come from the frame entry / exit hooks
// (`vm_hook_frame_entry`, `vm_hook_function_return`) and exception events
// from the VM's raise path. Offsets are `2 * pc`, the scale `co_lines()` uses.
//
// PEP 709 comprehensions run in their own activation here but are inlined in
// CPython: their events are reported against the enclosing code object at
// the offset of the instruction that runs the comprehension, and they report
// no `PY_START` / `PY_RETURN` / `CALL` of their own.

use crate::bytecode::{FnCode, Insn};
use crate::interpreter::monitoring_event as ev;

/// Events the per-instruction step derives (`C_RETURN` / `C_RAISE` follow
/// `CALL`).
const STEP_EVENTS: i64 = (1 << ev::LINE)
    | (1 << ev::INSTRUCTION)
    | (1 << ev::JUMP)
    | (1 << ev::BRANCH)
    | (1 << ev::STOP_ITERATION)
    | (1 << ev::CALL);

/// The header `ForIter` pc of a rotated `for` back-edge at `pc`.
fn rotated_header_pc(code: &FnCode, pc: usize) -> Option<u32> {
    match code.insns.get(pc) {
        Some(Insn::ForIterBack(_, _, off) | Insn::ForIterBackInt(_, _, off)) => {
            u32::try_from(pc as i64 + i64::from(*off)).ok()
        }
        _ => None,
    }
}

/// The pc `offset` instructions after the one at `pc`.
fn jump_dest(pc: u32, offset: i32) -> i64 {
    i64::from(pc) + 1 + i64::from(offset)
}

/// A `sys.monitoring` offset for `pc`.
#[inline]
fn offset_value(pc: u32) -> Value {
    Value::int(i64::from(pc) * 2)
}

/// Identity of a compiled code body, the key of local event sets.
#[inline]
fn fncode_id(code: &FnCode) -> i64 {
    std::ptr::from_ref(code) as usize as i64
}

/// How the instruction about to run calls something, read before it runs.
enum CallShape {
    /// `callable(arg0, ...)`; `None` stands for `MISSING`.
    Direct(Value, Option<Value>),
    /// `obj.name(first, ...)`, resolved like CPython's method-form
    /// `LOAD_ATTR` + `CALL`.
    Method(Value, String, Option<Value>),
    /// Fused global `type(arg0)` call inside `TypeIsGlobal` / `TypeIsGlobalJump`.
    Global(u16, Value),
    /// Fused global `issubclass(Cls, Base)` call inside `IsSubclassGlobal`.
    GlobalGlobal(u16, u16, u16),
    /// Fused `super().name(...)` call inside `CallSuperMethod` (#4246).
    FusedSuper(u16, String),
}

/// The step state a single step reads, copied out of the activation.
struct StepSnapshot {
    code_id: i64,
    report_pc: Option<u32>,
    prev_pc: Option<u32>,
    prev_raised: bool,
    report_line: Option<u32>,
    pending_call: Option<(u32, Value, Value)>,
    iterating_generator: bool,
    delegates_to_generator: bool,
}

impl Interpreter {
    /// The tools that observe `event` at `pc` of `code_id`.
    #[inline]
    fn monitor_tools(&self, code_id: i64, event: u8, pc: u32) -> u8 {
        self.features()
            .monitoring_peek()
            .map_or(0, |st| st.tools_for(code_id, event, pc))
    }

    /// Silence monitoring, `sys.settrace` and `sys.setprofile` while a
    /// callback runs, as CPython's `tstate->tracing` does.
    fn monitor_enter_callback(&mut self) -> bool {
        let tid = crate::interpreter::current_os_thread_ident();
        let previous = self.features().sys_mut().set_tracing_in_progress(tid, true);
        self.sync_vm_hooks_flags();
        previous
    }

    fn monitor_leave_callback(&mut self, previous: bool) {
        let tid = crate::interpreter::current_os_thread_ident();
        self.features()
            .sys_mut()
            .set_tracing_in_progress(tid, previous);
        self.sync_vm_hooks_flags();
    }

    /// Call the `event` callback of every tool in `tools`, highest tool id
    /// first like CPython, with `args` (the code object first). A callback
    /// returning `DISABLE` switches the event off at `pc` for its tool; for
    /// an event that cannot be disabled that removes the callback and raises
    /// `ValueError`. An exception from a callback stops the dispatch.
    fn monitor_invoke(
        &mut self,
        mut tools: u8,
        event: u8,
        code_id: i64,
        pc: u32,
        args: Vec<Value>,
    ) -> Result<()> {
        let call_args: Vec<ExpandedCallArg> = args
            .into_iter()
            .map(|value| ExpandedCallArg { name: None, value })
            .collect();
        let bit = 1i64 << event;
        let disable = crate::interpreter::monitoring_disable();
        let previous = self.monitor_enter_callback();
        let mut result = Ok(());
        while tools != 0 {
            let tool = 7 - tools.leading_zeros() as u8;
            tools &= !(1 << tool);
            // A previous tool's callback may have replaced this one.
            let Some(callback) = self
                .features()
                .monitoring_peek()
                .and_then(|st| st.callbacks[usize::from(tool)].get(&bit).cloned())
            else {
                continue;
            };
            match self.call_function_expanded(callback, &call_args) {
                Err(err) => {
                    result = Err(err);
                    break;
                }
                Ok(ret) if values_are_identical(&ret, &disable) => {
                    let mut st = self.features().monitoring_mut();
                    if event < ev::LOCAL_COUNT {
                        st.disabled.insert((tool, code_id, event, pc));
                    } else {
                        st.callbacks[usize::from(tool)].remove(&bit);
                        st.refresh_armed();
                        drop(st);
                        result = Err(PyError::named(
                            "ValueError",
                            format!(
                                "Cannot disable {} events. Callback removed.",
                                ev::NAMES[usize::from(event)]
                            ),
                        ));
                        break;
                    }
                }
                Ok(_) => {}
            }
        }
        self.monitor_leave_callback(previous);
        result
    }

    /// The code object the activation at `view_index` reports, built once
    /// per activation (function code objects are shared through
    /// `MonitoringRuntimeState::code_objects`).
    fn monitor_report_code(&mut self, view_index: usize, code: &FnCode) -> Value {
        if let Some(value) = self.with_monitor_frame_state(view_index, |st| st.code_value.clone()) {
            return value;
        }
        let is_function = {
            let view = &self.vm_frame_views[view_index];
            view.function().is_some() || view.gen_frame().is_some()
        };
        let key = fncode_id(code);
        let cached = if is_function {
            self.features()
                .monitoring_peek()
                .and_then(|st| st.code_objects.get(&key).cloned())
        } else {
            None
        };
        let value = cached.unwrap_or_else(|| {
            let value = self.monitor_view_code_object(view_index, code);
            if is_function {
                // The code object owns its `FnCode`, so the address keying
                // this entry cannot be reused while the entry lives.
                self.features()
                    .monitoring_mut()
                    .code_objects
                    .insert(key, value.clone());
            }
            value
        });
        self.with_monitor_frame_state(view_index, |st| st.code_value = Some(value.clone()));
        value
    }

    /// Fire `event` for the activation at `view_index` (running `code`) if a
    /// tool observes it at `pc`; `args` builds the arguments after the code
    /// object only then.
    fn monitor_emit(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        event: u8,
        pc: u32,
        args: impl FnOnce(&mut Self) -> Vec<Value>,
    ) -> Result<()> {
        let tools = self.monitor_tools(code_id, event, pc);
        if tools == 0 {
            return Ok(());
        }
        let mut all = vec![self.monitor_report_code(view_index, code)];
        all.extend(args(self));
        self.monitor_invoke(tools, event, code_id, pc, all)
    }

    /// The exception a `PyError` stands for, for an exception event.
    fn monitor_exception_value(&mut self, err: &PyError) -> Option<Value> {
        self.materialize_pyerror(err.clone()).ok()
    }

    /// Fire an exception event (`RAISE`, `PY_UNWIND`, ...) for `err`; `Err`
    /// carries a failing callback's exception.
    fn monitor_fire_exception(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        event: u8,
        pc: u32,
        err: &PyError,
    ) -> Result<()> {
        if self.monitor_tools(code_id, event, pc) == 0 {
            return Ok(());
        }
        let Some(exc) = self.monitor_exception_value(err) else {
            return Ok(());
        };
        self.monitor_emit(view_index, code, code_id, event, pc, move |_| {
            vec![offset_value(pc), exc]
        })
    }

    /// [`Self::monitor_fire_exception`], where a failing callback's exception
    /// replaces `err`, as in CPython.
    fn monitor_emit_exception(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        event: u8,
        pc: u32,
        err: PyError,
    ) -> PyError {
        match self.monitor_fire_exception(view_index, code, code_id, event, pc, &err) {
            Ok(()) => err,
            Err(replacement) => replacement,
        }
    }

    /// `StopIteration(value)` as CPython's `PyErr_SetObject` builds it for a
    /// `STOP_ITERATION` event.
    fn monitor_stop_iteration(&mut self, value: Value) -> Value {
        let args = if value.is_none() {
            Vec::new()
        } else if let Some(items) = value.as_tuple() {
            items.to_vec()
        } else {
            vec![value]
        };
        match lookup_exc_class("StopIteration") {
            Some(class) => instantiate_exception(class, args),
            None => Value::none(),
        }
    }

    // ── Frame entry and exit ────────────────────────────────────────────────

    /// Set up the step state of a frame being entered and fire `PY_START` /
    /// `PY_RESUME`. A failing callback raises in the frame, so `RAISE` reports
    /// its exception before it propagates.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_frame_entry(
        &mut self,
        code: &FnCode,
        entry: FrameEntryKind,
    ) -> Result<()> {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return Ok(());
        };
        let fncode = std::ptr::from_ref(code) as usize;
        if code.is_inlined_comp {
            self.monitor_enter_inlined_comp(view_index, fncode);
            return Ok(());
        }
        let code_id = fncode_id(code);
        // A started frame reports its first line; a resumed one only a line
        // it moves on to from the line of its `yield`.
        let (line_due, last_line) = match entry {
            FrameEntryKind::Start => (true, 0),
            FrameEntryKind::Resume(pc) => (false, code.line_at(pc)),
            FrameEntryKind::Throw => (false, 0),
        };
        self.with_monitor_frame_state(view_index, |st| {
            let code_value = (st.fncode == fncode)
                .then(|| st.code_value.take())
                .flatten();
            *st = crate::interpreter::MonitorFrameState {
                fncode,
                line_due,
                last_line,
                code_value,
                code_id,
                ..Default::default()
            };
        });
        let (event, pc) = match entry {
            FrameEntryKind::Start => (ev::PY_START, 0),
            FrameEntryKind::Resume(pc) => (ev::PY_RESUME, pc as u32),
            FrameEntryKind::Throw => return Ok(()),
        };
        match self.monitor_emit(view_index, code, code_id, event, pc, |_| {
            vec![offset_value(pc)]
        }) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.with_monitor_frame_state(view_index, |st| st.last_pc = Some(pc));
                Err(self.monitor_emit_exception(view_index, code, code_id, ev::RAISE, pc, err))
            }
        }
    }

    /// An inlined comprehension starts: report its events against the
    /// enclosing activation's code at the instruction running it, and carry
    /// that activation's current line over.
    fn monitor_enter_inlined_comp(&mut self, view_index: usize, fncode: usize) {
        let Some(parent) = view_index.checked_sub(1) else {
            return;
        };
        let (parent_fncode, code_value, code_id, report_pc, last_line) = self
            .with_monitor_frame_state(parent, |st| {
                (
                    st.fncode,
                    st.code_value.clone(),
                    st.code_id,
                    st.report_pc.or(st.last_pc).unwrap_or(0),
                    st.last_line,
                )
            });
        if parent_fncode == 0 {
            return;
        }
        let code_value = match code_value {
            Some(value) => value,
            None => {
                // SAFETY: `parent_fncode` is the address of the `FnCode` the
                // enclosing activation is executing; that activation is
                // suspended in the call running this comprehension, so its
                // VM loop still borrows the code and it is alive.
                let parent_code = unsafe { &*(parent_fncode as *const FnCode) };
                self.monitor_report_code(parent, parent_code)
            }
        };
        self.with_monitor_frame_state(view_index, |st| {
            *st = crate::interpreter::MonitorFrameState {
                fncode,
                last_line,
                code_value: Some(code_value),
                code_id,
                report_pc: Some(report_pc),
                ..Default::default()
            };
        });
    }

    /// Fire `PY_RETURN` / `PY_YIELD` / `PY_UNWIND` for a frame being left.
    /// An error replaces the frame's result.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_frame_exit(
        &mut self,
        code: &FnCode,
        exit: FrameExitKind<'_>,
    ) -> Result<()> {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return Ok(());
        };
        let fncode = std::ptr::from_ref(code) as usize;
        let (tracked, last_pc, last_line, pending_call, code_id) =
            self.with_monitor_frame_state(view_index, |st| {
                (
                    st.fncode == fncode,
                    st.last_pc,
                    st.last_line,
                    st.pending_call.take(),
                    st.code_id,
                )
            });
        if code.is_inlined_comp {
            if matches!(exit, FrameExitKind::Unwind(_)) {
                // `RAISE` already reported this error for the enclosing code.
                self.cold.monitor_skip_raise = true;
            }
            if tracked && let Some(parent) = view_index.checked_sub(1) {
                self.with_monitor_frame_state(parent, |st| st.last_line = last_line);
            }
            return Ok(());
        }
        let code_id = if tracked { code_id } else { fncode_id(code) };
        let pc = last_pc.unwrap_or(0);
        if let Some((call_pc, callable, arg0)) = pending_call
            && !matches!(exit, FrameExitKind::Unwind(_))
        {
            self.monitor_emit(view_index, code, code_id, ev::C_RETURN, call_pc, |_| {
                vec![offset_value(call_pc), callable, arg0]
            })?;
        }
        match exit {
            FrameExitKind::Return(value) => {
                if code.is_generator
                    && !code.is_coroutine
                    && self
                        .features()
                        .monitoring_peek()
                        .is_some_and(|st| st.armed & (1 << ev::STOP_ITERATION) != 0)
                {
                    // For the `STOP_ITERATION` of a `for` loop stepping it.
                    self.cold.monitor_gen_return = Some(value.clone());
                }
                let value = value.clone();
                self.monitor_emit(view_index, code, code_id, ev::PY_RETURN, pc, move |_| {
                    vec![offset_value(pc), value]
                })
            }
            FrameExitKind::Yield(value) => {
                let value = value.clone();
                self.monitor_emit(view_index, code, code_id, ev::PY_YIELD, pc, move |_| {
                    vec![offset_value(pc), value]
                })
            }
            FrameExitKind::Unwind(err) => {
                self.monitor_fire_exception(view_index, code, code_id, ev::PY_UNWIND, pc, err)
            }
        }
    }

    /// `PY_THROW` for an exception thrown into a suspended generator at `pc`;
    /// a failing callback's exception is thrown in instead.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_throw(&mut self, code: &FnCode, pc: usize, err: PyError) -> PyError {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return err;
        };
        let line = code.line_at(pc);
        let pc = pc as u32;
        let code_id = self.with_monitor_frame_state(view_index, |st| {
            st.last_line = line;
            st.code_id
        });
        self.monitor_emit_exception(view_index, code, code_id, ev::PY_THROW, pc, err)
    }

    /// `PY_THROW`, `RAISE` and `PY_UNWIND` for an exception thrown into a
    /// generator that never started: CPython raises it inside the frame.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_unstarted_throw(
        &mut self,
        code: &FnCode,
        function: &Rc<pyrust_core::UserFunction>,
        mut err: PyError,
    ) -> PyError {
        let code_id = fncode_id(code);
        let code_value = self.build_code_object(function);
        for event in [ev::PY_THROW, ev::RAISE, ev::PY_UNWIND] {
            let tools = self.monitor_tools(code_id, event, 0);
            if tools == 0 {
                continue;
            }
            let Some(exc) = self.monitor_exception_value(&err) else {
                continue;
            };
            let args = vec![code_value.clone(), offset_value(0), exc];
            if let Err(replacement) = self.monitor_invoke(tools, event, code_id, 0, args) {
                err = replacement;
            }
        }
        err
    }

    /// Run a class body with its `PY_START` and `PY_RETURN` / `PY_UNWIND`
    /// events; the class body's view is already pushed.
    pub(crate) fn run_class_body_monitored(
        &mut self,
        code: &FnCode,
        regs: RegSlice,
        cells: CellSlice,
    ) -> Result<Value> {
        self.vm_monitor_frame_entry(code, FrameEntryKind::Start)?;
        let result = self.run_bytecode_with_cells(code, regs, cells);
        if self.vm_hooks_flags & VM_HOOK_MONITOR == 0 {
            return result;
        }
        let exit = match &result {
            Ok(value) => FrameExitKind::Return(value),
            Err(err) => FrameExitKind::Unwind(err),
        };
        match self.vm_monitor_frame_exit(code, exit) {
            Ok(()) => result,
            Err(err) => Err(err),
        }
    }

    // ── Exceptions ──────────────────────────────────────────────────────────

    /// The exception events of an error raised (or propagated into the frame)
    /// at `raise_pc`: `C_RAISE` for a failed non-Python call, `RAISE` /
    /// `RERAISE`, then `EXCEPTION_HANDLED` when `handler` catches it. Returns
    /// the error to handle, which a failing callback replaces.
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_raise(
        &mut self,
        code: &FnCode,
        raise_pc: usize,
        err: PyError,
        handler: Option<usize>,
    ) -> PyError {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return err;
        };
        let fncode = std::ptr::from_ref(code) as usize;
        let raise_pc32 = raise_pc as u32;
        let (code_id, report_pc, pending_call) = self.with_monitor_frame_state(view_index, |st| {
            if st.fncode != fncode {
                *st = crate::interpreter::MonitorFrameState {
                    fncode,
                    code_id: fncode_id(code),
                    ..Default::default()
                };
            }
            if st.report_pc.is_none() {
                st.last_pc = Some(raise_pc32);
                st.last_pc_raised = true;
            }
            (st.code_id, st.report_pc, st.pending_call.take())
        });
        let at = report_pc.unwrap_or(raise_pc32);
        let mut err = err;
        if let Some((call_pc, callable, arg0)) = pending_call
            && let Err(replacement) =
                self.monitor_emit(view_index, code, code_id, ev::C_RAISE, call_pc, |_| {
                    vec![offset_value(call_pc), callable, arg0]
                })
        {
            err = replacement;
        }
        if std::mem::take(&mut self.cold.monitor_skip_raise) {
            // The error escaped an inlined comprehension whose `RAISE` was
            // already reported against this code.
        } else {
            let event = match code.insns.get(raise_pc) {
                Some(Insn::RaiseReRaise | Insn::RaiseExceptStarResidual(_)) => ev::RERAISE,
                _ => ev::RAISE,
            };
            err = self.monitor_emit_exception(view_index, code, code_id, event, at, err);
        }
        if let Some(handler) = handler {
            let handler_at = report_pc.unwrap_or(handler as u32);
            err = self.monitor_emit_exception(
                view_index,
                code,
                code_id,
                ev::EXCEPTION_HANDLED,
                handler_at,
                err,
            );
        }
        err
    }

    // ── Instruction steps ───────────────────────────────────────────────────

    /// Per-instruction step: fire the events the previous instruction of this
    /// activation completed (`C_RETURN`, `BRANCH`, `JUMP`, `STOP_ITERATION`)
    /// and those of the instruction at `pc` about to run (`LINE`,
    /// `INSTRUCTION`, `CALL`).
    #[cold]
    #[inline(never)]
    pub(crate) fn vm_monitor_step(
        &mut self,
        code: &FnCode,
        pc: usize,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        iters: &ItersBuf,
    ) -> Result<()> {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return Ok(());
        };
        let Some(insn) = code.insns.get(pc) else {
            return Ok(());
        };
        let pc32 = pc as u32;
        let fncode = std::ptr::from_ref(code) as usize;
        let step_armed = self
            .features()
            .monitoring_peek()
            .is_some_and(|st| st.armed & STEP_EVENTS != 0);
        if !step_armed {
            // Only frame / exception events are armed: keep the offset they
            // report current, nothing else.
            self.with_monitor_frame_state(view_index, |st| {
                if st.fncode != fncode {
                    *st = crate::interpreter::MonitorFrameState {
                        fncode,
                        code_id: fncode_id(code),
                        ..Default::default()
                    };
                }
                if st.report_pc.is_none() {
                    st.last_pc = Some(pc32);
                    st.last_pc_raised = false;
                }
            });
            return Ok(());
        }
        let line_pc = rotated_header_pc(code, pc).map_or(pc, |h| h as usize);
        let line = code.line_at(line_pc);
        // What this instruction iterates or delegates to, for the events of
        // its completion at the next step.
        let (iterating_generator, delegates_to_generator) = {
            // SAFETY: `regs_ptr` / `regs_len` describe the suspended VM loop's
            // live register file; no `&mut` alias exists while this cold hook
            // runs, and the slice is dropped before any Python code runs.
            let regs = unsafe { std::slice::from_raw_parts(regs_ptr.as_ptr(), regs_len) };
            match insn {
                Insn::ForIter(_, slot, _)
                | Insn::ForIterBack(_, slot, _)
                | Insn::ForIterBackInt(_, slot, _) => (
                    match iters.get(usize::from(*slot)).and_then(Option::as_ref) {
                        Some(IterState::PlainGenerator(_)) => true,
                        Some(IterState::UserDefined(it)) => is_plain_generator_value(it),
                        _ => false,
                    },
                    false,
                ),
                Insn::YieldFrom { iter_reg, .. } => (
                    false,
                    regs.get(*iter_reg as usize)
                        .is_some_and(|it| is_plain_generator_value(it) || is_coroutine_value(it)),
                ),
                _ => (false, false),
            }
        };
        if matches!(
            insn,
            Insn::ForIter(..) | Insn::ForIterBack(..) | Insn::ForIterBackInt(..)
        ) {
            self.cold.monitor_gen_return = None;
        }
        let mut snap = self.with_monitor_frame_state(view_index, |st| {
            if st.fncode != fncode {
                // An activation that was already running when monitoring
                // started: track it from here. The line the instruction
                // before this one belongs to was already running.
                *st = crate::interpreter::MonitorFrameState {
                    fncode,
                    last_line: pc.checked_sub(1).map_or(line, |prev| code.line_at(prev)),
                    code_id: fncode_id(code),
                    ..Default::default()
                };
            }
            let report_line = (line != 0 && (st.line_due || line != st.last_line)).then_some(line);
            let snap = StepSnapshot {
                code_id: st.code_id,
                report_pc: st.report_pc,
                prev_pc: st.last_pc,
                prev_raised: st.last_pc_raised,
                report_line,
                pending_call: st.pending_call.take(),
                iterating_generator: st.iterating_generator,
                delegates_to_generator: st.delegates_to_generator,
            };
            if line != 0 {
                st.last_line = line;
                st.line_due = false;
            }
            if st.report_pc.is_none() {
                st.last_pc = Some(pc32);
                st.last_pc_raised = false;
            }
            st.iterating_generator = iterating_generator;
            st.delegates_to_generator = delegates_to_generator;
            snap
        });
        let code_id = snap.code_id;
        let in_comp = snap.report_pc.is_some();
        let at = |p: u32| snap.report_pc.unwrap_or(p);

        // The previous call returned.
        if let Some((call_pc, callable, arg0)) = snap.pending_call.take() {
            self.monitor_emit(view_index, code, code_id, ev::C_RETURN, call_pc, |_| {
                vec![offset_value(call_pc), callable, arg0]
            })?;
        }
        // Control flow the previous instruction took.
        if !in_comp
            && !snap.prev_raised
            && let Some(prev) = snap.prev_pc
        {
            self.monitor_step_completed(
                view_index, code, code_id, prev, pc32, regs_ptr, regs_len, &snap,
            )?;
        }
        // A rotated back-edge first jumps back to its loop header, from the
        // end of the loop body like CPython's `JUMP_BACKWARD`.
        if !in_comp && let Some(header) = rotated_header_pc(code, pc) {
            let from = snap.prev_pc.filter(|_| !snap.prev_raised).unwrap_or(pc32);
            self.monitor_emit(view_index, code, code_id, ev::JUMP, from, |_| {
                vec![offset_value(from), offset_value(header)]
            })?;
        }
        if let Some(line) = snap.report_line {
            self.monitor_emit(
                view_index,
                code,
                code_id,
                ev::LINE,
                at(line_pc as u32),
                |_| vec![Value::int(i64::from(line))],
            )?;
        }
        if !in_comp {
            self.monitor_emit(view_index, code, code_id, ev::INSTRUCTION, pc32, |_| {
                vec![offset_value(pc32)]
            })?;
        }
        self.monitor_step_call(
            view_index,
            code,
            code_id,
            insn,
            at(pc32),
            regs_ptr,
            regs_len,
        )
    }

    /// `BRANCH` / `JUMP` / `STOP_ITERATION` for the instruction at `prev`,
    /// which passed control to `pc`.
    #[allow(clippy::too_many_arguments)]
    fn monitor_step_completed(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        prev: u32,
        pc: u32,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
        snap: &StepSnapshot,
    ) -> Result<()> {
        let Some(insn) = code.insns.get(prev as usize) else {
            return Ok(());
        };
        let next = prev + 1;
        // A jump to a rotated back-edge stands for CPython's own copy of the
        // loop's `JUMP_BACKWARD` at the jump's line: a branch lands on the
        // jump itself, and the back-edge reports the `JUMP`.
        let to_back_edge = pc != next && rotated_header_pc(code, pc as usize).is_some();
        let dest = if to_back_edge { prev } else { pc };
        let branch = |this: &mut Self, from: u32| {
            this.monitor_emit(view_index, code, code_id, ev::BRANCH, from, |_| {
                vec![offset_value(from), offset_value(dest)]
            })
        };
        match insn {
            Insn::Jump(off) if *off != 0 && jump_dest(prev, *off) == i64::from(pc) => {
                if to_back_edge {
                    return Ok(());
                }
                self.monitor_emit(view_index, code, code_id, ev::JUMP, prev, |_| {
                    vec![offset_value(prev), offset_value(pc)]
                })
            }
            Insn::JumpIfFalse(_, off)
            | Insn::JumpIfTrue(_, off)
            | Insn::CmpJumpIfFalse(_, _, _, off)
            | Insn::CmpJumpIfTrue(_, _, _, off)
            | Insn::CmpJumpIfFalseConst(_, _, _, off)
            | Insn::CmpJumpIfTrueConst(_, _, _, off)
            | Insn::CountCmpJumpTrue(_, _, _, _, off)
            | Insn::CountCmpJumpFalse(_, _, _, _, off)
            | Insn::MatchExcept(_, off)
            | Insn::MatchExceptStar(_, off)
            | Insn::TypeIsGlobalJump { offset: off, .. }
                if pc == next || jump_dest(prev, *off) == i64::from(pc) =>
            {
                if pc <= prev {
                    // CPython only branches forward: a backward branch is its
                    // forward branch onto a `JUMP_BACKWARD` at the same line.
                    self.monitor_emit(view_index, code, code_id, ev::BRANCH, prev, |_| {
                        vec![offset_value(prev), offset_value(prev)]
                    })?;
                    return self.monitor_emit(view_index, code, code_id, ev::JUMP, prev, |_| {
                        vec![offset_value(prev), offset_value(pc)]
                    });
                }
                branch(self, prev)
            }
            Insn::ForIter(_, _, off) => {
                let exhausted = jump_dest(prev, *off) == i64::from(pc);
                if !exhausted && pc != next {
                    return Ok(());
                }
                branch(self, prev)?;
                if exhausted {
                    self.monitor_loop_stop_iteration(view_index, code, code_id, prev, snap)?;
                }
                Ok(())
            }
            Insn::ForIterBack(_, _, off) | Insn::ForIterBackInt(_, _, off) => {
                let header = (jump_dest(prev, *off) - 1) as u32;
                let exhausted = pc == next;
                if !exhausted && i64::from(pc) < jump_dest(prev, *off) {
                    return Ok(());
                }
                branch(self, header)?;
                if exhausted {
                    self.monitor_loop_stop_iteration(view_index, code, code_id, header, snap)?;
                }
                Ok(())
            }
            Insn::YieldFrom { result_reg, .. } if pc == next && snap.delegates_to_generator => {
                let result = {
                    // SAFETY: as in `vm_monitor_step`; the clone ends the borrow.
                    let regs = unsafe { std::slice::from_raw_parts(regs_ptr.as_ptr(), regs_len) };
                    regs.get(*result_reg as usize)
                        .filter(|value| !value.is_unset())
                        .cloned()
                        .unwrap_or_else(Value::none)
                };
                self.monitor_emit(
                    view_index,
                    code,
                    code_id,
                    ev::STOP_ITERATION,
                    prev,
                    |this| vec![offset_value(prev), this.monitor_stop_iteration(result)],
                )
            }
            _ => Ok(()),
        }
    }

    /// A `for` loop at `header` exhausted the plain generator it stepped:
    /// CPython's `END_FOR` reports the generator's return as
    /// `STOP_ITERATION`, unless `BRANCH` instrumentation of the loop routes
    /// the exhaustion past it.
    fn monitor_loop_stop_iteration(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        header: u32,
        snap: &StepSnapshot,
    ) -> Result<()> {
        let returned = self.cold.monitor_gen_return.take();
        if !snap.iterating_generator {
            return Ok(());
        }
        let branch_instrumented = self
            .features()
            .monitoring_peek()
            .is_some_and(|st| st.code_events(code_id) & (1 << ev::BRANCH) != 0);
        if branch_instrumented {
            return Ok(());
        }
        let value = returned.unwrap_or_else(Value::none);
        self.monitor_emit(
            view_index,
            code,
            code_id,
            ev::STOP_ITERATION,
            header,
            |this| vec![offset_value(header), this.monitor_stop_iteration(value)],
        )
    }

    /// `CALL` for the call instruction about to run, remembering a call to a
    /// non-Python callable for its `C_RETURN` / `C_RAISE`.
    #[allow(clippy::too_many_arguments)]
    fn monitor_step_call(
        &mut self,
        view_index: usize,
        code: &FnCode,
        code_id: i64,
        insn: &Insn,
        at: u32,
        regs_ptr: std::ptr::NonNull<Value>,
        regs_len: usize,
    ) -> Result<()> {
        let call_tools = self.monitor_tools(code_id, ev::CALL, at);
        let c_tools = self.monitor_tools(code_id, ev::C_RETURN, at)
            | self.monitor_tools(code_id, ev::C_RAISE, at);
        if call_tools == 0 && c_tools == 0 {
            return Ok(());
        }
        let shape = {
            // SAFETY: as in `vm_monitor_step`; values are cloned out before
            // any Python code can run.
            let regs = unsafe { std::slice::from_raw_parts(regs_ptr.as_ptr(), regs_len) };
            Self::monitor_call_shape(code, insn, regs)
        };
        let Some(shape) = shape else {
            return Ok(());
        };
        // Resolving a method target may run Python code (a module
        // `__getattr__`, a metaclass): keep it unobserved.
        let previous = self.monitor_enter_callback();
        let target = match shape {
            CallShape::Direct(callable, arg0) => Some((callable, arg0)),
            CallShape::Method(obj, name, first) => self.monitor_method_target(&obj, &name, first),
            CallShape::Global(name_idx, arg0) => self
                .load_global_cached(code, name_idx)
                .ok()
                .map(|callable| (callable, Some(arg0))),
            CallShape::GlobalGlobal(fn_name_idx, cls_idx, base_idx) => self
                .load_global_cached(code, fn_name_idx)
                .ok()
                .and_then(|callable| {
                    let arg0 = self.load_global_cached(code, cls_idx).ok()?;
                    let _ = self.load_global_cached(code, base_idx).ok()?;
                    Some((callable, Some(arg0)))
                }),
            CallShape::FusedSuper(super_name_idx, method_name) => self
                .load_global_cached(code, super_name_idx)
                .ok()
                .and_then(|callee| {
                    let pyrust_core::Opaque::PyClass(callee_class) = callee.as_opaque()? else {
                        return None;
                    };
                    if !crate::interpreter::BuiltinTypeClass::Super.is_singleton(callee_class) {
                        return None;
                    }
                    let receiver = crate::interpreter::resolve_zero_arg_super_first_arg(self)?;
                    let instance = receiver.as_py_instance_rc()?;
                    let (start_class, _) =
                        crate::interpreter::resolve_zero_arg_super_class_uncached(self)?;
                    let function = crate::interpreter::super_plain_method(
                        &start_class,
                        instance,
                        &method_name,
                    )?;
                    Some((function, Some(receiver)))
                }),
        };
        self.monitor_leave_callback(previous);
        let Some((callable, arg0)) = target else {
            return Ok(());
        };
        if callable.is_unset() || Self::monitor_is_inlined_comp(&callable) {
            return Ok(());
        }
        let arg0 = arg0
            .filter(|value| !value.is_unset())
            .unwrap_or_else(crate::interpreter::monitoring_missing);
        if call_tools != 0 {
            let (callable, arg0) = (callable.clone(), arg0.clone());
            self.monitor_emit(view_index, code, code_id, ev::CALL, at, move |_| {
                vec![offset_value(at), callable, arg0]
            })?;
        }
        if !Self::monitor_is_python_callable(&callable) {
            self.with_monitor_frame_state(view_index, |st| {
                st.pending_call = Some((at, callable, arg0));
            });
        }
        Ok(())
    }

    /// The callable and first argument the call instruction `insn` passes.
    fn monitor_call_shape(code: &FnCode, insn: &Insn, regs: &[Value]) -> Option<CallShape> {
        let reg = |r: u32| regs.get(r as usize).cloned();
        let first_of = |base: u32, count: usize| (count > 0).then(|| reg(base)).flatten();
        let name = |idx: u16| code.names.get(usize::from(idx)).map(ToString::to_string);
        Some(match insn {
            Insn::Call(func, argc) | Insn::CallMemo(func, argc) => {
                CallShape::Direct(reg(*func)?, first_of(func + 1, usize::from(*argc)))
            }
            Insn::CallReg {
                func,
                arg0,
                arg1,
                argc,
                ..
            } => {
                let first = if *argc >= 1 {
                    let a0 = reg(u32::from(*arg0))?;
                    if a0.is_unset() {
                        return None;
                    }
                    if *argc >= 2 && reg(u32::from(*arg1)).is_none_or(|a1| a1.is_unset()) {
                        return None;
                    }
                    Some(a0)
                } else {
                    None
                };
                CallShape::Direct(reg(u32::from(*func))?, first)
            }
            // Fused `with` special-method call (#4033): the callable the unfused
            // `Call` saw. A resolved load (only possible when a hook was armed
            // after it ran) left the function and its receiver; rebind them.
            Insn::CallSpecialForWith { func, method, argc } => {
                let receiver = reg(*func)?;
                let callable = match (
                    regs.get(*method as usize)
                        .and_then(Value::as_some)
                        .map(Value::kind),
                    receiver.as_some().and_then(Value::as_py_instance_rc),
                ) {
                    (Some(ValueKind::UserFunction(function)), Some(instance)) => {
                        Value::bound_method(Rc::clone(function), Rc::clone(instance))
                    }
                    _ => receiver,
                };
                CallShape::Direct(callable, first_of(func + 1, usize::from(*argc)))
            }
            Insn::CallKw { func, total, .. } => {
                CallShape::Direct(reg(*func)?, first_of(func + 1, usize::from(*total)))
            }
            Insn::CallExArgs(idx) => {
                let desc = code.descs[*idx as usize].as_call_ex_args();
                let arg0 = first_of(desc.func + 1, usize::from(desc.npos)).or_else(|| {
                    (desc.args_splat != crate::bytecode::NO_ARGS_SPLAT)
                        .then(|| reg(desc.args_splat))
                        .flatten()
                        .and_then(|splat| Self::monitor_first_item(&splat))
                });
                CallShape::Direct(reg(desc.func)?, arg0)
            }
            Insn::CallMethod {
                obj,
                name_idx,
                args_base,
                nargs,
                ..
            } => CallShape::Method(
                reg(*obj)?,
                name(*name_idx)?,
                first_of(*args_base, usize::from(*nargs)),
            ),
            Insn::CallMethodKw(idx) => {
                let desc = code.descs[*idx as usize].as_call_method_kw();
                CallShape::Method(
                    reg(desc.obj)?,
                    name(desc.name_idx)?,
                    first_of(desc.args_base, usize::from(desc.total)),
                )
            }
            Insn::CallMethodExpanded(idx) => {
                let desc = code.descs[*idx as usize].as_call_method_expanded();
                let first = reg(desc.pos_list).and_then(|list| Self::monitor_first_item(&list));
                CallShape::Method(reg(desc.obj)?, name(desc.name_idx)?, first)
            }
            Insn::CallSuperMethod(idx) => {
                let desc = code.descs[*idx as usize].as_call_super_method();
                if let Some(super_name_idx) = desc.fused_super_name_idx {
                    CallShape::FusedSuper(super_name_idx, name(desc.name_idx)?)
                } else {
                    let func = reg(desc.func)?;
                    let recv = reg(desc.recv)?;
                    let first = first_of(desc.args_base, usize::from(desc.nargs));
                    if recv.as_py_instance_rc().is_some() {
                        // Resolved `super().name(...)`: the function and `self`.
                        CallShape::Direct(func, Some(recv))
                    } else {
                        CallShape::Method(func, name(desc.name_idx)?, first)
                    }
                }
            }
            Insn::DictGetAddStore(idx) => {
                let desc = code.descs[*idx as usize].as_dict_get_add_store();
                CallShape::Method(
                    reg(desc.dict_reg)?,
                    name(desc.method_name_idx)?,
                    reg(desc.key_reg),
                )
            }
            Insn::TypeIsGlobal {
                arg, type_name_idx, ..
            }
            | Insn::TypeIsGlobalJump {
                arg, type_name_idx, ..
            }
            | Insn::CallGlobalUnary {
                arg,
                name_idx: type_name_idx,
                ..
            }
            | Insn::IsInstanceGlobal {
                arg,
                fn_name_idx: type_name_idx,
                ..
            } => {
                let arg_val = reg(*arg)?;
                if arg_val.is_unset() {
                    return None;
                }
                CallShape::Global(*type_name_idx, arg_val)
            }
            Insn::IsSubclassGlobal {
                fn_name_idx,
                cls_idx,
                base_idx,
                ..
            } => CallShape::GlobalGlobal(*fn_name_idx, *cls_idx, *base_idx),
            _ => return None,
        })
    }

    /// The first element of a positional-argument tuple or list.
    fn monitor_first_item(value: &Value) -> Option<Value> {
        if let Some(items) = value.as_tuple() {
            return items.first().cloned();
        }
        value.list_with(|items| items.first().cloned()).flatten()
    }

    /// What CPython's method-form `LOAD_ATTR` leaves for `obj.name(first,
    /// ...)`: an unbound method and `obj`, or the attribute and `first`.
    /// Never runs a property or another custom descriptor (the call
    /// instruction resolves the attribute itself); such a target is skipped.
    fn monitor_method_target(
        &mut self,
        obj: &Value,
        name: &str,
        first: Option<Value>,
    ) -> Option<(Value, Option<Value>)> {
        match obj.kind() {
            ValueKind::PyInstance(inst) => {
                let (shadow, class) = {
                    let inst = inst.borrow();
                    (inst.attrs.get(name).cloned(), Rc::clone(&inst.class))
                };
                if let Some(value) = shadow {
                    return Some((value, first));
                }
                match lookup_class_attr(&class, name) {
                    Some(attr) => match value_type_name_str(&attr).as_ref() {
                        "function"
                        | "method_descriptor"
                        | "builtin_function_or_method"
                        | "wrapper_descriptor" => Some((attr, Some(obj.clone()))),
                        "staticmethod" | "classmethod" => {
                            self.get_attr(obj, name).ok().map(|bound| (bound, first))
                        }
                        _ => None,
                    },
                    None => {
                        if let Ok(attr) = self.get_attr(&Value::py_class(Rc::clone(&class)), name)
                            && matches!(
                                value_type_name_str(&attr).as_ref(),
                                "method_descriptor" | "wrapper_descriptor"
                            )
                        {
                            return Some((attr, Some(obj.clone())));
                        }
                        if lookup_class_attr(&class, "__getattr__").is_some() {
                            return None;
                        }
                        self.get_attr(obj, name).ok().map(|bound| (bound, first))
                    }
                }
            }
            ValueKind::PyModule(_)
            | ValueKind::PyClass(_)
            | ValueKind::SuperProxy { .. }
            | ValueKind::SuperProxyClass { .. }
            | ValueKind::SuperProxyUnbound { .. } => {
                self.get_attr(obj, name).ok().map(|attr| (attr, first))
            }
            _ => {
                if let Some(class) = value_class_object(obj)
                    && let Ok(attr) = self.get_attr(&Value::py_class(class), name)
                    && matches!(
                        value_type_name_str(&attr).as_ref(),
                        "method_descriptor" | "wrapper_descriptor"
                    )
                {
                    return Some((attr, Some(obj.clone())));
                }
                let attr = self.get_attr(obj, name).ok()?;
                // A built-in method bound to `obj` stands for the type's
                // method descriptor called with `obj` first.
                let bound_to_obj = matches!(
                    value_type_name_str(&attr).as_ref(),
                    "builtin_function_or_method" | "method-wrapper"
                ) && self
                    .get_attr(&attr, "__self__")
                    .is_ok_and(|receiver| values_are_identical(&receiver, obj));
                Some(if bound_to_obj {
                    (attr, Some(obj.clone()))
                } else {
                    (attr, first)
                })
            }
        }
    }

    /// A Python function (or a method bound to one): the call runs a Python
    /// frame, which reports `PY_START`, not `C_RETURN`.
    fn monitor_is_python_callable(callable: &Value) -> bool {
        matches!(
            callable.kind(),
            ValueKind::UserFunction(_)
                | ValueKind::BoundMethod { .. }
                | ValueKind::ClassBoundMethod { .. }
        )
    }

    /// The implicit function running a PEP 709 inlined comprehension.
    fn monitor_is_inlined_comp(callable: &Value) -> bool {
        match callable.kind() {
            ValueKind::UserFunction(function) => function
                .precompiled_code
                .as_deref()
                .and_then(|code| code.downcast_ref::<FnCode>())
                .is_some_and(|code| code.is_inlined_comp),
            _ => false,
        }
    }
}
