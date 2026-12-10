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
                Some(UserDunderCacheEntry::NativeHit(hit)) => match hit.operand {
                    UserDunderOperand::Subscript => "hit:native-subscript",
                    UserDunderOperand::NonInstance => "hit:native-non-instance",
                    UserDunderOperand::Instance(_) => "hit:native-instance",
                },
                Some(UserDunderCacheEntry::DefaultDictGetItem(_)) => "hit:defaultdict-getitem",
                Some(UserDunderCacheEntry::DefaultDictSetItem(_)) => "hit:defaultdict-setitem",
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

    #[test]
    fn defaultdict_getitem_and_setitem_sites_cache_canonical_hits() {
        let interpreter = run("\
from collections import defaultdict
def work_list(dd, n):
    for i in range(n):
        dd[i & 3].append(i)
def work_int(dd, n):
    for i in range(n):
        dd[i & 3] += 1
dl = defaultdict(list)
di = defaultdict(int)
work_list(dl, 12)
work_int(di, 12)
res_list = sorted((k, list(v)) for k, v in dl.items())
res_int = sorted(di.items())
");
        let list_states = site_states(&interpreter, "work_list");
        assert!(
            list_states.contains(&"hit:defaultdict-getitem"),
            "expected defaultdict GetItem cache hit, got {list_states:?}"
        );
        let int_states = site_states(&interpreter, "work_int");
        assert!(
            int_states.contains(&"hit:defaultdict-getitem"),
            "expected defaultdict GetItem cache hit in work_int, got {int_states:?}"
        );
        assert!(
            int_states.contains(&"hit:defaultdict-setitem"),
            "expected defaultdict SetItem cache hit in work_int, got {int_states:?}"
        );
        assert_eq!(
            global(&interpreter, "res_int"),
            Value::list(vec![
                Value::tuple(vec![Value::int(0), Value::int(3)]),
                Value::tuple(vec![Value::int(1), Value::int(3)]),
                Value::tuple(vec![Value::int(2), Value::int(3)]),
                Value::tuple(vec![Value::int(3), Value::int(3)]),
            ])
        );
    }

    #[test]
    fn defaultdict_subclass_overrides_never_cache_fast_path_and_class_mutation_invalidates() {
        let interpreter = run("\
from collections import defaultdict
class OverMissing(defaultdict):
    def __missing__(self, k):
        self[k] = f'missing:{k}'
        return self[k]
class OverGetItem(defaultdict):
    def __getitem__(self, k):
        return f'get:{k}'
class PlainSub(defaultdict):
    pass
def read(d, k):
    return d[k]
def read_plain(d, k):
    return d[k]
m = OverMissing(list)
g = OverGetItem(list)
r_missing = [read(m, 'a'), read(m, 'a')]
r_get = [read(g, 'b'), read(g, 'b')]
p = PlainSub(int)
before = [read_plain(p, 'x'), read_plain(p, 'x')]
PlainSub.__missing__ = lambda self, k: 'patched:' + str(k)
after = read_plain(p, 'y')
");
        assert_eq!(site_states(&interpreter, "read"), ["megamorphic"]);
        assert_eq!(site_states(&interpreter, "read_plain"), ["megamorphic"]);
        assert_eq!(
            global(&interpreter, "r_missing"),
            Value::list(vec![Value::string("missing:a"), Value::string("missing:a")])
        );
        assert_eq!(
            global(&interpreter, "r_get"),
            Value::list(vec![Value::string("get:b"), Value::string("get:b")])
        );
        assert_eq!(
            global(&interpreter, "before"),
            Value::list(vec![Value::int(0), Value::int(0)])
        );
        assert_eq!(global(&interpreter, "after"), Value::string("patched:y"));
    }

    #[test]
    fn native_comparison_dunders_cache_and_preserve_ne_and_subtype_rules() {
        let interpreter = run("\
from dataclasses import dataclass
from datetime import date, datetime, timedelta

@dataclass(order=True)
class Point:
    x: int
    y: int

def dc_ops(a, b):
    return (a == b, a != b, a < b, a <= b, a > b, a >= b)

def dc_non_inst(a, n):
    return a == n

def dt_ops(d1, d2, td1, td2):
    return (d1 == d2, d1 != d2, d1 < d2, td1 < td2)

def date_vs_datetime(d, dt):
    return d == dt

p1, p2 = Point(1, 2), Point(1, 3)
for _ in range(4):
    dc_res = dc_ops(p1, p2)
    dc_non = dc_non_inst(p1, 42)
    dt_res = dt_ops(date(2024, 1, 1), date(2024, 1, 2), timedelta(days=1), timedelta(days=2))
    sub_res = date_vs_datetime(date(2024, 1, 1), datetime(2024, 1, 1))
");
        assert_eq!(
            site_states(&interpreter, "dc_ops"),
            [
                "hit:native-instance",
                "megamorphic", // dataclass inherits object.__ne__ -> delegates to negated __eq__
                "hit:native-instance",
                "hit:native-instance",
                "hit:native-instance",
                "hit:native-instance",
            ]
        );
        assert_eq!(
            site_states(&interpreter, "dc_non_inst"),
            ["hit:native-non-instance"]
        );
        assert_eq!(
            site_states(&interpreter, "dt_ops"),
            [
                "hit:native-instance",
                "hit:native-instance",
                "hit:native-instance",
                "hit:native-instance",
            ]
        );
        // `datetime` is a proper subclass of `date`, so `date == datetime`
        // must never cache `date.__eq__` ahead of `datetime.__eq__`.
        assert_eq!(
            site_states(&interpreter, "date_vs_datetime"),
            ["megamorphic"]
        );
        assert_eq!(
            global(&interpreter, "dc_res"),
            Value::tuple(vec![
                Value::bool_(false),
                Value::bool_(true),
                Value::bool_(true),
                Value::bool_(true),
                Value::bool_(false),
                Value::bool_(false),
            ])
        );
        assert_eq!(global(&interpreter, "dc_non"), Value::bool_(false));
        assert_eq!(
            global(&interpreter, "dt_res"),
            Value::tuple(vec![
                Value::bool_(false),
                Value::bool_(true),
                Value::bool_(true),
                Value::bool_(true),
            ])
        );
        assert_eq!(global(&interpreter, "sub_res"), Value::bool_(false));
    }

    #[test]
    fn native_comparison_cache_refreshes_on_class_mutation_and_deopts_on_delete() {
        let interpreter = run("\
from dataclasses import dataclass

@dataclass
class Box:
    v: int

def eq(a, b):
    return a == b

a, b = Box(1), Box(1)
before = [eq(a, b) for _ in range(3)]
Box.__eq__ = lambda self, other: 'patched'
after_patch = [eq(a, b) for _ in range(3)]
del Box.__eq__
after_del = [eq(a, b) for _ in range(3)]
same_after_del = eq(a, a)
");
        assert_eq!(site_states(&interpreter, "eq"), ["megamorphic"]);
        assert_eq!(
            global(&interpreter, "before"),
            Value::list(vec![Value::bool_(true); 3])
        );
        assert_eq!(
            global(&interpreter, "after_patch"),
            Value::list(vec![Value::string("patched"); 3])
        );
        assert_eq!(
            global(&interpreter, "after_del"),
            Value::list(vec![Value::bool_(false); 3])
        );
        assert_eq!(global(&interpreter, "same_after_del"), Value::bool_(true));

        let interpreter_patched = run("\
from dataclasses import dataclass

@dataclass
class Box:
    v: int

def eq(a, b):
    return a == b

a, b = Box(1), Box(1)
_ = [eq(a, b) for _ in range(3)]
Box.__eq__ = lambda self, other: 'patched'
res = [eq(a, b) for _ in range(3)]
");
        assert_eq!(site_states(&interpreter_patched, "eq"), ["hit:instance"]);
        assert_eq!(
            global(&interpreter_patched, "res"),
            Value::list(vec![Value::string("patched"); 3])
        );
    }

    #[test]
    fn native_comparison_cache_is_aba_safe_and_preserves_hooks() {
        let interpreter = run("\
import sys
from dataclasses import dataclass
from datetime import date

def cmp_eq(a, b):
    return a == b

results = []
for i in range(25):
    @dataclass
    class Temp:
        v: int
    results.append(cmp_eq(Temp(i), Temp(i)))
    results.append(cmp_eq(Temp(i), Temp(i + 1)))

def dt_eq(a, b):
    return a == b

d1, d2 = date(2024, 5, 1), date(2024, 5, 1)
_ = [dt_eq(d1, d2) for _ in range(3)]
events = []
def prof(frame, event, arg):
    if event in ('call', 'return') and frame.f_code.co_name == 'dt_eq':
        events.append(event)
sys.setprofile(prof)
try:
    hooked = dt_eq(d1, d2)
finally:
    sys.setprofile(None)
after_hook = dt_eq(d1, d2)
");
        assert_eq!(site_states(&interpreter, "cmp_eq"), ["megamorphic"]);
        assert_eq!(site_states(&interpreter, "dt_eq"), ["hit:native-instance"]);
        assert_eq!(global(&interpreter, "hooked"), Value::bool_(true));
        assert_eq!(global(&interpreter, "after_hook"), Value::bool_(true));
        assert_eq!(
            global(&interpreter, "events"),
            Value::list(vec![Value::string("call"), Value::string("return")])
        );
        let expected: Vec<Value> = (0..25)
            .flat_map(|_| [Value::bool_(true), Value::bool_(false)])
            .collect();
        assert_eq!(global(&interpreter, "results"), Value::list(expected));
    }
}
