use pyrust_core::{PyKey, PyKeyHasher, ValueKind};

use pyrust_derive::pyrust_module;

#[inline(always)]
fn try_primitive_pykey(item: &Value) -> Option<PyKey> {
    if let Some(v) = item.as_inline_int() {
        Some(PyKey::Int(v))
    } else if item.is_str() {
        Some(PyKey::Str(item.clone()))
    } else if item.is_bool() {
        Some(PyKey::Bool(item.as_bool()))
    } else if item.is_none() {
        Some(PyKey::None)
    } else {
        None
    }
}

/// Fill a freshly presized [`PySet`] from the leading run of pure primitive
/// keys (`int`, `str`, `bool`, `None`) without running Python code.
///
/// Uses [`PySet::with_capacity_and_hasher`] rather than
/// `with_cpython_dict_capacity` so the backing `IndexSet` allocates once while
/// preserving CPython 3.12's `SET_PROBE_MINSIZE` initial probe-table model for
/// non-dict/non-set iterables.
///
/// Returns `(set, Some(idx))` at the first non-primitive item so the caller can
/// release any container borrow and resume via `value_to_pykey` + `set_insert`.
#[inline]
fn fill_pyset_primitive_prefix(items: &[Value]) -> (PySet, Option<usize>) {
    if items.is_empty() {
        return (PySet::default(), None);
    }
    let mut set = PySet::with_capacity_and_hasher(items.len(), PyKeyHasher);
    let resume_idx = set.fill_primitive_prefix(items);
    (set, resume_idx)
}

/// Build a [`PySet`] from a borrowed slice (exact `tuple` or collected items).
fn build_pyset_from_slice(
    interp: &mut crate::interpreter::Interpreter,
    items: &[Value],
) -> Result<PySet> {
    let (mut set, resume_idx) = fill_pyset_primitive_prefix(items);
    let Some(start) = resume_idx else {
        return Ok(set);
    };
    for item in &items[start..] {
        if !set.may_have_object_key()
            && let Some(key) = try_primitive_pykey(item)
        {
            set.insert(key);
        } else {
            let key = interp.value_to_pykey(item)?;
            interp.set_insert(&mut set, key)?;
        }
    }
    Ok(set)
}

/// Build a [`PySet`] from an exact `list`.
///
/// Pure primitive lists complete under a single `RefCell` read borrow with no
/// intermediate `Vec` copy. On the first non-primitive item, the borrow is
/// dropped before running any Python code, and remaining elements are stepped
/// by live index to match CPython 3.12's `list_iterator` semantics when
/// `__hash__` or `__eq__` mutates the list.
fn build_pyset_from_list(
    interp: &mut crate::interpreter::Interpreter,
    arg: &Value,
) -> Result<PySet> {
    let (mut set, resume_idx) = arg
        .list_with(|items| fill_pyset_primitive_prefix(items))
        .expect("caller verified exact list");
    let Some(mut idx) = resume_idx else {
        return Ok(set);
    };
    loop {
        let Some(item) = arg.list_with(|items| items.get(idx).cloned()).flatten() else {
            break;
        };
        idx += 1;
        if !set.may_have_object_key()
            && let Some(key) = try_primitive_pykey(&item)
        {
            set.insert(key);
        } else {
            let key = interp.value_to_pykey(&item)?;
            interp.set_insert(&mut set, key)?;
        }
    }
    Ok(set)
}

/// Shared backing-set builder for `set(iterable)` and `frozenset(iterable)`.
fn build_pyset_from_iterable(
    interp: &mut crate::interpreter::Interpreter,
    arg: &Value,
) -> Result<PySet> {
    if arg.is_list() {
        return build_pyset_from_list(interp, arg);
    }
    if let Some(items) = arg.as_tuple() {
        return build_pyset_from_slice(interp, items);
    }
    if let ValueKind::Set(source) = arg.kind() {
        return Ok(PySet::cpython_merged_copy(&source));
    }
    if let Some(source) = pyrust_builtins::frozenset::as_items(arg) {
        return Ok(PySet::cpython_merged_copy(&source));
    }
    let dict_keys = match arg.kind() {
        ValueKind::Dict(source) => Some(source.keys().cloned().collect::<Vec<PyKey>>()),
        _ => None,
    };
    if let Some(keys) = dict_keys {
        let mut set = PySet::with_cpython_dict_capacity(keys.len());
        for key in keys {
            interp.set_insert(&mut set, key)?;
        }
        return Ok(set);
    }
    let items = interp.collect_iterable(arg)?;
    build_pyset_from_slice(interp, &items)
}

/// Build a `set` [`Value`] directly from a borrowed slice, reusing a parked
/// `SetInner` and its `IndexSet` capacity from `POOL_SET` (#4206).
fn build_set_value_from_slice(
    interp: &mut crate::interpreter::Interpreter,
    items: &[Value],
) -> Result<Value> {
    let (set_val, resume_idx) = Value::set_build_with(|set| set.fill_primitive_prefix(items));
    let Some(start) = resume_idx else {
        return Ok(set_val);
    };
    for item in &items[start..] {
        if let Some(key) = try_primitive_pykey(item)
            && set_val.set_add_unless_crossing(key)?.is_none()
        {
            continue;
        }
        interp.set_insert_value(&set_val, item.clone())?;
    }
    Ok(set_val)
}

/// Build a `set` [`Value`] directly from an exact `list`, reusing `POOL_SET`
/// capacity for the leading primitive prefix and dropping the list borrow
/// cleanly before running any Python `__hash__`/`__eq__` (#4206).
fn build_set_value_from_list(
    interp: &mut crate::interpreter::Interpreter,
    arg: &Value,
) -> Result<Value> {
    let (set_val, resume_idx) = arg
        .list_with(|items| Value::set_build_with(|set| set.fill_primitive_prefix(items)))
        .expect("caller verified exact list");
    let Some(mut idx) = resume_idx else {
        return Ok(set_val);
    };
    loop {
        let Some(item) = arg.list_with(|items| items.get(idx).cloned()).flatten() else {
            break;
        };
        idx += 1;
        if let Some(key) = try_primitive_pykey(&item)
            && set_val.set_add_unless_crossing(key)?.is_none()
        {
            continue;
        }
        interp.set_insert_value(&set_val, item)?;
    }
    Ok(set_val)
}

/// Build a `set` [`Value`] from an arbitrary iterable, routing exact `list` and
/// `tuple` inputs through `POOL_SET` + bulk [`PySet::fill_primitive_prefix`].
fn build_set_value_from_iterable(
    interp: &mut crate::interpreter::Interpreter,
    arg: &Value,
) -> Result<Value> {
    if arg.is_list() {
        return build_set_value_from_list(interp, arg);
    }
    if let Some(items) = arg.as_tuple() {
        return build_set_value_from_slice(interp, items);
    }
    Ok(Value::set(build_pyset_from_iterable(interp, arg)?))
}

pyrust_module! {
    /// CPython: set([iterable]) — set constructor.
    /// <https://docs.python.org/3/library/functions.html#func-set>
    ///
    /// Migrated to the typed-signature dialect (#400): `OptValueRef` keeps
    /// omitted `set()` distinct from `set(None)` while enabling the vectorcall
    /// fast entry.
    ///
    /// This can run user code by dispatching `__hash__` via
    /// `value_to_pykey` when building the set, and `__eq__` via `set_insert`.
    #[arity_style(expected_got)]
    fn set(
        #[positional_only] #[default(OptionalArg::Omitted)] iterable: OptValueRef,
    ) -> Result<Value> {
        match iterable.as_value() {
            None => Ok(Value::set_empty()),
            Some(arg) => build_set_value_from_iterable(_interp, arg),
        }
    }

    /// CPython: frozenset([iterable]) — frozenset constructor.
    /// <https://docs.python.org/3/library/functions.html#func-frozenset>
    ///
    /// Migrated to the typed-signature dialect (#400) — same `OptValueRef`
    /// pattern as `set`.
    ///
    /// This can run user code by dispatching `__hash__` via
    /// `value_to_pykey` when building the set, and `__eq__` via `set_insert`.
    #[arity_style(expected_got)]
    fn frozenset(
        #[positional_only] #[default(OptionalArg::Omitted)] iterable: OptValueRef,
    ) -> Result<Value> {
        match iterable.as_value() {
            None => Ok(pyrust_builtins::frozenset::frozenset(PySet::default())),
            Some(arg) => {
                // frozenset(frozenset_instance) returns the same object (per CPython).
                if pyrust_builtins::frozenset::as_items(arg).is_some() {
                    return Ok(arg.clone());
                }
                Ok(pyrust_builtins::frozenset::frozenset(
                    build_pyset_from_iterable(_interp, arg)?,
                ))
            }
        }
    }

}
