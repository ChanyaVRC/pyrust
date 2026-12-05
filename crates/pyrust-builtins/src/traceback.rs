//! `traceback` built-in type for pyrust.
//!
//! CPython stores exception tracebacks as a linked list of `PyTracebackObject`
//! nodes, each carrying `tb_frame` (the frame executing at this level),
//! `tb_next` (the next *inner* traceback node, or `None` at the innermost),
//! `tb_lineno` (the source line), and `tb_lasti` (the last bytecode offset).
//!
//! pyrust builds an equivalent walkable chain from the frames captured lazily
//! as an exception unwinds (issue #2165), so user code can `while tb: tb =
//! tb.tb_next` and read `tb.tb_lineno` / `tb.tb_frame.f_code.co_name`
//! (issue #2170).  `tb_lasti` is a best-effort value (pyrust does not expose a
//! stable bytecode offset, so it is `-1`, which CPython also uses for frames
//! that have not yet executed an instruction).

use std::any::Any;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, GcTraverse, GcVisitor, PyError, Result, Value, builtin_ops_is,
};

pub const TYPE_NAME: &str = "traceback";
pub const TRACEBACK_OPS: &TracebackOps = &TracebackOps;

/// CPython 3.12.3 `types.TracebackType` class-level member and getset descriptors.
pub const NATIVE_FIELDS: &[crate::native_field_descriptor::NativeFieldSpec] = &[
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::Traceback,
        "tb_frame",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::Traceback,
        "tb_lasti",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::getset(
        crate::native_field_descriptor::NativeFieldDomain::Traceback,
        "tb_next",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::getset(
        crate::native_field_descriptor::NativeFieldDomain::Traceback,
        "tb_lineno",
        None,
    ),
];

/// Returns `true` if `ops` is `TracebackOps`.
#[inline]
pub fn is_traceback_ops(ops: &dyn BuiltinTypeOps) -> bool {
    builtin_ops_is::<TracebackOps>(ops)
}

/// Backing state for one node in a traceback chain.
pub struct TracebackState {
    /// `tb_frame` — the frame object executing at this level.
    pub frame: Value,
    /// `tb_next` — the next inner traceback node, or `None` at the innermost.
    pub next: Value,
    /// `tb_lineno` — the 1-based source line raising/propagating here.
    pub lineno: i64,
    /// `tb_lasti` — last bytecode offset (best-effort `-1`).
    pub lasti: i64,
    /// PEP 657 caret anchor `(full_start, prim_start, prim_end, full_end)` for
    /// the sub-expression that raised at this frame (issue #2411), or `None`.
    /// Carried so a re-raised / chained exception's printed traceback can render
    /// the same fine-grained carets the original uncaught traceback would.  Not
    /// exposed as a Python attribute (CPython keeps PEP 657 columns in the code
    /// object, not the traceback node); used only by the stderr formatter.
    pub col_span: Option<(u32, u32, u32, u32)>,
}

pub struct TracebackOps;

impl BuiltinTypeOps for TracebackOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, _state: &BuiltinState) -> String {
        "<traceback object>".to_string()
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<TracebackState>()?;
        match name {
            "tb_frame" => Some(s.frame.clone()),
            "tb_next" => Some(s.next.clone()),
            "tb_lineno" => Some(Value::int(s.lineno)),
            "tb_lasti" => Some(Value::int(s.lasti)),
            _ => None,
        }
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(s) = borrow.downcast_ref::<TracebackState>() else {
            return GcTraverse::Opaque;
        };
        visitor.value(&s.frame);
        visitor.value(&s.next);
        GcTraverse::Complete
    }

    fn gc_clear(&self, state: &BuiltinState) {
        let detached = {
            let Ok(mut borrow) = state.try_borrow_mut() else {
                return;
            };
            let Some(s) = borrow.downcast_mut::<TracebackState>() else {
                return;
            };
            (
                std::mem::replace(&mut s.frame, Value::none()),
                std::mem::replace(&mut s.next, Value::none()),
            )
        };
        drop(detached);
    }

    fn has_method(&self, name: &str) -> bool {
        name == "__dir__"
    }
}

/// Construct a traceback node value.
pub fn traceback_node(frame: Value, next: Value, lineno: i64, lasti: i64) -> Value {
    traceback_node_with_col(frame, next, lineno, lasti, None)
}

/// Construct a traceback node value carrying a PEP 657 caret anchor (#2411).
pub fn traceback_node_with_col(
    frame: Value,
    next: Value,
    lineno: i64,
    lasti: i64,
    col_span: Option<(u32, u32, u32, u32)>,
) -> Value {
    let state: Box<dyn Any> = Box::new(TracebackState {
        frame,
        next,
        lineno,
        lasti,
        col_span,
    });
    Value::builtin_object(TRACEBACK_OPS, state)
}

/// Returns `true` if `value` is a traceback object.
pub fn is_traceback(value: &Value) -> bool {
    matches!(value.kind(), pyrust_core::ValueKind::BuiltinObject { ops, .. } if builtin_ops_is::<TracebackOps>(ops))
}

/// Set `tb.tb_next = next`, validating type and cycle detection like CPython 3.12.3.
pub fn set_next(tb: &Value, next: Value) -> Result<()> {
    let pyrust_core::ValueKind::BuiltinObject {
        ops,
        state: tb_state,
    } = tb.kind()
    else {
        return Err(PyError::named("TypeError", "expected traceback object"));
    };
    if !builtin_ops_is::<TracebackOps>(ops) {
        return Err(PyError::named("TypeError", "expected traceback object"));
    }
    if !next.is_none() {
        if !is_traceback(&next) {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "expected traceback object, got '{}'",
                    pyrust_core::builtin_type_name(&next)
                ),
            ));
        }
        // Walk the proposed `next` chain to prevent creating a traceback loop.
        let mut cur = next.clone();
        loop {
            let pyrust_core::ValueKind::BuiltinObject { ops, state } = cur.kind() else {
                break;
            };
            if !builtin_ops_is::<TracebackOps>(ops) {
                break;
            }
            if std::rc::Rc::ptr_eq(tb_state, state) {
                return Err(PyError::named("ValueError", "traceback loop detected"));
            }
            let next_node = {
                let borrow = state.borrow();
                match borrow.downcast_ref::<TracebackState>() {
                    Some(s) => s.next.clone(),
                    None => break,
                }
            };
            cur = next_node;
        }
    }
    let mut borrow = tb_state.borrow_mut();
    if let Some(s) = borrow.downcast_mut::<TracebackState>() {
        s.next = next;
    }
    Ok(())
}

/// Read attribute `name` from any built-in object value (`frame`, `code`, …)
/// by dispatching to its `BuiltinTypeOps::getattr`.  Returns `None` when the
/// value is not a built-in object or has no such attribute.
fn builtin_getattr(value: &Value, name: &str) -> Option<Value> {
    match value.kind() {
        pyrust_core::ValueKind::BuiltinObject { ops, state } => ops.getattr(state, name),
        _ => None,
    }
}

/// Walk a traceback chain and return `(co_name, tb_lineno)` for each node,
/// outermost-first (the chain's natural `tb_next` order).  Returns an empty
/// `Vec` for a non-traceback value.
///
/// Used by the uncaught-exception stderr formatter (issue #2404) to derive its
/// frame list from the exception's prepended `__traceback__` chain instead of
/// the captured-frame snapshot, so a re-raised exception's printed traceback
/// matches the Python-visible `__traceback__` walk.
pub fn walk_frames(value: &Value) -> Vec<(String, i64)> {
    walk_frames_with_col(value)
        .into_iter()
        .map(|(name, lineno, _)| (name, lineno))
        .collect()
}

/// Like [`walk_frames`] but also returns each node's PEP 657 caret anchor
/// (`(full_start, prim_start, prim_end, full_end)`), for the stderr formatter to
/// render fine-grained carets on a re-raised / chained exception (issue #2411).
#[allow(clippy::type_complexity)]
pub fn walk_frames_with_col(value: &Value) -> Vec<(String, i64, Option<(u32, u32, u32, u32)>)> {
    walk_frames_with_loc(value)
        .into_iter()
        .map(|(_, name, lineno, col_span)| (name, lineno, col_span))
        .collect()
}

/// Like [`walk_frames_with_col`] but also returns each node's `co_filename`
/// (`(filename, co_name, tb_lineno, col_span)`), so frames originating from
/// imported or bundled modules keep their own filename instead of inheriting
/// the running script's path (issue #2993).
#[allow(clippy::type_complexity)]
pub fn walk_frames_with_loc(
    value: &Value,
) -> Vec<(String, String, i64, Option<(u32, u32, u32, u32)>)> {
    let mut out = Vec::new();
    let mut cur = value.clone();
    loop {
        let pyrust_core::ValueKind::BuiltinObject { ops, state } = cur.kind() else {
            break;
        };
        if !builtin_ops_is::<TracebackOps>(ops) {
            break;
        }
        let (frame, lineno, col_span, next) = {
            let borrow = state.borrow();
            match borrow.downcast_ref::<TracebackState>() {
                Some(s) => (s.frame.clone(), s.lineno, s.col_span, s.next.clone()),
                None => break,
            }
        };
        let code = builtin_getattr(&frame, "f_code");
        // co_filename and co_name via tb_frame.f_code.
        let filename = code
            .as_ref()
            .and_then(|c| builtin_getattr(c, "co_filename"))
            .and_then(|f| f.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let name = code
            .as_ref()
            .and_then(|c| builtin_getattr(c, "co_name"))
            .and_then(|n| n.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "<unknown>".to_string());
        out.push((filename, name, lineno, col_span));
        cur = next;
    }
    out
}

/// Count the number of nodes in a traceback chain by following `tb_next`.
/// Returns `0` for a non-traceback value.
pub fn chain_len(value: &Value) -> usize {
    let mut len = 0usize;
    let mut cur = value.clone();
    loop {
        let pyrust_core::ValueKind::BuiltinObject { ops, state } = cur.kind() else {
            break;
        };
        if !builtin_ops_is::<TracebackOps>(ops) {
            break;
        }
        let next = {
            let borrow = state.borrow();
            match borrow.downcast_ref::<TracebackState>() {
                Some(s) => s.next.clone(),
                None => break,
            }
        };
        len += 1;
        cur = next;
    }
    len
}
