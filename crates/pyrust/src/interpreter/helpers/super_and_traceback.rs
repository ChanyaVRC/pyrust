/// Resolve zero-argument `super()` as CPython 3.12 does.
///
/// CPython compiles a bare `super()` into `super(__class__, <first argument>)`:
/// `__class__` is the implicit cell synthesised for every function lexically
/// nested in a class body, and the first argument is the *current* frame's
/// first positional parameter (typically `self` or `cls`).
///
/// pyrust mirrors this by:
/// - Writing `__class__` into the class env after the class body runs
///   (`Insn::MakeClass` in vm.rs).  Functions defined inside the class capture
///   the same env at `MakeFunction` time, so `__class__` is reachable through
///   their env chain.
/// - Reading the first parameter from register 0 of the executing frame.
///
/// The executing frame is the innermost function frame **after skipping PEP 709
/// inlined comprehensions** (list/set/dict): CPython runs those inside the
/// enclosing function, so `super()` there sees the method's `self` / `cls`
/// (#3358).  Generator expressions are real frames in CPython 3.12, so their
/// first argument is the hidden `.0` iterator and `super()` inside one raises
/// `TypeError: super(type, obj): obj must be an instance or subtype of type`.
///
/// Returns `(class_value, first_arg_value)` on success.
///
/// Errors (all `RuntimeError`, matching `super_init_without_args`):
/// - `super(): no arguments` — no function frame, or the frame has no leading
///   positional parameter (`def f():`, `def f(*a):`, `def f(*, k):`, a class
///   body, module scope).
/// - `super(): __class__ cell not found` — the frame has a first argument but
///   no enclosing class provides `__class__` (a plain module-level function).
pub(crate) fn resolve_zero_arg_super(interp: &Interpreter) -> crate::error::Result<(Value, Value)> {
    // CPython checks `co_argcount == 0` and an unbound first argument before
    // looking at `__class__`.
    let first_arg = match resolve_zero_arg_super_first_arg_status(interp) {
        ZeroArgSuperFirstArg::Found(value) => value,
        ZeroArgSuperFirstArg::NoArguments => {
            return Err(PyError::runtime("super(): no arguments".to_string()));
        }
        ZeroArgSuperFirstArg::Deleted(_) => {
            return Err(PyError::runtime("super(): arg[0] deleted".to_string()));
        }
    };

    // `__class__` is written by MakeClass into the class env after the class
    // body finishes; the method captured the same Rc<RefCell<Environment>> at
    // MakeFunction time.
    let Some(class_val) = lookup_name_in_env(&interp.env, "__class__")? else {
        return Err(PyError::runtime(
            "super(): __class__ cell not found".to_string(),
        ));
    };

    Ok((class_val, first_arg))
}

/// Fast inline borrow of the current frame's register-bound first positional
/// argument for a non-inlined-comprehension `FnCode` (#3925).
///
/// When `code.is_inlined_comp` is false, the top entry of `vm_frame_views` is
/// the executing frame itself, so we avoid `zero_arg_super_frame_view`'s
/// comprehension-name scan and `Any` downcast and avoid cloning the receiver
/// until the cache probe hits. Returns `Err(())` for inlined comprehensions,
/// generators, cell-captured `self`, or missing/unset arguments so callers
/// fall back to [`resolve_zero_arg_super_first_arg`].
#[inline]
pub(crate) fn fast_zero_arg_super_first_arg_ref<'a>(
    interp: &'a Interpreter,
    code: &crate::bytecode::FnCode,
) -> std::result::Result<&'a Value, ()> {
    if code.is_inlined_comp {
        return Err(());
    }
    let view = interp.vm_frame_views.last().ok_or(())?;
    let function = match &view.owner {
        FrameOwner::ClassMethod(f) | FrameOwner::Function(f) => f,
        _ => return Err(()),
    };
    let first = function.params.first().ok_or(())?;
    if first.is_args || first.is_kwargs || first.is_keyword_only {
        return Err(());
    }
    let pyrust_core::ParamBind::Reg(reg) = *function.param_binds.first().ok_or(())? else {
        return Err(());
    };
    let slot = reg as usize;
    if slot >= view.regs_len {
        return Err(());
    }
    // SAFETY: `view` is the live active frame at the top of `vm_frame_views`,
    // `slot < view.regs_len`, and `interp` is immutably borrowed for `'a`, so
    // the register slot is live and not mutably aliased for `'a`.
    let value = unsafe { view.regs_ptr.add(slot).as_ref() };
    if value.is_unset() {
        return Err(());
    }
    Ok(value)
}

/// Read the current frame's first positional argument (`self` / `cls`) for
/// zero-argument `super()`, skipping PEP 709 inlined comprehension views as
/// CPython 3.12 does.
#[inline]
pub(crate) fn resolve_zero_arg_super_first_arg(interp: &Interpreter) -> Option<Value> {
    interp.zero_arg_super_frame_view()?.first_positional_arg()
}

/// Status variant of [`resolve_zero_arg_super_first_arg`] distinguishing
/// `co_argcount == 0` from a deleted first positional parameter (`del self`).
#[inline]
pub(crate) fn resolve_zero_arg_super_first_arg_status(
    interp: &Interpreter,
) -> ZeroArgSuperFirstArg {
    match interp.zero_arg_super_frame_view() {
        Some(view) => view.first_positional_arg_status(),
        None => ZeroArgSuperFirstArg::NoArguments,
    }
}

/// Resolve the defining class (`__class__`) for zero-argument `super()` from
/// `interp.env`, returning `(class, cacheable)` (#3925).
///
/// A lookup is cacheable only when `__class__` is bound directly in the active
/// non-root lexical environment (the method's class env, with no active
/// class-annotation provider) and the enclosing root namespace has caching
/// enabled with a non-saturated structure version. Module-scope bindings and
/// ancestor lookups stay uncached so class-body execution and module fast-local
/// writes cannot leave a stale site entry behind.
#[inline]
pub(crate) fn resolve_zero_arg_super_class_uncached(
    interp: &Interpreter,
) -> Option<(Rc<RefCell<PyClass>>, bool)> {
    {
        let env = interp.env.borrow();
        if env.parent.is_some()
            && env.class_annotation_binding("__class__").is_none()
            && let Some(class_val) = env.namespace_values().get("__class__")
        {
            return match class_val.kind() {
                ValueKind::PyClass(class) => {
                    let (_, _, structure_version, _, cache_disabled) =
                        env.namespace_cache_snapshot();
                    let cacheable = !cache_disabled && structure_version != u64::MAX;
                    Some((Rc::clone(class), cacheable))
                }
                _ => None,
            };
        }
    }
    let class_val = lookup_name_in_env(&interp.env, "__class__").ok()??;
    match class_val.kind() {
        ValueKind::PyClass(class) => Some((Rc::clone(class), false)),
        _ => None,
    }
}

/// Format the exception chain that precedes `exc_val` as a prefix string to
/// prepend to the main traceback output.
///
/// Walks `__cause__` (when `__suppress_context__ == True`) or `__context__`
/// (when `__suppress_context__` is falsy) and collects the chain from innermost
/// (closest to `exc_val`) to outermost.  The chain is then reversed and printed
/// oldest-first, matching CPython's display order.
///
/// Each chained exception is rendered as its own full traceback block — a
/// `Traceback (most recent call last):` header, the `File ...` frames derived
/// from that exception's `__traceback__` chain (issues #2408/#2412), and its
/// `ClassName: msg` line — followed by the connecting banner.  When the chained
/// exception has no `__traceback__` (constructed but never raised), CPython
/// omits the traceback block and prints just the `ClassName: msg` line; we do
/// the same.
///
/// Returns an empty string when there is no visible chain (no `__cause__` /
/// `__context__`, or the chain is suppressed via `raise X from None`).
///
/// `filename`/`src` feed the per-frame `File ...`/source-line rendering; they
/// mirror the values the main traceback uses (a single-file program shares one
/// filename, the tb nodes carry no per-frame filename).
/// Return `true` when `value` is a `BaseExceptionGroup` instance (PEP 654).
pub(crate) fn is_exception_group_value(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::PyInstance(inst)
            if pyrust_core::class_chain_contains_builtin_exception(
                &inst.borrow().class,
                "BaseExceptionGroup",
            )
    )
}

/// Extract the `.exceptions` tuple from a `BaseExceptionGroup` instance.
fn exception_group_children(value: &Value) -> Vec<Value> {
    let ValueKind::PyInstance(inst) = value.kind() else {
        return Vec::new();
    };
    inst.borrow()
        .attrs
        .get_slot("exceptions")
        .and_then(|v| v.as_tuple().map(|t| t.to_vec()))
        .unwrap_or_default()
}

/// Format an exception's closing line plus any PEP 678 `__notes__`.
fn format_single_exc_line_with_notes(interp: &mut crate::Interpreter, value: &Value) -> String {
    let mut line = format_single_exc_line(interp, value);
    if let ValueKind::PyInstance(inst) = value.kind()
        && let Some(notes) = inst.borrow().attrs.get_cloned("__notes__")
    {
        let items = if let Some(tuple) = notes.as_tuple() {
            Some(tuple.to_vec())
        } else {
            notes.as_list().map(|list| list.to_vec())
        };
        if let Some(items) = items {
            for note in &items {
                line.push('\n');
                line.push_str(&note.to_py_str());
            }
        } else {
            line.push('\n');
            line.push_str(&notes.repr_raw());
        }
    }
    line
}

/// Render a `BaseExceptionGroup` tree in CPython 3.12's PEP 654 box-drawing
/// format (issue #2993), starting at `depth` (`0` = top-level uncaught group).
///
/// `frames_override` supplies the already-resolved frame list for the outermost
/// uncaught group (`Some(frames)`); nested groups and chained groups derive
/// their frames from their own `__traceback__` slot (`None`).
pub(crate) fn format_exception_group_traceback(
    interp: &mut crate::Interpreter,
    exc: &Value,
    frames_override: Option<&[pyrust_core::FrameInfo]>,
    filename: &std::sync::Arc<str>,
    src: &str,
) -> String {
    let mut out = String::new();
    format_exception_group_at_depth(interp, exc, frames_override, filename, src, 0, &mut out);
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

fn format_exception_group_at_depth(
    interp: &mut crate::Interpreter,
    exc: &Value,
    frames_override: Option<&[pyrust_core::FrameInfo]>,
    filename: &std::sync::Arc<str>,
    src: &str,
    depth: usize,
    out: &mut String,
) {
    use std::fmt::Write as _;
    let bar_indent = "  ".repeat(depth + 1);
    let line_prefix = format!("{bar_indent}| ");
    let owned_frames: Vec<pyrust_core::FrameInfo>;
    let frames: &[pyrust_core::FrameInfo] = match frames_override {
        Some(f) => f,
        None => {
            owned_frames = chained_exc_frames(interp, exc, filename, src).unwrap_or_default();
            &owned_frames
        }
    };
    let exc_line = format_single_exc_line_with_notes(interp, exc);

    if !frames.is_empty() {
        let plain = pyrust_core::format_traceback_with_carets(
            frames,
            &exc_line,
            !interp.cold.runtime_config.no_debug_ranges,
        );
        let mut lines = plain.split('\n');
        if let Some(first) = lines.next() {
            let header = first.replacen(
                "Traceback (most recent call last):",
                "Exception Group Traceback (most recent call last):",
                1,
            );
            if depth == 0 {
                let _ = writeln!(out, "{bar_indent}+ {header}");
            } else {
                let _ = writeln!(out, "{line_prefix}{header}");
            }
        }
        for line in lines {
            let _ = writeln!(out, "{line_prefix}{line}");
        }
    } else {
        for line in exc_line.split('\n') {
            let _ = writeln!(out, "{line_prefix}{line}");
        }
    }

    let children = exception_group_children(exc);
    let child_bar_indent = "  ".repeat(depth + 2);
    let child_prefix = format!("{child_bar_indent}| ");
    for (idx, child) in children.iter().enumerate() {
        let num = idx + 1;
        if idx == 0 {
            let _ = writeln!(
                out,
                "{bar_indent}+-+---------------- {num} ----------------"
            );
        } else {
            let _ = writeln!(
                out,
                "{child_bar_indent}+---------------- {num} ----------------"
            );
        }

        // Format any __cause__ / __context__ chain belonging to `child` first.
        format_exc_chain_prefix_at_depth(interp, child, filename, src, depth + 1, out);

        if is_exception_group_value(child) {
            format_exception_group_at_depth(interp, child, None, filename, src, depth + 1, out);
        } else {
            let block = format_chained_exc_block(interp, child, filename, src);
            for line in block.split('\n') {
                let _ = writeln!(out, "{child_prefix}{line}");
            }
            if idx + 1 == children.len() {
                let _ = writeln!(
                    out,
                    "{child_bar_indent}+------------------------------------"
                );
            }
        }
    }
}

/// Like `format_exc_chain_prefix`, but emits into `out` indented for an
/// ExceptionGroup sub-exception at `depth` (`depth >= 1`).
fn format_exc_chain_prefix_at_depth(
    interp: &mut crate::Interpreter,
    exc_val: &Value,
    filename: &std::sync::Arc<str>,
    src: &str,
    depth: usize,
    out: &mut String,
) {
    use std::fmt::Write as _;
    let chain = collect_exc_chain(exc_val);
    if chain.is_empty() {
        return;
    }
    let line_prefix = format!("{}| ", "  ".repeat(depth + 1));
    for (exc, is_cause) in chain {
        if is_exception_group_value(&exc) {
            format_exception_group_at_depth(interp, &exc, None, filename, src, depth, out);
        } else {
            let block = format_chained_exc_block(interp, &exc, filename, src);
            for line in block.split('\n') {
                let _ = writeln!(out, "{line_prefix}{line}");
            }
        }
        let _ = writeln!(out, "{line_prefix}");
        if is_cause {
            let _ = writeln!(
                out,
                "{line_prefix}The above exception was the direct cause of the following exception:"
            );
        } else {
            let _ = writeln!(
                out,
                "{line_prefix}During handling of the above exception, another exception occurred:"
            );
        }
        let _ = writeln!(out, "{line_prefix}");
    }
}

/// Collect `(exc_value, is_cause)` pairs from oldest to innermost.
fn collect_exc_chain(exc_val: &Value) -> Vec<(Value, bool)> {
    let mut chain: Vec<(Value, bool)> = Vec::new();
    let mut seen: HashSet<*const ()> = HashSet::new();

    let mut current = exc_val.clone();
    loop {
        let ValueKind::PyInstance(inst) = current.kind() else {
            break;
        };
        let raw_ptr = Rc::as_ptr(inst) as *const ();
        if !seen.insert(raw_ptr) {
            break; // cycle guard
        }
        let borrow = inst.borrow();
        let suppress = borrow
            .attrs
            .get_cloned_or_slot("__suppress_context__")
            .and_then(|v| match v.kind() {
                ValueKind::Bool(b) => Some(b),
                _ => None,
            })
            .unwrap_or(false);

        if suppress {
            let cause = borrow.attrs.get_cloned_or_slot("__cause__");
            drop(borrow);
            match cause {
                Some(c) if !matches!(c.kind(), ValueKind::None) => {
                    if let ValueKind::PyInstance(next_inst) = c.kind()
                        && seen.contains(&(Rc::as_ptr(next_inst) as *const ()))
                    {
                        break;
                    }
                    chain.push((c.clone(), true));
                    current = c;
                }
                _ => break,
            }
        } else {
            let context = borrow.attrs.get_cloned_or_slot("__context__");
            drop(borrow);
            match context {
                Some(c) if !matches!(c.kind(), ValueKind::None) => {
                    if let ValueKind::PyInstance(next_inst) = c.kind()
                        && seen.contains(&(Rc::as_ptr(next_inst) as *const ()))
                    {
                        break;
                    }
                    chain.push((c.clone(), false));
                    current = c;
                }
                _ => break,
            }
        }
    }
    chain.reverse();
    chain
}

pub(crate) fn format_exc_chain_prefix(
    interp: &mut crate::Interpreter,
    exc_val: &Value,
    filename: &std::sync::Arc<str>,
    src: &str,
) -> String {
    let chain = collect_exc_chain(exc_val);
    if chain.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    for (exc, is_cause) in chain {
        if is_exception_group_value(&exc) {
            out.push_str(&format_exception_group_traceback(
                interp, &exc, None, filename, src,
            ));
        } else {
            out.push_str(&format_chained_exc_block(interp, &exc, filename, src));
        }
        out.push('\n');
        out.push('\n');
        if is_cause {
            out.push_str("The above exception was the direct cause of the following exception:\n");
        } else {
            out.push_str("During handling of the above exception, another exception occurred:\n");
        }
        out.push('\n');
    }
    out
}

/// Render a chained exception as its own full traceback block: a
/// `Traceback (most recent call last):` header, the `File ...` frames derived
/// from the exception's `__traceback__` chain, and the closing `ClassName: msg`
/// line.  When the exception carries no `__traceback__` (it was constructed but
/// never raised), CPython prints just the `ClassName: msg` line with no
/// traceback header — we do the same by delegating to `format_single_exc_line`.
///
/// Frames are derived through the same `walk_frames` / deferred-materialisation
/// path as the main uncaught traceback (`uncaught_inner_frames_from_tb`); a
/// chained exception's stored `__traceback__` is the authoritative, Python-
/// visible frame list (verified to match CPython via `__context__`/`__cause__`
/// introspection).  Unlike the main block, a chained block has no synthetic
/// `<module>` frame prepended — its `<module>` node, when present, is already
/// part of its own `__traceback__` chain.
fn format_chained_exc_block(
    interp: &mut crate::Interpreter,
    exc: &Value,
    filename: &std::sync::Arc<str>,
    src: &str,
) -> String {
    let exc_line = format_single_exc_line(interp, exc);
    let frames = chained_exc_frames(interp, exc, filename, src);
    match frames {
        Some(frames) if !frames.is_empty() => pyrust_core::format_traceback_with_carets(
            &frames,
            &exc_line,
            !interp.cold.runtime_config.no_debug_ranges,
        ),
        // No traceback: constructed-but-never-raised exception.  CPython omits
        // the traceback header and prints only the `ClassName: msg` line.
        _ => exc_line,
    }
}

/// Derive a chained exception's frame list from its `__traceback__` chain,
/// materialising the deferred placeholder (cold path) and walking the tb nodes.
/// Returns `None` when the exception has no `__traceback__` (never raised) or
/// the chain walks to an empty node list.
pub(crate) fn chained_exc_frames(
    interp: &mut crate::Interpreter,
    exc: &Value,
    filename: &std::sync::Arc<str>,
    src: &str,
) -> Option<Vec<pyrust_core::FrameInfo>> {
    let ValueKind::PyInstance(inst) = exc.kind() else {
        return None;
    };
    // The traceback lives in C-style slot storage, independent of `__dict__`.
    let stored = inst.borrow().attrs.get_cloned_or_slot("__traceback__");
    let stored = stored.filter(|tb| !tb.is_none())?;
    // Materialise the deferred placeholder if needed (cold uncaught path).
    let tb = interp
        .materialize_deferred_traceback(&stored)
        .unwrap_or(stored);
    let nodes = pyrust_builtins::traceback::walk_frames_with_loc(&tb);
    if nodes.is_empty() {
        return None;
    }
    let frames = nodes
        .into_iter()
        .map(|(node_filename, funcname, lineno, col_span)| {
            let lineno = if lineno > 0 {
                Some(lineno as u32)
            } else {
                None
            };
            let source_line = crate::interpreter::resolve_frame_source_line(
                &node_filename,
                lineno,
                filename.as_ref(),
                src,
            );
            pyrust_core::FrameInfo {
                filename: std::sync::Arc::from(node_filename),
                lineno,
                first_lineno: 0,
                source_line,
                funcname: std::sync::Arc::from(&funcname[..]),
                // Reconstructed only for formatted chained-exception output.
                globals: None,
                // PEP 657 caret anchor recovered from the chained exception's
                // traceback chain (#2411).
                col_span,
                locals: None,
                frame: None,
            }
        })
        .collect();
    Some(frames)
}

/// Format a single exception value as `"ClassName: msg"` (or just `"ClassName"`
/// when the message is empty).  Used by `format_exc_chain_prefix`.
fn format_single_exc_line(interp: &mut crate::Interpreter, value: &Value) -> String {
    match value.kind() {
        ValueKind::PyInstance(inst) => {
            let class_name = inst.borrow().class.borrow().name.clone();
            // Dispatch arg __repr__/__str__ overrides like CPython's
            // traceback printer (issue #2390 review); a raising dunder
            // falls back to the data-only renderer.
            let inst_rc = Rc::clone(inst);
            let cls = Rc::clone(&inst_rc.borrow().class);
            let msg =
                crate::interpreter::exception_str_with_dispatch(interp, value, &inst_rc, &cls)
                    .unwrap_or_else(|_| value.to_py_str());
            let mut line = if msg.is_empty() {
                class_name
            } else {
                format!("{class_name}: {msg}")
            };
            if let Some(suffix) = interp.suggestion_suffix_for_exc_value(value, None) {
                line.push_str(&suffix);
            }
            line
        }
        _ => format!("Uncaught exception: {}", value.repr_raw()),
    }
}

/// Fast inline negative check against `PyClass::del_slot_cache`: returns
/// `true` only when the cache holds a valid stamp for the current class epoch
/// proving neither `class` nor any ancestor defines `__del__` (issue #4126).
#[inline(always)]
pub(crate) fn class_cached_no_finalizer(class: &PyClass) -> bool {
    if let Some((cached_version, cached_epoch, has_del)) = class.del_slot_cache.get()
        && !has_del
    {
        let version = class.mutation_version.get();
        return pyrust_core::class_cache_stamp_matches(version, cached_version, cached_epoch);
    }
    false
}

/// Resolve the `__del__` class slot using `PyClass::del_slot_cache` so the
/// overwhelming majority of classes without `__del__` skip the MRO hash walk
/// completely (issue #2987).  When a `__del__` slot *is* present, any slot
/// value (plain function, staticmethod, classmethod, property,
/// cached_property, user descriptor, callable instance, or non-callable) is
/// returned so `invoke_class_method` binds/dispatches it.
#[inline]
fn resolve_del_slot(class: &Rc<RefCell<PyClass>>) -> Option<Value> {
    if class_cached_no_finalizer(&class.borrow()) {
        return None;
    }
    resolve_del_slot_slow(class)
}

#[cold]
#[inline(never)]
fn resolve_del_slot_slow(class: &Rc<RefCell<PyClass>>) -> Option<Value> {
    let method = lookup_class_attr(class, "__del__");
    let has_del = method.is_some();
    let borrowed = class.borrow();
    if let Some((version, epoch)) = pyrust_core::class_cache_stamp(borrowed.mutation_version.get())
    {
        borrowed.del_slot_cache.set(Some((version, epoch, has_del)));
    }
    method
}

/// Release a binding removed by `del`, then run any `__del__` that became due.
///
/// Dropping `val` may free the last reference to an instance whose class
/// defines `__del__`; the core drop hook queues such instances instead of
/// freeing them (issue #3341), and the queue is run here so the finalizer
/// fires before the statement after `del`, as in CPython.
#[inline]
pub(crate) fn drop_deleted_binding(interp: &mut Interpreter, val: Value) {
    drop(val);
    if pyrust_core::has_pending_finalizers() {
        interp.run_pending_finalizers();
    }
}

impl Interpreter {
    /// Note that a class gained a `__del__` attribute: from now on dying
    /// instances are offered to the finalizer queue. Instances of the class
    /// may already exist (`Cls.__del__ = f`), uncounted and possibly held by
    /// a dead temporary, so the per-step safepoint runs at least once.
    #[cold]
    pub(crate) fn arm_finalizers(&mut self) {
        pyrust_core::arm_finalizers();
        self.sync_vm_hooks_flags();
        self.start_finalizer_polling();
    }

    /// A class is being created whose bases may inherit `__del__` from a
    /// native class that never armed the finalizers itself (`io.IOBase`
    /// closes a forgotten stream, issue #3790): arm them, as a `__del__` in
    /// the class body would.
    pub(crate) fn arm_finalizers_for_inherited_del(
        &mut self,
        base: Option<&Rc<RefCell<PyClass>>>,
        extra_bases: &[Rc<RefCell<PyClass>>],
    ) {
        if !pyrust_core::finalizers_armed()
            && base
                .into_iter()
                .chain(extra_bases)
                .any(|class| resolve_del_slot(class).is_some())
        {
            self.arm_finalizers();
        }
    }

    /// Switch the per-step `__del__` safepoint on. When it was off, dead
    /// temporaries were not being released, so it starts by releasing the
    /// current frame's.
    fn start_finalizer_polling(&mut self) {
        let polling = crate::interpreter::execution::VM_HOOK_SAFEPOINT;
        if self.vm_hooks_flags & polling == 0 {
            self.bump_safepoint_epoch();
            self.vm_hooks_flags |= polling;
        }
    }

    /// A class without a cached construction plan is being instantiated: when
    /// it defines `__del__`, count the instance and start polling the
    /// finalizer queue before every instruction, so its `__del__` runs as
    /// soon as the last reference goes away.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_possible_finalizable_instance(&mut self, class: &Rc<RefCell<PyClass>>) {
        if pyrust_core::finalizers_armed() && resolve_del_slot(class).is_some() {
            pyrust_core::note_finalizable_instance();
            self.start_finalizer_polling();
        }
    }

    /// A generator that may need closing when dropped was created (issue
    /// #3739): count it and poll the finalizer queue per instruction, and at
    /// frame exits, while it is alive. `GeneratorFrame`'s `Drop` gives the
    /// count back.
    #[inline(never)]
    pub(crate) fn note_finalizable_generator(&mut self) {
        pyrust_core::note_finalizable_instance();
        self.vm_hooks_flags |= crate::interpreter::execution::VM_HOOK_FINALIZER_ARMED;
        self.start_finalizer_polling();
    }

    /// Call `__del__` on every instance queued by the core drop hooks.
    ///
    /// Runs until the queue is empty: a finalizer may drop further instances.
    /// Each queued instance is already marked finalized, so a finalizer that
    /// resurrects its instance is not called again (PEP 442).
    #[cold]
    #[inline(never)]
    pub(crate) fn run_pending_finalizers(&mut self) {
        while pyrust_core::has_pending_finalizers() {
            for instance in pyrust_core::take_pending_finalizers() {
                self.run_finalizer(instance);
            }
        }
    }

    /// Run the automatic cyclic collection an allocation made due (U14e), at
    /// a VM safepoint, the way CPython's eval breaker calls `_Py_RunGC`. The
    /// due flag is withdrawn first, so a collection that is skipped (nested,
    /// disabled) or whose callbacks fail never leaves it set.
    #[cold]
    #[inline(never)]
    pub(crate) fn run_automatic_gc(&mut self) {
        if pyrust_core::gc_take_collection_pending() {
            crate::builtin_modules::gc::collect_automatic(self);
        }
    }

    /// Interpreter shutdown: finalize what is still alive, as CPython does when
    /// it tears down `__main__`.
    ///
    /// The globals of `__main__` are rebound to `None` in CPython's
    /// `_PyModule_ClearDict` order (names with a single leading underscore
    /// first, then the rest, each in definition order) and the finalizers that
    /// become due run after each one. Nothing happens, and no global is
    /// touched, unless some class defined `__del__` or a generator that may
    /// need closing is alive (issue #3739). Afterwards finalizers are
    /// switched off, so objects freed during process teardown stay silent.
    ///
    /// Cyclic garbage is collected first, while every global is still bound,
    /// and only when the collection could be observed (a finalizer, a weakref
    /// callback, or a `gc` callback): with `gc` enabled as CPython's
    /// `PyGC_Collect()` after the atexit callbacks (`gc.callbacks` invoked),
    /// otherwise as the callback-free `_PyGC_CollectNoFail` that
    /// `finalize_modules` runs before module namespaces are cleared. Another
    /// collection after the rebinding passes finalizes the cycles they left
    /// unreachable; it calls no weakref callback, as CPython frees the weakref
    /// objects of `__main__` together with their referents (U14d, decision
    /// D1).
    pub fn run_exit_finalizers(&mut self) {
        use crate::builtin_modules::gc::{
            CollectCallbacks, collect_cycles, gc_is_enabled, has_gc_callbacks,
        };
        let finalizers_live = pyrust_core::finalizers_armed()
            || pyrust_core::live_finalizable_instances() != 0
            || pyrust_core::has_pending_finalizers();
        let gc_enabled = gc_is_enabled(self);
        if finalizers_live || pyrust_core::has_live_weakref_callbacks() {
            self.run_pending_finalizers();
            let mode = if gc_enabled {
                CollectCallbacks::Gc
            } else {
                CollectCallbacks::WeakrefOnly
            };
            collect_cycles(self, 2, mode);
        } else if gc_enabled && has_gc_callbacks(self) {
            collect_cycles(self, 2, CollectCallbacks::Gc);
        }
        if !finalizers_live {
            return;
        }
        // The teardown below frees `__main__`'s namespace in a fixed order;
        // an automatic collection started by a finalizer's allocations would
        // reorder it (and call weakref callbacks CPython never calls there).
        pyrust_core::gc_set_enabled(false);
        self.run_pending_finalizers();
        if let Ok(main_module) = self.load_module("__main__") {
            let names = self.module_global_names(&main_module);
            // CPython 3.12 frees `__main__`'s globals as cyclic garbage, so a
            // suspended generator bound there is finalized while every global
            // is still bound, in creation order (issue #3739).
            for name in &names {
                if name.starts_with("__") {
                    continue;
                }
                if let Ok(value) = self.get_attr(&main_module, name) {
                    self.finalize_generator_at_exit(value);
                }
            }
            for private_pass in [true, false] {
                for name in &names {
                    let is_dunder = name.starts_with("__");
                    let is_private = name.starts_with('_') && !is_dunder;
                    if is_dunder || is_private != private_pass {
                        continue;
                    }
                    let _ = self.assign_attr(main_module.clone(), name, Value::none());
                    self.run_pending_finalizers();
                }
            }
        }
        self.run_pending_finalizers();
        // Cycles the rebinding left unreachable (`_PyGC_CollectNoFail`).
        collect_cycles(self, 2, CollectCallbacks::Silent);
        self.run_pending_finalizers();
        pyrust_core::disarm_finalizers();
        // The mirror is shared by every interpreter of this thread's group.
        pyrust_core::gc_set_enabled(gc_enabled);
        self.sync_vm_hooks_flags();
    }

    /// Shutdown finalization of a generator still referenced from `__main__`
    /// (issue #3739): when it would be finalized on drop, mark it finalized
    /// (so the later drop stays silent) and close it — or hand it to its
    /// async-generator finalizer hook — now.
    fn finalize_generator_at_exit(&mut self, value: Value) {
        let ValueKind::Generator(cell) = value.kind() else {
            return;
        };
        let due = cell.try_borrow_mut().is_ok_and(|mut state| {
            state
                .downcast_mut::<crate::interpreter::execution::GeneratorFrame>()
                .is_some_and(|frame| {
                    let due = frame.needs_finalization();
                    frame.finalized |= due;
                    due
                })
        });
        if due {
            self.run_finalizer(value);
        }
    }

    /// Names bound in `module`'s namespace, in definition order.
    fn module_global_names(&mut self, module: &Value) -> Vec<String> {
        let Ok(namespace) = self.get_attr(module, "__dict__") else {
            return Vec::new();
        };
        let arg = [ExpandedCallArg {
            name: None,
            value: namespace,
        }];
        let Ok(keys) = self.call_function_expanded(Value::builtin_function("list"), &arg) else {
            return Vec::new();
        };
        let Some(keys) = keys.as_list() else {
            return Vec::new();
        };
        keys.iter()
            .filter_map(|key| key.as_str().map(str::to_string))
            .collect()
    }

    /// Call `instance.__del__()`, reporting an exception through
    /// `sys.unraisablehook` instead of propagating it (CPython's
    /// `slot_tp_finalize`). A queued generator is finalized instead
    /// (`_PyGen_Finalize`, issue #3739). The cyclic collector calls it for
    /// each finalizer it claims (PEP 442, U14d).
    pub(crate) fn run_finalizer(&mut self, instance: Value) {
        if matches!(instance.kind(), ValueKind::Generator(_)) {
            let outer_frames = pyrust_core::take_captured_error_frames();
            let outer_line = pyrust_core::get_current_vm_line();
            let outer_pc = pyrust_core::get_current_vm_pc();
            let outer_span = pyrust_core::get_current_vm_col_span();
            self.finalize_dropped_generator(instance);
            pyrust_core::restore_captured_error_frames(outer_frames);
            pyrust_core::set_current_vm_line(outer_line);
            pyrust_core::set_current_vm_pc(outer_pc);
            pyrust_core::set_current_vm_col_span(outer_span);
            return;
        }
        let Some(class) = instance
            .as_py_instance_rc()
            .map(|rc| Rc::clone(&rc.borrow().class))
        else {
            return;
        };
        let Some(method) = resolve_del_slot(&class) else {
            return;
        };
        // A finalizer runs between two instructions of unrelated code, and
        // possibly while an exception is unwinding: keep that code's traceback
        // state out of the finalizer's reach, and restore it afterwards.
        let outer_frames = pyrust_core::take_captured_error_frames();
        let outer_line = pyrust_core::get_current_vm_line();
        let outer_pc = pyrust_core::get_current_vm_pc();
        let outer_span = pyrust_core::get_current_vm_col_span();
        if let Err(err) = invoke_class_method(self, method.clone(), instance, &[]) {
            let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
            self.report_unraisable(err, &frames, None, method);
        }
        pyrust_core::restore_captured_error_frames(outer_frames);
        pyrust_core::set_current_vm_line(outer_line);
        pyrust_core::set_current_vm_pc(outer_pc);
        pyrust_core::set_current_vm_col_span(outer_span);
    }

    /// Call `callback(*args)` where no caller can receive its exception (a
    /// weakref callback, a `gc.callbacks` entry): an exception is reported
    /// through `sys.unraisablehook` with the callback as the object, as
    /// CPython's `PyErr_WriteUnraisable(callback)`. Like a finalizer, the
    /// callback runs between two instructions of unrelated code, so that
    /// code's traceback state is kept out of its reach and restored.
    pub(crate) fn call_reporting_unraisable(&mut self, callback: Value, args: &[ExpandedCallArg]) {
        let outer_frames = pyrust_core::take_captured_error_frames();
        let outer_line = pyrust_core::get_current_vm_line();
        let outer_pc = pyrust_core::get_current_vm_pc();
        let outer_span = pyrust_core::get_current_vm_col_span();
        if let Err(err) = self.call_function_expanded(callback.clone(), args) {
            let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
            self.report_unraisable(err, &frames, None, callback);
        }
        pyrust_core::restore_captured_error_frames(outer_frames);
        pyrust_core::set_current_vm_line(outer_line);
        pyrust_core::set_current_vm_pc(outer_pc);
        pyrust_core::set_current_vm_col_span(outer_span);
    }

    /// Report an exception that cannot be raised to any caller, as CPython's
    /// `PyErr_WriteUnraisable` does: build the `sys.unraisablehook` argument
    /// and call the hook. `frames` are the traceback frames of `err`.
    pub(crate) fn report_unraisable(
        &mut self,
        err: PyError,
        frames: &[pyrust_core::FrameInfo],
        err_msg: Option<&str>,
        object: Value,
    ) {
        let error_line = self.format_error_line(&err);
        let Ok(exc_value) = self.materialize_pyerror(err) else {
            return;
        };
        let exc_type = match exc_value.as_py_instance_rc() {
            Some(rc) => Value::py_class(Rc::clone(&rc.borrow().class)),
            None => Value::none(),
        };
        let exc_traceback = match self.get_attr(&exc_value, "__traceback__") {
            Ok(traceback) if !traceback.is_none() => traceback,
            _ if frames.is_empty() => Value::none(),
            _ => self.build_traceback_nodes_from_frames(frames, Value::none()),
        };
        let mut attrs = pyrust_core::InstanceAttrs::new();
        attrs.insert("exc_type", exc_type);
        attrs.insert("exc_value", exc_value);
        attrs.insert("exc_traceback", exc_traceback);
        attrs.insert("err_msg", err_msg.map_or_else(Value::none, Value::string));
        attrs.insert("object", object.clone());
        let class = PyClass {
            name: "UnraisableHookArgs".to_string(),
            qualname: "UnraisableHookArgs".to_string(),
            ..Default::default()
        };
        let unraisable = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: Rc::new(RefCell::new(class)),
            attrs,
        })));

        let hook = self
            .load_module("sys")
            .and_then(|sys_mod| self.get_attr(&sys_mod, "unraisablehook"));
        if let Ok(hook) = hook
            && !matches!(hook.kind(), ValueKind::BuiltinFunction(_))
        {
            let arg = [ExpandedCallArg {
                name: None,
                value: unraisable,
            }];
            if self.call_function_expanded(hook, &arg).is_ok() {
                return;
            }
            // A failing custom hook must not hide the original report.
            let _ = pyrust_core::take_captured_error_frames();
        }

        let object_repr = crate::interpreter::render_value_repr(self, &object)
            .unwrap_or_else(|_| object.repr_raw());
        let header = match err_msg {
            Some(msg) => format!("{msg}: {object_repr}"),
            None => format!("Exception ignored in: {object_repr}"),
        };
        let body = if frames.is_empty() {
            format!("{error_line}\n")
        } else {
            let mut text = pyrust_core::format_traceback_with_carets(
                frames,
                &error_line,
                !self.cold.runtime_config.no_debug_ranges,
            );
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text
        };
        let message = format!("{header}\n{body}");
        let wrote = if let Ok(sys_mod) = self.load_module("sys")
            && let Ok(stream) = self.get_attr(&sys_mod, "stderr")
            && !stream.is_none()
            && let Ok(write_fn) = self.get_attr(&stream, "write")
        {
            let arg = [ExpandedCallArg {
                name: None,
                value: Value::string(message.as_str()),
            }];
            self.call_function_expanded(write_fn, &arg).is_ok()
        } else {
            false
        };
        if !wrote {
            eprint!("{message}");
        }
    }
}
