/// True when `value` is a coroutine frame created by `async def` (an async
/// generator is one too).
///
/// Reads the immutable kind tag rather than the frame, so it stays correct
/// while the body is running and its state cell is checked out (#2978); the
/// previous `try_borrow` form silently answered `false` there.
pub(crate) fn is_coroutine_value(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::Generator(cell)
            if matches!(
                cell.kind(),
                GeneratorKind::Coroutine | GeneratorKind::AsyncGenerator
            )
    )
}

/// True while a frame object's body is on the call stack — CPython's
/// `gi_running` / `cr_running` / `ag_running` — or, for an async generator,
/// while an `asend`/`athrow`/`aclose` step owns its inner-`await` suspension
/// (`ag_running_async` in CPython 3.12).
///
/// A resume checks the state out of its cell in one of two ways: the native
/// path holds the cell mutably borrowed for the duration, and the gen-drive
/// trampoline (#2253) parks a [`GenDriving`] placeholder in it.  Both are the
/// same fact a re-entrant `next(g)` reports as "generator already executing"
/// (#2285).
pub(crate) fn generator_is_running(cell: &Rc<GeneratorCell>) -> bool {
    match cell.try_borrow() {
        Ok(state) => {
            state.is::<GenDriving>()
                || (cell.kind() == GeneratorKind::AsyncGenerator
                    && state
                        .downcast_ref::<GeneratorFrame>()
                        .is_some_and(GeneratorFrame::has_async_gen_running_owner))
        }
        Err(_) => true,
    }
}

/// True while a generator / coroutine / async generator is paused at a `yield`
/// or `await` point (CPython's `gi_suspended` / `cr_suspended` / `ag_suspended`).
///
/// False before the first resume (`pc == 0`), while the body is actively
/// executing (`generator_is_running`), and after exhaustion or `close()`
/// (`frame.done`).
pub(crate) fn generator_is_suspended(cell: &Rc<GeneratorCell>) -> bool {
    let Ok(state) = cell.try_borrow() else {
        return false;
    };
    state
        .downcast_ref::<GeneratorFrame>()
        .is_some_and(|frame| !frame.done && frame.pc != 0)
}

/// True when `value` is an async generator (`async def` containing `yield`).
///
/// Reads the same immutable tag as [`is_coroutine_value`].
pub(crate) fn is_async_generator_value(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::Generator(cell) if cell.kind() == GeneratorKind::AsyncGenerator
    )
}

/// Is `name` the generator method whose call the VM resumes directly on its
/// generator trampoline (`g.send(v)`, #3638)?
///
/// The VM gates that path on this protocol-owned predicate instead of naming
/// the method itself; the generic method path keeps every other name.
#[inline]
pub(crate) fn is_generator_send_method(name: &str) -> bool {
    name == "send"
}
