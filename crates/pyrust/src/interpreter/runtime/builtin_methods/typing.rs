// Callable adapters for runtime objects exported by the `typing` module.
//
// Generic class-call routing must not know that these marker classes delegate
// to Python helpers. Keep the marker identity and helper names at the concrete
// builtin adapter boundary.

impl Interpreter {
    pub(super) fn try_build_builtin_class_adapter(
        &mut self,
        class_name: &str,
        attrs: &IndexMap<String, Value>,
        base: Option<&Rc<RefCell<PyClass>>>,
        extra_bases: &[Rc<RefCell<PyClass>>],
        class_kwargs: &[ExpandedCallArg],
    ) -> Result<Option<Value>> {
        let has_marker = |kind| {
            base.into_iter()
                .chain(extra_bases)
                .any(|class| pyrust_builtins::typing_marker::classify(class) == Some(kind))
        };

        if has_marker(pyrust_builtins::typing_marker::TypingMarkerKind::NamedTuple) {
            return self
                .build_typing_class(
                    "typing._build_namedtuple_class",
                    class_name,
                    attrs,
                    base,
                    extra_bases,
                    None,
                )
                .map(Some);
        }
        if has_marker(pyrust_builtins::typing_marker::TypingMarkerKind::TypedDict) {
            let total = class_kwargs
                .iter()
                .find(|arg| arg.name.as_deref() == Some("total"))
                .map(|arg| arg.value.clone());
            return self
                .build_typing_class(
                    "typing._build_typeddict_class",
                    class_name,
                    attrs,
                    base,
                    extra_bases,
                    total,
                )
                .map(Some);
        }
        Ok(None)
    }

    #[inline]
    pub(super) fn try_call_typing_marker(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        args: &[ExpandedCallArg],
    ) -> Result<Option<Value>> {
        let helper_name = match pyrust_builtins::typing_marker::classify(class) {
            Some(pyrust_builtins::typing_marker::TypingMarkerKind::NamedTuple) => {
                "typing._namedtuple_functional"
            }
            Some(pyrust_builtins::typing_marker::TypingMarkerKind::TypedDict) => {
                "typing._typeddict_functional"
            }
            None => return Ok(None),
        };
        let helper = self.typing_helper(helper_name)?;
        self.call_function_expanded(helper, args).map(Some)
    }

    /// `typing.<builder>(name, bases, namespace[, total=...])`: the class
    /// statement of a `NamedTuple` / `TypedDict` subclass, with its whole
    /// class namespace.
    fn build_typing_class(
        &mut self,
        builder_name: &'static str,
        class_name: &str,
        attrs: &IndexMap<String, Value>,
        base: Option<&Rc<RefCell<PyClass>>>,
        extra_bases: &[Rc<RefCell<PyClass>>],
        total: Option<Value>,
    ) -> Result<Value> {
        let namespace = Value::dict(PyDict::default());
        for (key, value) in attrs {
            namespace.dict_insert(PyKey::str_from(key), value.clone())?;
        }
        let bases = Value::tuple(
            base.into_iter()
                .chain(extra_bases)
                .map(|class| Value::py_class(Rc::clone(class)))
                .collect(),
        );
        let builder = self.typing_helper(builder_name)?;
        let mut args = vec![
            ExpandedCallArg {
                name: None,
                value: Value::string(class_name),
            },
            ExpandedCallArg {
                name: None,
                value: bases,
            },
            ExpandedCallArg {
                name: None,
                value: namespace,
            },
        ];
        if let Some(total) = total {
            args.push(ExpandedCallArg {
                name: Some("total".to_string()),
                value: total,
            });
        }
        self.call_function_expanded(builder, &args)
    }

    /// The native `typing` entry point `name` (a registry name such as
    /// `typing._build_namedtuple_class`; CPython has no such public names, so
    /// the module namespace does not carry them).  `typing` is imported first
    /// so its per-interpreter state is initialised.
    fn typing_helper(&mut self, name: &'static str) -> Result<Value> {
        let module = self.load_module("typing")?;
        if !matches!(module.kind(), ValueKind::PyModule(_)) {
            return Err(PyError::runtime(format!("{name} unavailable")));
        }
        Ok(Value::builtin_function(name))
    }
}
