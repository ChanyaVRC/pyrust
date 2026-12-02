//! Rust unit tests of the native `dataclasses` port: its text helpers, plus
//! interpreter-level checks the CPython parity fixtures
//! (`tests/cases/stdlib/test_dataclasses*.py`) cannot pin by themselves (the
//! hidden helper names, the repr guard after a failing `__repr__`, generated
//! methods reached through `super()`, re-imported module generations).

use crate::interpreter::Interpreter;

use super::process::module_identifier;

fn run(interp: &mut Interpreter, src: &str) {
    if let Err(err) = interp.exec_source(src, None, None) {
        panic!("dataclasses unit test failed: {err:?}\n{src}");
    }
}

fn truthy(interp: &mut Interpreter, name: &str) -> bool {
    match interp.lookup_name(name).unwrap() {
        Some(value) => value.truthy_raw(),
        None => panic!("{name} is not defined"),
    }
}

#[test]
fn module_identifier_matches_cpython_regex() {
    // _MODULE_IDENTIFIER_RE = re.compile(r'^(?:\s*(\w+)\s*\.)?\s*(\w+)')
    assert_eq!(module_identifier("ClassVar"), Some((None, "ClassVar")));
    assert_eq!(module_identifier("ClassVar[int]"), Some((None, "ClassVar")));
    assert_eq!(
        module_identifier("typing.ClassVar[int]"),
        Some((Some("typing"), "ClassVar"))
    );
    assert_eq!(
        module_identifier("  dataclasses . InitVar [ int ]"),
        Some((Some("dataclasses"), "InitVar"))
    );
    // `\s*(\w+)` after the dot fails: the optional group backtracks.
    assert_eq!(module_identifier("typing.[x]"), Some((None, "typing")));
    assert_eq!(module_identifier("typing."), Some((None, "typing")));
    assert_eq!(module_identifier("[int]"), None);
    assert_eq!(module_identifier(""), None);
    assert_eq!(module_identifier("ÄÖ.ü"), Some((Some("ÄÖ"), "ü")));
}

#[test]
fn typing_prefixes_are_stripped_per_token() {
    assert_eq!(
        super::process::strip_typing_prefixes_for_tests("typing.Dict[str, typing.List[int]]"),
        "Dict[str, List[int]]"
    );
    assert_eq!(
        super::process::strip_typing_prefixes_for_tests("typing.Optional[mod.typing.X]"),
        "Optional[mod.typing.X]"
    );
    assert_eq!(
        super::process::strip_typing_prefixes_for_tests("typing.Callable[[], NoneType]"),
        "Callable[[], NoneType]"
    );
}

#[test]
fn no_python_source_is_injected() {
    // The needles are assembled here so this file never matches itself.
    let needles = [
        ["include", "_str!"].concat(),
        ["exec", "_source("].concat(),
        ["inject_python", "_members"].concat(),
        ["dataclasses", "_py"].concat(),
    ];
    let bodies =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/builtin_modules/bodies");
    let mut files = vec![bodies.join("dataclasses.rs")];
    for entry in std::fs::read_dir(bodies.join("dataclasses")).expect("dataclasses/ exists") {
        let path = entry.expect("dir entry").path();
        if path.file_name().and_then(|name| name.to_str()) != Some("tests.rs") {
            files.push(path);
        }
    }
    for file in &files {
        let source = std::fs::read_to_string(file).expect("readable source");
        for needle in &needles {
            assert!(
                !source.contains(needle.as_str()),
                "{file:?} contains {needle}"
            );
        }
    }
    assert!(!bodies.join(["dataclasses", "_py", ".py"].concat()).exists());
    let registry = std::fs::read_to_string(bodies.join("../mod.rs")).expect("mod.rs");
    assert!(!registry.contains(&["dataclasses", " @", "inject"].concat()));
}

#[test]
fn registry_only_names_are_hidden_from_the_module() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "import dataclasses\n\
         names = set(vars(dataclasses))\n\
         hidden = not any('.' in n for n in names) and \
         '_DataclassDecorator' not in names and '_DataclassSignature' not in names\n\
         public = all(hasattr(dataclasses, n) for n in dataclasses.__all__)\n",
    );
    assert!(truthy(&mut interp, "hidden"));
    assert!(truthy(&mut interp, "public"));
}

#[test]
fn repr_guard_is_released_when_repr_raises() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from dataclasses import dataclass\n\
         @dataclass\n\
         class R:\n    v: object\n\
         class Boom:\n    def __repr__(self):\n        raise ValueError('boom')\n\
         r = R(Boom())\n\
         try:\n    repr(r)\n    raised = False\n\
         except ValueError:\n    raised = True\n\
         r.v = 1\n\
         ok = raised and repr(r) == 'R(v=1)'\n",
    );
    assert!(truthy(&mut interp, "ok"));
}

#[test]
fn super_calls_reach_the_generated_method_of_the_base() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from dataclasses import dataclass\n\
         @dataclass\n\
         class A:\n    x: int\n\
         @dataclass(init=False, repr=False)\n\
         class B(A):\n    y: int = 0\n\
         \x20   def __init__(self, x):\n        super().__init__(x)\n        self.y = x * 2\n\
         \x20   def __repr__(self):\n        return 'B:' + super().__repr__()\n\
         b = B(3)\n\
         ok = (b.x, b.y) == (3, 6) and repr(b) == 'B:B(x=3)' and b == B(3)\n",
    );
    assert!(truthy(&mut interp, "ok"));
}

#[test]
fn reimported_module_builds_working_dataclasses() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "import sys\n\
         import dataclasses as first\n\
         @first.dataclass\n\
         class Old:\n    a: int = 1\n\
         del sys.modules['dataclasses']\n\
         import dataclasses as second\n\
         @second.dataclass(frozen=True)\n\
         class New:\n    b: int = 2\n\
         ok = (first is not second and repr(New()) == 'New(b=2)' and hash(New()) == hash((2,))\n\
         \x20     and [f.name for f in second.fields(New)] == ['b'] and second.MISSING is not first.MISSING)\n",
    );
    assert!(truthy(&mut interp, "ok"));
}

#[test]
fn generated_init_constructs_through_a_plain_class_plan() {
    use super::methods::{FieldStore, generated_init_spec, init_writes, plan_init};
    use crate::value::ValueKind;

    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from dataclasses import dataclass, InitVar\n\
         @dataclass\n\
         class Plain:\n    x: int\n    y: int = 0\n    z: InitVar[int] = 1\n    def __post_init__(self, z):\n        pass\n\
         @dataclass(slots=True)\n\
         class Slotted:\n    x: int\n\
         @dataclass(frozen=True)\n\
         class Frozen:\n    x: int\n\
         @dataclass\n\
         class Hooked:\n    x: int\n    def __setattr__(self, name, value):\n        object.__setattr__(self, name, value)\n",
    );
    for name in ["Plain", "Slotted", "Frozen", "Hooked"] {
        let value = interp.lookup_name(name).unwrap().expect("class is defined");
        let ValueKind::PyClass(class) = value.kind() else {
            panic!("{name} is not a class");
        };
        let class = std::rc::Rc::clone(class);
        let init = class.borrow().attrs.get("__init__").cloned().unwrap();
        let function = init
            .as_function_rc()
            .expect("generated __init__ is a function");
        assert!(
            plan_init(function).is_some(),
            "{name}.__init__ is not planned"
        );
        let plan = interp
            .resolve_plain_class_plan(&class)
            .unwrap_or_else(|| panic!("{name} has no construction plan"));
        assert!(!plan.is_allocation_only(), "{name} lost its __init__");

        let spec = generated_init_spec(&init).expect("generated __init__ has a spec");
        let instance = crate::value::Value::py_instance(std::rc::Rc::new(std::cell::RefCell::new(
            crate::value::PyInstance {
                class: std::rc::Rc::clone(&class),
                attrs: crate::value::InstanceAttrs::new(),
            },
        )));
        let writes = init_writes(&instance, &class, &spec, spec.init.as_ref().unwrap())
            .expect("an unsaturated class has a write plan");
        // Only `Plain` defines `__post_init__`; it is a plain class method.
        assert_eq!(writes.post_init.is_some(), name == "Plain", "{name}");
        match name {
            "Plain" => assert_eq!(
                writes.stores,
                [FieldStore::Dict, FieldStore::Dict, FieldStore::Generic]
            ),
            "Slotted" => assert!(matches!(writes.stores[..], [FieldStore::Slot(_)])),
            // `object.__setattr__` bypasses the frozen `__setattr__`.
            "Frozen" => assert_eq!(writes.stores, [FieldStore::Dict]),
            // `self.x = ...` must reach the user `__setattr__`.
            _ => assert_eq!(writes.stores, [FieldStore::Generic]),
        }
    }
}

#[test]
fn generated_init_binds_keyword_constructions_by_name() {
    use super::methods::{bind_init_keywords, generated_init_spec};
    use crate::value::Value;

    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from dataclasses import dataclass, field\n\
         @dataclass\n\
         class D:\n    x: int\n    y: int = 2\n    k: int = field(kw_only=True)\n",
    );
    let class = interp.lookup_name("D").unwrap().expect("class is defined");
    let init = interp.get_attr(&class, "__init__").unwrap();
    let spec = generated_init_spec(&init).expect("generated __init__ has a spec");
    let init = spec.init.as_ref().unwrap();
    let names =
        |names: &[&str]| -> Vec<Value> { names.iter().map(|n| Value::string(*n)).collect() };
    let ints = |values: &[i64]| -> Vec<Value> { values.iter().map(|v| Value::int(*v)).collect() };
    let bound = |pos: &[i64], kw: &[&str], vals: &[i64]| {
        bind_init_keywords(init, &ints(pos), &names(kw), &ints(vals)).map(|slots| {
            slots
                .iter()
                .map(|slot| slot.as_ref().and_then(Value::as_int))
                .collect::<Vec<_>>()
        })
    };

    // Slots: self, x, y, then the keyword-only k.
    assert_eq!(
        bound(&[], &["k", "x"], &[3, 1]),
        Some(vec![None, Some(1), None, Some(3)])
    );
    assert_eq!(
        bound(&[1], &["y", "k"], &[5, 6]),
        Some(vec![None, Some(1), Some(5), Some(6)])
    );
    // Every diagnostic is left to the binder.
    assert_eq!(bound(&[], &["x"], &[1]), None, "missing keyword-only k");
    assert_eq!(bound(&[], &["k"], &[1]), None, "missing positional x");
    assert_eq!(bound(&[1], &["x", "k"], &[1, 2]), None, "duplicate x");
    assert_eq!(bound(&[], &["x", "k", "z"], &[1, 2, 3]), None, "unknown z");
    assert_eq!(
        bound(&[], &["self", "x", "k"], &[0, 1, 2]),
        None,
        "self by keyword"
    );
    assert_eq!(
        bound(&[1, 2, 3], &["k"], &[4]),
        None,
        "too many positionals"
    );
}
