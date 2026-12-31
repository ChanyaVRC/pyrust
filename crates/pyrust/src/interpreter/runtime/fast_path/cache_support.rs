/// Class identity and receiver kind of an attribute-cache receiver: the class
/// of a `PyInstance`, or a `PyClass` itself.  `None` for every other value.
#[inline]
fn attr_cache_receiver(
    obj_val: &Value,
) -> Option<(
    *const std::cell::RefCell<pyrust_core::PyClass>,
    crate::bytecode::AttrCacheReceiver,
)> {
    use crate::bytecode::AttrCacheReceiver;
    if let Some(inst_rc) = obj_val.as_py_instance_rc() {
        Some((
            Rc::as_ptr(&inst_rc.borrow().class),
            AttrCacheReceiver::Instance,
        ))
    } else if let ValueKind::PyClass(class) = obj_val.kind() {
        Some((Rc::as_ptr(class), AttrCacheReceiver::Class))
    } else {
        None
    }
}

/// Read of a cached built-in exception native slot (#3915), for a receiver
/// whose class guards already hold.  Returns what `get_attr_instance_raw`
/// returns for the field: the stored value, or the policy's constant default
/// while the slot is unset.  `None` sends the read to the slow path: an unset
/// slot without a constant default, or a deferred traceback placeholder that
/// only the slow path may materialise.
#[inline(always)]
fn native_slot_cache_read(
    attrs: &pyrust_core::InstanceAttrs,
    slot: &crate::bytecode::NativeSlotRead,
) -> Option<Value> {
    use crate::bytecode::NativeSlotUnset;
    match attrs.get_slot_hinted(&slot.key, &slot.index_hint) {
        Some(value) if slot.may_defer_traceback && Interpreter::is_deferred_traceback(value) => {
            None
        }
        Some(value) => Some(value.clone()),
        None => match slot.unset {
            NativeSlotUnset::Miss => None,
            NativeSlotUnset::None => Some(Value::none()),
            NativeSlotUnset::False => Some(Value::bool_(false)),
        },
    }
}

/// Non-zero identity of `obj_val`'s receiver for the `Megamorphic`
/// re-specialization window ([`crate::bytecode::AttrCacheEntry::tick_skip_refill`]).
/// Uses the class pointer for instances/classes, the module pointer for
/// `PyModule` receivers (#4119), and `1` for every other receiver.
#[inline]
fn attr_cache_receiver_id(obj_val: &Value) -> usize {
    if let Some((class, _)) = attr_cache_receiver(obj_val) {
        class as usize
    } else if let ValueKind::PyModule(module) = obj_val.kind() {
        Rc::as_ptr(module) as usize
    } else {
        1
    }
}

/// Shared miss policy for the `GetAttr` (`write == false`) and `SetAttr`
/// (`write == true`) attribute caches (#3674).  Returns the entry to store at
/// the site after a slow-path miss by `obj_val`, or `None` to leave it as is.
/// `fresh` computes what a from-scratch fill would store for this receiver.
///
/// * `Empty`, or `Megamorphic` whose cooldown just ran out (the caller ticked
///   it with `tick_skip_refill`): fill from scratch.
/// * Monomorphic entry, same class: reset to `Empty` (stale stamp or a
///   shadow/missing name), refilled on the next miss.
/// * Monomorphic entry whose cached class is dead: that class can never be
///   seen again, so refill for the new class now.
/// * Monomorphic instance-dict / slot entry, live different class that also
///   resolves to an instance-dict / slot access: 2-entry polymorphic entry.
/// * Polymorphic entry: refresh the matching class's shape, or replace a dead
///   class's shape; a third live class deopts.
/// * Anything else deopts to `Megamorphic`.
#[inline(always)]
fn attr_site_transition(
    existing: Option<&crate::bytecode::AttrCacheEntry>,
    obj_val: &Value,
    write: bool,
    fresh: impl FnOnce() -> Option<crate::bytecode::AttrCacheEntry>,
) -> Option<crate::bytecode::AttrCacheEntry> {
    use crate::bytecode::{AttrCacheEntry, AttrCacheReceiver};
    let entry = match existing {
        None | Some(AttrCacheEntry::Empty | AttrCacheEntry::Megamorphic { .. }) => {
            return fresh();
        }
        Some(AttrCacheEntry::Uncacheable) => return None,
        Some(entry) => entry,
    };
    // An entry owned by the other kind of attribute site should never appear
    // here; if it somehow does, drop it.
    let foreign = if write {
        !matches!(
            entry,
            AttrCacheEntry::SetInstanceAttr { .. }
                | AttrCacheEntry::SetSlotAttr(_)
                | AttrCacheEntry::PolySetAttr(_)
        )
    } else {
        matches!(
            entry,
            AttrCacheEntry::SetInstanceAttr { .. }
                | AttrCacheEntry::SetSlotAttr(_)
                | AttrCacheEntry::PolySetAttr(_)
        )
    };
    if foreign {
        return Some(AttrCacheEntry::Empty);
    }
    if let AttrCacheEntry::ModuleAttr(cached) = entry {
        return Some(match obj_val.kind() {
            ValueKind::PyModule(module)
                if cached
                    .provider
                    .same_provider(module.borrow().mutation_state_ref()) =>
            {
                AttrCacheEntry::Empty
            }
            _ => AttrCacheEntry::megamorphic(),
        });
    }
    let (class_ptr, receiver) = attr_cache_receiver(obj_val)?;
    if write && receiver != AttrCacheReceiver::Instance {
        // Class-object writes go through the metaclass path and never fill
        // a write cache; leave the instance site as it is.
        return None;
    }
    if let AttrCacheEntry::PolyAttr(poly) | AttrCacheEntry::PolySetAttr(poly) = entry {
        if receiver != AttrCacheReceiver::Instance {
            return Some(AttrCacheEntry::megamorphic());
        }
        let [a, b] = &poly.shapes;
        let index = if a.class_ptr.as_ptr() == class_ptr {
            0
        } else if b.class_ptr.as_ptr() == class_ptr {
            1
        } else if a.class_ptr.strong_count() == 0 {
            0
        } else if b.class_ptr.strong_count() == 0 {
            1
        } else {
            return Some(AttrCacheEntry::megamorphic());
        };
        let Some(shape) = fresh().and_then(|entry| entry.poly_shape(write)) else {
            return Some(AttrCacheEntry::megamorphic());
        };
        if poly.shapes[index].same_resolution(&shape) {
            return None;
        }
        let [mut a, mut b] = poly.shapes.clone();
        if index == 0 {
            a = shape;
        } else {
            b = shape;
        }
        return Some(AttrCacheEntry::poly(write, a, b));
    }
    let (cached, cached_receiver) = entry.mono_class()?;
    if cached_receiver == receiver && cached.as_ptr() == class_ptr {
        return Some(AttrCacheEntry::Empty);
    }
    if cached.strong_count() == 0 {
        return fresh();
    }
    if receiver == AttrCacheReceiver::Instance
        && let Some(old) = entry.poly_shape(write)
    {
        return Some(match fresh().and_then(|entry| entry.poly_shape(write)) {
            Some(new) => AttrCacheEntry::poly(write, old, new),
            None => AttrCacheEntry::megamorphic(),
        });
    }
    Some(AttrCacheEntry::megamorphic())
}

/// Classify a plain `@property` getter for the zero-frame inline fast path
/// (#4228).
///
/// Only plain 1-arg `Regular` functions (`trampoline_arity == 1`, no
/// `self_bind`, no closure captures, no exception handlers, non-generator,
/// non-coroutine, not `__code__`-rebound, parameter `0` bound directly to
/// register `0`) whose bytecode is literally `[GetAttr(dst, 0, idx), Return(dst)]`
/// or `[ReturnNone]` qualify. Stores only scalar indices/discriminants (zero
/// strong `Value` or `Rc<FnCode>` references).
#[inline]
fn classify_inline_prop_getter(fget: &Value) -> crate::bytecode::InlinePropGetter {
    use crate::bytecode::{InlinePropGetter, Insn};
    let ValueKind::UserFunction(f) = fget.kind() else {
        return InlinePropGetter::None;
    };
    if !matches!(f.kind, pyrust_core::UserFunctionKind::Regular)
        || f.trampoline_arity.get() != 1
        || f.self_bind.is_some()
        || !f.closure_cells.is_empty()
        || f.code_rebound.get()
    {
        return InlinePropGetter::None;
    }
    let Some(fget_code) = f
        .precompiled_code
        .as_deref()
        .and_then(|code| code.downcast_ref::<crate::bytecode::FnCode>())
    else {
        return InlinePropGetter::None;
    };
    if fget_code.has_exc_handlers || fget_code.is_generator || fget_code.is_coroutine {
        return InlinePropGetter::None;
    }
    match fget_code.insns.as_slice() {
        [Insn::GetAttr(dst, 0, inner_name_idx), Insn::Return(ret_reg)]
            if dst == ret_reg
                && matches!(f.param_binds.as_slice(), [pyrust_core::ParamBind::Reg(0)]) =>
        {
            InlinePropGetter::SelfAttr {
                inner_name_idx: *inner_name_idx,
            }
        }
        [Insn::ReturnNone]
            if matches!(
                f.param_binds.as_slice(),
                [pyrust_core::ParamBind::Reg(_) | pyrust_core::ParamBind::None]
            ) =>
        {
            InlinePropGetter::ReturnNone
        }
        _ => InlinePropGetter::None,
    }
}

/// Cache-fill for the `GetAttr` inline cache, called from `exec_get_attr`'s
/// slow-path Miss arm. `#[inline(always)]` keeps cache maintenance adjacent to
/// the hot opcode path (a `#[cold]` out-of-line split was measured to regress
/// bound-method calls). Fills instance/class/native-classmethod/property and
/// native `#[getter]` property (#4015) shapes, grows
/// instance-dict / slot sites to two classes, deopts other polymorphic or
/// unsupported class-descriptor sites to `Megamorphic`, and resets stale
/// same-class entries for revalidation (see [`attr_site_transition`]).
#[inline(always)]
fn fill_get_attr_cache(code: &crate::bytecode::FnCode, pc: usize, name: &str, obj_val: &Value) {
    use crate::bytecode::{
        AttrCacheEntry, NativeClassMethodCacheEntry, NativeSlotRead, PropertyGetCacheEntry,
        SlotAttrCacheEntry, SlotAttrStorage, TupleItemCacheEntry, is_attr_cache_site,
    };
    let site_pc = pc - 1;
    // While a site is deoptimized, generic lookup is authoritative. Avoid
    // recomputing descriptor policy after every successful slow-path read
    // until the `Megamorphic` cooldown runs out.
    if code
        .attr_cache
        .borrow()
        .get(site_pc)
        .is_some_and(|entry| entry.tick_skip_refill(|| attr_cache_receiver_id(obj_val)))
    {
        return;
    }
    let plan = read_attribute_cache_plan(obj_val, name);
    let mut cache = code.attr_cache.borrow_mut();
    let fresh = || -> Option<AttrCacheEntry> {
        if matches!(&plan, ReadAttributeCachePlan::Uncacheable)
            && matches!(
                obj_val.kind(),
                ValueKind::PyClass(_) | ValueKind::PyModule(_)
            )
        {
            // Ordinary Python descriptors on class objects and uncacheable
            // module reads (PEP 562 `__getattr__`, `live_namespace`, exposed
            // globals, dunders) remain dynamic. Deopt to `Megamorphic` (never
            // terminal `Uncacheable`) so this policy does not re-run on every
            // slow-path read while still allowing later re-specialization.
            Some(AttrCacheEntry::megamorphic())
        } else if let ReadAttributeCachePlan::ModuleAttr {
            provider,
            version,
            value,
        } = plan
        {
            // A non-weak-cacheable value (e.g. heap string) cools down via
            // `Megamorphic` instead of permanently disabling the site.
            Some(
                AttrCacheEntry::module_attr_read(provider, version, &value)
                    .unwrap_or_else(AttrCacheEntry::megamorphic),
            )
        } else if let ReadAttributeCachePlan::ClassObj(value) = plan {
            let ValueKind::PyClass(class) = obj_val.kind() else {
                return None;
            };
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            Some(AttrCacheEntry::class_obj_attr(
                class,
                class_version,
                epoch,
                &value,
            ))
        } else if let ReadAttributeCachePlan::NativeClassMethod(plan) = plan {
            let ValueKind::PyClass(class) = obj_val.kind() else {
                return None;
            };
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
            Some(AttrCacheEntry::NativeClassMethod(Box::new(
                NativeClassMethodCacheEntry {
                    class_ptr: Rc::downgrade(class),
                    class_version,
                    epoch,
                    plan,
                },
            )))
        } else {
            let inst_rc = obj_val.as_py_instance_rc()?;
            let inst = inst_rc.borrow();
            let class_ptr = Rc::downgrade(&inst.class);
            let (class_version, epoch) =
                pyrust_core::class_cache_stamp(inst.class.borrow().mutation_version.get())?;
            Some(match plan {
                ReadAttributeCachePlan::Uncacheable => return None,
                ReadAttributeCachePlan::Instance => {
                    let initial_hint = inst
                        .attrs
                        .inline_index_of(name)
                        .and_then(|pos| u16::try_from(pos).ok())
                        .unwrap_or(0);
                    AttrCacheEntry::instance_attr(
                        class_ptr,
                        class_version,
                        epoch,
                        name,
                        initial_hint,
                    )
                }
                ReadAttributeCachePlan::Slot(slot_id) => {
                    AttrCacheEntry::SlotAttr(Box::new(SlotAttrCacheEntry {
                        class_ptr,
                        class_version,
                        epoch,
                        storage: SlotAttrStorage::Member(slot_id),
                    }))
                }
                ReadAttributeCachePlan::NativeSlot {
                    key,
                    unset,
                    may_defer_traceback,
                } => AttrCacheEntry::SlotAttr(Box::new(SlotAttrCacheEntry {
                    class_ptr,
                    class_version,
                    epoch,
                    storage: SlotAttrStorage::Native(NativeSlotRead {
                        key,
                        index_hint: std::cell::Cell::new(0),
                        unset,
                        may_defer_traceback,
                    }),
                })),
                ReadAttributeCachePlan::Class(value) => {
                    AttrCacheEntry::class_attr(&inst.class, class_version, epoch, &value)
                }
                ReadAttributeCachePlan::Property(fget) => {
                    let inline_getter = classify_inline_prop_getter(&fget);
                    let fget = pyrust_core::WeakValueCache::new(&fget)?;
                    AttrCacheEntry::PropertyGet(Box::new(PropertyGetCacheEntry {
                        class_ptr,
                        class_version,
                        epoch,
                        fget,
                        inline_getter,
                    }))
                }
                ReadAttributeCachePlan::NativeProperty {
                    dispatch,
                    property,
                    fget,
                } => AttrCacheEntry::native_property_get(
                    &inst.class,
                    class_version,
                    epoch,
                    dispatch,
                    property,
                    fget,
                ),
                ReadAttributeCachePlan::TupleItem(index) => {
                    AttrCacheEntry::TupleItem(Box::new(TupleItemCacheEntry {
                        class_ptr,
                        class_version,
                        epoch,
                        index,
                    }))
                }
                ReadAttributeCachePlan::NativeClassMethod(_)
                | ReadAttributeCachePlan::ClassObj(_)
                | ReadAttributeCachePlan::ModuleAttr { .. } => {
                    unreachable!("class-object and module plans handled before instance cache fill")
                }
            })
        }
    };
    let Some(new_entry) = attr_site_transition(cache.get(site_pc), obj_val, false, fresh) else {
        return;
    };
    cache.set_or_init(
        &code.insns,
        site_pc,
        is_attr_cache_site,
        || AttrCacheEntry::Empty,
        new_entry,
    );
}
