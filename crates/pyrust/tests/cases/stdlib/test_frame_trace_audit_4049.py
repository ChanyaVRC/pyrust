# Parity test for live `f_lineno` on stored frames, nested `exec` traceback
# `co_filename`, and trace/profile suppression inside audit hooks
# (CPython 3.12.3, issue #4049).
import inspect
import sys
import traceback


# ── 1. Live f_lineno on a stored sys._getframe() frame ───────────────────────
def stored_frame_advances():
    fr = sys._getframe()
    first = fr.f_lineno
    a = 1
    second = fr.f_lineno
    b = a + 1
    third = fr.f_lineno
    return fr, first, second, third


fr, first, second, third = stored_frame_advances()
print("advancing:", first, second, third)
print("monotonic:", first < second < third)
# Once the frame has returned it keeps the line of its `return` statement.
print("after return:", fr.f_lineno)
print("frame done:", fr.f_code.co_name)


def stored_frame_in_loop():
    fr = sys._getframe()
    seen = []
    for _ in range(3):
        seen.append(fr.f_lineno)
    seen.append(fr.f_lineno)
    return fr, seen


fr, seen = stored_frame_in_loop()
print("loop:", seen, fr.f_lineno)


def stored_frame_getattr():
    fr = sys._getframe()
    x = getattr(fr, "f_lineno")
    y = getattr(fr, "f_lineno")
    return x, y, fr.f_lineno


print("getattr:", stored_frame_getattr())


def captured_caller_frame():
    return sys._getframe(1)


def caller_of_capture():
    marker = 1
    fr = captured_caller_frame()
    first = fr.f_lineno
    marker += 1
    second = fr.f_lineno
    return fr, first, second


fr, first, second = caller_of_capture()
print("caller frame:", first, second, fr.f_lineno)


def nested_inner(depth_frames):
    depth_frames.append(sys._getframe(1).f_lineno)
    depth_frames.append(sys._getframe(2).f_lineno)


def nested_middle(depth_frames):
    nested_inner(depth_frames)
    return len(depth_frames)


def nested_outer():
    depth_frames = []
    nested_middle(depth_frames)
    return depth_frames


print("nested:", nested_outer())


def inspect_current_frame():
    first = inspect.currentframe().f_lineno
    second = inspect.currentframe().f_lineno
    return first, second


print("inspect.currentframe:", inspect_current_frame())


def extract_stack_lines():
    first = traceback.extract_stack()[-1].lineno
    second = traceback.extract_stack()[-1].lineno
    return first, second


print("extract_stack:", extract_stack_lines())


def lasti_progress():
    fr = sys._getframe()
    first = fr.f_lasti
    a = 1
    b = 2
    second = fr.f_lasti
    return fr, first, second


fr, first_lasti, second_lasti = lasti_progress()
print("lasti:", type(first_lasti).__name__, first_lasti >= 0, second_lasti > first_lasti)
print("lasti kept:", fr.f_lasti >= second_lasti)

# A frame that is still running while an exception it catches is inspected.
try:
    1 / 0
except ZeroDivisionError:
    tb = sys.exc_info()[2]
    here = tb.tb_frame
    print("tb frame live:", tb.tb_lineno, here.f_lineno)
    print("tb frame later:", here.f_lineno)

# Trace functions still see (and may rewrite) the traced frame's own line.
trace_lines = []


def line_tracer(frame, event, arg):
    if event == "line":
        trace_lines.append((frame.f_lineno, frame.f_code.co_name))
    return line_tracer


def traced_body():
    a = 1
    b = 2
    return a + b


sys.settrace(line_tracer)
traced_body()
sys.settrace(None)
print("trace f_lineno:", trace_lines)


# ── 2. Nested exec/eval tracebacks keep their own co_filename ────────────────
def run_snip():
    code = compile("x = 1\n1 / 0\n", "snip.py", "exec")
    exec(code, {})


try:
    run_snip()
except ZeroDivisionError:
    formatted = traceback.format_exc()
    print(formatted)
    snip_lines = [line for line in formatted.splitlines() if 'File "snip.py"' in line]
    print("snip file header:", snip_lines)
    tb = sys.exc_info()[2]
    names = []
    while tb is not None:
        code = tb.tb_frame.f_code
        names.append((code.co_filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], code.co_name, tb.tb_lineno))
        tb = tb.tb_next
    print("tb chain:", names)


def run_eval_snip():
    return eval(compile("1 / 0", "evalsnip.py", "eval"), {})


try:
    run_eval_snip()
except ZeroDivisionError as exc:
    entries = traceback.extract_tb(exc.__traceback__)
    print("eval entries:", [(e.filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], e.name, e.lineno) for e in entries][1:])
    print(traceback.format_exception_only(type(exc), exc))


def run_nested_snip():
    outer = compile("inner = compile('x = 1\\nraise ValueError(7)\\n', 'inner.py', 'exec')\nexec(inner, {})\n", "outer.py", "exec")
    exec(outer, {})


try:
    run_nested_snip()
except ValueError as exc:
    entries = traceback.extract_tb(exc.__traceback__)
    print("nested entries:", [(e.filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], e.name, e.lineno) for e in entries][1:])
    print(exc.__traceback__.tb_next.tb_next.tb_frame.f_code.co_filename)
    print(exc.__traceback__.tb_next.tb_next.tb_next.tb_frame.f_code.co_filename)


def run_snip_function():
    exec(compile("def g():\n    return 1 / 0\ng()\n", "defsnip.py", "exec"), {})


try:
    run_snip_function()
except ZeroDivisionError as exc:
    entries = traceback.extract_tb(exc.__traceback__)
    print("def entries:", [(e.filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], e.name, e.lineno) for e in entries][1:])


# Catching, re-raising, finally, and frame inspection inside exec/eval must
# keep the exec/eval code object's co_filename rather than the enclosing script.
def run_snip_inner_catch():
    ns = {"traceback": traceback, "sys": sys}
    code = compile(
        "try:\n"
        "    1 / 0\n"
        "except ZeroDivisionError:\n"
        "    out = traceback.format_exc()\n"
        "    tb_file = sys.exc_info()[2].tb_frame.f_code.co_filename\n",
        "catch_snip.py",
        "exec",
    )
    exec(code, ns)
    return ns["tb_file"], [line for line in ns["out"].splitlines() if "File " in line]


print("inner catch:", run_snip_inner_catch())


def run_snip_reraise():
    exec(compile("try:\n    1 / 0\nexcept:\n    raise\n", "reraise_snip.py", "exec"), {})


try:
    run_snip_reraise()
except ZeroDivisionError as exc:
    entries = traceback.extract_tb(exc.__traceback__)
    print("reraise entries:", [(e.filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], e.name, e.lineno) for e in entries][1:])


def run_snip_finally():
    exec(compile("try:\n    1 / 0\nfinally:\n    pass\n", "finally_snip.py", "exec"), {})


try:
    run_snip_finally()
except ZeroDivisionError as exc:
    entries = traceback.extract_tb(exc.__traceback__)
    print("finally entries:", [(e.filename.rsplit("\\", 1)[-1].rsplit("/", 1)[-1], e.name, e.lineno) for e in entries][1:])


def run_snip_frame_and_eval():
    ns = {"sys": sys, "traceback": traceback}
    exec(
        compile(
            "f_name = sys._getframe().f_code.co_filename\n"
            "s_name = traceback.extract_stack()[-1].filename\n",
            "frame_snip.py",
            "exec",
        ),
        ns,
    )
    eval_name = eval(
        compile("sys._getframe().f_code.co_filename", "eval_frame.py", "eval"),
        {"sys": sys},
    )
    return ns["f_name"], ns["s_name"], eval_name


print("exec/eval frame:", run_snip_frame_and_eval())


# ── 3. sys.settrace / sys.setprofile are suppressed inside audit hooks ───────
audit_seen = []


def audit_hook(event, args):
    if event.startswith("t4049."):
        # Exercise a C builtin inside the hook to verify c_call/c_return suppression too.
        len(args)
        audit_seen.append((event, args))
        if event == "t4049.raise":
            raise RuntimeError("audit hook failed")


def audit_hook_lambda_like(event, args):
    return None


sys.addaudithook(audit_hook)
sys.addaudithook(lambda event, args: None)

trace_events = []


def tracer(frame, event, arg):
    trace_events.append((event, frame.f_code.co_name))
    return tracer


def audited():
    sys.audit("t4049.test", 1)
    return 42


sys.settrace(tracer)
audited()
sys.settrace(None)
print("settrace events:", trace_events)
print("audit seen:", audit_seen)

profile_events = []


def profiler(frame, event, arg):
    name = getattr(arg, "__name__", None) if event.startswith("c_") else frame.f_code.co_name
    profile_events.append((event, name))


sys.setprofile(profiler)
audited()
sys.setprofile(None)
print("setprofile events:", profile_events)

# Internal audit events (e.g. compile) also suppress tracing inside hooks.
internal_events = []


def internal_tracer(frame, event, arg):
    internal_events.append((event, frame.f_code.co_name))
    return internal_tracer


def audited_compile():
    return compile("1 + 1", "<c4049>", "eval")


sys.settrace(internal_tracer)
audited_compile()
sys.settrace(None)
print("internal audit trace:", internal_events)

# An exception from an audit hook propagates and tracing is restored.
raise_events = []


def raise_tracer(frame, event, arg):
    if frame.f_code.co_name in ("audited_raising", "audit_hook", "<lambda>"):
        raise_events.append((event, frame.f_code.co_name))
    return raise_tracer


def audited_raising():
    sys.audit("t4049.raise", 2)
    return 0


sys.settrace(raise_tracer)
try:
    audited_raising()
except RuntimeError as exc:
    result = str(exc)
sys.settrace(None)
print("raising hook:", result)
print("raising events:", raise_events)

after_events = []


def after_tracer(frame, event, arg):
    after_events.append((event, frame.f_code.co_name))
    return after_tracer


def plain():
    return 1


sys.settrace(after_tracer)
try:
    sys.audit("t4049.raise", 3)
except RuntimeError:
    pass
plain()
sys.settrace(None)
print("restored events:", [e for e in after_events if e[1] == "plain"])

# Tracing already suspended by an outer trace callback stays suspended.
nested_events = []


def outer_tracer(frame, event, arg):
    if frame.f_code.co_name == "nested_target" and event == "call":
        sys.audit("t4049.nested", 4)
    nested_events.append((event, frame.f_code.co_name))
    return outer_tracer


def nested_target():
    return 5


sys.settrace(outer_tracer)
nested_target()
sys.settrace(None)
print("nested trace events:", nested_events)
print("done")
