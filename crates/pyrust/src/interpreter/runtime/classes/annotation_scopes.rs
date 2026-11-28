impl Interpreter {
    /// Start tracking the annotation environments created by type aliases in
    /// one class body. The reverse slot map keeps class-store synchronization
    /// independent from compiler name ordering and avoids a hash-map scan on
    /// every assignment.
    #[allow(clippy::too_many_arguments)]
    fn push_class_annotation_scopes(
        &mut self,
        local_index: &HashMap<String, crate::bytecode::Reg>,
        num_class_regs: usize,
        has_type_alias: bool,
        qualname_slot: Option<crate::bytecode::Reg>,
        class_name: std::sync::Arc<str>,
        filename: std::sync::Arc<str>,
        log_stores: bool,
    ) {
        let store_log = log_stores.then(Vec::new);
        if !has_type_alias {
            self.cold
                .class_annotation_scopes
                .push(ActiveClassAnnotationScopes {
                    slot_names: Vec::new(),
                    scopes: Vec::new(),
                    qualname_slot,
                    qualname_was_deleted: false,
                    class_name,
                    filename,
                    live_namespace: RefCell::new(None),
                    store_log,
                });
            return;
        }
        let mut slot_names = vec![None; num_class_regs];
        for (name, &slot) in local_index {
            if let Some(target) = slot_names.get_mut(slot as usize) {
                *target = Some(name.clone());
            }
        }
        self.cold
            .class_annotation_scopes
            .push(ActiveClassAnnotationScopes {
                slot_names,
                scopes: Vec::new(),
                qualname_slot,
                qualname_was_deleted: false,
                class_name,
                filename,
                live_namespace: RefCell::new(None),
                store_log,
            });
    }

    /// Register a class-body type alias's dedicated annotation environment and
    /// seed it from the class fastlocals that have been assigned so far.
    pub(crate) fn register_class_annotation_evaluator(
        &mut self,
        evaluator: &Value,
        regs: &RegSlice,
    ) {
        if !self
            .vm_frame_views
            .last()
            .is_some_and(|frame| frame.kind() == FrameKind::Class)
        {
            return;
        }
        let ValueKind::UserFunction(function) = evaluator.kind() else {
            return;
        };
        let env = Rc::clone(&function.env);
        env.borrow_mut().initialize_class_annotation_scope();

        let Some(active) = self.cold.class_annotation_scopes.last_mut() else {
            return;
        };
        for (slot, name) in active.slot_names.iter().enumerate() {
            let Some(name) = name else {
                continue;
            };
            if slot >= regs.len() || regs[slot].is_unset() {
                continue;
            }
            env.borrow_mut()
                .set_class_annotation_binding(name, regs[slot].clone());
        }
        active.scopes.retain(|scope| scope.strong_count() > 0);
        if !active
            .scopes
            .iter()
            .filter_map(Weak::upgrade)
            .any(|scope| Rc::ptr_eq(&scope, &env))
        {
            active.scopes.push(Rc::downgrade(&env));
        }
    }

    /// Record one class-body store and mirror it into every type-alias
    /// annotation environment created by this exact class body.
    pub(crate) fn record_class_namespace_store(
        &mut self,
        regs: &RegSlice,
        slot: crate::bytecode::Reg,
    ) {
        if let Some(order) = self.cold.class_store_order.last_mut()
            && !order.contains(&slot)
        {
            order.push(slot);
        }
        let Some(active) = self.cold.class_annotation_scopes.last_mut() else {
            return;
        };
        if let Some(log) = active.store_log.as_mut()
            && let Some(value) = regs.get(slot as usize).filter(|value| !value.is_unset())
        {
            log.push((slot, Some(value.clone())));
        }
        if let Some(namespace) = active.live_namespace.get_mut().as_ref()
            && let Some(name) = namespace
                .slot_names
                .get(slot as usize)
                .and_then(Option::as_deref)
            && let Some(value) = regs.get(slot as usize).filter(|value| !value.is_unset())
        {
            namespace
                .value
                .dict_insert(PyKey::str_from(name), value.clone())
                .expect("live class namespace is a dict");
        }
        let Some(name) = active
            .slot_names
            .get(slot as usize)
            .and_then(Option::as_deref)
        else {
            return;
        };
        let Some(value) = regs.get(slot as usize).filter(|value| !value.is_unset()) else {
            return;
        };
        active.scopes.retain(|scope| {
            let Some(scope) = scope.upgrade() else {
                return false;
            };
            scope
                .borrow_mut()
                .set_class_annotation_binding(name, value.clone());
            true
        });
    }

    /// Record one class-body deletion in ordering/type-alias state. DeleteLocal
    /// already removed an exposed binding from the live class dict.
    pub(crate) fn record_class_namespace_delete(&mut self, slot: crate::bytecode::Reg) {
        if let Some(order) = self.cold.class_store_order.last_mut() {
            order.retain(|stored| *stored != slot);
        }
        let Some(active) = self.cold.class_annotation_scopes.last_mut() else {
            return;
        };
        if active.qualname_slot == Some(slot) {
            active.qualname_was_deleted = true;
        }
        if let Some(log) = active.store_log.as_mut() {
            log.push((slot, None));
        }
        let Some(name) = active
            .slot_names
            .get(slot as usize)
            .and_then(Option::as_deref)
        else {
            return;
        };
        active.scopes.retain(|scope| {
            let Some(scope) = scope.upgrade() else {
                return false;
            };
            scope.borrow_mut().remove_class_annotation_binding(name);
            true
        });
    }

    /// Pop the active class-body state: its annotation scopes, the live
    /// namespace when one was materialized, and the store log when one was
    /// kept (see [`ActiveClassAnnotationScopes::store_log`]).
    #[allow(clippy::type_complexity)]
    fn pop_class_annotation_scopes(
        &mut self,
    ) -> (
        Vec<Weak<RefCell<Environment>>>,
        Option<Value>,
        Option<Vec<(crate::bytecode::Reg, Option<Value>)>>,
    ) {
        let active = self
            .cold
            .class_annotation_scopes
            .pop()
            .expect("class annotation-scope stack popped to empty");
        let live_namespace = active
            .live_namespace
            .into_inner()
            .map(|namespace| namespace.value);
        (active.scopes, live_namespace, active.store_log)
    }

    /// During a plain-dict metaclass call, annotation scopes retain the actual
    /// prepared namespace so mutations made by `__new__` remain visible.
    fn bind_class_annotation_mapping(scopes: &[Weak<RefCell<Environment>>], namespace: &Value) {
        if !namespace.is_dict() {
            return;
        }
        for scope in scopes.iter().filter_map(Weak::upgrade) {
            scope
                .borrow_mut()
                .bind_class_annotation_mapping(namespace.clone());
        }
    }

    /// Once a real class exists, switch every alias evaluator to its live class
    /// namespace. Attribute updates and deletions are then observed directly.
    fn bind_class_annotation_owner(
        scopes: &[Weak<RefCell<Environment>>],
        class: &Rc<RefCell<PyClass>>,
    ) {
        for scope in scopes.iter().filter_map(Weak::upgrade) {
            scope.borrow_mut().bind_class_annotation_owner(class);
        }
    }
}
