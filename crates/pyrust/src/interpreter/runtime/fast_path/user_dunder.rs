// ---------------------------------------------------------------------------
// User-class operator dunder & collections.defaultdict subscript inline cache
// (#3572, #3633).
//
// `BinOp` and `GetItem` sites whose left operand is an instance of a plain
// Python class cache the `Regular` Python function the operator's forward
// dunder resolves to (`FnCode::user_dunder_cache`), so a warm hit hands it
// straight to the call trampoline instead of repeating the special-method MRO
// lookup and a native call frame.  `GetItem` and `SetItem` sites observing an
// unoverridden `collections.defaultdict` cache its class stamp and route warm
// hits straight to `builtin_methods`'s direct dict-backing helpers.
// ---------------------------------------------------------------------------

/// The operator a [`user_dunder_cache`](crate::bytecode::FnCode::user_dunder_cache)
/// site evaluates.
#[derive(Clone, Copy)]
pub(super) enum UserDunderSite {
    /// `Insn::BinOp` with this operator.
    Binary(BinaryOp),
    /// `Insn::GetItem`.
    Subscript,
}

/// Outcome of probing a `GetItem` site's `user_dunder_cache` for a
/// `PyInstance` receiver (#3572, #3633).
pub(super) enum SubscriptInstanceCacheProbe {
    /// Cached `Regular` Python `__getitem__` to enter on the call trampoline.
    UserDunder(Rc<UserFunction>),
    /// Cached unoverridden `collections.defaultdict` receiver.
    DefaultDict,
    /// Cache empty, stale, or mismatched; caller should fill/deopt and fall back.
    Miss,
}

/// Outcome of probing a `BinOp` site's `user_dunder_cache` for a
/// `PyInstance` left operand (#3572, #4075).
pub(super) enum BinOpInstanceCacheProbe {
    /// Cached `Regular` Python forward dunder to enter on the call trampoline.
    UserDunder(Rc<UserFunction>),
    /// Cached native comparison dunder to invoke directly.
    NativeCmp(crate::bytecode::NativeComparisonDispatch),
    /// Cache empty, stale, or mismatched; caller should fill/deopt and fall back.
    Miss,
}

/// Probe the user-dunder cache of the `BinOp` at `site_pc` for `lhs` / `rhs`.
///
/// A `UserDunder` hit returns the cached forward Python dunder; a `NativeCmp`
/// hit returns the cached native comparison registry dispatch entry (#4075).
/// Both guarantee the cached method is the first — and, unless it returns
/// `NotImplemented`, the only — method generic dispatch would run.
#[inline]
fn probe_user_dunder_cache(
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
    rhs: &Value,
) -> BinOpInstanceCacheProbe {
    use crate::bytecode::{UserDunderCacheEntry, UserDunderOperand};
    let cache = code.user_dunder_cache.borrow();
    match cache.get(site_pc) {
        Some(UserDunderCacheEntry::Hit(hit)) => {
            let Some(inst) = lhs.as_some().and_then(Value::as_py_instance_rc) else {
                return BinOpInstanceCacheProbe::Miss;
            };
            {
                let inst = inst.borrow();
                if Rc::as_ptr(&inst.class) != hit.class_ptr.as_ptr()
                    || !pyrust_core::class_cache_stamp_matches(
                        inst.class.borrow().mutation_version.get(),
                        hit.class_version,
                        hit.epoch,
                    )
                {
                    return BinOpInstanceCacheProbe::Miss;
                }
            }
            let operand_ok = match &hit.operand {
                UserDunderOperand::Subscript => !rhs.is_unset() && !rhs.is_builtin_object(),
                UserDunderOperand::NonInstance => {
                    !rhs.is_unset() && !rhs.is_builtin_object() && rhs.as_py_instance_rc().is_none()
                }
                UserDunderOperand::Instance(class) => rhs
                    .as_some()
                    .and_then(Value::as_py_instance_rc)
                    .is_some_and(|inst| Rc::as_ptr(&inst.borrow().class) == class.as_ptr()),
            };
            if !operand_ok {
                return BinOpInstanceCacheProbe::Miss;
            }
            match hit.function.upgrade() {
                Some(function) => BinOpInstanceCacheProbe::UserDunder(function),
                None => BinOpInstanceCacheProbe::Miss,
            }
        }
        Some(UserDunderCacheEntry::NativeHit(hit)) => {
            let Some(inst) = lhs.as_some().and_then(Value::as_py_instance_rc) else {
                return BinOpInstanceCacheProbe::Miss;
            };
            {
                let inst = inst.borrow();
                if Rc::as_ptr(&inst.class) != hit.class_ptr.as_ptr()
                    || inst.attrs.builtin_data().is_some()
                    || !pyrust_core::class_cache_stamp_matches(
                        inst.class.borrow().mutation_version.get(),
                        hit.class_version,
                        hit.epoch,
                    )
                {
                    return BinOpInstanceCacheProbe::Miss;
                }
            }
            let operand_ok = match &hit.operand {
                UserDunderOperand::Instance(class) => rhs
                    .as_some()
                    .and_then(Value::as_py_instance_rc)
                    .is_some_and(|rinst| Rc::as_ptr(&rinst.borrow().class) == class.as_ptr()),
                UserDunderOperand::NonInstance => {
                    !rhs.is_unset() && !rhs.is_builtin_object() && rhs.as_py_instance_rc().is_none()
                }
                UserDunderOperand::Subscript => false,
            };
            if !operand_ok {
                return BinOpInstanceCacheProbe::Miss;
            }
            BinOpInstanceCacheProbe::NativeCmp(hit.dispatch)
        }
        _ => BinOpInstanceCacheProbe::Miss,
    }
}

/// Probe the `user_dunder_cache` of the `GetItem` at `site_pc` for a
/// `PyInstance` receiver `lhs` and subscript `rhs` in a single cache borrow.
#[inline]
pub(super) fn probe_subscript_instance_cache(
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
    rhs: &Value,
) -> SubscriptInstanceCacheProbe {
    use crate::bytecode::{UserDunderCacheEntry, UserDunderOperand};
    let cache = code.user_dunder_cache.borrow();
    match cache.get(site_pc) {
        Some(UserDunderCacheEntry::DefaultDictGetItem(hit)) => {
            if rhs.is_unset() || rhs.is_builtin_object() {
                return SubscriptInstanceCacheProbe::Miss;
            }
            let Some(inst) = lhs.as_some().and_then(Value::as_py_instance_rc) else {
                return SubscriptInstanceCacheProbe::Miss;
            };
            let inst = inst.borrow();
            if Rc::as_ptr(&inst.class) == hit.class_ptr.as_ptr()
                && pyrust_core::class_cache_stamp_matches(
                    inst.class.borrow().mutation_version.get(),
                    hit.class_version,
                    hit.epoch,
                )
            {
                SubscriptInstanceCacheProbe::DefaultDict
            } else {
                SubscriptInstanceCacheProbe::Miss
            }
        }
        Some(UserDunderCacheEntry::Hit(hit)) => {
            if !matches!(hit.operand, UserDunderOperand::Subscript)
                || rhs.is_unset()
                || rhs.is_builtin_object()
            {
                return SubscriptInstanceCacheProbe::Miss;
            }
            let Some(inst) = lhs.as_some().and_then(Value::as_py_instance_rc) else {
                return SubscriptInstanceCacheProbe::Miss;
            };
            {
                let inst = inst.borrow();
                if Rc::as_ptr(&inst.class) != hit.class_ptr.as_ptr()
                    || !pyrust_core::class_cache_stamp_matches(
                        inst.class.borrow().mutation_version.get(),
                        hit.class_version,
                        hit.epoch,
                    )
                {
                    return SubscriptInstanceCacheProbe::Miss;
                }
            }
            match hit.function.upgrade() {
                Some(function) => SubscriptInstanceCacheProbe::UserDunder(function),
                None => SubscriptInstanceCacheProbe::Miss,
            }
        }
        _ => SubscriptInstanceCacheProbe::Miss,
    }
}

/// Planned cache entry produced from a slow-path observation.
enum PlannedUserDunderEntry {
    UserDunder(crate::bytecode::UserDunderHit),
    NativeComparison(crate::bytecode::NativeComparisonHit),
    DefaultDictGetItem(crate::bytecode::DefaultDictSubscriptHit),
}

/// The cache entry `lhs` / `rhs` would fill for `site`, or `None` when the
/// observation is uncacheable (the site then goes megamorphic).
///
/// The operator-dispatch owner decides whether the generic dispatch provably
/// starts with the left operand's class's forward dunder or canonical
/// `collections.defaultdict` subscript ([`operator_dunder_cache_plan`]); this
/// adds the cache's own conditions (trampoline arity and cacheable stamp).
#[cold]
#[inline(never)]
fn plan_user_dunder_cache(
    lhs: &Value,
    rhs: &Value,
    site: UserDunderSite,
) -> Option<PlannedUserDunderEntry> {
    use crate::bytecode::{
        DefaultDictSubscriptHit, NativeComparisonDispatch, NativeComparisonHit, UserDunderHit,
        UserDunderOperand,
    };
    let op = match site {
        UserDunderSite::Binary(op) => Some(op),
        UserDunderSite::Subscript => None,
    };
    match operator_dunder_cache_plan(lhs, rhs, op)? {
        OperatorCachePlan::DefaultDictGetItem { class } => {
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            Some(PlannedUserDunderEntry::DefaultDictGetItem(
                DefaultDictSubscriptHit {
                    class_ptr: Rc::downgrade(&class),
                    class_version,
                    epoch,
                },
            ))
        }
        OperatorCachePlan::UserDunder(OperatorDunderPlan {
            class,
            rhs_class,
            function,
        }) => {
            let arity = function.trampoline_arity.get();
            if arity != 2 && (arity < 2 || arity == UserFunction::TRAMPOLINE_INELIGIBLE) {
                return None;
            }
            let operand = match (site, rhs_class) {
                (UserDunderSite::Subscript, _) => UserDunderOperand::Subscript,
                (UserDunderSite::Binary(_), Some(rhs_class)) => {
                    UserDunderOperand::Instance(Rc::downgrade(&rhs_class))
                }
                (UserDunderSite::Binary(_), None) => UserDunderOperand::NonInstance,
            };
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            Some(PlannedUserDunderEntry::UserDunder(UserDunderHit {
                class_ptr: Rc::downgrade(&class),
                class_version,
                epoch,
                operand,
                function: Rc::downgrade(&function),
            }))
        }
        OperatorCachePlan::NativeComparison {
            class,
            rhs_class,
            registration,
        } => {
            let operand = match (site, rhs_class) {
                (UserDunderSite::Binary(_), Some(rhs_class)) => {
                    UserDunderOperand::Instance(Rc::downgrade(&rhs_class))
                }
                (UserDunderSite::Binary(_), None) => UserDunderOperand::NonInstance,
                (UserDunderSite::Subscript, _) => return None,
            };
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            let dispatch = match registration.fast {
                Some(fast) if registration.min_arity <= 2 && 2 <= registration.max_arity => {
                    NativeComparisonDispatch::Fast(fast)
                }
                _ => NativeComparisonDispatch::Expanded(registration.dispatch),
            };
            Some(PlannedUserDunderEntry::NativeComparison(
                NativeComparisonHit {
                    class_ptr: Rc::downgrade(&class),
                    class_version,
                    epoch,
                    operand,
                    dispatch,
                },
            ))
        }
    }
}

/// Whether two right-operand keys accept the same operands.
fn user_dunder_operands_match(
    a: &crate::bytecode::UserDunderOperand,
    b: &crate::bytecode::UserDunderOperand,
) -> bool {
    use crate::bytecode::UserDunderOperand;
    match (a, b) {
        (UserDunderOperand::Subscript, UserDunderOperand::Subscript)
        | (UserDunderOperand::NonInstance, UserDunderOperand::NonInstance) => true,
        (UserDunderOperand::Instance(a), UserDunderOperand::Instance(b)) => a.ptr_eq(b),
        _ => false,
    }
}

/// Fill (or deopt) the user-dunder cache of the site at `site_pc` from a
/// slow-path observation whose left operand is a Python-class instance.
///
/// Runs before the generic dispatch, on the operands it is about to use.  A
/// site that observes a second left class or right-operand shape, or an
/// uncacheable resolution, goes `Megamorphic` for good, so a generic site pays
/// for classification once; a stale entry for the same shape is refilled.
#[cold]
#[inline(never)]
pub(super) fn fill_user_dunder_cache(
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
    rhs: &Value,
    site: UserDunderSite,
) {
    use crate::bytecode::{UserDunderCacheEntry, is_user_dunder_cache_site};
    let entry = {
        let cache = code.user_dunder_cache.borrow();
        let existing = match cache.get(site_pc) {
            Some(UserDunderCacheEntry::Megamorphic) => return,
            Some(entry @ UserDunderCacheEntry::Hit(_))
            | Some(entry @ UserDunderCacheEntry::NativeHit(_))
            | Some(entry @ UserDunderCacheEntry::DefaultDictGetItem(_)) => Some(entry.clone()),
            Some(UserDunderCacheEntry::DefaultDictSetItem(_)) => return,
            Some(UserDunderCacheEntry::Empty) | None => None,
        };
        drop(cache);
        let plan = plan_user_dunder_cache(lhs, rhs, site);
        match (existing, plan) {
            (None, Some(PlannedUserDunderEntry::UserDunder(plan))) => {
                UserDunderCacheEntry::Hit(Box::new(plan))
            }
            (None, Some(PlannedUserDunderEntry::NativeComparison(plan))) => {
                UserDunderCacheEntry::NativeHit(Box::new(plan))
            }
            (None, Some(PlannedUserDunderEntry::DefaultDictGetItem(plan))) => {
                UserDunderCacheEntry::DefaultDictGetItem(Box::new(plan))
            }
            (
                Some(UserDunderCacheEntry::Hit(old)),
                Some(PlannedUserDunderEntry::UserDunder(plan)),
            ) if old.class_ptr.ptr_eq(&plan.class_ptr)
                && user_dunder_operands_match(&old.operand, &plan.operand) =>
            {
                // Same shape whose probe missed: a stale stamp (or a dead
                // function) is simply refreshed.
                UserDunderCacheEntry::Hit(Box::new(plan))
            }
            (
                Some(UserDunderCacheEntry::NativeHit(old)),
                Some(PlannedUserDunderEntry::NativeComparison(plan)),
            ) if old.class_ptr.ptr_eq(&plan.class_ptr)
                && user_dunder_operands_match(&old.operand, &plan.operand) =>
            {
                // Same class & operand shape after an unrelated class edit:
                // refresh the stamp without permanently deoptimizing.
                UserDunderCacheEntry::NativeHit(Box::new(plan))
            }
            (
                Some(UserDunderCacheEntry::NativeHit(old)),
                Some(PlannedUserDunderEntry::UserDunder(plan)),
            ) if old.class_ptr.ptr_eq(&plan.class_ptr)
                && user_dunder_operands_match(&old.operand, &plan.operand) =>
            {
                // Same class & operand shape after monkey-patching a native
                // comparison dunder to a Python function: refresh to `Hit`.
                UserDunderCacheEntry::Hit(Box::new(plan))
            }
            (
                Some(UserDunderCacheEntry::Hit(old)),
                Some(PlannedUserDunderEntry::NativeComparison(plan)),
            ) if old.class_ptr.ptr_eq(&plan.class_ptr)
                && user_dunder_operands_match(&old.operand, &plan.operand) =>
            {
                // Same class & operand shape after deleting a Python override
                // so an inherited native comparison dunder takes effect again.
                UserDunderCacheEntry::NativeHit(Box::new(plan))
            }
            (
                Some(UserDunderCacheEntry::DefaultDictGetItem(old)),
                Some(PlannedUserDunderEntry::DefaultDictGetItem(plan)),
            ) if old.class_ptr.ptr_eq(&plan.class_ptr) => {
                // Unrelated class attribute edit on the same defaultdict class
                // refreshes the stamp without permanently deoptimizing.
                UserDunderCacheEntry::DefaultDictGetItem(Box::new(plan))
            }
            _ => UserDunderCacheEntry::Megamorphic,
        }
    };
    code.user_dunder_cache.borrow_mut().set_or_init(
        &code.insns,
        site_pc,
        is_user_dunder_cache_site,
        || UserDunderCacheEntry::Empty,
        entry,
    );
}

#[cold]
#[inline(never)]
fn fill_defaultdict_setitem_cache(
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
) -> bool {
    use crate::bytecode::{
        DefaultDictSubscriptHit, UserDunderCacheEntry, is_user_dunder_cache_site,
    };
    let (entry, hit_now) = {
        let cache = code.user_dunder_cache.borrow();
        let existing = match cache.get(site_pc) {
            Some(UserDunderCacheEntry::Megamorphic) => return false,
            Some(UserDunderCacheEntry::DefaultDictSetItem(hit)) => Some(hit.clone()),
            Some(UserDunderCacheEntry::Empty) | None => None,
            Some(_) => return false,
        };
        drop(cache);
        let plan = defaultdict_setitem_cache_plan(lhs).and_then(|class| {
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            Some(DefaultDictSubscriptHit {
                class_ptr: Rc::downgrade(&class),
                class_version,
                epoch,
            })
        });
        match (existing, plan) {
            (None, Some(plan)) => (
                UserDunderCacheEntry::DefaultDictSetItem(Box::new(plan)),
                true,
            ),
            (Some(old), Some(plan)) if old.class_ptr.ptr_eq(&plan.class_ptr) => (
                UserDunderCacheEntry::DefaultDictSetItem(Box::new(plan)),
                true,
            ),
            _ => (UserDunderCacheEntry::Megamorphic, false),
        }
    };
    code.user_dunder_cache.borrow_mut().set_or_init(
        &code.insns,
        site_pc,
        is_user_dunder_cache_site,
        || UserDunderCacheEntry::Empty,
        entry,
    );
    hit_now
}

/// Cached `SetItem` fast path for unoverridden `collections.defaultdict`
/// instances (#3633).
///
/// Returns `Ok(None)` when the write completed directly on the backing dict,
/// or `Ok(Some((key, value)))` when the site is not an eligible `defaultdict`
/// and must fall through to generic `SetItem` dispatch.
#[inline]
pub(super) fn try_exec_defaultdict_setitem_cached(
    interp: &mut Interpreter,
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
    key: Value,
    value: Value,
) -> Result<Option<(Value, Value)>> {
    use crate::bytecode::UserDunderCacheEntry;
    enum Probe {
        Hit,
        Megamorphic,
        Miss,
    }
    let probe = {
        let cache = code.user_dunder_cache.borrow();
        match cache.get(site_pc) {
            Some(UserDunderCacheEntry::DefaultDictSetItem(hit)) => {
                if let Some(inst) = lhs.as_some().and_then(Value::as_py_instance_rc) {
                    let inst = inst.borrow();
                    if Rc::as_ptr(&inst.class) == hit.class_ptr.as_ptr()
                        && pyrust_core::class_cache_stamp_matches(
                            inst.class.borrow().mutation_version.get(),
                            hit.class_version,
                            hit.epoch,
                        )
                    {
                        Probe::Hit
                    } else {
                        Probe::Miss
                    }
                } else {
                    Probe::Miss
                }
            }
            Some(UserDunderCacheEntry::Megamorphic) => Probe::Megamorphic,
            _ => Probe::Miss,
        }
    };
    match probe {
        Probe::Hit => {
            interp.exec_defaultdict_setitem(lhs, key, value)?;
            Ok(None)
        }
        Probe::Megamorphic => Ok(Some((key, value))),
        Probe::Miss => {
            if fill_defaultdict_setitem_cache(code, site_pc, lhs) {
                interp.exec_defaultdict_setitem(lhs, key, value)?;
                Ok(None)
            } else {
                Ok(Some((key, value)))
            }
        }
    }
}
