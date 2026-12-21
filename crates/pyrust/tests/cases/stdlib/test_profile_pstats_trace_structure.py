# Deterministic structural parity suite for `cProfile`, `profile`, `pstats`,
# `trace`, `faulthandler`, and `tracemalloc` (CPython 3.12.3, issue #4272).
import _lsprof
import cProfile
import faulthandler
import io
import os
import profile
import pstats
import re
import sys
import tempfile
import trace
import tracemalloc

THIS_BASE = os.path.basename(__file__)


def norm_file(path):
    return path if path == "~" or (path.startswith("<") and path.endswith(">")) else os.path.basename(path)


def err_name(fn, *args, **kw):
    try:
        fn(*args, **kw)
        return "NO_ERROR"
    except BaseException as exc:
        return type(exc).__name__


def err_info(fn, *args, **kw):
    try:
        fn(*args, **kw)
        return ("NO_ERROR", ())
    except BaseException as exc:
        return (type(exc).__name__, exc.args)


def helper_add(a, b=1):
    return a + b


def rec_sum(n):
    if n <= 0:
        return 0
    return helper_add(n, rec_sum(n - 1))


def traced_branch(xs):
    acc = 0
    for x in xs:
        if x % 2 == 0:
            acc += x * 2
        else:
            acc += x + 1
    return acc


def fh_inner(out_file):
    faulthandler.dump_traceback(file=out_file, all_threads=False)


def fh_outer(out_file):
    fh_inner(out_file)


def alloc_fresh_lists():
    return [[i, i + 1] for i in range(100)]


def strip_timings(text):
    text = re.sub(r"\d+\.\d+ seconds", "<T> seconds", text)
    return re.sub(r"\b\d+\.\d{3}\b", "<F>", text)


orig_profile = sys.getprofile()
orig_fh_enabled = faulthandler.is_enabled()
orig_tm_tracing = tracemalloc.is_tracing()

try:
    # ── 1. cProfile.Profile lifecycle, getstats(), runcall/runctx, dump_stats ─
    pr_en = cProfile.Profile(builtins=False)
    pr_en.enable()
    en_res = rec_sum(4)
    pr_en.disable()
    print("s1_en_res:", en_res, "profile_cleared:", sys.getprofile() is None)
    entry_map = {
        (e.code.co_name if hasattr(e.code, "co_name") else e.code): (
            isinstance(e, _lsprof.profiler_entry), e.callcount, e.reccallcount,
            isinstance(e.totaltime, (int, float)) and e.totaltime >= 0,
            isinstance(e.inlinetime, (int, float)) and e.inlinetime >= 0,
        )
        for e in pr_en.getstats()
        if (e.code.co_name if hasattr(e.code, "co_name") else e.code) in ("rec_sum", "helper_add")
    }
    print("s1_getstats:", entry_map["rec_sum"], entry_map["helper_add"])

    with cProfile.Profile(builtins=False) as pr_cm:
        cm_res = rec_sum(3)
    pr_cm.create_stats()
    print("s1_cm:", cm_res, sorted((k[2], v[0], v[1]) for k, v in pr_cm.stats.items() if k[2] in ("rec_sum", "helper_add")))
    pr_rc = cProfile.Profile(builtins=False)
    print("s1_runcall:", pr_rc.runcall(helper_add, 10, b=5), pr_rc.runcall(rec_sum, 4))

    ns_cp = {"rec_sum": rec_sum}
    pr_ctx = cProfile.Profile(builtins=False)
    ret_ctx = pr_ctx.runctx(compile("rv = rec_sum(3)", "<t13_cprof>", "exec"), ns_cp, ns_cp)
    pr_ctx.create_stats()
    print("s1_runctx:", ret_ctx is pr_ctx, ns_cp["rv"], sorted(
        (norm_file(k[0]), k[2], v[0], v[1]) for k, v in pr_ctx.stats.items()
        if k[0] == "<t13_cprof>" or k[2] in ("rec_sum", "helper_add")
    ))
    with tempfile.TemporaryDirectory() as tmpdir:
        cp_path = os.path.join(tmpdir, "cprof.stats")
        pr_en.dump_stats(cp_path)
        reloaded_cp = pstats.Stats(cp_path, stream=io.StringIO())
        print("s1_dump_reload:", sorted(
            (norm_file(k[0]), k[2], v[0], v[1]) for k, v in reloaded_cp.stats.items()
            if k[2] in ("rec_sum", "helper_add")
        ))

    # ── 2. profile.Profile runcall/runctx, stats structure, dump_stats ────────
    pp = profile.Profile()
    pp_res = pp.runcall(rec_sum, 4)
    pp.create_stats()
    pp_struct = {}
    for k, v in pp.stats.items():
        if k[2] in ("rec_sum", "helper_add"):
            cc, nc, tt, ct, callers = v
            pp_struct[k[2]] = (
                len(k) == 3 and isinstance(k[0], str) and isinstance(k[1], int) and isinstance(k[2], str),
                len(v) == 5 and isinstance(cc, int) and isinstance(nc, int),
                isinstance(tt, (int, float)) and isinstance(ct, (int, float)) and isinstance(callers, dict),
                cc, nc, sorted(ck[2] for ck in callers if ck[2] in ("rec_sum", "helper_add")),
            )
    print("s2_runcall:", pp_res, pp_struct["rec_sum"], pp_struct["helper_add"])

    ns_pp = {"helper_add": helper_add}
    pp_ctx = profile.Profile()
    pp_ctx.runctx(compile("out = helper_add(2, b=7)", "<t13_prof>", "exec"), ns_pp, ns_pp)
    pp_ctx.create_stats()
    print("s2_runctx:", ns_pp["out"], sorted(
        (norm_file(k[0]), k[2], v[0], v[1]) for k, v in pp_ctx.stats.items()
        if k[0] == "<t13_prof>" or k[2] == "helper_add"
    ))

    with tempfile.TemporaryDirectory() as tmpdir:
        pp_path = os.path.join(tmpdir, "prof.stats")
        pp.dump_stats(pp_path)
        reloaded_pp = pstats.Stats(pp_path, stream=io.StringIO())
        print("s2_dump_reload:", sorted(
            (norm_file(k[0]), k[2], v[0], v[1]) for k, v in reloaded_pp.stats.items()
            if k[2] in ("rec_sum", "helper_add")
        ))

    # ── 3. pstats.Stats sources, strip_dirs(), and add() ─────────────────────
    pr_a = cProfile.Profile(builtins=False)
    pr_a.runcall(rec_sum, 4)
    pr_b = cProfile.Profile(builtins=False)
    pr_b.runcall(rec_sum, 4)
    with tempfile.TemporaryDirectory() as tmpdir:
        p3 = os.path.join(tmpdir, "s3.stats")
        pr_a.dump_stats(p3)
        st_cp = pstats.Stats(pr_a, stream=io.StringIO()).strip_dirs()
        st_py = pstats.Stats(pp, stream=io.StringIO()).strip_dirs()
        st_fl = pstats.Stats(p3, stream=io.StringIO()).strip_dirs()

    def pick_counts(st):
        return sorted((k[0], k[2], v[0], v[1]) for k, v in st.stats.items() if k[2] in ("rec_sum", "helper_add"))

    c_cp, c_py, c_fl = pick_counts(st_cp), pick_counts(st_py), pick_counts(st_fl)
    print("s3_sources_match:", c_cp == c_py == c_fl, all(r[0] == THIS_BASE for r in c_cp), c_cp)
    st_cp.add(pr_b).strip_dirs()
    print("s3_after_add:", pick_counts(st_cp))

    # ── 4. pstats.SortKey, sort_stats() valid/invalid, print_stats() ─────────
    all_sort_keys = [
        ("calls", pstats.SortKey.CALLS), ("cumulative", pstats.SortKey.CUMULATIVE),
        ("filename", pstats.SortKey.FILENAME), ("line", pstats.SortKey.LINE),
        ("name", pstats.SortKey.NAME), ("nfl", pstats.SortKey.NFL),
        ("pcalls", pstats.SortKey.PCALLS), ("stdname", pstats.SortKey.STDNAME),
        ("time", pstats.SortKey.TIME),
    ]
    print("s4_sort_keys:", [
        (sk_enum.name, st_cp.sort_stats(sk_str).sort_type == st_cp.sort_stats(sk_enum).sort_type, st_cp.sort_type)
        for sk_str, sk_enum in all_sort_keys
    ])
    print("s4_orders:", [
        [k[2] for k in st_cp.sort_stats(sk).fcn_list if k[2] in ("rec_sum", "helper_add")]
        for sk in (pstats.SortKey.NAME, pstats.SortKey.LINE, pstats.SortKey.CALLS, pstats.SortKey.PCALLS)
    ])
    print("s4_invalid_sorts:",
          err_info(st_cp.sort_stats, "not_a_valid_key"), err_info(st_cp.sort_stats, "c"),
          err_info(st_cp.sort_stats, 99), err_name(st_cp.sort_stats, object()),
          err_name(st_cp.sort_stats, "name", pstats.SortKey.CALLS))

    buf0 = io.StringIO()
    pstats.Stats(pr_a, stream=buf0).strip_dirs().sort_stats(pstats.SortKey.NAME).print_stats(0)
    txt0 = strip_timings(buf0.getvalue())
    print("s4_print0:", [ln.strip() for ln in txt0.splitlines() if ln.strip()], "(rec_sum)" not in txt0)

    buf1 = io.StringIO()
    pstats.Stats(pr_a, stream=buf1).strip_dirs().sort_stats(pstats.SortKey.NAME).print_stats("helper_add")
    txt1 = strip_timings(buf1.getvalue())
    print("s4_print_hdr:", "Ordered by: function name" in txt1,
          "ncalls  tottime  percall  cumtime  percall filename:lineno(function)" in txt1,
          "(helper_add)" in txt1, "(rec_sum)" not in txt1)

    # ── 5. trace.Trace(count=1, trace=0) runfunc & runctx line counts ────────
    tr_line = trace.Trace(count=1, trace=0)
    tr_res = tr_line.runfunc(traced_branch, [1, 2, 3, 4])
    b0 = traced_branch.__code__.co_firstlineno
    print("s5_runfunc:", tr_res, [tr_line.results().counts.get((__file__, b0 + off)) for off in (1, 2, 3, 4, 6, 7)])

    tr_ctx = trace.Trace(count=1, trace=0)
    ns_tr = {"__file__": "<t13_trace>"}
    tr_ctx.runctx(compile("x = 1\nfor i in range(3):\n    x += i\n", "<t13_trace>", "exec"), ns_tr, ns_tr)
    print("s5_runctx:", ns_tr["x"], sorted((fn, ln, cnt) for (fn, ln), cnt in tr_ctx.results().counts.items() if fn == "<t13_trace>"))

    # ── 6. trace countfuncs/countcallers, CoverageResults.update & write ─────
    tr_fn = trace.Trace(count=0, trace=0, countfuncs=1)
    tr_fn.runfunc(rec_sum, 3)
    print("s6_calledfuncs:", sorted(
        (norm_file(fn), func, cnt) for (fn, _mod, func), cnt in tr_fn.results().calledfuncs.items()
        if func in ("rec_sum", "helper_add")
    ))
    tr_cl = trace.Trace(count=0, trace=0, countcallers=1)
    tr_cl.runfunc(rec_sum, 3)
    print("s6_callers:", sorted(
        (c[2], e[2], cnt) for (c, e), cnt in tr_cl.results().callers.items()
        if c[2] in ("rec_sum", "helper_add") and e[2] in ("rec_sum", "helper_add")
    ))

    cr1 = trace.CoverageResults(counts={("m.py", 1): 2}, calledfuncs={("m.py", "m", "f"): 1}, callers={(("m.py", "m", "f"), ("m.py", "m", "g")): 2})
    cr2 = trace.CoverageResults(counts={("m.py", 1): 5, ("m.py", 2): 1}, calledfuncs={("m.py", "m", "g"): 3}, callers={(("m.py", "m", "f"), ("m.py", "m", "g")): 4})
    cr1.update(cr2)
    print("s6_update:", sorted(cr1.counts.items()), sorted(cr1.calledfuncs.items()), sorted(cr1.callers.items()))

    with tempfile.TemporaryDirectory() as tmpdir:
        out_pkl, cov_dir = os.path.join(tmpdir, "cov.pkl"), os.path.join(tmpdir, "cover")
        tr_w = trace.Trace(count=1, trace=0, outfile=out_pkl)
        tr_w.runfunc(traced_branch, [2, 3])
        tr_w.results().write_results(show_missing=False, summary=False, coverdir=cov_dir)
        cov_files = sorted(os.listdir(cov_dir))
        print("s6_write:", os.path.isfile(out_pkl), len(cov_files) == 1 and cov_files[0].endswith(".cover"),
              trace.CoverageResults(infile=out_pkl).counts.get((__file__, b0 + 7)))

    # ── 7. faulthandler enable/disable, fileno & timeout validation ──────────
    faulthandler.disable()
    print("s7_disabled:", faulthandler.is_enabled())
    with tempfile.TemporaryDirectory() as tmpdir:
        with open(os.path.join(tmpdir, "fh.log"), "w+") as fh_f:
            faulthandler.enable(file=fh_f, all_threads=False)
            en1 = faulthandler.is_enabled()
            faulthandler.enable(file=fh_f, all_threads=True)
            en2 = faulthandler.is_enabled()
            faulthandler.disable()
            print("s7_roundtrip:", en1, en2, faulthandler.is_enabled())
            faulthandler.dump_traceback_later(60.0, repeat=False, file=fh_f, exit=False)
            faulthandler.cancel_dump_traceback_later()
            faulthandler.cancel_dump_traceback_later()
            print("s7_cancel_ok:", True)

    class BadFd:
        def __init__(self, val): self.val = val
        def fileno(self): return self.val

    print("s7_file_errs:",
          err_name(faulthandler.enable, file=io.StringIO()), err_name(faulthandler.dump_traceback, file=io.StringIO()),
          err_name(faulthandler.enable, file=-1), err_name(faulthandler.enable, file=10**30),
          err_name(faulthandler.enable, file=object()), err_name(faulthandler.enable, file=1.5),
          err_name(faulthandler.enable, file=BadFd("x")), err_name(faulthandler.enable, file=BadFd(-2)))
    print("s7_timeout_errs:",
          err_name(faulthandler.dump_traceback_later, 0), err_name(faulthandler.dump_traceback_later, -1),
          err_name(faulthandler.dump_traceback_later, -0.25), err_name(faulthandler.dump_traceback_later, float("nan")),
          err_name(faulthandler.dump_traceback_later, float("inf")), err_name(faulthandler.dump_traceback_later, "bad"))

    # ── 8. faulthandler.dump_traceback live stack structure ──────────────────
    with tempfile.TemporaryDirectory() as tmpdir:
        dump_path = os.path.join(tmpdir, "tb.log")
        with open(dump_path, "w+") as df:
            fh_outer(df)
        with open(dump_path, "r") as df:
            dump_txt = df.read()
        print("s8_dump_tb:", len(dump_txt) > 0, "Stack (most recent call first):" in dump_txt,
              "in fh_inner" in dump_txt and "in fh_outer" in dump_txt,
              dump_txt.index("in fh_inner") < dump_txt.index("in fh_outer"), THIS_BASE in dump_txt)

    # ── 9. tracemalloc live lifecycle, memory tuple, snapshot, object tb ─────
    tracemalloc.stop()
    print("s9_stopped:", tracemalloc.is_tracing(), tracemalloc.get_traced_memory())
    print("s9_errs:", err_name(tracemalloc.start, 0), err_name(tracemalloc.start, -1), err_name(tracemalloc.take_snapshot))

    tracemalloc.start(4)
    print("s9_started:", tracemalloc.is_tracing(), tracemalloc.get_traceback_limit())
    fresh_lists = alloc_fresh_lists()
    mem1 = tracemalloc.get_traced_memory()
    print("s9_mem_shape:", isinstance(mem1, tuple) and len(mem1) == 2 and all(isinstance(x, int) for x in mem1) and 0 <= mem1[0] <= mem1[1])
    tracemalloc.reset_peak()
    mem2 = tracemalloc.get_traced_memory()
    print("s9_after_reset:", isinstance(mem2, tuple) and len(mem2) == 2 and 0 <= mem2[0] <= mem2[1])

    obj_tb = tracemalloc.get_object_traceback(fresh_lists[-1])
    print("s9_obj_tb:", isinstance(obj_tb, tracemalloc.Traceback) and len(obj_tb) >= 1,
          isinstance(obj_tb[0], tracemalloc.Frame), norm_file(obj_tb[0].filename) == THIS_BASE,
          isinstance(obj_tb[0].lineno, int) and obj_tb[0].lineno > 0)

    live_snap = tracemalloc.take_snapshot()
    print("s9_snap_stats:", [
        (kt, isinstance(sl, list) and len(sl) > 0, isinstance(sl[0], tracemalloc.Statistic),
         isinstance(sl[0].traceback, tracemalloc.Traceback), isinstance(sl[0].size, int) and sl[0].size >= 0,
         isinstance(sl[0].count, int) and sl[0].count >= 1)
        for kt in ("lineno", "filename", "traceback")
        for sl in (live_snap.statistics(kt),)
    ])
    tracemalloc.clear_traces()
    mem3 = tracemalloc.get_traced_memory()
    print("s9_cleared:", tracemalloc.is_tracing(), 0 <= mem3[0] <= mem3[1])
    tracemalloc.stop()
    print("s9_final_stop:", tracemalloc.is_tracing(), tracemalloc.get_traced_memory())

    # ── 10. tracemalloc.Snapshot filter_traces & compare_to determinism ──────
    s10_old = tracemalloc.Snapshot([
        (0, 1000, (("mod_a.py", 10), ("caller.py", 1)), 2),
        (0, 500, (("mod_a.py", 10), ("caller.py", 1)), 2),
        (1, 2000, (("mod_b.py", 20), ("caller.py", 2)), 2),
    ], 4)
    s10_new = tracemalloc.Snapshot([
        (0, 3000, (("mod_a.py", 10), ("caller.py", 1)), 2),
        (1, 2000, (("mod_b.py", 20), ("caller.py", 2)), 2),
        (0, 400, (("mod_c.py", 30), ("caller.py", 3)), 2),
    ], 4)
    print("s10_stats:", [(str(s.traceback), s.size, s.count) for s in s10_old.statistics("lineno")],
          [(str(s.traceback), s.size, s.count) for s in s10_old.statistics("filename")],
          [(str(s.traceback), s.size, s.count) for s in s10_old.statistics("traceback")])
    print("s10_stat_errs:", err_name(s10_old.statistics, "bad"), err_name(s10_old.statistics, "traceback", True))
    print("s10_filters:", [(len(s.traces), sum(t.size for t in s.traces)) for s in (
        s10_new.filter_traces([tracemalloc.Filter(True, "mod_a.py")]),
        s10_new.filter_traces([tracemalloc.Filter(False, "mod_b.py")]),
        s10_new.filter_traces([tracemalloc.Filter(True, "caller.py", all_frames=True)]),
        s10_new.filter_traces([tracemalloc.DomainFilter(True, 1)]),
    )])
    print("s10_diffs:", [(isinstance(d, tracemalloc.StatisticDiff), str(d.traceback), d.size, d.size_diff, d.count, d.count_diff) for d in s10_new.compare_to(s10_old, "lineno")])
finally:
    sys.setprofile(orig_profile)
    if orig_tm_tracing != tracemalloc.is_tracing():
        tracemalloc.start() if orig_tm_tracing else tracemalloc.stop()
    if orig_fh_enabled != faulthandler.is_enabled():
        faulthandler.enable() if orig_fh_enabled else faulthandler.disable()
