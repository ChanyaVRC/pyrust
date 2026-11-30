// Cache-state tests for the user-class operator dunder inline cache (#3572).
// Python-visible behaviour is pinned by the parity fixture
// `tests/cases/dunder/test_user_dunder_inline_cache_3572.py`; these tests pin
// which sites fill, which deopt, and that a class mutation refreshes a hit.

#[cfg(test)]
mod user_dunder_cache_tests {
    use super::{Value, ValueKind};
    use crate::bytecode::{FnCode, UserDunderCacheEntry, UserDunderOperand};
    use crate::interpreter::Interpreter;

    fn run(source: &str) -> Interpreter {
        let mut interpreter = Interpreter::default();
        let tokens = crate::lexer::Lexer::new(source).unwrap().into_tokens();
        let program = crate::parser::Parser::new(tokens).parse_program().unwrap();
        interpreter.exec_program(&program, false).unwrap();
        interpreter
    }

    fn global(interpreter: &Interpreter, name: &str) -> Value {
        interpreter
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("global {name} must be bound"))
    }

    /// Describe the user-dunder cache entry of every `BinOp` / `GetItem` site
    /// of the module-level function `name`, in instruction order.
    fn site_states(interpreter: &Interpreter, name: &str) -> Vec<&'static str> {
        let function = global(interpreter, name);
        let ValueKind::UserFunction(function) = function.kind() else {
            panic!("{name} must be a Python function");
        };
        let code = function
            .precompiled_code
            .as_deref()
            .and_then(|code| code.downcast_ref::<FnCode>())
            .expect("a Python function carries its bytecode");
        let cache = code.user_dunder_cache.borrow();
        code.insns
            .iter()
            .enumerate()
            .filter(|(_, insn)| crate::bytecode::is_user_dunder_cache_site(insn))
            .map(|(pc, _)| match cache.get(pc) {
                None => "unallocated",
                Some(UserDunderCacheEntry::Empty) => "empty",
                Some(UserDunderCacheEntry::Megamorphic) => "megamorphic",
                Some(UserDunderCacheEntry::Hit(hit)) => match hit.operand {
                    UserDunderOperand::Subscript => "hit:subscript",
                    UserDunderOperand::NonInstance => "hit:non-instance",
                    UserDunderOperand::Instance(_) => "hit:instance",
                },
            })
            .collect()
    }

    const VEC: &str = "\
class V:
    def __init__(self, x):
        self.x = x
    def __add__(self, o):
        return V(self.x + (o.x if isinstance(o, V) else o))
    def __lt__(self, o):
        return self.x < o.x
    def __getitem__(self, k):
        return self.x + k
";

    #[test]
    fn monomorphic_sites_cache_the_forward_dunder() {
        let source = format!(
            "{VEC}\
def ops(a, b, n):
    return (a + b).x, (a + n).x, a < b, a[n]
for _ in range(5):
    result = ops(V(1), V(2), 3)
"
        );
        let interpreter = run(&source);
        assert_eq!(
            site_states(&interpreter, "ops"),
            [
                "hit:instance",
                "hit:non-instance",
                "hit:instance",
                "hit:subscript"
            ]
        );
        assert_eq!(
            global(&interpreter, "result"),
            Value::tuple(vec![
                Value::int(3),
                Value::int(4),
                Value::bool_(true),
                Value::int(4),
            ])
        );
    }

    #[test]
    fn primitive_only_sites_never_allocate_the_cache() {
        let interpreter = run("\
def ops(a, b, xs):
    return a + b, a < b, xs[a]
for _ in range(5):
    ops(1, 2, [1, 2, 3])
    ops(1.5, 2.5, {1.5: 0})
    ops('a', 'b', {'a': 0})
");
        assert_eq!(
            site_states(&interpreter, "ops"),
            ["unallocated", "unallocated", "unallocated"]
        );
    }

    #[test]
    fn reflected_subclass_priority_is_never_cached() {
        let source = format!(
            "{VEC}\
class Sub(V):
    def __radd__(self, o):
        return 'sub-radd'
def add(a, b):
    return a + b
result = [add(V(1), Sub(2)) for _ in range(5)]
"
        );
        let interpreter = run(&source);
        assert_eq!(site_states(&interpreter, "add"), ["megamorphic"]);
        assert_eq!(
            global(&interpreter, "result"),
            Value::list(vec![Value::string("sub-radd"); 5])
        );
    }

    #[test]
    fn a_second_receiver_class_deopts_the_site() {
        let source = format!(
            "{VEC}\
class W(V):
    pass
def add(a, b):
    return a + b
for _ in range(3):
    add(V(1), 2)
    add(W(1), 2)
"
        );
        let interpreter = run(&source);
        assert_eq!(site_states(&interpreter, "add"), ["megamorphic"]);
    }

    #[test]
    fn uncacheable_resolutions_deopt_the_site() {
        let interpreter = run("\
class I(int):
    def __add__(self, o):
        return 'int-sub'
class NoNe:
    def __eq__(self, o):
        return True
class Static:
    __add__ = staticmethod(lambda o: o)
def backed(a, n):
    return a + n
def derived_ne(a):
    return a != a
def static(a, n):
    return a + n
for _ in range(3):
    backed(I(1), 1)
    derived_ne(NoNe())
    static(Static(), 1)
");
        assert_eq!(site_states(&interpreter, "backed"), ["megamorphic"]);
        assert_eq!(site_states(&interpreter, "derived_ne"), ["megamorphic"]);
        assert_eq!(site_states(&interpreter, "static"), ["megamorphic"]);
    }

    #[test]
    fn a_class_mutation_refreshes_the_cached_dunder() {
        let source = format!(
            "{VEC}\
def add(a, b):
    return a + b
before = [add(V(1), 2).x for _ in range(3)]
V.__add__ = lambda self, o: 'patched'
after = [add(V(1), 2) for _ in range(3)]
"
        );
        let interpreter = run(&source);
        assert_eq!(site_states(&interpreter, "add"), ["hit:non-instance"]);
        assert_eq!(
            global(&interpreter, "before"),
            Value::list(vec![Value::int(3); 3])
        );
        assert_eq!(
            global(&interpreter, "after"),
            Value::list(vec![Value::string("patched"); 3])
        );
    }

    #[test]
    fn a_not_implemented_hit_resumes_at_the_reflected_dunder() {
        let interpreter = run("\
calls = []
class A:
    def __add__(self, o):
        calls.append('A.add')
        return NotImplemented
class B:
    def __radd__(self, o):
        calls.append('B.radd')
        return 'B.radd'
def add(a, b):
    return a + b
result = [add(A(), B()) for _ in range(3)]
");
        assert_eq!(site_states(&interpreter, "add"), ["hit:instance"]);
        assert_eq!(
            global(&interpreter, "result"),
            Value::list(vec![Value::string("B.radd"); 3])
        );
        let expected: Vec<Value> = (0..3)
            .flat_map(|_| [Value::string("A.add"), Value::string("B.radd")])
            .collect();
        assert_eq!(global(&interpreter, "calls"), Value::list(expected));
    }
}
