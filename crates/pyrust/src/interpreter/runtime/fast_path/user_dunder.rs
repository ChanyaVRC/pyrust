// ---------------------------------------------------------------------------
// User-class operator dunder inline cache (#3572).
//
// `BinOp` and `GetItem` sites whose left operand is an instance of a plain
// Python class cache the `Regular` Python function the operator's forward
// dunder resolves to (`FnCode::user_dunder_cache`), so a warm hit hands it
// straight to the call trampoline instead of repeating the special-method MRO
// lookup and a native call frame.  The dispatch loop owns the trampoline entry
// and the `NotImplemented` hand-back; this file owns the cache protocol: the
// hit guard and the fill policy.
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

/// Probe the user-dunder cache of the `BinOp` / `GetItem` at `site_pc` for
/// the operands `lhs` / `rhs` (the subscript for `GetItem`).
///
/// A hit returns the cached forward dunder, which the caller runs with
/// `(lhs, rhs)` exactly as the generic dispatch would have run it first.
#[inline]
pub(super) fn probe_user_dunder_cache(
    code: &crate::bytecode::FnCode,
    site_pc: usize,
    lhs: &Value,
    rhs: &Value,
) -> Option<Rc<UserFunction>> {
    use crate::bytecode::{UserDunderCacheEntry, UserDunderOperand};
    let cache = code.user_dunder_cache.borrow();
    let Some(UserDunderCacheEntry::Hit(hit)) = cache.get(site_pc) else {
        return None;
    };
    let inst = lhs.as_some()?.as_py_instance_rc()?;
    {
        let inst = inst.borrow();
        if Rc::as_ptr(&inst.class) != hit.class_ptr.as_ptr()
            || !pyrust_core::class_cache_stamp_matches(
                inst.class.borrow().mutation_version.get(),
                hit.class_version,
                hit.epoch,
            )
        {
            return None;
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
        return None;
    }
    hit.function.upgrade()
}

/// The cache entry `lhs` / `rhs` would fill for `site`, or `None` when the
/// observation is uncacheable (the site then goes megamorphic).
///
/// The operator-dispatch owner decides whether the generic dispatch provably
/// starts with the left operand's class's forward dunder
/// ([`operator_dunder_cache_plan`]); this adds the cache's own conditions: the
/// dunder must be able to enter the call trampoline with two arguments, and
/// the class must still have a cacheable stamp.
#[cold]
#[inline(never)]
fn plan_user_dunder_cache(
    lhs: &Value,
    rhs: &Value,
    site: UserDunderSite,
) -> Option<crate::bytecode::UserDunderHit> {
    use crate::bytecode::{UserDunderHit, UserDunderOperand};
    let op = match site {
        UserDunderSite::Binary(op) => Some(op),
        UserDunderSite::Subscript => None,
    };
    let OperatorDunderPlan {
        class,
        rhs_class,
        function,
    } = operator_dunder_cache_plan(lhs, rhs, op)?;
    let arity = function.trampoline_arity;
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
    Some(UserDunderHit {
        class_ptr: Rc::downgrade(&class),
        class_version,
        epoch,
        operand,
        function: Rc::downgrade(&function),
    })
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
    let plan = {
        let cache = code.user_dunder_cache.borrow();
        let existing = match cache.get(site_pc) {
            Some(UserDunderCacheEntry::Megamorphic) => return,
            Some(UserDunderCacheEntry::Hit(hit)) => Some(hit.clone()),
            Some(UserDunderCacheEntry::Empty) | None => None,
        };
        drop(cache);
        let plan = plan_user_dunder_cache(lhs, rhs, site);
        match (existing, plan) {
            (None, Some(plan)) => UserDunderCacheEntry::Hit(Box::new(plan)),
            (Some(old), Some(plan))
                if old.class_ptr.ptr_eq(&plan.class_ptr)
                    && user_dunder_operands_match(&old.operand, &plan.operand) =>
            {
                // Same shape whose probe missed: a stale stamp (or a dead
                // function) is simply refreshed.
                UserDunderCacheEntry::Hit(Box::new(plan))
            }
            _ => UserDunderCacheEntry::Megamorphic,
        }
    };
    code.user_dunder_cache.borrow_mut().set_or_init(
        &code.insns,
        site_pc,
        is_user_dunder_cache_site,
        || UserDunderCacheEntry::Empty,
        plan,
    );
}
