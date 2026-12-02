// Tests for running a `for` loop's plain Python `__next__` on the call
// trampoline (#3682). Python-visible behaviour is pinned by the parity
// fixture `tests/cases/language/test_for_iter_user_next_trampoline_3682.py`;
// these tests pin the frame flag layout, which `__next__` values are
// trampolined, and that every exit leaves the trampoline state clean.

#[cfg(test)]
mod for_iter_next_tests {
    use super::{
        PARKED_ITER_SLOTS, TRAMP_DST_BINARY_DUNDER, TRAMP_DST_CONSTRUCTOR, TRAMP_DST_FOR_ITER_NEXT,
        TRAMP_DST_SPECIAL_RETURN, Value,
    };
    use crate::interpreter::Interpreter;
    use crate::interpreter::iteration::{IterNextCacheEntry, loop_iterator_plain_next};

    fn global(interpreter: &Interpreter, name: &str) -> Value {
        interpreter
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("global {name} must be bound"))
    }

    fn assert_trampoline_idle(interpreter: &Interpreter) {
        assert!(interpreter.tramp_stack.is_empty());
        assert!(interpreter.tramp_arena.is_empty());
        assert!(interpreter.gen_drive_stack.is_empty());
        assert!(PARKED_ITER_SLOTS.with_borrow(|stack| stack.is_empty()));
    }

    #[test]
    fn for_iter_next_flag_is_a_distinct_special_return_bit() {
        assert_eq!(TRAMP_DST_FOR_ITER_NEXT & TRAMP_DST_CONSTRUCTOR, 0);
        assert_eq!(TRAMP_DST_FOR_ITER_NEXT & TRAMP_DST_BINARY_DUNDER, 0);
        assert_ne!(TRAMP_DST_SPECIAL_RETURN & TRAMP_DST_FOR_ITER_NEXT, 0);
        // Register indices stay far below every flag bit.
        assert!(u32::from(u16::MAX) < TRAMP_DST_FOR_ITER_NEXT);
    }

    #[test]
    fn only_a_plain_python_next_is_trampolined() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
class Plain:
    def __iter__(self):
        return self
    def __next__(self):
        raise StopIteration

class Static:
    def __iter__(self):
        return self
    @staticmethod
    def __next__():
        raise StopIteration

class Klass:
    def __iter__(self):
        return self
    @classmethod
    def __next__(cls):
        raise StopIteration

class Builtin:
    def __iter__(self):
        return self
    __next__ = len

plain, static, klass, builtin = Plain(), Static(), Klass(), Builtin()
list_iter = iter([1])
"#,
                None,
                None,
            )
            .unwrap();
        let mut cache: Option<Box<IterNextCacheEntry>> = None;
        let plain = global(&interpreter, "plain");
        let first = loop_iterator_plain_next(&plain, &mut cache).expect("plain __next__");
        assert!(cache.is_some(), "the miss fills the loop slot's cache");
        let again = loop_iterator_plain_next(&plain, &mut cache).expect("cache hit");
        assert!(std::rc::Rc::ptr_eq(&first, &again));
        for name in ["static", "klass", "builtin", "list_iter"] {
            let mut cache = None;
            assert!(
                loop_iterator_plain_next(&global(&interpreter, name), &mut cache).is_none(),
                "{name}.__next__ must keep the generic dispatch"
            );
        }
    }

    #[test]
    fn a_class_mutation_refreshes_the_cached_next() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
class It:
    def __iter__(self):
        return self
    def __next__(self):
        raise StopIteration

def other(self):
    raise StopIteration

it = It()
"#,
                None,
                None,
            )
            .unwrap();
        let it = global(&interpreter, "it");
        let mut cache = None;
        let before = loop_iterator_plain_next(&it, &mut cache).unwrap();
        interpreter
            .exec_source("It.__next__ = other\n", None, None)
            .unwrap();
        let after = loop_iterator_plain_next(&it, &mut cache).unwrap();
        assert!(!std::rc::Rc::ptr_eq(&before, &after));
        assert_eq!(after.name.as_ref(), "other");
        interpreter
            .exec_source("del It.__next__\n", None, None)
            .unwrap();
        assert!(loop_iterator_plain_next(&it, &mut cache).is_none());
    }

    #[test]
    fn every_loop_exit_leaves_the_trampoline_idle() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
class It:
    def __init__(self, n):
        self.i = 0
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        return self.i

def stop():
    raise StopIteration

class HelperStop(It):
    def __next__(self):
        if self.i >= self.n:
            stop()
        self.i += 1
        return self.i

class Looping(It):
    def __next__(self):
        t = 0
        for v in It(3):
            t += v
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        return t

class Boom(It):
    def __next__(self):
        if self.i >= self.n:
            return 1 / 0
        self.i += 1
        return self.i

def total(it):
    s = 0
    for v in it:
        s += v
    return s

assert total(It(4)) == 10
assert total(HelperStop(4)) == 10
assert total(Looping(2)) == 12
assert [v for v in HelperStop(3)] == [1, 2, 3]

def caught():
    try:
        return total(Boom(2))
    except ZeroDivisionError:
        return "caught"

assert caught() == "caught"

def in_try():
    out = []
    try:
        for v in Boom(2):
            out.append(v)
    except ZeroDivisionError:
        out.append("caught")
    return out

assert in_try() == [1, 2, "caught"]
"#,
                None,
                None,
            )
            .expect("user-iterator loops must run");
        assert_trampoline_idle(&interpreter);
        // An uncaught error from a trampolined `__next__` unwinds cleanly too.
        assert!(
            interpreter
                .exec_source("total(Boom(1))\n", None, None)
                .is_err()
        );
        assert_trampoline_idle(&interpreter);
        // Exhaustion drops the swallowed `StopIteration`'s traceback frames.
        interpreter
            .exec_source("total(HelperStop(2))\n", None, None)
            .unwrap();
        assert!(
            pyrust_core::take_captured_error_frames().is_none_or(|frames| frames.is_empty()),
            "a swallowed StopIteration must not leave captured frames behind"
        );
    }
}
