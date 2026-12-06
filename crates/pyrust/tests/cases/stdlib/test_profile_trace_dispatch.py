# Parity test for `cProfile`, `profile`, `trace`, and `pdb` main() exports
# and `profile.Profile.trace_dispatch*` helpers (CPython 3.12.3, issue #3883).
import cProfile
import io
import pdb
import profile
import pstats
import trace


# ── 1. All 4 modules expose callable `main` ──────────────────────────────────
print("mains callable:", [callable(getattr(m, "main", None)) for m in (cProfile, profile, trace, pdb)])


# ── 2. `profile.Profile` dispatch table and helpers ──────────────────────────
required_attrs = [
    "dispatch",
    "fake_code",
    "fake_frame",
    "trace_dispatch",
    "trace_dispatch_i",
    "trace_dispatch_mac",
    "trace_dispatch_l",
    "trace_dispatch_call",
    "trace_dispatch_c_call",
    "trace_dispatch_return",
    "trace_dispatch_exception",
]
print("Profile attrs:", [hasattr(profile.Profile, a) for a in required_attrs])
print("dispatch keys:", sorted(profile.Profile.dispatch.keys()))

fc = profile.Profile.fake_code("demo.py", 12, "fn")
ff = profile.Profile.fake_frame(fc, None)
print("fake_code repr:", repr(fc))
print("fake_code attrs:", (fc.co_filename, fc.co_line, fc.co_name, fc.co_firstlineno))
print("fake_frame attrs:", (ff.f_code is fc, ff.f_back is None))


# ── 3. Scalar, 2-tuple, and 3-tuple custom timers choose the right dispatcher ─
def work(n):
    acc = 0
    for i in range(n):
        acc += i
    return acc


ticks = [0]


def scalar_timer():
    ticks[0] += 1
    return ticks[0]


p_scalar = profile.Profile(timer=scalar_timer)
print("scalar dispatcher:", p_scalar.dispatcher.__name__)
print("scalar runcall:", p_scalar.runcall(work, 5))
st_s = pstats.Stats(p_scalar, stream=io.StringIO()).strip_dirs()
print("scalar saw work:", any(k[2] == "work" for k in st_s.stats))


pair_ticks = [0]


def pair_timer():
    pair_ticks[0] += 1
    return (pair_ticks[0], 0.5)


p_pair = profile.Profile(timer=pair_timer)
print("pair dispatcher:", p_pair.dispatcher.__name__)
print("pair runcall:", p_pair.runcall(work, 5))
st_p = pstats.Stats(p_pair, stream=io.StringIO()).strip_dirs()
print("pair saw work:", any(k[2] == "work" for k in st_p.stats))


triple_ticks = [0]


def triple_timer():
    triple_ticks[0] += 1
    return (triple_ticks[0], 0.25, 0.25)


p_triple = profile.Profile(timer=triple_timer)
print("triple dispatcher:", p_triple.dispatcher.__name__)
print("triple runcall:", p_triple.runcall(work, 5))
st_t = pstats.Stats(p_triple, stream=io.StringIO()).strip_dirs()
print("triple saw work:", any(k[2] == "work" for k in st_t.stats))


# ── 4. Direct trace_dispatch_mac & trace_dispatch_exception invocation ───────
mac_ticks = [0]


def mac_timer():
    mac_ticks[0] += 60
    return mac_ticks[0]


p_mac = profile.Profile(timer=mac_timer)
p_mac.trace_dispatch_mac(ff, "call", None)
p_mac.trace_dispatch_mac(ff, "exception", None)
p_mac.trace_dispatch_mac(ff, "return", None)
p_mac.create_stats()
print("mac saw fn:", ("demo.py", 0, "fn") in p_mac.stats)
