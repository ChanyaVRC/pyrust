# Issue #4122 (v13 Z3): gate vm_mark_deleting_line on DeleteLocal/DeleteCell
# and use hinted __traceback__ slot lookup in reset_captured_frames_if_reraise.
#
# ORDER MATTERS: Section 1 runs in a fresh process BEFORE any class with
# `__del__` is defined and BEFORE `open()` is called, so `VM_HOOK_FINALIZER_ARMED`
# is still 0 and ONLY weakref hooks (`VM_HOOK_SAFEPOINT`) are active.
import sys
import warnings
import weakref

BASE = sys._getframe().f_lineno


# --- 1. Weakref callbacks BEFORE any __del__ class or open() exists ----------


class PlainTarget:
    pass


class PlainExc(Exception):
    pass


def test_weakref_warn_del_local():
    # Native `warnings.warn` as weakref callback reads `current_vm_line`
    # directly at depth 0, verifying exact `del obj` line attribution while
    # `VM_HOOK_FINALIZER_ARMED == 0`.
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        obj = PlainTarget()
        r = weakref.ref(obj, warnings.warn)
        expected = sys._getframe().f_lineno + 1
        del obj
    return (
        len(caught),
        r() is None,
        caught[0].lineno - BASE if caught else None,
        caught[0].lineno == expected if caught else False,
    )


def test_weakref_warn_del_cell():
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        obj = PlainTarget()

        def capture():
            return obj

        r = weakref.ref(obj, warnings.warn)
        expected = sys._getframe().f_lineno + 1
        del obj
    return (
        len(caught),
        r() is None,
        caught[0].lineno - BASE if caught else None,
        caught[0].lineno == expected if caught else False,
        capture.__name__,
    )


def test_weakref_warn_except_as():
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        r = None
        try:
            raise PlainExc("wr-local")
        except PlainExc as e:
            r = weakref.ref(e, warnings.warn)
            after_ref = sys._getframe().f_lineno
    return (
        len(caught),
        r() is None,
        caught[0].lineno - BASE if caught else None,
        caught[0].lineno >= after_ref if caught else False,
    )


def test_weakref_warn_except_cell():
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        r = None
        try:
            raise PlainExc("wr-cell")
        except PlainExc as e:
            def capture():
                return e

            r = weakref.ref(e, warnings.warn)
            after_ref = sys._getframe().f_lineno
    return (
        len(caught),
        r() is None,
        caught[0].lineno - BASE if caught else None,
        caught[0].lineno >= after_ref if caught else False,
        capture.__name__,
    )


def test_weakref_py_callbacks_immediate():
    log = []

    def cb(tag):
        def _inner(_ref):
            log.append((tag, sys._getframe(1).f_code.co_name))

        return _inner

    a = PlainTarget()
    ra = weakref.ref(a, cb("local"))
    del a
    log.append(("after_local", ra() is None))

    b = PlainTarget()

    def cap():
        return b

    rb = weakref.ref(b, cb("cell"))
    del b
    log.append(("after_cell", rb() is None, cap.__name__))

    re = None
    try:
        raise PlainExc("py-cb")
    except PlainExc as e:
        re = weakref.ref(e, cb("except"))
    log.append(("after_except", re() is None))
    return log


print("wr_warn_local:", test_weakref_warn_del_local())
print("wr_warn_cell:", test_weakref_warn_del_cell())
print("wr_warn_except:", test_weakref_warn_except_as())
print("wr_warn_except_cell:", test_weakref_warn_except_cell())
print("wr_py_cb:", test_weakref_py_callbacks_immediate())


# --- 2. __del__ and unclosed-file ResourceWarning on del (local, cell, except)
import os
import shutil
import tempfile


class DelWatch:
    def __init__(self, log, tag):
        self.log = log
        self.tag = tag

    def __del__(self):
        self.log.append((self.tag, sys._getframe(1).f_code.co_name))


class DelExc(Exception):
    def __init__(self, msg, log, tag):
        super().__init__(msg)
        self.log = log
        self.tag = tag

    def __del__(self):
        self.log.append((self.tag, sys._getframe(1).f_code.co_name))


def test_del_finalizer_local_and_cell():
    log = []
    a = DelWatch(log, "local")
    del a
    log.append("after_local")

    b = DelWatch(log, "cell")

    def capture():
        return b

    del b
    log.append(("after_cell", capture.__name__))
    return log


def test_except_as_del_and_weakref():
    del_log = []
    wr_log = []

    def wr_cb(_ref):
        wr_log.append(sys._getframe(1).f_code.co_name)

    ref = None
    try:
        raise DelExc("boom", del_log, "exc_del")
    except DelExc as e:
        ref = weakref.ref(e, wr_cb)
    return (del_log, wr_log, ref() is None)


def test_unclosed_file_del_lines(plain_path):
    results = []

    # 2a. Local `del f` reports exact deleting line in ResourceWarning.
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        f = open(plain_path, "rb")
        expected_local = sys._getframe().f_lineno + 1
        del f
    results.append(
        (
            "local",
            len(caught),
            caught[0].category.__name__ if caught else None,
            caught[0].lineno == expected_local if caught else False,
        )
    )

    # 2b. Closure cell `del cf` reports exact deleting line in ResourceWarning.
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        cf = open(plain_path, "rb")

        def hold():
            return cf

        expected_cell = sys._getframe().f_lineno + 1
        del cf
    results.append(
        (
            "cell",
            len(caught),
            caught[0].category.__name__ if caught else None,
            caught[0].lineno == expected_cell if caught else False,
            hold.__name__,
        )
    )

    # 2c. Exception carrying an unclosed file cleared at `except E as e:` exit
    # (no local reference inside `raise_file_exc`, so there is no frame cycle).
    def raise_file_exc():
        raise PlainExc(open(plain_path, "rb"))

    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        try:
            raise_file_exc()
        except PlainExc as e:
            seen_closed = e.args[0].closed
            body_line = sys._getframe().f_lineno
    results.append(
        (
            "except_as",
            seen_closed,
            len(caught),
            caught[0].category.__name__ if caught else None,
            caught[0].lineno >= body_line if caught else False,
        )
    )
    return results


tmpdir = tempfile.mkdtemp()
try:
    plain_path = os.path.join(tmpdir, "sample.bin")
    with open(plain_path, "wb") as init_f:
        init_f.write(b"z3")

    print("del_fin:", test_del_finalizer_local_and_cell())
    print("except_del_wr:", test_except_as_del_and_weakref())
    print("file_del_lines:", test_unclosed_file_del_lines(plain_path))


    # --- 3. sys.settrace and sys.setprofile around del x and except as -------

    def traced_del_body():
        x = 123
        del x
        y = 456

        def inner():
            return y

        del y
        return inner.__name__

    def traced_except_body():
        try:
            raise ValueError("traced")
        except ValueError as e:
            msg = str(e)
        return msg

    def test_settrace_events():
        del_events = []
        exc_events = []

        def tracer(frame, event, arg):
            name = frame.f_code.co_name
            if name == "traced_del_body":
                del_events.append((event, frame.f_lineno - BASE))
            elif name == "traced_except_body" and event in ("call", "exception", "return"):
                exc_events.append((event, frame.f_lineno - BASE))
            return tracer

        sys.settrace(tracer)
        try:
            r1 = traced_del_body()
            r2 = traced_except_body()
        finally:
            sys.settrace(None)
        return (r1, del_events, r2, exc_events)

    def test_setprofile_events():
        events = []

        def profiler(frame, event, arg):
            name = frame.f_code.co_name
            if name in ("traced_del_body", "traced_except_body"):
                events.append((name, event))

        sys.setprofile(profiler)
        try:
            r1 = traced_del_body()
            r2 = traced_except_body()
        finally:
            sys.setprofile(None)
        return (r1, r2, events)

    print("settrace:", test_settrace_events())
    print("setprofile:", test_setprofile_events())


    # --- 4. Re-raise with existing __traceback__, raise from None, with_tb ---
    import traceback

    def tb_summary(tb):
        frames = []
        cur = tb
        while cur is not None:
            frames.append((cur.tb_frame.f_code.co_name, cur.tb_lineno - BASE))
            cur = cur.tb_next
        carets = []
        for entry in traceback.format_tb(tb):
            lines = entry.splitlines()
            carets.append(tuple(lines[1:]))
        return (len(frames), frames, carets)

    def raise_deep():
        raise KeyError("missing_key")

    def catch_and_return_exc():
        try:
            raise_deep()
        except KeyError as e:
            return e

    def reraise_explicit(e):
        raise e

    def reraise_bare():
        try:
            raise_deep()
        except KeyError:
            raise

    def reraise_from_none(e):
        raise e from None

    def reraise_with_tb(tb):
        raise RuntimeError("rebound").with_traceback(tb)

    def test_reraise_tracebacks():
        caught = catch_and_return_exc()
        orig_tb = caught.__traceback__
        s_orig = tb_summary(orig_tb)

        try:
            reraise_explicit(caught)
        except KeyError as e1:
            s_explicit = tb_summary(e1.__traceback__)

        try:
            reraise_bare()
        except KeyError as e2:
            s_bare = tb_summary(e2.__traceback__)

        caught2 = catch_and_return_exc()
        try:
            try:
                raise TypeError("outer_ctx")
            except TypeError:
                reraise_from_none(caught2)
        except KeyError as e3:
            s_from_none = (
                tb_summary(e3.__traceback__),
                e3.__cause__,
                e3.__suppress_context__,
                type(e3.__context__).__name__,
            )

        try:
            reraise_with_tb(orig_tb)
        except RuntimeError as e4:
            s_with_tb = tb_summary(e4.__traceback__)

        # Custom exception subclass with extra slots before/after __traceback__
        class CustomExc(Exception):
            __slots__ = ("extra",)

            def __init__(self, msg, extra):
                super().__init__(msg)
                self.extra = extra

        def raise_custom():
            raise CustomExc("custom", 7)

        try:
            raise_custom()
        except CustomExc as ce:
            saved = ce

        try:
            reraise_explicit(saved)
        except CustomExc as ce2:
            s_custom = (ce2.extra, tb_summary(ce2.__traceback__))

        # Repeated reraise loop exercising the hinted slot lookup across
        # multiple exception classes (KeyError, ValueError, CustomExc, StopIteration)
        loop_counts = []
        for cls in (KeyError, ValueError, StopIteration):
            try:
                raise cls("loop")
            except cls as ex:
                saved_ex = ex
            try:
                reraise_explicit(saved_ex)
            except cls as ex2:
                n = 0
                cur = ex2.__traceback__
                while cur is not None:
                    n += 1
                    cur = cur.tb_next
                loop_counts.append((cls.__name__, n))

        # UnboundLocalError on del still reports accurate frame count and line.
        def bad_del_local():
            if False:
                z = 1
            del z

        def bad_del_cell():
            if False:
                c = 1

            def inner():
                return c

            del c
            return inner

        del_errs = []
        for fn in (bad_del_local, bad_del_cell):
            try:
                fn()
            except Exception as de:
                frames = []
                cur = de.__traceback__
                while cur is not None:
                    frames.append((cur.tb_frame.f_code.co_name, cur.tb_lineno - BASE))
                    cur = cur.tb_next
                del_errs.append((type(de).__name__, frames))

        return (s_orig, s_explicit, s_bare, s_from_none, s_with_tb, s_custom, loop_counts, del_errs)

    print("reraise_tbs:", test_reraise_tracebacks())


    # --- 5. del x in a custom exec mapping (DeleteName stays unconditional) --

    class WatchingDict(dict):
        def __init__(self, log):
            super().__init__()
            self.log = log

        def __delitem__(self, key):
            self.log.append((key, sys._getframe(1).f_code.co_name))
            super().__delitem__(key)

    def test_exec_custom_delitem():
        log = []
        ns = WatchingDict(log)
        ns["plain_path"] = plain_path
        code = (
            "a = 1\n"
            "b = 2\n"
            "del a\n"
            "f = open(plain_path, 'rb')\n"
            "del f\n"
            "del b\n"
        )
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            exec(code, ns)
        return (
            log,
            "a" in ns,
            "b" in ns,
            "f" in ns,
            len(caught),
            caught[0].category.__name__ if caught else None,
            caught[0].lineno if caught else None,
        )

    print("exec_delitem:", test_exec_custom_delitem())
finally:
    shutil.rmtree(tmpdir)
