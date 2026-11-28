// Module import: wire the helper classes, then create `Enum`, `ReprEnum`,
// `IntEnum`, `StrEnum`, `FlagBoundary`, `Flag`, `IntFlag` and `EnumCheck`
// through the native `EnumType` machinery in the same order and with the same
// class bodies as CPython's `Lib/enum.py`, so their namespaces (housekeeping
// attributes, `__str__`/`__format__` redirection, `__new_member__`, ...) come
// out exactly as CPython builds them.

/// Module attributes in CPython's `vars(enum)` order.
const MODULE_ORDER: &[&str] = &[
    "__doc__",
    "sys",
    "bltns",
    "MappingProxyType",
    "DynamicClassAttribute",
    "_or_",
    "reduce",
    "__all__",
    "Enum",
    "Flag",
    "EJECT",
    "_stdlib_enums",
    "ReprEnum",
    "nonmember",
    "member",
    "_is_descriptor",
    "_is_dunder",
    "_is_sunder",
    "_is_internal_class",
    "_is_private",
    "_is_single_bit",
    "_make_class_unpicklable",
    "_iter_bits_lsb",
    "show_flag_values",
    "bin",
    "_dedent",
    "_not_given",
    "_auto_null",
    "auto",
    "property",
    "_proto_member",
    "_EnumDict",
    "EnumType",
    "EnumMeta",
    "IntEnum",
    "StrEnum",
    "pickle_by_global_name",
    "_reduce_ex_by_global_name",
    "pickle_by_enum_name",
    "FlagBoundary",
    "STRICT",
    "CONFORM",
    "KEEP",
    "IntFlag",
    "_high_bit",
    "unique",
    "_dataclass_repr",
    "global_enum_repr",
    "global_flag_repr",
    "global_str",
    "global_enum",
    "_simple_enum",
    "EnumCheck",
    "CONTINUOUS",
    "NAMED_FLAGS",
    "UNIQUE",
    "verify",
    "_test_simple_enum",
    "_old_convert_",
];

/// `EnumType.__dict__` in CPython's order (`pyrust_module!` emits getters and
/// classmethods after the plain methods).
const ENUM_TYPE_ORDER: &[&str] = &[
    "__module__",
    "__doc__",
    "__prepare__",
    "__new__",
    "__bool__",
    "__call__",
    "__contains__",
    "__delattr__",
    "__dir__",
    "__getitem__",
    "__iter__",
    "__len__",
    "__members__",
    "__repr__",
    "__reversed__",
    "__setattr__",
    "_create_",
    "_convert_",
    "_check_for_existing_members_",
    "_get_mixins_",
    "_find_data_repr_",
    "_find_data_type_",
    "_find_new_",
];

/// `enum.__all__` in CPython 3.12.3.
const DUNDER_ALL: [&str; 29] = [
    "EnumType",
    "EnumMeta",
    "Enum",
    "IntEnum",
    "StrEnum",
    "Flag",
    "IntFlag",
    "ReprEnum",
    "auto",
    "unique",
    "property",
    "verify",
    "member",
    "nonmember",
    "FlagBoundary",
    "STRICT",
    "CONFORM",
    "EJECT",
    "KEEP",
    "global_flag_repr",
    "global_enum_repr",
    "global_str",
    "global_enum",
    "EnumCheck",
    "CONTINUOUS",
    "NAMED_FLAGS",
    "UNIQUE",
    "pickle_by_global_name",
    "pickle_by_enum_name",
];

/// A module function presented under its CPython name (`__name__` and
/// `__qualname__`), dispatching to the native registration `registry_name`.
/// Functions CPython assigns as class attributes (`cls.__repr__ =
/// global_enum_repr`) need a dotted registration so they bind as methods.
fn named_function(registry_name: &'static str, name: &str) -> Value {
    let function = Value::fresh_builtin_function(registry_name);
    if let Some(rc) = function.as_function_rc() {
        rc.set_user_name(name.to_string());
        rc.set_user_qualname(name.to_string());
    }
    function
}

/// The current value of the module global `name` (CPython reads e.g.
/// `global_flag_repr` from the module namespace at call time).
fn module_function(name: &str) -> Result<Value> {
    let module = state(|s| s.module.clone())
        .ok_or_else(|| PyError::runtime("enum: module is not initialized".into()))?;
    if name == "_break_on_call_reduce" {
        return Ok(named_function(
            "enum._make_class_unpicklable._break_on_call_reduce",
            "_break_on_call_reduce",
        ));
    }
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// A class `pyrust_module!` declared on the module.
fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("enum: class {name} is missing"))),
    }
}

/// One class-body entry for [`create_enum`].
enum BodyItem {
    /// A plain value.
    Plain(&'static str, Value),
    /// `staticmethod(native)`.
    Static(&'static str, &'static str),
    /// `classmethod(native)`.
    Class(&'static str, &'static str),
    /// A native method.
    Method(&'static str, &'static str),
    /// `enum.property(native)` with a docstring.
    Property(&'static str, &'static str, &'static str),
    /// `auto()`.
    Auto(&'static str),
    /// Rebind an earlier entry (`__rand__ = __and__`).
    Alias(&'static str, &'static str),
}

/// Run `class <name>(<bases>, **kwds): <body>` through `EnumType`.
fn create_enum(
    interp: &mut Interpreter,
    name: &'static str,
    bases: Vec<Value>,
    doc: &'static str,
    body: Vec<BodyItem>,
    boundary: Value,
) -> Result<Value> {
    let metacls = Value::py_class(enum_type_class()?);
    let bases = Value::tuple(bases);
    let mut prepare_args = vec![
        pos(metacls.clone()),
        pos(Value::string(name)),
        pos(bases.clone()),
    ];
    if !boundary.is_none() {
        prepare_args.push(kw("boundary", boundary.clone()));
    }
    let classdict = enum_type_prepare(interp, &prepare_args)?;
    let set = |interp: &mut Interpreter, key: &str, value: Value| {
        enum_dict_setitem(interp, &classdict, Value::string(key), value)
    };
    set(interp, "__module__", Value::string("enum"))?;
    set(interp, "__qualname__", Value::string(name))?;
    set(interp, "__doc__", Value::string(doc))?;
    let mut defined: Vec<(&'static str, Value)> = Vec::new();
    for item in body {
        let (key, value) = match item {
            BodyItem::Plain(key, value) => (key, value),
            BodyItem::Static(key, native) => {
                (key, staticmethod(interp, Value::builtin_function(native))?)
            }
            BodyItem::Class(key, native) => {
                (key, classmethod(interp, Value::builtin_function(native))?)
            }
            BodyItem::Method(key, native) => (key, Value::builtin_function(native)),
            BodyItem::Property(key, native, doc) => (
                key,
                new_property_for(interp, Value::builtin_function(native), doc)?,
            ),
            BodyItem::Auto(key) => {
                let auto = required_class(|s| s.auto.clone(), "auto")?;
                (key, call(interp, Value::py_class(auto), &[])?)
            }
            BodyItem::Alias(key, source) => {
                let value = defined
                    .iter()
                    .find(|(name, _)| *name == source)
                    .map(|(_, value)| value.clone())
                    .ok_or_else(|| PyError::runtime(format!("enum: {source} is undefined")))?;
                (key, value)
            }
        };
        defined.push((key, value.clone()));
        set(interp, key, value)?;
    }
    build_enum_class(
        interp,
        &metacls,
        Value::string(name),
        bases,
        classdict,
        boundary,
        false,
        Vec::new(),
    )
}

/// The members of an enum class in definition order.
fn members_of(interp: &mut Interpreter, cls: &Value) -> Result<Vec<Value>> {
    collect(interp, cls)
}

/// Finish the module: link `property` onto `types.DynamicClassAttribute`,
/// build the enum classes, and lay the namespace out like CPython's.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let types = interp.load_module("types")?;
    let dca = interp.get_attr(&types, "DynamicClassAttribute")?;
    let mapping_proxy_type = interp.get_attr(&types, "MappingProxyType")?;
    let dca_class =
        class_rc(&dca).ok_or_else(|| PyError::runtime("enum: DynamicClassAttribute".into()))?;
    let property = module_class(module, "property")?;
    crate::builtin_modules::macros::link_class_bases(&property, vec![Rc::clone(&dca_class)]);
    property.borrow().bump_mutation_version();

    let simple_enum_decorator = module_class(module, "_simple_enum_convert")?;
    update_state(|s| {
        *s = EnumState {
            module: Some(Rc::clone(module)),
            enum_type: module_class(module, "EnumType").ok(),
            enum_dict: module_class(module, "_EnumDict").ok(),
            proto_member: module_class(module, "_proto_member").ok(),
            property: Some(Rc::clone(&property)),
            dynamic_class_attribute: Some(dca_class),
            auto: module_class(module, "auto").ok(),
            member: module_class(module, "member").ok(),
            nonmember: module_class(module, "nonmember").ok(),
            simple_enum_decorator: Some(Rc::clone(&simple_enum_decorator)),
            ..EnumState::default()
        };
    });

    // `_not_given = _not_given()` / `_auto_null = _auto_null()`.
    for sentinel in ["_not_given", "_auto_null"] {
        let class = module_class(module, sentinel)?;
        let instance = call(interp, Value::py_class(class), &[])?;
        module
            .borrow_mut()
            .insert_attr(sentinel.to_string(), instance.clone());
        update_state(|s| match sentinel {
            "_not_given" => s.not_given = Some(instance),
            _ => s.auto_null = Some(instance),
        });
    }

    // Functions CPython binds as methods are published under their own names.
    for (name, registry) in [
        (
            "pickle_by_global_name",
            "enum._module.pickle_by_global_name",
        ),
        ("pickle_by_enum_name", "enum._module.pickle_by_enum_name"),
        ("_dataclass_repr", "enum._module._dataclass_repr"),
        ("global_enum_repr", "enum._module.global_enum_repr"),
        ("global_flag_repr", "enum._module.global_flag_repr"),
        ("global_str", "enum._module.global_str"),
    ] {
        module
            .borrow_mut()
            .insert_attr(name.to_string(), named_function(registry, name));
    }
    let by_global_name = module
        .borrow()
        .get_attr_value("pickle_by_global_name")
        .unwrap_or_else(Value::none);
    module
        .borrow_mut()
        .insert_attr("_reduce_ex_by_global_name".to_string(), by_global_name);

    let enum_type_rc = enum_type_class()?;
    {
        let mut class = enum_type_rc.borrow_mut();
        for name in ENUM_TYPE_ORDER {
            if let Some(value) = class.attrs.shift_remove(*name) {
                class.attrs.insert((*name).to_string(), value);
            }
        }
        class.bump_mutation_version();
    }
    module
        .borrow_mut()
        .insert_attr("EnumMeta".to_string(), Value::py_class(enum_type_rc));

    // class Enum(metaclass=EnumType)
    let enum_ = create_enum(
        interp,
        "Enum",
        Vec::new(),
        ENUM_DOC,
        vec![
            BodyItem::Class("__signature__", "enum.Enum.__signature__"),
            BodyItem::Method("__new__", ENUM_NEW_FN),
            BodyItem::Method("__init__", ENUM_INIT_FN),
            BodyItem::Static("_generate_next_value_", "enum.Enum._generate_next_value_"),
            BodyItem::Class("_missing_", "enum.Enum._missing_"),
            BodyItem::Method("__repr__", "enum.Enum.__repr__"),
            BodyItem::Method("__str__", "enum.Enum.__str__"),
            BodyItem::Method("__dir__", "enum.Enum.__dir__"),
            BodyItem::Method("__format__", "enum.Enum.__format__"),
            BodyItem::Method("__hash__", "enum.Enum.__hash__"),
            BodyItem::Method("__reduce_ex__", "enum.Enum.__reduce_ex__"),
            BodyItem::Method("__deepcopy__", "enum.Enum.__deepcopy__"),
            BodyItem::Method("__copy__", "enum.Enum.__copy__"),
            BodyItem::Property("name", ENUM_NAME_FGET, ENUM_NAME_DOC),
            BodyItem::Property("value", ENUM_VALUE_FGET, ENUM_VALUE_DOC),
        ],
        Value::none(),
    )?;
    update_state(|s| s.enum_ = class_rc(&enum_));

    // class ReprEnum(Enum)
    let repr_enum = create_enum(
        interp,
        "ReprEnum",
        vec![enum_.clone()],
        REPR_ENUM_DOC,
        Vec::new(),
        Value::none(),
    )?;
    update_state(|s| s.repr_enum = class_rc(&repr_enum));

    // class IntEnum(int, ReprEnum)
    let int_enum = create_enum(
        interp,
        "IntEnum",
        vec![builtin_type("int"), repr_enum.clone()],
        INT_ENUM_DOC,
        Vec::new(),
        Value::none(),
    )?;

    // class StrEnum(str, ReprEnum)
    let str_enum = create_enum(
        interp,
        "StrEnum",
        vec![builtin_type("str"), repr_enum.clone()],
        STR_ENUM_DOC,
        vec![
            BodyItem::Method("__new__", "enum.StrEnum.__new__"),
            BodyItem::Static(
                "_generate_next_value_",
                "enum.StrEnum._generate_next_value_",
            ),
        ],
        Value::none(),
    )?;

    // class FlagBoundary(StrEnum)
    let flag_boundary = create_enum(
        interp,
        "FlagBoundary",
        vec![str_enum.clone()],
        FLAG_BOUNDARY_DOC,
        vec![
            BodyItem::Auto("STRICT"),
            BodyItem::Auto("CONFORM"),
            BodyItem::Auto("EJECT"),
            BodyItem::Auto("KEEP"),
        ],
        Value::none(),
    )?;
    let boundaries = members_of(interp, &flag_boundary)?;
    let [strict, conform, eject, keep] = <[Value; 4]>::try_from(boundaries)
        .map_err(|_| PyError::runtime("enum: FlagBoundary needs four members".into()))?;
    update_state(|s| {
        s.strict = Some(strict.clone());
        s.conform = Some(conform.clone());
        s.eject = Some(eject.clone());
        s.keep = Some(keep.clone());
    });

    // class Flag(Enum, boundary=STRICT)
    let flag = create_enum(
        interp,
        "Flag",
        vec![enum_.clone()],
        FLAG_DOC,
        vec![
            BodyItem::Plain("_numeric_repr_", Value::builtin_function("repr")),
            BodyItem::Static("_generate_next_value_", "enum.Flag._generate_next_value_"),
            BodyItem::Class("_iter_member_by_value_", "enum.Flag._iter_member_by_value_"),
            BodyItem::Alias("_iter_member_", "_iter_member_by_value_"),
            BodyItem::Class("_iter_member_by_def_", "enum.Flag._iter_member_by_def_"),
            BodyItem::Class("_missing_", "enum.Flag._missing_"),
            BodyItem::Method("__contains__", "enum.Flag.__contains__"),
            BodyItem::Method("__iter__", "enum.Flag.__iter__"),
            BodyItem::Method("__len__", "enum.Flag.__len__"),
            BodyItem::Method("__repr__", "enum.Flag.__repr__"),
            BodyItem::Method("__str__", "enum.Flag.__str__"),
            BodyItem::Method("__bool__", "enum.Flag.__bool__"),
            BodyItem::Method("_get_value", "enum.Flag._get_value"),
            BodyItem::Method("__or__", "enum.Flag.__or__"),
            BodyItem::Method("__and__", "enum.Flag.__and__"),
            BodyItem::Method("__xor__", "enum.Flag.__xor__"),
            BodyItem::Method("__invert__", "enum.Flag.__invert__"),
            BodyItem::Alias("__rand__", "__and__"),
            BodyItem::Alias("__ror__", "__or__"),
            BodyItem::Alias("__rxor__", "__xor__"),
        ],
        strict.clone(),
    )?;
    update_state(|s| s.flag = class_rc(&flag));

    // class IntFlag(int, ReprEnum, Flag, boundary=KEEP)
    let int_flag = create_enum(
        interp,
        "IntFlag",
        vec![builtin_type("int"), repr_enum.clone(), flag.clone()],
        INT_FLAG_DOC,
        Vec::new(),
        keep.clone(),
    )?;

    // @_simple_enum(StrEnum) class EnumCheck
    let check_body = Value::dict(PyDict::default());
    for (key, value) in [
        ("__module__", "enum"),
        ("__qualname__", "EnumCheck"),
        ("__doc__", ENUM_CHECK_DOC),
        ("CONTINUOUS", "no skipped integer values"),
        (
            "NAMED_FLAGS",
            "multi-flag aliases may not contain unnamed flags",
        ),
        ("UNIQUE", "one name per value"),
    ] {
        interp.dict_set_value(&check_body, Value::string(key), Value::string(value))?;
    }
    let check_class = call(
        interp,
        builtin_type("type"),
        &[
            Value::string("EnumCheck"),
            Value::tuple(vec![object_class()]),
            check_body,
        ],
    )?;
    let enum_check = simple_enum_convert(
        interp,
        &str_enum,
        &Value::none(),
        &Value::none(),
        &check_class,
    )?;
    let checks = members_of(interp, &enum_check)?;
    let [continuous, named_flags, unique_check] = <[Value; 3]>::try_from(checks)
        .map_err(|_| PyError::runtime("enum: EnumCheck needs three members".into()))?;
    update_state(|s| {
        s.continuous = Some(continuous.clone());
        s.named_flags = Some(named_flags.clone());
        s.unique = Some(unique_check.clone());
    });

    let sys = interp.load_module("sys")?;
    let builtins = interp.load_module("builtins")?;
    let operator = interp.load_module("operator")?;
    let or_ = interp.get_attr(&operator, "or_")?;
    let functools = interp.load_module("functools")?;
    let reduce = interp.get_attr(&functools, "reduce")?;

    let mut module = module.borrow_mut();
    // Drop the native helpers (`Enum.__repr__`, `Flag._missing_`, ...) the
    // registration macro publishes under dotted names, and the hidden
    // `_simple_enum` decorator class; they stay reachable through the
    // builtin registry.
    let helpers: Vec<String> = module
        .attrs
        .keys()
        .filter(|name| name.contains('.') || name.as_str() == "_simple_enum_convert")
        .cloned()
        .collect();
    for name in helpers {
        module.attrs.shift_remove(&name);
    }
    for (name, value) in [
        ("__doc__", Value::none()),
        ("sys", sys),
        ("bltns", builtins),
        ("MappingProxyType", mapping_proxy_type),
        ("DynamicClassAttribute", dca),
        ("_or_", or_),
        ("reduce", reduce),
        (
            "__all__",
            Value::list(DUNDER_ALL.iter().map(|name| Value::string(*name)).collect()),
        ),
        ("Enum", enum_),
        ("Flag", flag),
        ("EJECT", eject),
        (
            "_stdlib_enums",
            Value::tuple(vec![int_enum.clone(), str_enum.clone(), int_flag.clone()]),
        ),
        ("ReprEnum", repr_enum),
        ("IntEnum", int_enum),
        ("StrEnum", str_enum),
        ("FlagBoundary", flag_boundary),
        ("STRICT", strict),
        ("CONFORM", conform),
        ("KEEP", keep),
        ("IntFlag", int_flag),
        ("EnumCheck", enum_check),
        ("CONTINUOUS", continuous),
        ("NAMED_FLAGS", named_flags),
        ("UNIQUE", unique_check),
    ] {
        module.attrs.insert(name.to_string(), value);
    }
    for name in MODULE_ORDER {
        if let Some(value) = module.attrs.shift_remove(*name) {
            module.attrs.insert((*name).to_string(), value);
        }
    }
    Ok(())
}
