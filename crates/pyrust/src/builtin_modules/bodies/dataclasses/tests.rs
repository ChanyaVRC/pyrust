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
    assert!(!bodies.join(["dataclasses", "_py.py"].concat()).exists());
    let registry = std::fs::read_to_string(bodies.join("../mod.rs")).expect("mod.rs");
    assert!(!registry.contains(&["dataclasses", " @inject"].concat()));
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
