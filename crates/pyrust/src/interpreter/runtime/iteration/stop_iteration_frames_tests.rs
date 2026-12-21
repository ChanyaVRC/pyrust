// Regression tests for #3719: clearing/restoring captured traceback frames
// whenever `call_next` / `try_call_next` / `collect_iterable` / consumer paths
// swallow `StopIteration` (or `__getitem__` terminators) as normal exhaustion.

#[cfg(test)]
mod stop_iteration_frames_tests {
    use crate::interpreter::Interpreter;
    use crate::value::Value;
    use pyrust_core::FrameInfo;

    fn global(interpreter: &Interpreter, name: &str) -> Value {
        interpreter
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("global {name} must be bound"))
    }

    #[test]
    fn captured_frames_stay_empty_across_repeated_builtin_consumers() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
import functools
import itertools

class MyStop(StopIteration):
    pass

def stop_helper():
    raise StopIteration

def sub_stop_helper():
    raise MyStop("done")

class CustomIter:
    def __init__(self, n, use_sub=False):
        self.i = 0
        self.n = n
        self.use_sub = use_sub
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            if self.use_sub:
                sub_stop_helper()
            stop_helper()
        v = self.i
        self.i += 1
        return v

class StrIter:
    def __init__(self, n):
        self.i = 0
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            stop_helper()
        v = str(self.i)
        self.i += 1
        return v

class SeqGetItem:
    def __init__(self, n):
        self.n = n
    def __getitem__(self, idx):
        if idx >= self.n:
            raise IndexError
        return idx

def yield_from_consumer(n):
    def gen():
        yield from CustomIter(n)
    return list(gen())
"#,
                None,
                None,
            )
            .expect("setup must run");

        let cases = [
            "for _ in range(1200): assert list(CustomIter(3)) == [0, 1, 2]",
            "for _ in range(1200): assert list(CustomIter(3, True)) == [0, 1, 2]",
            "for _ in range(1200): assert tuple(CustomIter(3)) == (0, 1, 2)",
            "for _ in range(1200): assert set(CustomIter(3)) == {0, 1, 2}",
            "for _ in range(1200): assert sum(CustomIter(3)) == 3",
            "for _ in range(1200): assert min(CustomIter(3)) == 0",
            "for _ in range(1200): assert max(CustomIter(3)) == 2",
            "for _ in range(1200): assert any(CustomIter(0)) is False",
            "for _ in range(1200): assert all(CustomIter(3)) is False",
            "for _ in range(1200): assert next(CustomIter(0), 'd') == 'd'",
            "for _ in range(1200): assert list(map(lambda x: x + 1, CustomIter(3))) == [1, 2, 3]",
            "for _ in range(1200): assert list(zip(CustomIter(3), CustomIter(3))) == [(0, 0), (1, 1), (2, 2)]",
            "for _ in range(1200): assert ''.join(StrIter(3)) == '012'",
            "for _ in range(1200): assert (99 in CustomIter(3)) is False",
            "for _ in range(1200): assert list(SeqGetItem(3)) == [0, 1, 2]",
            "for _ in range(1200): assert list(itertools.chain(CustomIter(2), CustomIter(2))) == [0, 1, 0, 1]",
            "for _ in range(1200): assert functools.reduce(lambda a, b: a + b, CustomIter(3)) == 3",
            "for _ in range(1200): a, b, c = CustomIter(3); assert (a, b, c) == (0, 1, 2)",
            "for _ in range(1200): assert yield_from_consumer(3) == [0, 1, 2]",
        ];

        for code in cases {
            pyrust_core::reset_captured_error_frames();
            interpreter
                .exec_source(code, None, None)
                .unwrap_or_else(|e| panic!("case failed ({code}): {e}"));
            assert_eq!(
                pyrust_core::captured_error_frames_len(),
                0,
                "swallowed StopIteration leaked captured traceback frames in: {code}"
            );
        }
    }

    #[test]
    fn swallowed_stop_iteration_preserves_outer_captured_frames() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
def stop_helper():
    raise StopIteration

class CustomIter:
    def __init__(self, n):
        self.i = 0
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            try:
                1 / 0
            except ZeroDivisionError:
                pass
            stop_helper()
        v = self.i
        self.i += 1
        return v

it_empty_1 = CustomIter(0)
it_empty_2 = CustomIter(0)
it_items = CustomIter(2)
"#,
                None,
                None,
            )
            .expect("setup must run");

        let outer_sentinel = FrameInfo {
            filename: std::sync::Arc::from("<outer>"),
            lineno: Some(42),
            first_lineno: 1,
            source_line: None,
            funcname: std::sync::Arc::from("outer_unwinding_frame"),
            globals: None,
            col_span: None,
            locals: None,
            frame: None,
        };

        // 1. try_call_next preserves outer frames on both normal yield and StopIteration.
        pyrust_core::reset_captured_error_frames();
        pyrust_core::record_traceback_frame(outer_sentinel.clone());
        let it_empty_1 = global(&interpreter, "it_empty_1");
        assert!(interpreter.try_call_next(&it_empty_1).unwrap().is_none());
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].funcname.as_ref(), "outer_unwinding_frame");

        // 2. call_next with default preserves outer frames.
        pyrust_core::record_traceback_frame(outer_sentinel.clone());
        let it_empty_2 = global(&interpreter, "it_empty_2");
        let fallback = interpreter
            .call_next(&it_empty_2, Some(Value::int(99)))
            .unwrap();
        assert_eq!(fallback.as_int(), Some(99));
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].funcname.as_ref(), "outer_unwinding_frame");

        // 3. collect_iterable preserves outer frames across yields + StopIteration.
        pyrust_core::record_traceback_frame(outer_sentinel);
        let it_items = global(&interpreter, "it_items");
        let collected = interpreter.collect_iterable(&it_items).unwrap();
        assert_eq!(collected.len(), 2);
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].funcname.as_ref(), "outer_unwinding_frame");
    }

    #[test]
    fn propagating_stop_iteration_and_other_errors_keep_frames() {
        let mut interpreter = Interpreter::default();
        interpreter
            .exec_source(
                r#"
def stop_helper():
    raise StopIteration

def boom_helper():
    raise ValueError("boom")

class EmptyIter:
    def __iter__(self):
        return self
    def __next__(self):
        stop_helper()

class BoomIter:
    def __iter__(self):
        return self
    def __next__(self):
        boom_helper()

empty_it = EmptyIter()
boom_it_1 = BoomIter()
boom_it_2 = BoomIter()
"#,
                None,
                None,
            )
            .expect("setup must run");

        // 1-arg call_next(it, None) propagates StopIteration with its frames.
        pyrust_core::reset_captured_error_frames();
        let empty_it = global(&interpreter, "empty_it");
        assert!(interpreter.call_next(&empty_it, None).is_err());
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        let names: Vec<&str> = frames.iter().map(|f| f.funcname.as_ref()).collect();
        assert_eq!(names, vec!["__next__", "stop_helper"]);

        // Non-StopIteration error through try_call_next propagates with its frames.
        pyrust_core::reset_captured_error_frames();
        let boom_it_1 = global(&interpreter, "boom_it_1");
        assert!(interpreter.try_call_next(&boom_it_1).is_err());
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        let names: Vec<&str> = frames.iter().map(|f| f.funcname.as_ref()).collect();
        assert_eq!(names, vec!["__next__", "boom_helper"]);

        // Non-StopIteration error through collect_iterable propagates with its frames.
        pyrust_core::reset_captured_error_frames();
        let boom_it_2 = global(&interpreter, "boom_it_2");
        assert!(interpreter.collect_iterable(&boom_it_2).is_err());
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        let names: Vec<&str> = frames.iter().map(|f| f.funcname.as_ref()).collect();
        assert_eq!(names, vec!["__next__", "boom_helper"]);
    }
}
