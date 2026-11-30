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
/// reference to the source.  The source is therefore cloned into a local
/// first, and no borrow of `regs` is held while the destinations are written.
#[inline(always)]
fn try_unpack_exact_inline(
    regs: &mut RegSlice,
    base: crate::bytecode::Reg,
    src: crate::bytecode::Reg,
    n: u32,
) -> bool {
    let base = base as usize;
    let n = n as usize;
    if base.saturating_add(n) > regs.len() {
        return false;
    }
    let source = &regs[src as usize];
    if source.is_unset() {
        return false;
    }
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
    if source.list_len() != Some(n) {
        return false;
    }
    let owner = source.clone();
    // The read guard is held across the stores: dropping an old destination
    // value only queues weakref/finalizer work and never re-enters Python, so
    // nothing can take a conflicting `borrow_mut` on this list meanwhile.
    let items = owner.as_list().expect("list was just observed");
    for (offset, item) in items.iter().enumerate() {
        regs[base + offset] = item.clone();
    }
    true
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
