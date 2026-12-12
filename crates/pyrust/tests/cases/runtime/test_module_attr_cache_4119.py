# Issue #4119 (v13 Z2): PyModule GetAttr read lane + filesystem-module
# coverage for both GetAttr and CallMethod caches.
# Verifies 100% CPython 3.12.3 behavioral parity across every write path to a
# filesystem module's namespace, dead-env data-only module __dict__ writes,
# sys.modules["__main__"] live mutations, circular imports, PEP 562 __getattr__,
# importlib.reload, polymorphic loops, ModuleType subclasses, and mid-loop
# setprofile / settrace / sys.monitoring hooks.
import datetime
import importlib
import math
import os
import sys
import tempfile
import types


def err(fn):
    try:
        return ("ok", fn())
    except BaseException as e:
        return ("err", type(e).__name__, str(e))


def write_file(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


# 1. Native module GetAttr warm reads, monkeypatch, del, and restore.
def native_module_getattr():
    orig_date = datetime.date
    out = []

    def get_date():
        return datetime.date

    try:
        for _ in range(4):
            out.append(get_date() is orig_date)
        datetime.date = 12345
        out.append(get_date())
        out.append(get_date())
        del datetime.date
        out.append(err(get_date))
        datetime.date = orig_date
        out.append(get_date() is orig_date)
        out.append(get_date() is orig_date)
    finally:
        datetime.date = orig_date
    return out


print("native_getattr", native_module_getattr())


# 2. sys.modules["__main__"] live mutations (must never serve stale cache hits).
_main_mod_4119 = sys.modules["__main__"]
_main_var_4119 = 10


def _read_main_var():
    return _main_mod_4119._main_var_4119


def _call_main_fn(x):
    return _main_mod_4119._main_fn_4119(x)


def _main_fn_4119(x):
    return ("v1", x)


def _mutate_main_global(val):
    global _main_var_4119
    _main_var_4119 = val


_main_obs = []
for _ in range(3):
    _main_obs.append((_read_main_var(), _call_main_fn(1)))
_main_var_4119 = 20
_main_obs.append(_read_main_var())
_mutate_main_global(30)
_main_obs.append(_read_main_var())
globals()["_main_var_4119"] = 40
_main_obs.append(_read_main_var())


def _main_fn_4119(x):
    return ("v2", x * 2)


_main_obs.append(_call_main_fn(3))
del _main_var_4119
_main_obs.append(err(_read_main_var))
print("main_coherence", _main_obs)


with tempfile.TemporaryDirectory() as tmpdir:
    added_modules = [
        "z2_write_paths",
        "z2_data_only",
        "z2_vars_mod",
        "z2_exec_mod",
        "z2_dict_mod",
        "z2_reload_mod",
        "z2_pep562_mod",
        "z2_pep562_dyn",
        "z2_circ_a",
        "z2_circ_b",
        "z2_pkg",
        "z2_pkg.sub",
        "z2_peer",
    ]
    sys.path.insert(0, tmpdir)
    try:
        # 3. Every write path to a filesystem module's namespace followed by
        # warmed GetAttr reads AND CallMethod calls on the same sites.
        write_file(
            os.path.join(tmpdir, "z2_write_paths.py"),
            """
x = 1
if (walrus_x := 100):
    y = walrus_x + 5

def helper(n):
    return ("h1", n + x)

class Foo:
    def __init__(self, n):
        self.v = ("f1", n, x)

def set_x_global(v):
    global x
    x = v

def set_x_loop(vals):
    global x
    for v in vals:
        x = v

def del_x_global():
    global x
    del x

def replace_helper_global():
    global helper
    def helper(n):
        return ("h2", n * 10)

def replace_foo_global():
    global Foo
    class Foo:
        def __init__(self, n):
            self.v = ("f2", n + 1)
""",
        )

        import z2_write_paths as m_wp

        def read_x(m):
            return m.x

        def read_walrus(m):
            return (m.walrus_x, m.y)

        def call_helper(m, n):
            return m.helper(n)

        def call_foo(m, n):
            return m.Foo(n).v

        wp_out = []
        # Warm sites.
        for i in range(4):
            wp_out.append((read_x(m_wp), read_walrus(m_wp), call_helper(m_wp, i), call_foo(m_wp, i)))

        # `global x; x = ...` (first uncached + warmed StoreGlobal fast path).
        m_wp.set_x_global(2)
        wp_out.append(read_x(m_wp))
        m_wp.set_x_loop([3, 4, 5])
        wp_out.append(read_x(m_wp))

        # `global helper` / `global Foo` replacement observed on warmed CallMethod.
        m_wp.replace_helper_global()
        wp_out.append((call_helper(m_wp, 3), call_helper(m_wp, 4)))
        m_wp.replace_foo_global()
        wp_out.append((call_foo(m_wp, 3), call_foo(m_wp, 4)))

        # `global x; del x`.
        m_wp.del_x_global()
        wp_out.append(err(lambda: read_x(m_wp)))

        # `setattr` / `mod.x = ...` / `delattr` / `del mod.x`.
        setattr(m_wp, "x", 6)
        wp_out.append((read_x(m_wp), read_x(m_wp)))
        m_wp.x = 7
        wp_out.append((read_x(m_wp), read_x(m_wp)))
        delattr(m_wp, "x")
        wp_out.append(err(lambda: read_x(m_wp)))
        m_wp.x = 8
        wp_out.append(read_x(m_wp))
        del m_wp.x
        wp_out.append(err(lambda: read_x(m_wp)))
        print("write_paths", wp_out)

        # 4. Data-only module (dead loader environment) `__dict__` writes after warming.
        write_file(
            os.path.join(tmpdir, "z2_data_only.py"),
            "val = 42\ntag = 'ok'\n",
        )
        import z2_data_only as m_data

        def read_data(m):
            return (m.val, m.tag)

        data_out = [read_data(m_data), read_data(m_data)]
        d_data = m_data.__dict__
        d_data["val"] = 999
        d_data["tag"] = "mutated"
        data_out.append(read_data(m_data))
        data_out.append(read_data(m_data))
        del d_data["val"]
        data_out.append(err(lambda: m_data.val))
        print("data_only_dict", data_out)

        # 5. Direct `__dict__` operations (`[]=`, `del`, `pop`, `update`, `clear`),
        # `vars(mod).update(...)`, and `exec(..., mod.__dict__)`.
        write_file(
            os.path.join(tmpdir, "z2_dict_mod.py"),
            """
x = 10
def fn(n):
    return n + 1
""",
        )
        import z2_dict_mod as m_dict

        def get_dict_x(m):
            return m.x

        def call_dict_fn(m, n):
            return m.fn(n)

        dict_out = []
        for _ in range(3):
            dict_out.append((get_dict_x(m_dict), call_dict_fn(m_dict, 5)))
        md = m_dict.__dict__
        md["x"] = 20
        md["fn"] = lambda n: n + 100
        dict_out.append((get_dict_x(m_dict), call_dict_fn(m_dict, 5)))
        dict_out.append(md.pop("x"))
        dict_out.append(err(lambda: get_dict_x(m_dict)))
        md.update({"x": 30})
        dict_out.append(get_dict_x(m_dict))
        del md["x"]
        dict_out.append(err(lambda: get_dict_x(m_dict)))
        md.clear()
        dict_out.append(err(lambda: call_dict_fn(m_dict, 5)))
        print("dict_ops", dict_out)

        write_file(
            os.path.join(tmpdir, "z2_vars_mod.py"),
            "v = 1\ndef fn(n):\n    return n + v\n",
        )
        import z2_vars_mod as m_vars

        def read_vars_v(m):
            return m.v

        def call_vars_fn(m, n):
            return m.fn(n)

        vars_out = [
            (read_vars_v(m_vars), call_vars_fn(m_vars, 2)),
            (read_vars_v(m_vars), call_vars_fn(m_vars, 2)),
        ]
        vars(m_vars).update({"v": 50, "fn": lambda n: n * 50})
        vars_out.append((read_vars_v(m_vars), call_vars_fn(m_vars, 2)))
        print("vars_update", vars_out)

        write_file(
            os.path.join(tmpdir, "z2_exec_mod.py"),
            "k = 1\ndef fn(n):\n    return n + k\n",
        )
        import z2_exec_mod as m_exec

        def read_exec_k(m):
            return m.k

        def call_exec_fn(m, n):
            return m.fn(n)

        exec_out = [
            (read_exec_k(m_exec), call_exec_fn(m_exec, 3)),
            (read_exec_k(m_exec), call_exec_fn(m_exec, 3)),
        ]
        exec("k = 77\nz = 88\ndef fn(n):\n    return n * 10 + k\n", m_exec.__dict__)
        exec_out.append((read_exec_k(m_exec), m_exec.z, call_exec_fn(m_exec, 3)))
        exec("del k", m_exec.__dict__)
        exec_out.append(err(lambda: read_exec_k(m_exec)))
        print("exec_dict", exec_out)

        # 6. Circular import: partially initialized module exact AttributeError
        # wording + warmed GetAttr invalidated mid-import.
        write_file(
            os.path.join(tmpdir, "z2_circ_a.py"),
            """
before = 1
import z2_circ_b
before = 2
after = 99
""",
        )
        write_file(
            os.path.join(tmpdir, "z2_circ_b.py"),
            """
import z2_circ_a

def read_before():
    return z2_circ_a.before

def read_after():
    return z2_circ_a.after

early_before = [read_before(), read_before()]
try:
    read_after()
    early_err = None
except AttributeError as e:
    early_err = str(e)
""",
        )
        import z2_circ_a
        import z2_circ_b

        circ_out = (
            z2_circ_b.early_before,
            z2_circ_b.early_err,
            z2_circ_b.read_before(),
            z2_circ_b.read_after(),
            z2_circ_b.read_after(),
        )
        print("circular", circ_out)

        # 7. PEP 562 __getattr__: defined initially, added dynamically after
        # cache warmed, and del mod.x falling through to __getattr__.
        write_file(
            os.path.join(tmpdir, "z2_pep562_mod.py"),
            """
_count = 0
present = 10

def __getattr__(name):
    global _count
    _count += 1
    if name == "dyn_val":
        return ("dyn", _count)
    if name == "dyn_fn":
        n = _count
        return lambda x: ("dyn_fn", n, x)
    if name == "present":
        return ("fallback_present", _count)
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
""",
        )
        import z2_pep562_mod as m_pep

        def read_pep_present(m):
            return m.present

        def read_pep_dyn(m):
            return m.dyn_val

        def call_pep_dyn(m, x):
            return m.dyn_fn(x)

        pep_out = [
            [read_pep_present(m_pep) for _ in range(3)],
            [read_pep_dyn(m_pep) for _ in range(3)],
            [call_pep_dyn(m_pep, i) for i in range(3)],
        ]
        del m_pep.present
        pep_out.append([read_pep_present(m_pep) for _ in range(3)])
        m_pep.present = 20
        pep_out.append([read_pep_present(m_pep) for _ in range(3)])

        # Dynamically added __getattr__ after cache warmed.
        write_file(
            os.path.join(tmpdir, "z2_pep562_dyn.py"),
            "val = 5\ndef fn(x):\n    return x + 1\n",
        )
        import z2_pep562_dyn as m_pepd

        def read_pepd(m):
            return m.val

        def call_pepd(m, x):
            return m.fn(x)

        pepd_out = [
            [read_pepd(m_pepd) for _ in range(3)],
            [call_pepd(m_pepd, i) for i in range(3)],
        ]
        m_pepd.__getattr__ = lambda name: (lambda x: ("added", name, x)) if name == "fn" else ("added", name)
        del m_pepd.val
        del m_pepd.fn
        pepd_out.append([read_pepd(m_pepd) for _ in range(3)])
        pepd_out.append([call_pepd(m_pepd, i) for i in range(3)])
        print("pep562", pep_out, pepd_out)

        # 8. importlib.reload(mod) updates warmed GetAttr and CallMethod sites.
        reload_path = os.path.join(tmpdir, "z2_reload_mod.py")
        write_file(
            reload_path,
            """
VER = 1
def fn(x):
    return ("r1", x)
class Box:
    def __init__(self, x):
        self.v = ("b1", x)
""",
        )
        import z2_reload_mod as m_rel

        def read_ver(m):
            return m.VER

        def call_rel_fn(m, x):
            return m.fn(x)

        def call_rel_box(m, x):
            return m.Box(x).v

        rel_before = [(read_ver(m_rel), call_rel_fn(m_rel, i), call_rel_box(m_rel, i)) for i in range(3)]
        write_file(
            reload_path,
            """
VER = 2
def fn(x):
    return ("r2", x * 3)
class Box:
    def __init__(self, x):
        self.v = ("b2", x + 10)
""",
        )
        importlib.invalidate_caches()
        importlib.reload(m_rel)
        rel_after = [(read_ver(m_rel), call_rel_fn(m_rel, i), call_rel_box(m_rel, i)) for i in range(3)]
        print("reload", rel_before, rel_after)

        # 9. Nested package reads + polymorphic loops ([mod1, mod2], [native, user], [user, obj]).
        write_file(os.path.join(tmpdir, "z2_pkg", "__init__.py"), "PKG = 'root'\n")
        write_file(
            os.path.join(tmpdir, "z2_pkg", "sub.py"),
            """
VAL = 7
def calc(x):
    return x + 7
class Item:
    def __init__(self, x):
        self.v = x * 2
""",
        )
        write_file(
            os.path.join(tmpdir, "z2_peer.py"),
            """
VAL = 9
def calc(x):
    return x + 9
class Item:
    def __init__(self, x):
        self.v = x * 3
""",
        )
        import z2_peer as peer
        import z2_pkg
        import z2_pkg.sub as sub

        def read_nested():
            return z2_pkg.sub.VAL

        def poly_read(m):
            return m.VAL

        def poly_call(m, x):
            return m.calc(x)

        def poly_ctor(m, x):
            return m.Item(x).v

        math._poly_4119_v = 11
        try:
            def poly_mixed(m):
                return m._poly_4119_v

            sub._poly_4119_v = 22

            class PlainObj:
                _poly_4119_v = 33

            plain_obj = PlainObj()

            nested_out = [read_nested() for _ in range(4)]
            poly_out = [
                (poly_read(m), poly_call(m, i), poly_ctor(m, i))
                for i, m in enumerate([sub, peer, sub, peer, sub, peer])
            ]
            mixed_out = [poly_mixed(x) for x in [math, sub, plain_obj, math, sub, plain_obj]]
            print("poly", nested_out, poly_out, mixed_out)
        finally:
            del math._poly_4119_v

        # 10. types.ModuleType subclass instances (PyInstance -> must miss ModuleAttr).
        sub_log = []

        class SubMod(types.ModuleType):
            def __getattribute__(self, name):
                if name in ("val", "fn"):
                    sub_log.append(name)
                    if name == "val":
                        return len(sub_log)
                    return lambda x: ("submod", x, len(sub_log))
                return super().__getattribute__(name)

        sm = SubMod("submod_4119")

        def read_submod(m):
            return m.val

        def call_submod(m, x):
            return m.fn(x)

        submod_out = [(read_submod(sm), call_submod(sm, i)) for i in range(4)]
        print("submod", submod_out, sub_log)

        # 11. sys.setprofile / sys.settrace / sys.monitoring armed mid-loop on
        # warmed filesystem-module GetAttr and CallMethod sites.
        def run_warm_loop(n):
            acc = []
            for i in range(n):
                acc.append((sub.VAL, sub.calc(i), sub.Item(i).v))
            return acc

        warm_r = run_warm_loop(3)

        prof_events = []

        def profiler(frame, event, arg):
            if event in ("call", "return") and frame.f_code.co_name in ("calc", "__init__"):
                prof_events.append((event, frame.f_code.co_name))

        sys.setprofile(profiler)
        try:
            prof_r = run_warm_loop(2)
        finally:
            sys.setprofile(None)

        trace_events = []

        def tracer(frame, event, arg):
            if event in ("call", "return") and frame.f_code.co_name in ("calc", "__init__"):
                trace_events.append((event, frame.f_code.co_name))
            return tracer

        sys.settrace(tracer)
        try:
            trace_r = run_warm_loop(2)
        finally:
            sys.settrace(None)

        mon_events = []
        tool_id = 4
        sys.monitoring.use_tool_id(tool_id, "test_4119")
        try:
            sys.monitoring.register_callback(
                tool_id,
                sys.monitoring.events.PY_START,
                lambda code, offset: mon_events.append(("py_start", code.co_name))
                if code.co_name in ("calc", "__init__")
                else None,
            )
            sys.monitoring.register_callback(
                tool_id,
                sys.monitoring.events.PY_RETURN,
                lambda code, offset, retval: mon_events.append(("py_return", code.co_name, retval))
                if code.co_name in ("calc", "__init__")
                else None,
            )
            sys.monitoring.set_events(
                tool_id,
                sys.monitoring.events.PY_START | sys.monitoring.events.PY_RETURN,
            )
            mon_r = run_warm_loop(2)
        finally:
            sys.monitoring.set_events(tool_id, 0)
            sys.monitoring.free_tool_id(tool_id)

        after_r = run_warm_loop(2)
        print("hooks", warm_r, prof_r, prof_events, trace_r, trace_events, mon_r, mon_events, after_r)
    finally:
        if tmpdir in sys.path:
            sys.path.remove(tmpdir)
        for mod_name in added_modules:
            sys.modules.pop(mod_name, None)
