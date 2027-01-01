pub(super) fn vm_read(
    regs: &[Value],
    reg: crate::bytecode::Reg,
    num_locals: crate::bytecode::Reg,
) -> crate::interpreter::Result<Value> {
    let v = &regs[reg as usize];
    if v.is_unset() {
        if reg < num_locals {
            return Err(pyrust_core::py_err!(
                "NameError",
                "local variable referenced before assignment"
            ));
        } else {
            return Err(crate::error::PyError::runtime(
                "internal: temp register read before write".to_string(),
            ));
        }
    }
    Ok(v.clone())
}

/// Hot-path `Insn::Unpack`: copy the elements of an exact `tuple`/`list` whose
/// length equals `n` straight into `regs[base..base + n]`, without the
/// `Vec<Value>` that the generic [`Interpreter::unpack_exact_values`] collects.
///
/// Returns `false` — having changed nothing — for every other shape (unset
/// source, subclass instance, generator, dict, wrong length, destination range
/// outside the frame), so the caller falls back to the cold `exec_unpack`,
/// which owns the exact CPython error messages and iteration protocol.
///
/// Aliasing: `src` may lie inside `base..base + n` (`t, b = t`), and each
/// store drops the old destination value, which could be the last strong
/// reference to the source.  For `n == 2` and `n == 3` tuples (#4147), the
/// elements are cloned into stack locals before any destination is written —
/// 100% alias-safe with zero `source.clone()` and a single `as_tuple()` decode.
/// All other exact-tuple/list shapes run out of line in
/// [`try_unpack_exact_general`] so `run_bytecode_inner_impl` stays compact.
#[inline(always)]
fn try_unpack_exact_inline(
    regs: &mut RegSlice,
    base: crate::bytecode::Reg,
    src: crate::bytecode::Reg,
    n: u32,
) -> bool {
    let base_idx = base as usize;
    let count = n as usize;
    if base_idx.saturating_add(count) > regs.len() {
        return false;
    }
    let source = &regs[src as usize];
    if count == 2 {
        if let Some(pyrust_core::Opaque::SmallTuple2 {
            items: [i0, i1], ..
        }) = source.as_some().and_then(Value::as_opaque)
        {
            let a = i0.clone_inline_fast();
            let b = i1.clone_inline_fast();
            regs[base_idx].assign_fast(a);
            regs[base_idx + 1].assign_fast(b);
            return true;
        }
    } else if count == 3
        && let Some(pyrust_core::Opaque::SmallTuple3 {
            items: [i0, i1, i2],
            ..
        }) = source.as_some().and_then(Value::as_opaque)
    {
        let a = i0.clone_inline_fast();
        let b = i1.clone_inline_fast();
        let c = i2.clone_inline_fast();
        regs[base_idx].assign_fast(a);
        regs[base_idx + 1].assign_fast(b);
        regs[base_idx + 2].assign_fast(c);
        return true;
    }
    if source.is_unset() {
        return false;
    }
    try_unpack_exact_general(regs, base_idx, src as usize, count)
}

#[cold]
#[inline(never)]
fn try_unpack_exact_general(regs: &mut RegSlice, base: usize, src: usize, n: usize) -> bool {
    let source = &regs[src];
    if let Some(items) = source.as_tuple() {
        if items.len() != n {
            return false;
        }
        let owner = source.clone();
        // `owner` keeps the tuple storage alive across the stores below.
        let items = owner.as_tuple().expect("tuple was just observed");
        for (offset, item) in items.iter().enumerate() {
            regs[base + offset] = item.clone();
        }
        return true;
    }
    enum ListUnpack {
        Pair(Value, Value),
        Triple(Value, Value, Value),
        General(Value),
        Mismatch,
    }
    let list_unpack = {
        let source = &regs[src];
        if let Some(items) = source.as_list() {
            if items.len() != n {
                ListUnpack::Mismatch
            } else if n == 2 {
                ListUnpack::Pair(items[0].clone(), items[1].clone())
            } else if n == 3 {
                ListUnpack::Triple(items[0].clone(), items[1].clone(), items[2].clone())
            } else {
                ListUnpack::General(source.clone())
            }
        } else {
            ListUnpack::Mismatch
        }
    };
    match list_unpack {
        ListUnpack::Pair(a, b) => {
            regs[base] = a;
            regs[base + 1] = b;
            true
        }
        ListUnpack::Triple(a, b, c) => {
            regs[base] = a;
            regs[base + 1] = b;
            regs[base + 2] = c;
            true
        }
        ListUnpack::General(owner) => {
            // The read guard is held across the stores: dropping an old destination
            // value only queues weakref/finalizer work and never re-enters Python, so
            // nothing can take a conflicting `borrow_mut` on this list meanwhile.
            let items = owner.as_list().expect("list was just observed");
            for (offset, item) in items.iter().enumerate() {
                regs[base + offset] = item.clone();
            }
            true
        }
        ListUnpack::Mismatch => false,
    }
}

fn store_register_values(
    regs: &mut RegSlice,
    base: crate::bytecode::Reg,
    values: Vec<Value>,
    opcode: &str,
) -> Result<()> {
    for (offset, value) in values.into_iter().enumerate() {
        let destination = base as usize + offset;
        if destination >= regs.len() {
            return Err(PyError::runtime(format!(
                "{opcode}: register {destination} out of range"
            )));
        }
        regs[destination] = value;
    }
    Ok(())
}

impl Interpreter {
    /// Resolve the bytecode callee to the call-runtime name used by duplicate
    /// keyword diagnostics. Register decoding stays in the VM; name rendering
    /// stays in `calls`.
    pub(crate) fn kwcall_func_name(
        &self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        name: &crate::bytecode::KwCallName,
        code: &crate::bytecode::FnCode,
    ) -> Option<String> {
        match name {
            crate::bytecode::KwCallName::Callee(reg) => {
                let callee = vm_read(regs, *reg, num_locals).ok()?;
                callable_error_name(&callee)
            }
            crate::bytecode::KwCallName::Method { obj, name_idx } => {
                let receiver = vm_read(regs, *obj, num_locals).ok()?;
                let method = code.names.get(*name_idx as usize)?.as_str();
                let class = match receiver.kind() {
                    ValueKind::PyInstance(instance) => Rc::clone(&instance.borrow().class),
                    ValueKind::PyClass(class) => Rc::clone(class),
                    _ => value_class_object(&receiver)?,
                };
                let unbound = lookup_class_attr(&class, method)?;
                callable_error_name(&unbound)
            }
        }
    }
}

#[cfg(test)]
mod v22_u4_unpack_tests {
    use super::{RegSlice, Value, try_unpack_exact_inline};

    #[test]
    fn unpack_small_tuple2_and_3_handles_aliasing_lengths_and_bounds() {
        // Immediate 2-tuple + src == base aliasing.
        let mut regs = vec![
            Value::tuple_from_slice(&[Value::int(11), Value::int(22)]),
            Value::int(99),
        ];
        // SAFETY: `regs` stays allocated and unaliased for the duration of `slice`.
        let mut slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        assert!(try_unpack_exact_inline(&mut slice, 0, 0, 2));
        assert_eq!(regs[0].as_int(), Some(11));
        assert_eq!(regs[1].as_int(), Some(22));

        // Heap 2-tuple + src == base + 1 aliasing.
        let s1 = Value::string("first_heap_element_exceeding_inline_sso_limit");
        let s2 = Value::string("second_heap_element_exceeding_inline_sso_limit");
        let mut regs2 = vec![
            Value::int(0),
            Value::tuple_from_slice(&[s1.clone(), s2.clone()]),
        ];
        // SAFETY: `regs2` stays allocated and unaliased for the duration of `slice2`.
        let mut slice2 = unsafe { RegSlice::from_raw(regs2.as_mut_ptr(), regs2.len()) };
        assert!(try_unpack_exact_inline(&mut slice2, 0, 1, 2));
        assert_eq!(regs2[0], s1);
        assert_eq!(regs2[1], s2);

        // 3-tuple unpack.
        let mut regs3 = vec![
            Value::tuple_from_slice(&[Value::int(1), Value::bool_(true), Value::none()]),
            Value::int(0),
            Value::int(0),
        ];
        // SAFETY: `regs3` stays allocated and unaliased for the duration of `slice3`.
        let mut slice3 = unsafe { RegSlice::from_raw(regs3.as_mut_ptr(), regs3.len()) };
        assert!(try_unpack_exact_inline(&mut slice3, 0, 0, 3));
        assert_eq!(regs3[0].as_int(), Some(1));
        assert!(regs3[1].is_bool() && regs3[1].as_bool());
        assert!(regs3[2].is_none());

        // Wrong lengths and out-of-bounds leave destinations untouched.
        let mut bad = vec![
            Value::tuple_from_slice(&[Value::int(1)]),
            Value::int(77),
            Value::int(88),
        ];
        // SAFETY: `bad` stays allocated and unaliased for the duration of `bad_slice`.
        let mut bad_slice = unsafe { RegSlice::from_raw(bad.as_mut_ptr(), bad.len()) };
        assert!(!try_unpack_exact_inline(&mut bad_slice, 1, 0, 2));
        assert_eq!(bad[1].as_int(), Some(77));
        assert_eq!(bad[2].as_int(), Some(88));
        // Out-of-bounds SmallTuple2 (base + 2 > regs.len()) must return false without panicking.
        let mut oob = vec![
            Value::tuple_from_slice(&[Value::int(3), Value::int(4)]),
            Value::int(77),
            Value::int(88),
        ];
        // SAFETY: `oob` stays allocated and unaliased for the duration of `oob_slice`.
        let mut oob_slice = unsafe { RegSlice::from_raw(oob.as_mut_ptr(), oob.len()) };
        assert!(!try_unpack_exact_inline(&mut oob_slice, 2, 0, 2));
        assert_eq!(oob[2].as_int(), Some(88));

        // Unset source returns false.
        let mut unset_regs = vec![Value::unset(), Value::int(5), Value::int(6)];
        // SAFETY: `unset_regs` stays allocated and unaliased for `unset_slice`.
        let mut unset_slice =
            unsafe { RegSlice::from_raw(unset_regs.as_mut_ptr(), unset_regs.len()) };
        assert!(!try_unpack_exact_inline(&mut unset_slice, 1, 0, 2));
        assert_eq!(unset_regs[1].as_int(), Some(5));
        assert_eq!(unset_regs[2].as_int(), Some(6));
    }
}
