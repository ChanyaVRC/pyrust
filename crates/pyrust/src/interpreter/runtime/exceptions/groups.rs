// PEP 654 ExceptionGroup matching, splitting, and derivation.

impl Interpreter {
    /// PEP 654 `except*` helper: split the `.exceptions` of a `BaseExceptionGroup`
    /// into matched (instances of `kind`) and remaining (non-matching).
    ///
    /// Returns `None` if:
    ///   - `group` is not a `BaseExceptionGroup` instance, OR
    ///   - no contained exception is an instance of `kind`.
    ///
    /// Returns `Some((matched_group, remaining_group))` where:
    ///   - `matched_group`    = new group containing only matching exceptions
    ///   - `remaining_group`  = `Some(group)` with non-matching exceptions,
    ///     or `None` if all exceptions were matched
    pub(super) fn split_exception_group(
        &mut self,
        group_in: &Value,
        kind: &Value,
    ) -> Result<Option<(Value, Option<Value>)>> {
        // PEP 654: `except*` forbids catching a `BaseExceptionGroup` subclass and
        // any non-exception catch type.  CPython validates the whole catch type
        // (a single class or a tuple) up-front: the "does not inherit from
        // BaseException" check wins over the ExceptionGroup check across the
        // tuple, and both fire before any filtering happens.
        validate_except_star_type(kind)?;

        // PEP 654: if the active exception is a plain (non-group) exception,
        // wrap it in an ExceptionGroup before filtering — matching CPython's
        // implicit wrapping behaviour for `except*`.
        let group_owned;
        let group = if let ValueKind::PyInstance(inst_rc) = group_in.kind() {
            let cls = Rc::clone(&inst_rc.borrow().class);
            if !pyrust_core::class_chain_contains_builtin_exception(&cls, "BaseExceptionGroup") {
                let is_exception =
                    pyrust_core::class_chain_contains_builtin_exception(&cls, "Exception");
                let wrap_cls_name = if is_exception {
                    "ExceptionGroup"
                } else {
                    "BaseExceptionGroup"
                };
                let wrap_cls = match lookup_exc_class(wrap_cls_name) {
                    Some(c) => c,
                    None => return Ok(None),
                };
                group_owned = instantiate_exception(
                    wrap_cls,
                    vec![
                        Value::string(String::new()),
                        Value::tuple(vec![group_in.clone()]),
                    ],
                );
                &group_owned
            } else {
                group_in
            }
        } else {
            return Ok(None);
        };

        // Must be an instance of BaseExceptionGroup.
        match group.kind() {
            ValueKind::PyInstance(i)
                if pyrust_core::class_chain_contains_builtin_exception(
                    &i.borrow().class,
                    "BaseExceptionGroup",
                ) => {}
            _ => return Ok(None),
        }

        // PEP 654: recurse the whole tree so a matching leaf at any nesting
        // depth is collected, preserving the nested group structure.  Reuse the
        // recursive `eg_split` from PR #2203 (which backs `ExceptionGroup.split`)
        // instead of a flat direct-children-only scan.
        let matcher = EgMatcher::Type(kind.clone());
        let (matched, remaining) = self.eg_split(group, &matcher)?;
        match matched {
            Some(matched_group) => Ok(Some((matched_group, remaining))),
            None => Ok(None),
        }
    }

    /// PEP 654 `BaseExceptionGroup.derive(excs)` — build a new exception group
    /// with the same `.message` but the supplied `excs` as `.exceptions`.
    /// CPython's default derivation calls `BaseExceptionGroup(self.message, excs)`,
    /// which promotes to `ExceptionGroup` when every exception is an `Exception`
    /// subclass.  `derive` does NOT copy `__traceback__`/`__cause__`/`__context__`/
    /// `__notes__` — the caller (`subgroup`/`split`) copies those onto the result.
    pub(crate) fn exception_group_derive(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        // args[0] = self, args[1] = excs (sequence).
        let user_argc = args.len().saturating_sub(1);
        if user_argc != 1 {
            return Err(pyrust_core::type_err!(&format!(
                "function takes exactly 1 argument ({user_argc} given)"
            )));
        }
        let self_val = &args[0].value;
        let inst_rc = match self_val.kind() {
            ValueKind::PyInstance(i) => Rc::clone(i),
            _ => {
                return Err(pyrust_core::type_err!(
                    "descriptor 'derive' for 'BaseExceptionGroup' objects doesn't apply to this object"
                ));
            }
        };
        let message = inst_rc
            .borrow()
            .attrs
            .get_slot("message")
            .cloned()
            .unwrap_or_else(|| Value::string(String::new()));
        let beg_cls =
            lookup_exc_class("BaseExceptionGroup").expect("BaseExceptionGroup class must exist");
        self.construct_base_exception_group(beg_cls, vec![message, args[1].value.clone()])
    }

    /// Construct a `BaseExceptionGroup`/`ExceptionGroup` value directly,
    /// applying the same Exception-subclass promotion that
    /// `BaseExceptionGroup.__new__` performs.  Used by the default `derive`.
    fn make_derived_group(&self, message: Value, excs: Vec<Value>) -> Value {
        let all_exc = !excs.is_empty()
            && excs.iter().all(|v| {
                if let ValueKind::PyInstance(i) = v.kind() {
                    pyrust_core::class_chain_contains_builtin_exception(
                        &i.borrow().class,
                        "Exception",
                    )
                } else {
                    false
                }
            });
        let cls_name = if all_exc {
            "ExceptionGroup"
        } else {
            "BaseExceptionGroup"
        };
        let cls = lookup_exc_class(cls_name)
            .or_else(|| lookup_exc_class("BaseExceptionGroup"))
            .expect("BaseExceptionGroup class must exist");
        // CPython's default `derive` stores the exceptions as a *list* in
        // `.args` (so `repr` renders `[...]`), while `.exceptions` is
        // normalised to a tuple by `instantiate_exception`.
        instantiate_exception(cls, vec![message, Value::list(excs)])
    }

    /// PEP 654 `subgroup(condition)` / `split(condition)`.  When `want_split`
    /// is false, returns the match subgroup (or `None`); when true, returns a
    /// `(match, rest)` 2-tuple (each element a group or `None`).
    pub(crate) fn exception_group_subgroup_or_split(
        &mut self,
        args: &[ExpandedCallArg],
        want_split: bool,
    ) -> Result<Value> {
        let method = if want_split { "split" } else { "subgroup" };
        let user_argc = args.len().saturating_sub(1);
        if user_argc != 1 {
            return Err(pyrust_core::type_err!(&format!(
                "{method} expected 1 argument, got {user_argc}"
            )));
        }
        let self_val = args[0].value.clone();
        let condition = args[1].value.clone();
        // Validate the condition up-front (CPython raises TypeError before any
        // matching for a non-exception-type / non-callable condition).
        let matcher = self.classify_eg_condition(&condition)?;
        let (m, r) = self.eg_split(&self_val, &matcher)?;
        if want_split {
            Ok(Value::tuple(vec![
                m.unwrap_or_else(Value::none),
                r.unwrap_or_else(Value::none),
            ]))
        } else {
            Ok(m.unwrap_or_else(Value::none))
        }
    }

    /// Classify a `subgroup`/`split` condition into a matcher.
    fn classify_eg_condition(&self, condition: &Value) -> Result<EgMatcher> {
        match condition.kind() {
            // An exception *type*.
            ValueKind::PyClass(cls) => {
                if is_exception_class(cls) {
                    Ok(EgMatcher::Type(condition.clone()))
                } else {
                    Err(pyrust_core::type_err!(
                        "expected a function, exception type or tuple of exception types"
                    ))
                }
            }
            // A tuple of exception types.
            ValueKind::Tuple(items) => {
                for item in items.iter() {
                    match item.kind() {
                        ValueKind::PyClass(cls) if is_exception_class(cls) => {}
                        _ => {
                            return Err(pyrust_core::type_err!(
                                "expected a function, exception type or tuple of exception types"
                            ));
                        }
                    }
                }
                Ok(EgMatcher::Type(condition.clone()))
            }
            // Otherwise: must be callable (a predicate).
            ValueKind::UserFunction(_)
            | ValueKind::BuiltinFunction(_)
            | ValueKind::BoundMethod { .. }
            | ValueKind::ClassBoundMethod { .. } => Ok(EgMatcher::Predicate(condition.clone())),
            ValueKind::PyInstance(inst) => {
                // A callable instance (defines __call__).
                if lookup_class_attr(&inst.borrow().class, "__call__").is_some() {
                    Ok(EgMatcher::Predicate(condition.clone()))
                } else {
                    Err(pyrust_core::type_err!(
                        "expected a function, exception type or tuple of exception types"
                    ))
                }
            }
            _ => Err(pyrust_core::type_err!(
                "expected a function, exception type or tuple of exception types"
            )),
        }
    }

    /// Apply a matcher to a single exception value.
    fn eg_matches(&mut self, exc: &Value, matcher: &EgMatcher) -> Result<bool> {
        match matcher {
            EgMatcher::Type(kind) => self.exception_matches(exc, kind),
            EgMatcher::Predicate(func) => {
                let res = self.call_function_expanded(
                    func.clone(),
                    &[ExpandedCallArg {
                        name: None,
                        value: exc.clone(),
                    }],
                )?;
                self.truthy_value(&res)
            }
            EgMatcher::LeafPtrSet(ptrs) => Ok(matches!(
                exc.kind(),
                ValueKind::PyInstance(inst) if ptrs.contains(&Rc::as_ptr(inst))
            )),
        }
    }

    /// Recursive PEP 654 split.  Returns `(match, rest)` where each is `Some`
    /// group or `None`.  If the matcher matches the group itself, the whole
    /// group is returned (by identity) as the match.
    fn eg_split(
        &mut self,
        group: &Value,
        matcher: &EgMatcher,
    ) -> Result<(Option<Value>, Option<Value>)> {
        // If the condition matches the group as a whole, the entire group is
        // the match and there is no rest (CPython returns the same object).
        if self.eg_matches(group, matcher)? {
            return Ok((Some(group.clone()), None));
        }
        let inst_rc = match group.kind() {
            ValueKind::PyInstance(i) => Rc::clone(i),
            _ => return Ok((None, None)),
        };
        let items: Vec<Value> = {
            let borrowed = inst_rc.borrow();
            match borrowed.attrs.get_slot("exceptions") {
                Some(v) => v
                    .as_tuple()
                    .map(|t| t.to_vec())
                    .or_else(|| v.as_list().map(|l| l.to_vec()))
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let mut match_excs: Vec<Value> = Vec::new();
        let mut rest_excs: Vec<Value> = Vec::new();
        for exc in &items {
            let is_group = matches!(exc.kind(), ValueKind::PyInstance(i)
            if pyrust_core::class_chain_contains_builtin_exception(
                &i.borrow().class,
                "BaseExceptionGroup",
            ));
            if is_group {
                let (m, r) = self.eg_split(exc, matcher)?;
                if let Some(m) = m {
                    match_excs.push(m);
                }
                if let Some(r) = r {
                    rest_excs.push(r);
                }
            } else if self.eg_matches(exc, matcher)? {
                match_excs.push(exc.clone());
            } else {
                rest_excs.push(exc.clone());
            }
        }
        let m = if match_excs.is_empty() {
            None
        } else {
            Some(self.eg_derive_with_metadata(group, match_excs)?)
        };
        let r = if rest_excs.is_empty() {
            None
        } else {
            Some(self.eg_derive_with_metadata(group, rest_excs)?)
        };
        Ok((m, r))
    }

    /// Build a sub-group from `group` via its (possibly user-overridden)
    /// `derive` method, then copy `__traceback__`/`__cause__`/`__context__`/
    /// `__notes__` from the source group onto the result (matching CPython's
    /// `exceptiongroup_subset`).
    fn eg_derive_with_metadata(&mut self, group: &Value, excs: Vec<Value>) -> Result<Value> {
        // Look up `derive` via the MRO so a subclass override is honoured.
        let derive_fn = match group.kind() {
            ValueKind::PyInstance(i) => lookup_class_attr(&i.borrow().class, "derive"),
            _ => None,
        };
        let derived = match derive_fn {
            Some(f) => self.call_function_expanded(
                f,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: group.clone(),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: Value::list(excs),
                    },
                ],
            )?,
            None => {
                // No derive in MRO (shouldn't happen): fall back to default.
                let message = match group.kind() {
                    ValueKind::PyInstance(i) => i
                        .borrow()
                        .attrs
                        .get_slot("message")
                        .cloned()
                        .unwrap_or_else(|| Value::string(String::new())),
                    _ => Value::string(String::new()),
                };
                self.make_derived_group(message, excs)
            }
        };
        // CPython's `exceptiongroup_subset` validates that `derive()` returned
        // a `BaseExceptionGroup` instance before copying metadata onto it.
        let is_beg = matches!(
            derived.kind(),
            ValueKind::PyInstance(i)
                if pyrust_core::class_chain_contains_builtin_exception(
                    &i.borrow().class,
                    "BaseExceptionGroup",
                )
        );
        if !is_beg {
            return Err(pyrust_core::type_err!(
                "derive must return an instance of BaseExceptionGroup"
            ));
        }
        // Copy metadata from the source group onto the derived group.  Skip the
        // copy when a misbehaving user `derive` returns the source object itself
        // (same RefCell) — the values are already present and re-borrowing
        // mutably while holding the shared borrow would panic.
        if let (ValueKind::PyInstance(src), ValueKind::PyInstance(dst)) =
            (group.kind(), derived.kind())
            && !Rc::ptr_eq(src, dst)
        {
            // `__notes__` is an ordinary `__dict__` attribute in CPython
            // (`add_note` stores it there), so a `__dict__` swap drops it and
            // the derived group must not inherit stale pre-swap notes.
            // CPython's `copy_metadata` copies it via `PySequence_Check` ->
            // `PySequence_List` so mutating the derived group's `__notes__`
            // never mutates the source group, and non-sequence `__notes__`
            // values are silently ignored.
            let notes_copy = {
                let raw_notes = src.borrow().attrs.get_cloned("__notes__");
                match raw_notes {
                    Some(v) => self.copy_exception_notes_sequence(&v)?,
                    None => None,
                }
            };
            let src_b = src.borrow();
            let mut dst_b = dst.borrow_mut();
            // `__traceback__` / `__cause__` / `__context__` are real C-level
            // slots in CPython and in pyrust's separate slot backing, so they
            // survive a `__dict__` swap without consulting that mapping.
            for key in ["__traceback__", "__cause__", "__context__"] {
                if let Some(v) = src_b.attrs.get_cloned_or_slot(key) {
                    dst_b.attrs.insert_slot(key, v);
                }
            }
            // CPython's `exceptiongroup_subset` builds every *derived*
            // subgroup with `suppress_context = true` unconditionally — it
            // does NOT copy the source group's flag.  A `.split()` / `.subgroup()`
            // result (and the `except*` residual once an outer handler
            // re-splits it, #2755) therefore surfaces with
            // `__suppress_context__ is True` even when the source group's was
            // the `False` default.  Only the whole-group match returns the
            // source object unchanged (handled in `eg_split` before reaching
            // here), so forcing the flag on the derived path is safe.
            dst_b
                .attrs
                .insert_slot("__suppress_context__", Value::bool_(true));
            if let Some(notes) = notes_copy {
                dst_b.attrs.insert("__notes__", notes);
            }
        }
        Ok(derived)
    }

    /// Mirror CPython's `PySequence_Check(notes)` -> `PySequence_List(notes)`
    /// for copying `__notes__` onto a derived `BaseExceptionGroup`.
    fn copy_exception_notes_sequence(&mut self, notes: &Value) -> Result<Option<Value>> {
        match notes.kind() {
            ValueKind::List(items) => Ok(Some(Value::list(items.to_vec()))),
            ValueKind::Tuple(items) => Ok(Some(Value::list(items.to_vec()))),
            ValueKind::Str(s) => Ok(Some(Value::list(
                s.chars().map(|c| Value::string(c.to_string())).collect(),
            ))),
            ValueKind::Bytes(b) => Ok(Some(Value::list(
                b.iter().map(|&x| Value::int(i64::from(x))).collect(),
            ))),
            ValueKind::Range { .. } | ValueKind::BigRange { .. } => {
                Ok(Some(Value::list(self.collect_iterable(notes)?)))
            }
            ValueKind::PyInstance(inst) => {
                let cls = Rc::clone(&inst.borrow().class);
                let is_dict_subclass = class_is_subclass_of(
                    &cls,
                    &canonical_class_by_tag(pyrust_core::CanonicalClassTag::Dict),
                );
                if !is_dict_subclass && lookup_class_attr(&cls, "__getitem__").is_some() {
                    Ok(Some(Value::list(self.collect_iterable(notes)?)))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn exception_matches(&self, exception: &Value, kind: &Value) -> Result<bool> {
        let instance = match exception.kind() {
            ValueKind::PyInstance(i) => Rc::clone(i),
            _ => return Ok(false),
        };

        let raised_class = Rc::clone(&instance.borrow().class);
        match kind.kind() {
            ValueKind::PyClass(expected) => {
                let expected = Rc::clone(expected);
                if !is_exception_class(&expected) {
                    return Err(pyrust_core::type_err!(
                        "catching classes that do not inherit from BaseException is not allowed"
                    ));
                }
                Ok(class_is_subclass_of(&raised_class, &expected))
            }
            ValueKind::Tuple(items) => {
                // CPython validates all tuple elements before matching — raise TypeError
                // for any non-exception-class element, even if an earlier element matches.
                let mut matched = false;
                for item in items {
                    match item.kind() {
                        ValueKind::PyClass(expected) => {
                            let expected = Rc::clone(expected);
                            if !is_exception_class(&expected) {
                                return Err(pyrust_core::type_err!(
                                    "catching classes that do not inherit from BaseException is not allowed"
                                ));
                            }
                            if class_is_subclass_of(&raised_class, &expected) {
                                matched = true;
                            }
                        }
                        _ => {
                            return Err(pyrust_core::type_err!(
                                "catching classes that do not inherit from BaseException is not allowed"
                            ));
                        }
                    }
                }
                Ok(matched)
            }
            _ => Err(pyrust_core::type_err!(
                "catching classes that do not inherit from BaseException is not allowed"
            )),
        }
    }
    /// PEP 654 `except*` epilogue (`_PyExc_PrepReraiseStar`, issues #2755 /
    /// #2993).
    ///
    /// Receives the 4-tuple `(orig, residual, raised_list, matched_list)` packed
    /// by `compile_try_star`:
    /// - `orig`: original exception caught by `try ... except*`
    /// - `residual`: remaining unhandled exception/group (or `None`)
    /// - `raised_list`: exceptions raised inside matched `except*` handlers
    /// - `matched_list`: subgroups passed to each matched handler
    ///
    /// Reconstructs the exact exception/group CPython 3.12 re-raises:
    /// - Plain unmatched exception -> re-raised unwrapped, untouched.
    /// - Plain matched exception with bare `raise` -> wrapped `ExceptionGroup('', [orig])`.
    /// - `ExceptionGroup` with bare `raise` + residual -> merged subgroup with `orig.message`.
    /// - Single newly raised exception with no kept remainder -> raised directly.
    /// - Multiple raised exceptions and/or kept remainder -> combined `ExceptionGroup('', items)`.
    pub(crate) fn prepare_except_star_reraise(&mut self, packed: &Value) -> Result<Value> {
        let Some(items) = packed.as_tuple() else {
            self.prepare_exception_group_residual(packed);
            return Ok(packed.clone());
        };
        if items.len() != 4 {
            self.prepare_exception_group_residual(packed);
            return Ok(packed.clone());
        }
        let orig = &items[0];
        let residual = if items[1].is_none() {
            None
        } else {
            Some(items[1].clone())
        };
        let raised_list: Vec<Value> = items[2].as_list().map(|l| l.to_vec()).unwrap_or_default();
        let matched_list: Vec<Value> = items[3].as_list().map(|l| l.to_vec()).unwrap_or_default();

        let orig_is_group = matches!(
            orig.kind(),
            ValueKind::PyInstance(i)
                if pyrust_core::class_chain_contains_builtin_exception(
                    &i.borrow().class,
                    "BaseExceptionGroup",
                )
        );

        // Partition `raised_list` into bare re-raises of a matched subgroup vs
        // newly raised exceptions.
        let mut bare_reraised: Vec<Value> = Vec::new();
        let mut new_raised: Vec<Value> = Vec::new();
        for raised in raised_list {
            let is_matched_subgroup = matched_list
                .iter()
                .any(|m| Self::values_are_same_exception(&raised, m));
            if is_matched_subgroup {
                bare_reraised.push(raised);
            } else {
                new_raised.push(raised);
            }
        }

        if !orig_is_group {
            if new_raised.is_empty() {
                if let Some(reraised_group) = bare_reraised.into_iter().next() {
                    // Plain exception matched by `except*` and bare-reraised:
                    // CPython surfaces the wrapped `ExceptionGroup('', [orig])`
                    // with its own `__traceback__` left `None` (the inner `orig`
                    // carries the original traceback).
                    self.reraise_is_bare = true;
                    self.reset_captured_frames_if_reraise(&reraised_group);
                    return Ok(reraised_group);
                }
                // Plain exception unmatched by every `except*` clause: re-raise
                // the original exception unwrapped without altering its
                // `__suppress_context__`.
                let exc = residual.unwrap_or_else(|| orig.clone());
                self.reraise_is_bare = true;
                self.reset_captured_frames_if_reraise(&exc);
                return Ok(exc);
            }
            // Plain exception matched and handler raised a new exception.
            let exc = new_raised.into_iter().next().unwrap();
            self.reraise_is_bare = true;
            self.reset_captured_frames_if_reraise(&exc);
            return Ok(exc);
        }

        // `orig` is a BaseExceptionGroup.
        let kept_group: Option<Value> = if bare_reraised.is_empty() {
            residual
        } else if residual.is_none() && bare_reraised.len() == 1 {
            bare_reraised.into_iter().next()
        } else {
            // Merge bare-reraised subgroup(s) + residual back into one subgroup
            // derived from `orig` (preserving `orig.message` and nesting).
            let mut kept_ptrs: std::collections::HashSet<*const RefCell<PyInstance>> =
                std::collections::HashSet::new();
            for g in &bare_reraised {
                collect_eg_leaf_ptrs(g, &mut kept_ptrs);
            }
            if let Some(res) = &residual {
                collect_eg_leaf_ptrs(res, &mut kept_ptrs);
            }
            let matcher = EgMatcher::LeafPtrSet(kept_ptrs);
            let (merged, _) = self.eg_split(orig, &matcher)?;
            merged
        };

        if new_raised.is_empty() {
            let kept = kept_group.unwrap_or_else(|| orig.clone());
            // Only mark `__suppress_context__ = True` when a split/derivation
            // happened (or `kept` is not identical to an untouched `orig` with
            // no matched handlers); `prepare_exception_group_residual` handles
            // the standard PEP 654 residual contract (#2755).
            if matched_list.is_empty() && Self::values_are_same_exception(&kept, orig) {
                self.reraise_is_bare = true;
                self.reset_captured_frames_if_reraise(&kept);
            } else {
                self.prepare_exception_group_residual(&kept);
            }
            return Ok(kept);
        }

        if kept_group.is_none() && new_raised.len() == 1 {
            let exc = new_raised.into_iter().next().unwrap();
            self.reraise_is_bare = true;
            self.reset_captured_frames_if_reraise(&exc);
            return Ok(exc);
        }

        // Combine newly raised exceptions + optional kept residual into a fresh
        // `ExceptionGroup('', items)` (or `BaseExceptionGroup` if any item is
        // not an `Exception`).
        let mut combined_items = new_raised;
        if let Some(kept) = kept_group {
            combined_items.push(kept);
        }
        let combined = self.make_derived_group(Value::string(String::new()), combined_items);
        // Preserve any context that was active *before* entering `try...except*`
        // (i.e. `orig`'s `__context__`), without attaching `orig` itself.
        let prior_context = match orig.kind() {
            ValueKind::PyInstance(i) => i.borrow().attrs.get_cloned_or_slot("__context__"),
            _ => None,
        };
        if let Some(ctx) = prior_context
            && !ctx.is_none()
            && let ValueKind::PyInstance(inst) = combined.kind()
        {
            inst.borrow_mut().attrs.insert_slot("__context__", ctx);
        }
        self.reraise_is_bare = true;
        pyrust_core::reset_captured_error_frames();
        Ok(combined)
    }
}

/// Collect raw `PyInstance` pointers of every leaf exception in `val` (recursing
/// into nested `BaseExceptionGroup`s).
fn collect_eg_leaf_ptrs(
    val: &Value,
    out: &mut std::collections::HashSet<*const RefCell<PyInstance>>,
) {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return;
    };
    let is_group = pyrust_core::class_chain_contains_builtin_exception(
        &inst.borrow().class,
        "BaseExceptionGroup",
    );
    if !is_group {
        out.insert(Rc::as_ptr(inst));
        return;
    }
    let children: Vec<Value> = inst
        .borrow()
        .attrs
        .get_slot("exceptions")
        .and_then(|v| v.as_tuple().map(|t| t.to_vec()))
        .unwrap_or_default();
    for child in &children {
        collect_eg_leaf_ptrs(child, out);
    }
}

/// A PEP 654 `subgroup`/`split` condition, classified into either an
/// exception type / tuple-of-types (matched with `isinstance` semantics), a
/// callable predicate `(exc) -> bool`, or an internal leaf-pointer set used by
/// `prepare_except_star_reraise`.
enum EgMatcher {
    Type(Value),
    Predicate(Value),
    LeafPtrSet(std::collections::HashSet<*const RefCell<PyInstance>>),
}

/// Validate an `except*` catch type (a single exception class or a tuple of
/// them), matching CPython's `check_except_star_type_valid`.
///
/// Two passes over the whole catch type, in CPython's precedence order:
///   1. every element must inherit from `BaseException`, else
///      "catching classes that do not inherit from BaseException is not allowed"
///      (this wins over the ExceptionGroup check, even when a later element is
///      itself an exception-group subclass);
///   2. no element may be a `BaseExceptionGroup` subclass, else
///      "catching ExceptionGroup with except* is not allowed. Use except instead."
fn validate_except_star_type(kind: &Value) -> Result<()> {
    let classes: Vec<&Rc<RefCell<PyClass>>> = match kind.kind() {
        ValueKind::PyClass(cls) => vec![cls],
        ValueKind::Tuple(items) => {
            let mut v = Vec::with_capacity(items.len());
            for item in items {
                match item.kind() {
                    ValueKind::PyClass(cls) => v.push(cls),
                    _ => {
                        return Err(pyrust_core::type_err!(
                            "catching classes that do not inherit from BaseException is not allowed"
                        ));
                    }
                }
            }
            v
        }
        _ => {
            return Err(pyrust_core::type_err!(
                "catching classes that do not inherit from BaseException is not allowed"
            ));
        }
    };
    for cls in &classes {
        if !is_exception_class(cls) {
            return Err(pyrust_core::type_err!(
                "catching classes that do not inherit from BaseException is not allowed"
            ));
        }
    }
    for cls in &classes {
        if pyrust_core::class_chain_contains_builtin_exception(cls, "BaseExceptionGroup") {
            return Err(pyrust_core::type_err!(
                "catching ExceptionGroup with except* is not allowed. Use except instead."
            ));
        }
    }
    Ok(())
}
