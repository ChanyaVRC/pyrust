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
        let obj_val = vm_read(regs, obj, num_locals)?;
        let val_val = vm_read(regs, val, num_locals)?;
        let name = code.names.get(name_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: name index {} out of range (pool size {})",
                name_idx,
                code.names.len()
            ))
        })?;

        // Write inline cache fast path (#1998): a monomorphic site proven to be
        // a plain instance-dict write (no __setattr__ override, no __set__ data
        // descriptor on the MRO, no __slots__ restriction, not __class__/__dict__)
        // writes straight into inst.attrs, skipping the MRO walk in
        // assign_attr_instance.
        let site_pc = pc - 1;
        let mut handled = false;
        {
            let cache = code.attr_cache.borrow();
            match cache.get(site_pc) {
                Some(AttrCacheEntry::SetInstanceAttr {
                    class_ptr,
                    class_version,
                    epoch,
                    index_hint,
                }) => {
                    if let Some(inst_rc) = obj_val.as_py_instance_rc()
                        && set_cache_guards_hold(inst_rc, class_ptr, *class_version, *epoch)
                    {
                        inst_rc
                            .borrow_mut()
                            .attrs
                            .insert_hinted(name, val_val.clone(), index_hint);
                        handled = true;
                    }
                }
                // `__slots__` member write (#3378): the cached fact is that
                // `name` resolves to this class's `member_descriptor`, so a
                // hit is exactly `member_descriptor.__set__`.  The displaced
                // value is dropped after the instance borrow is released.
                Some(AttrCacheEntry::SetSlotAttr(entry)) => {
                    if let crate::bytecode::SlotAttrStorage::Member(slot_id) = entry.storage
                        && let Some(inst_rc) = obj_val.as_py_instance_rc()
                        && set_cache_guards_hold(
                            inst_rc,
                            &entry.class_ptr,
                            entry.class_version,
                            entry.epoch,
                        )
                    {
                        let old = inst_rc
                            .borrow_mut()
                            .attrs
                            .insert_member_slot(slot_id, val_val.clone());
                        drop(old);
                        handled = true;
                    }
                }
                // Two-class write site (#3674): pick the receiver class's shape
                // and apply exactly the monomorphic write it mirrors.
                Some(AttrCacheEntry::PolySetAttr(poly)) => {
                    if let Some(inst_rc) = obj_val.as_py_instance_rc() {
                        let shape = {
                            let inst = inst_rc.borrow();
                            poly.shape_for(Rc::as_ptr(&inst.class)).filter(|shape| {
                                pyrust_core::class_cache_stamp_matches(
                                    inst.class.borrow().mutation_version.get(),
                                    shape.class_version,
                                    shape.epoch,
                                )
                            })
                        };
                        match shape.map(|shape| &shape.storage) {
                            Some(crate::bytecode::PolyAttrStorage::Dict(index_hint)) => {
                                inst_rc.borrow_mut().attrs.insert_hinted(
                                    name,
                                    val_val.clone(),
                                    index_hint,
                                );
                                handled = true;
                            }
                            Some(crate::bytecode::PolyAttrStorage::Slot(slot_id)) => {
                                let old = inst_rc
                                    .borrow_mut()
                                    .attrs
                                    .insert_member_slot(*slot_id, val_val.clone());
                                drop(old);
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
        if !handled {
            self.assign_attr(obj_val.clone(), name, val_val)?;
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
                    None => AttrCacheEntry::SetInstanceAttr {
                        class_ptr,
                        class_version,
                        epoch,
                        index_hint: std::cell::Cell::new(0),
                    },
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
        }
        Ok(())
    }
}

/// Shared hit guard for the `SetAttr` write caches: same class allocation, and
/// the class mutation version / global epoch stamp still match.
#[inline(always)]
fn set_cache_guards_hold(
    inst_rc: &Rc<std::cell::RefCell<pyrust_core::PyInstance>>,
    class_ptr: &std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    class_version: u64,
    epoch: u64,
) -> bool {
    let inst = inst_rc.borrow();
    Rc::as_ptr(&inst.class) == class_ptr.as_ptr()
        && pyrust_core::class_cache_stamp_matches(
            inst.class.borrow().mutation_version.get(),
            class_version,
            epoch,
        )
}
