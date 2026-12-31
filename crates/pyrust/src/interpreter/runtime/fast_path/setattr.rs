impl Interpreter {
    /// Full Insn::SetAttr body: the SetInstanceAttr write-cache hit path
    /// followed by the slow-path assign_attr call and cache maintenance.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_set_attr(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        val: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        use crate::bytecode::AttrCacheEntry;
        let obj_ref = &regs[obj as usize];
        let val_ref = &regs[val as usize];

        // Write inline cache fast path (#1998, #3924): a monomorphic site proven
        // to be a plain instance-dict write (no __setattr__ override, no __set__
        // data descriptor on the MRO, no __slots__ restriction, not
        // __class__/__dict__/__weakref__, not an exception slot) writes straight
        // into inst.attrs, skipping the MRO walk in assign_attr_instance.
        // Read `obj` by reference and clone `val` once into storage; unset
        // registers fall through to `exec_set_attr_slow`, which preserves
        // `vm_read`'s exact error path.
        let site_pc = pc - 1;
        let mut handled = false;
        let mut displaced = std::mem::ManuallyDrop::new(Value::unset());
        if !val_ref.is_unset()
            && let Some(inst_rc) = obj_ref.as_py_instance_rc()
        {
            let cache = code.attr_cache.borrow();
            match cache.get(site_pc) {
                Some(AttrCacheEntry::SetInstanceAttr { entry }) => {
                    if let Ok(mut inst) = inst_rc.try_borrow_mut()
                        && set_cache_guards_hold(
                            &inst,
                            &entry.class_ptr,
                            entry.class_version,
                            entry.epoch,
                        )
                    {
                        displaced = inst.attrs.set_attr_hinted_keyed(
                            &entry.key,
                            entry.key_interned,
                            val_ref.clone_inline_fast(),
                            &entry.index_hint,
                            &entry.reserve_hint,
                        );
                        handled = true;
                    }
                }
                // `__slots__` member write (#3378): the cached fact is that
                // `name` resolves to this class's `member_descriptor`, so a
                // hit is exactly `member_descriptor.__set__`.  The displaced
                // value is dropped after the instance and cache borrows are
                // released.
                Some(AttrCacheEntry::SetSlotAttr(entry)) => {
                    if let crate::bytecode::SlotAttrStorage::Member(slot_id) = entry.storage
                        && let Ok(mut inst) = inst_rc.try_borrow_mut()
                        && set_cache_guards_hold(
                            &inst,
                            &entry.class_ptr,
                            entry.class_version,
                            entry.epoch,
                        )
                    {
                        displaced = Value::take_displaced_if_needs_drop(
                            inst.attrs
                                .insert_member_slot(slot_id, val_ref.clone_inline_fast()),
                        );
                        handled = true;
                    }
                }
                // Two-class write site (#3674): pick the receiver class's shape
                // and apply exactly the monomorphic write it mirrors.
                Some(AttrCacheEntry::PolySetAttr(poly)) => {
                    if let Ok(mut inst) = inst_rc.try_borrow_mut() {
                        let shape = poly.shape_for(Rc::as_ptr(&inst.class)).filter(|shape| {
                            pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                shape.class_version,
                                shape.epoch,
                            )
                        });
                        match shape.map(|shape| &shape.storage) {
                            Some(crate::bytecode::PolyAttrStorage::Dict(index_hint)) => {
                                if let Some(name) = code.names.get(name_idx as usize) {
                                    displaced = Value::take_displaced_if_needs_drop(
                                        inst.attrs.insert_hinted(
                                            name,
                                            val_ref.clone_inline_fast(),
                                            index_hint,
                                        ),
                                    );
                                    handled = true;
                                }
                            }
                            Some(crate::bytecode::PolyAttrStorage::Slot(slot_id)) => {
                                displaced = Value::take_displaced_if_needs_drop(
                                    inst.attrs
                                        .insert_member_slot(*slot_id, val_ref.clone_inline_fast()),
                                );
                                handled = true;
                            }
                            // Native exception slots are read shapes only.
                            Some(crate::bytecode::PolyAttrStorage::Native(_)) | None => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if handled {
            if !displaced.is_unset() {
                drop(std::mem::ManuallyDrop::into_inner(displaced));
            }
            return Ok(());
        }
        self.exec_set_attr_slow(regs, code, site_pc, obj, name_idx, val, num_locals)
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_set_attr_slow(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        val: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        use crate::bytecode::AttrCacheEntry;
        let obj_val = vm_read(regs, obj, num_locals)?;
        let val_val = vm_read(regs, val, num_locals)?;
        let name = code.names.get(name_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: name index {} out of range (pool size {})",
                name_idx,
                code.names.len()
            ))
        })?;
        let cur_line = code.line_at(site_pc);
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.assign_attr(obj_val.clone(), name, val_val);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        result?;
        // Fill / update the cache after the slow path.  A deoptimized site
        // stays generic until its `Megamorphic` cooldown runs out (#3674).
        if code
            .attr_cache
            .borrow()
            .get(site_pc)
            .is_some_and(|entry| entry.tick_skip_refill(|| attr_cache_receiver_id(&obj_val)))
        {
            return Ok(());
        }
        let mut cache = code.attr_cache.borrow_mut();
        let fresh = || -> Option<AttrCacheEntry> {
            let (class, slot_id) = match write_attribute_cache_plan(&obj_val, name) {
                WriteAttributeCachePlan::Uncacheable => return None,
                WriteAttributeCachePlan::Instance(class) => (class, None),
                WriteAttributeCachePlan::Slot(class, slot_id) => (class, Some(slot_id)),
            };
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            let class_ptr = Rc::downgrade(&class);
            Some(match slot_id {
                Some(slot_id) => {
                    AttrCacheEntry::SetSlotAttr(Box::new(crate::bytecode::SlotAttrCacheEntry {
                        class_ptr,
                        class_version,
                        epoch,
                        storage: crate::bytecode::SlotAttrStorage::Member(slot_id),
                    }))
                }
                None => {
                    let key = pyrust_core::intern_attr_key(name);
                    let key_interned = Rc::ptr_eq(&key, &pyrust_core::intern_attr_key(name));
                    let observed = observed_obj_setattr_count(code, obj);
                    let initial_hint = obj_val
                        .as_py_instance_rc()
                        .and_then(|inst_rc| inst_rc.borrow().attrs.inline_index_of(name))
                        .and_then(|pos| u16::try_from(pos).ok())
                        .unwrap_or(0);
                    AttrCacheEntry::SetInstanceAttr {
                        entry: Box::new(crate::bytecode::SetInstanceAttrCacheEntry {
                            class_ptr,
                            class_version,
                            epoch,
                            key,
                            index_hint: std::cell::Cell::new(initial_hint),
                            reserve_hint: std::cell::Cell::new(observed),
                            key_interned,
                        }),
                    }
                }
            })
        };
        if let Some(entry) = attr_site_transition(cache.get(site_pc), &obj_val, true, fresh) {
            cache.set_or_init(
                &code.insns,
                site_pc,
                crate::bytecode::is_attr_cache_site,
                || AttrCacheEntry::Empty,
                entry,
            );
        }
        Ok(())
    }
}

/// Count distinct attribute names stored onto register `obj` within `code`
/// (clamped to `4..=64`) to seed initial inline `InstanceAttrs` reservation on
/// the first store into an empty instance (#3924).
fn observed_obj_setattr_count(code: &crate::bytecode::FnCode, obj: crate::bytecode::Reg) -> u16 {
    let mut seen: smallvec::SmallVec<[u16; 16]> = smallvec::SmallVec::new();
    for insn in &code.insns {
        if let crate::bytecode::Insn::SetAttr(target_obj, name_idx, _) = *insn
            && target_obj == obj
            && !seen.contains(&name_idx)
        {
            seen.push(name_idx);
            if seen.len() >= 64 {
                break;
            }
        }
    }
    (seen.len() as u16).max(4)
}

/// Shared hit guard for the `SetAttr` write caches: same class allocation, and
/// the class mutation version / global epoch stamp still match.
#[inline(always)]
fn set_cache_guards_hold(
    inst: &pyrust_core::PyInstance,
    class_ptr: &std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    class_version: u64,
    epoch: u64,
) -> bool {
    Rc::as_ptr(&inst.class) == class_ptr.as_ptr()
        && pyrust_core::class_cache_stamp_matches(
            inst.class.borrow().mutation_version.get(),
            class_version,
            epoch,
        )
}
