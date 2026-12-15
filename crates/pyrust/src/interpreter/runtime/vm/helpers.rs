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
    if source.is_unset() {
        return false;
    }
    if let Some(items) = source.as_tuple() {
        if items.len() != count {
            return false;
        }
        if count == 2 {
            let a = items[0].clone();
            let b = items[1].clone();
            regs[base_idx] = a;
            regs[base_idx + 1] = b;
            return true;
        }
        if count == 3 {
            let a = items[0].clone();
            let b = items[1].clone();
            let c = items[2].clone();
            regs[base_idx] = a;
            regs[base_idx + 1] = b;
            regs[base_idx + 2] = c;
            return true;
        }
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
