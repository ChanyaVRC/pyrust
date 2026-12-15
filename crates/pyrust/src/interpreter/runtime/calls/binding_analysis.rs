/// Parameter shape of a `*args` / `**kwargs` callee that the VM trampoline
/// binds directly (#3637); see [`Interpreter::variadic_trampoline_shape`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct VariadicShape {
    /// Leading parameters that accept a positional argument.
    pub(crate) nfixed: usize,
    /// The `*args` parameter's index (always `nfixed`), when present.
    pub(crate) star: Option<usize>,
    /// The `**kwargs` parameter's index (always the last), when present.
    pub(crate) varkw: Option<usize>,
}

/// Format missing parameter names using CPython's diagnostic grammar.
fn format_missing_args(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => format!("'{only}'"),
        [first, second] => format!("'{first}' and '{second}'"),
        [init @ .., last] => {
            let quoted: Vec<String> = init.iter().map(|n| format!("'{n}'")).collect();
            format!("{}, and '{last}'", quoted.join(", "))
        }
    }
}

/// Validate required arguments after binding. Positional misses take
/// precedence over keyword-only misses, matching CPython.
fn check_missing_args(
    display: &str,
    missing_positional: &[&str],
    missing_kwonly: &[&str],
) -> Result<()> {
    if !missing_positional.is_empty() {
        let count = missing_positional.len();
        let arg_word = if count == 1 { "argument" } else { "arguments" };
        let names = format_missing_args(missing_positional);
        return Err(pyrust_core::type_err!(
            "{display}() missing {count} required positional {arg_word}: {names}"
        ));
    }
    if !missing_kwonly.is_empty() {
        let count = missing_kwonly.len();
        let arg_word = if count == 1 { "argument" } else { "arguments" };
        let names = format_missing_args(missing_kwonly);
        return Err(pyrust_core::type_err!(
            "{display}() missing {count} required keyword-only {arg_word}: {names}"
        ));
    }
    Ok(())
}

impl Interpreter {
    /// Decide whether a keyword call to `function` with `npos` positional
    /// arguments and the keyword names `kwnames` (in call order) binds *simply*
    /// — i.e. can be served by the `CallKw` fast bind without any CPython-parity
    /// diagnostic.  Returns `Some(slots)` (one parameter index per keyword name)
    /// when simple, or `None` when the call must take the general binder (which
    /// raises the correct TypeError, or absorbs leftovers into `**kwargs`).
    ///
    /// "Simple" requires, matching the general binder's success conditions:
    /// - the callee has no `*args` / `**kwargs` parameter (a `**kwargs` could
    ///   absorb an otherwise-unexpected keyword, so leave it to the slow path);
    /// - every keyword names a real, non-positional-only parameter;
    /// - no parameter is bound twice (a keyword duplicating a positional, or two
    ///   keywords naming the same param — the latter can't happen from distinct
    ///   names but is checked defensively);
    /// - the `npos` positionals fill leading non-keyword-only params and don't
    ///   overflow the positional capacity;
    /// - every still-unbound parameter has a default (no missing required arg).
    ///
    /// Any deviation returns `None`, so the general binder owns all error wording.
    pub(super) fn kwcall_resolve_simple(
        function: &Rc<UserFunction>,
        npos: usize,
        kwnames: &[Value],
    ) -> Option<smallvec::SmallVec<[u32; 4]>> {
        let params = &function.params;
        let nparams = params.len();
        // Reject variadic callees outright — the slow path handles *args/**kwargs
        // absorption and the diagnostics that depend on them.
        if params.iter().any(|p| p.is_args || p.is_kwargs) {
            return None;
        }
        // Positionals must fill leading params that can accept positional args.
        // A keyword-only param at/within 0..npos means a positional overflowed.
        if npos > nparams {
            return None;
        }
        for p in params.iter().take(npos) {
            if p.is_keyword_only {
                return None;
            }
        }
        // Per-param bound flags: positionals fill 0..npos.
        let mut bound: smallvec::SmallVec<[bool; 16]> = smallvec![false; nparams];
        for b in bound.iter_mut().take(npos) {
            *b = true;
        }
        let mut slots: smallvec::SmallVec<[u32; 4]> =
            smallvec::SmallVec::with_capacity(kwnames.len());
        for name_val in kwnames {
            let name = name_val.as_str()?;
            let pi = params.iter().position(|p| p.name == name)?;
            // Positional-only param named by keyword → general path raises the
            // "positional-only ... passed as keyword" TypeError.
            if params[pi].is_positional_only {
                return None;
            }
            // Already bound (by a positional or an earlier keyword) → general
            // path raises "multiple values for argument".
            if bound[pi] {
                return None;
            }
            bound[pi] = true;
            slots.push(pi as u32);
        }
        // Every unbound param must have a default (override-aware), else missing.
        for (pi, b) in bound.iter().enumerate() {
            if !*b {
                let has_default = if params[pi].is_keyword_only {
                    function.kwonly_default(pi).is_some()
                } else {
                    function.positional_default(pi).is_some()
                };
                if !has_default {
                    return None;
                }
            }
        }
        Some(slots)
    }

    /// Build the per-site plan for a keyword call (`Insn::CallKw` /
    /// `Insn::CallMethodKw`) to `function` with `npos` positionals (a bound
    /// method's receiver included) and the keyword names `kwnames` (#2382 /
    /// #3591). `None` when the call is not simple (see
    /// [`Self::kwcall_resolve_simple`]).
    ///
    /// Besides the keyword slots, the plan records which params stay unbound
    /// (each filled from its default on every call) and whether the callee can
    /// run as a VM trampoline frame, so a cache hit needs no per-call scan.
    pub(super) fn kwcall_simple_plan(
        function: &Rc<UserFunction>,
        npos: usize,
        kwnames: &[Value],
    ) -> Option<crate::bytecode::KwCallSimpleCache> {
        let npos_u8 = u8::try_from(npos).ok()?;
        let slots = Self::kwcall_resolve_simple(function, npos, kwnames)?;
        let omitted = (npos..function.params.len())
            .map(|pi| pi as u32)
            .filter(|pi| !slots.contains(pi))
            .collect();
        Some(crate::bytecode::KwCallSimpleCache {
            param_binds_ptr: Rc::downgrade(&function.param_binds),
            npos: npos_u8,
            trampoline: Self::kwcall_trampoline_eligible(function),
            slots,
            omitted,
        })
    }

    /// Build the per-site keyword plan for a call to a `*args` / `**kwargs`
    /// callee (#3637) with `npos` positionals (a bound method's receiver
    /// included) and the keyword names `kwnames`, or `None` when the callee
    /// cannot run on the trampoline or the call needs a diagnostic (too many
    /// positionals without `*args`, a keyword naming an already-bound
    /// parameter, an unexpected keyword without `**kwargs`, a missing required
    /// argument): the general binder owns those.
    ///
    /// A keyword binds a named parameter only when that parameter is neither
    /// positional-only nor the `*args` / `**kwargs` one; any other name
    /// collects into `**kwargs`, so `def f(x, /, **k)` called as `f(1, x=2)`
    /// yields `k == {'x': 2}` exactly as in CPython.
    pub(super) fn kwcall_variadic_plan(
        function: &Rc<UserFunction>,
        npos: usize,
        kwnames: &[Value],
    ) -> Option<crate::bytecode::KwCallVariadicCache> {
        let npos_u8 = u8::try_from(npos).ok()?;
        let shape = Self::variadic_trampoline_shape(function)?;
        let params = &function.params;
        if npos > shape.nfixed && shape.star.is_none() {
            return None;
        }
        let mut bound: smallvec::SmallVec<[bool; 16]> = smallvec![false; params.len()];
        for b in bound.iter_mut().take(npos.min(shape.nfixed)) {
            *b = true;
        }
        for pi in shape.star.into_iter().chain(shape.varkw) {
            bound[pi] = true;
        }
        let mut slots: smallvec::SmallVec<[u32; 4]> =
            smallvec::SmallVec::with_capacity(kwnames.len());
        let mut varkw_names: smallvec::SmallVec<[Value; 2]> = smallvec::SmallVec::new();
        for name_val in kwnames {
            let name = name_val.as_str()?;
            let named = params.iter().position(|p| {
                !p.is_args && !p.is_kwargs && !p.is_positional_only && p.name == name
            });
            match named {
                // Already bound by a positional → "multiple values" TypeError.
                Some(pi) if bound[pi] => return None,
                Some(pi) => {
                    bound[pi] = true;
                    slots.push(pi as u32);
                }
                None if shape.varkw.is_some() => {
                    slots.push(crate::bytecode::KW_SLOT_VARKW);
                    varkw_names.push(name_val.clone());
                }
                None => return None,
            }
        }
        let mut omitted: smallvec::SmallVec<[u32; 4]> = smallvec::SmallVec::new();
        for (pi, b) in bound.iter().enumerate() {
            if !*b {
                // Missing required argument → general binder's TypeError.
                function.params.default_at(pi)?;
                omitted.push(pi as u32);
            }
        }
        Some(crate::bytecode::KwCallVariadicCache {
            param_binds_ptr: Rc::downgrade(&function.param_binds),
            npos: npos_u8,
            nfixed: u32::try_from(shape.nfixed).ok()?,
            star: shape.star.map(|pi| pi as u32),
            varkw: shape.varkw.map(|pi| pi as u32),
            slots,
            varkw_names,
            omitted,
        })
    }

    /// The parameter shape of a callee with `*args` and/or `**kwargs` that
    /// can run as a VM trampoline frame (#3637), or `None` for any other
    /// callee (no variadic parameter, or not trampoline-eligible: see
    /// [`Self::trampoline_callee_eligible`]).
    #[inline]
    pub(crate) fn variadic_trampoline_shape(function: &UserFunction) -> Option<VariadicShape> {
        let params = &function.params;
        // Python's parameter order: positional-only, positional-or-keyword,
        // `*args`, keyword-only, `**kwargs`.
        let varkw = params
            .last()
            .is_some_and(|p| p.is_kwargs)
            .then(|| params.len() - 1);
        let nfixed = params
            .iter()
            .take_while(|p| !p.is_args && !p.is_kwargs && !p.is_keyword_only)
            .count();
        let star = params
            .get(nfixed)
            .is_some_and(|p| p.is_args)
            .then_some(nfixed);
        if star.is_none() && varkw.is_none() {
            return None;
        }
        Self::trampoline_callee_eligible(function).then_some(VariadicShape {
            nfixed,
            star,
            varkw,
        })
    }

    /// Whether a simple keyword call to `function` may run as a VM trampoline
    /// frame (#3591): the positional trampoline's callee rules
    /// (`UserFunction::trampoline_arity`) minus the keyword-only exclusion,
    /// since a keyword plan binds every parameter by index.
    fn kwcall_trampoline_eligible(function: &UserFunction) -> bool {
        !function.params.iter().any(|p| p.is_args || p.is_kwargs)
            && Self::trampoline_callee_eligible(function)
    }

    /// The callee rules every trampoline entry shares, whatever the parameter
    /// kinds: a `Regular` function whose precompiled bytecode is
    /// non-generator, non-coroutine, handler-free and own-cell-free. No
    /// parameter may bind to a cell (the trampoline frame has no own cells).
    fn trampoline_callee_eligible(function: &UserFunction) -> bool {
        matches!(function.kind, pyrust_core::UserFunctionKind::Regular)
            && function.params.len() < usize::from(UserFunction::TRAMPOLINE_INELIGIBLE)
            && !function
                .param_binds
                .iter()
                .any(|b| matches!(b, pyrust_core::ParamBind::Cell(_)))
            && function
                .precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
                .is_some_and(|code| {
                    !code.is_generator
                        && !code.is_coroutine
                        && !code.has_exc_handlers
                        && !code.has_own_cells()
                })
    }
}
