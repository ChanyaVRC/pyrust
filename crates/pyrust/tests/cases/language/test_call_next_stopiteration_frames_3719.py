# Parity fixture for #3719: swallowing StopIteration in call_next / builtin
# iterator consumers must not leak captured traceback frames into later
# exceptions, and must preserve outer exception tracebacks when run inside
# except/finally/__del__ handlers.

import functools
import itertools
import traceback


def tb_names(exc):
    return [frame.name for frame in traceback.extract_tb(exc.__traceback__)]


class MyStopIteration(StopIteration):
    pass


def stop_leaf():
    raise StopIteration


def stop_mid():
    stop_leaf()


def sub_stop_leaf():
    raise MyStopIteration("stopped")


def boom_leaf():
    raise ValueError("iterator boom")


def boom_mid():
    boom_leaf()


class CustomIter:
    def __init__(self, n, helper=False, subclass=False):
        self.i = 0
        self.n = n
        self.helper = helper
        self.subclass = subclass

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            if self.subclass:
                sub_stop_leaf()
            if self.helper:
                stop_mid()
            raise StopIteration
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
            stop_mid()
        v = str(self.i)
        self.i += 1
        return v


class SeqGetItem:
    def __init__(self, n, raise_stop=False):
        self.n = n
        self.raise_stop = raise_stop

    def __getitem__(self, idx):
        if idx >= self.n:
            if self.raise_stop:
                stop_mid()
            raise IndexError
        return idx


class BoomIter:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            boom_mid()
        v = self.i
        self.i += 1
        return v


def raise_outer_leaf():
    raise ValueError("outer failure")


def raise_outer_mid():
    raise_outer_leaf()


# 1. Repeated swallowed StopIteration across all builtin consumers must NOT
#    pollute the traceback of a subsequent unrelated exception.
def test_traceback_freshness_after_swallowed_stop_iteration():
    for _ in range(50):
        assert list(CustomIter(3)) == [0, 1, 2]
        assert list(CustomIter(3, helper=True)) == [0, 1, 2]
        assert list(CustomIter(3, subclass=True)) == [0, 1, 2]
        assert tuple(CustomIter(3, helper=True)) == (0, 1, 2)
        assert set(CustomIter(3, helper=True)) == {0, 1, 2}
        assert sum(CustomIter(3, helper=True)) == 3
        assert min(CustomIter(3, helper=True)) == 0
        assert max(CustomIter(3, helper=True)) == 2
        assert any(CustomIter(0, helper=True)) is False
        assert all(CustomIter(3, helper=True)) is False
        assert next(CustomIter(0, helper=True), "fallback") == "fallback"
        assert next(CustomIter(0, subclass=True), "sub") == "sub"
        assert list(map(lambda x: x * 2, CustomIter(3, helper=True))) == [0, 2, 4]
        assert list(filter(lambda x: x > 0, CustomIter(3, helper=True))) == [1, 2]
        assert list(enumerate(CustomIter(2, helper=True))) == [(0, 0), (1, 1)]
        assert list(zip(CustomIter(2, helper=True), CustomIter(2, helper=True))) == [
            (0, 0),
            (1, 1),
        ]
        assert "".join(StrIter(3)) == "012"
        assert (99 in CustomIter(3, helper=True)) is False
        assert list(SeqGetItem(3)) == [0, 1, 2]
        assert list(SeqGetItem(3, raise_stop=True)) == [0, 1, 2]
        assert list(itertools.chain(CustomIter(2, helper=True), CustomIter(2, helper=True))) == [
            0,
            1,
            0,
            1,
        ]
        assert functools.reduce(lambda a, b: a + b, CustomIter(3, helper=True)) == 3
        a, b, c = CustomIter(3, helper=True)
        assert (a, b, c) == (0, 1, 2)

    try:
        raise_outer_mid()
    except ValueError as exc:
        assert tb_names(exc) == [
            "test_traceback_freshness_after_swallowed_stop_iteration",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]


# 2. Running builtin consumers inside an active `except:` handler preserves
#    the outer exception's traceback (both direct read and bare `raise`), and
#    a fresh exception raised afterward has a clean traceback.
def test_consumers_inside_except_handler():
    # 2a. Inspect e.__traceback__ before and after, then bare re-raise.
    def reraise_after_consumers():
        try:
            raise_outer_mid()
        except ValueError as exc:
            before = tb_names(exc)
            assert list(CustomIter(3, helper=True)) == [0, 1, 2]
            assert sum(CustomIter(3, subclass=True)) == 3
            assert next(CustomIter(0, helper=True), None) is None
            assert list(zip(CustomIter(2, helper=True), CustomIter(2, helper=True))) == [
                (0, 0),
                (1, 1),
            ]
            after = tb_names(exc)
            assert before == after
            raise

    try:
        reraise_after_consumers()
    except ValueError as exc:
        assert tb_names(exc) == [
            "test_consumers_inside_except_handler",
            "reraise_after_consumers",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]

    # 2b. Fresh exception raised inside except handler after swallowed StopIteration.
    def raise_fresh_after_consumers():
        try:
            raise_outer_mid()
        except ValueError:
            assert list(CustomIter(3, helper=True)) == [0, 1, 2]
            assert tuple(CustomIter(2, subclass=True)) == (0, 1)
            assert next(CustomIter(0, helper=True), "d") == "d"
            raise KeyError("inner failure")

    try:
        raise_fresh_after_consumers()
    except KeyError as exc:
        assert tb_names(exc) == [
            "test_consumers_inside_except_handler",
            "raise_fresh_after_consumers",
        ]
        assert isinstance(exc.__context__, ValueError)
        assert tb_names(exc.__context__) == [
            "raise_fresh_after_consumers",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]


# 3. Consumers running in `finally:` and `__del__` during exception unwinding
#    preserve the unwinding exception's traceback.
def test_consumers_in_finally_and_del():
    def with_finally():
        try:
            raise_outer_mid()
        finally:
            assert list(CustomIter(3, helper=True)) == [0, 1, 2]
            assert next(CustomIter(0, helper=True), "x") == "x"

    try:
        with_finally()
    except ValueError as exc:
        assert tb_names(exc) == [
            "test_consumers_in_finally_and_del",
            "with_finally",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]

    del_ran = []

    class Guard:
        def __del__(self):
            del_ran.append(list(CustomIter(3, helper=True)))
            del_ran.append(next(CustomIter(0, subclass=True), "end"))

    def with_del():
        _g = Guard()
        raise_outer_mid()

    try:
        with_del()
    except ValueError as exc:
        assert tb_names(exc) == [
            "test_consumers_in_finally_and_del",
            "with_del",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]
    assert del_ran == [[0, 1, 2], "end"]


# 4. Non-StopIteration errors raised from __next__ preserve their full traceback
#    across every consumer.
def test_non_stop_iteration_errors_keep_full_traceback():
    consumers = [
        lambda: list(BoomIter(2)),
        lambda: tuple(BoomIter(2)),
        lambda: set(BoomIter(2)),
        lambda: sum(BoomIter(2)),
        lambda: min(BoomIter(2)),
        lambda: max(BoomIter(2)),
        lambda: any(BoomIter(0)),
        lambda: all(BoomIter(0)),
        lambda: next(BoomIter(0), "default"),
        lambda: list(map(lambda x: x, BoomIter(1))),
        lambda: list(zip(BoomIter(1), [1, 2])),
        lambda: (99 in BoomIter(2)),
    ]
    for fn in consumers:
        try:
            fn()
        except ValueError as exc:
            assert tb_names(exc) == [
                "test_non_stop_iteration_errors_keep_full_traceback",
                "<lambda>",
                "__next__",
                "boom_mid",
                "boom_leaf",
            ]
        else:
            raise AssertionError("expected ValueError")


# 5. Single-argument next() and iterator adapters match CPython 3.12.3
#    traceback semantics.
def test_single_arg_next_and_adapters_traceback_parity():
    for label, fn, expected in [
        (
            "next(CustomIter)",
            lambda: next(CustomIter(0, helper=True)),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "stop_mid", "stop_leaf"],
        ),
        (
            "next(CustomIter subclass)",
            lambda: next(CustomIter(0, subclass=True)),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "sub_stop_leaf"],
        ),
        (
            "next(map)",
            lambda: next(map(int, CustomIter(0, helper=True))),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "stop_mid", "stop_leaf"],
        ),
        (
            "next(filter)",
            lambda: next(filter(None, CustomIter(0, helper=True))),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "stop_mid", "stop_leaf"],
        ),
        (
            "next(enumerate)",
            lambda: next(enumerate(CustomIter(0, helper=True))),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "stop_mid", "stop_leaf"],
        ),
        (
            "next(zip)",
            lambda: next(zip(CustomIter(0, helper=True), [1])),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>", "__next__", "stop_mid", "stop_leaf"],
        ),
        (
            "next(zip strict)",
            lambda: next(zip(CustomIter(0, helper=True), CustomIter(0, helper=True), strict=True)),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>"],
        ),
        (
            "next(iter(SeqGetItem))",
            lambda: next(iter(SeqGetItem(0))),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>"],
        ),
        (
            "next(chain)",
            lambda: next(itertools.chain(CustomIter(0, helper=True), CustomIter(0, helper=True))),
            ["test_single_arg_next_and_adapters_traceback_parity", "<lambda>"],
        ),
    ]:
        try:
            fn()
        except StopIteration as exc:
            actual = tb_names(exc)
            assert actual == expected, (label, actual, expected)
        else:
            raise AssertionError(f"expected StopIteration for {label}")

    # zip(..., strict=True) mismatch ValueError must not inherit exhausted source frames.
    try:
        list(zip(CustomIter(0, helper=True), [1], strict=True))
    except ValueError as exc:
        assert tb_names(exc) == ["test_single_arg_next_and_adapters_traceback_parity"]


# 6. Generator yield-from swallowing StopIteration does not leak frames.
def test_yield_from_swallowed_stop_iteration():
    def delegator():
        yield from CustomIter(3, helper=True)

    for _ in range(50):
        assert list(delegator()) == [0, 1, 2]

    try:
        raise_outer_mid()
    except ValueError as exc:
        assert tb_names(exc) == [
            "test_yield_from_swallowed_stop_iteration",
            "raise_outer_mid",
            "raise_outer_leaf",
        ]


test_traceback_freshness_after_swallowed_stop_iteration()
test_consumers_inside_except_handler()
test_consumers_in_finally_and_del()
test_non_stop_iteration_errors_keep_full_traceback()
test_single_arg_next_and_adapters_traceback_parity()
test_yield_from_swallowed_stop_iteration()
print("OK")
