"""Parity: object-pool recycling identity, attribute-cleanliness, and weakref/__del__ (#4262).

Exercises allocate -> mutate -> drop -> explicit gc.collect() -> reallocate loops
across POOL_USER_FUNCTION (+ POOL_PENDING_ANNOTS / POOL_FN_DEFAULTS), POOL_SET,
POOL_LIST, POOL_DICT, POOL_BYTES / SmallBytes, and POOL_INSTANCE_* (plain, __slots__,
exceptions), plus __del__ resurrection and live-object boolean identity invariants.
Never prints raw id() addresses or hash values.
"""
import gc, inspect, io, types, weakref


class CollKey:
    def __init__(self, tag, bucket): self.tag, self.bucket, self.ref = tag, bucket, None
    def __hash__(self): return self.bucket
    def __eq__(self, other): return isinstance(other, CollKey) and self.tag == other.tag


class PlainA: pass
class PlainB: pass
class SlotsOnly: __slots__ = ("a", "b", "c", "d", "e")
class SlotsWeak: __slots__ = ("x", "y", "__weakref__")
class CycRef(weakref.ref): pass
def _alt_code(p, q=0): return p - q
def _kw_cap(**kw): return kw


# ── S1: POOL_USER_FUNCTION attribute, override, annotation & defaults cleanliness ──
def s1_fn_clean():
    ok, memo_vals = True, []
    for i in range(120):
        def f5(a=i, b=i + 1, c=i + 2, d=i + 3, e=i + 4, *, kw=f"k{i}") -> int:
            """doc_f5"""
            return a + b + c + d + e + len(kw)
        def f_ann(p: int = i, q: str = "x", r: float = 1.0, s: bytes = b"a", t: bool = True) -> int:
            """doc_ann"""
            return p + len(q)
        def f_gen(n=i): yield n
        def f_rebind(p, q=1): return p + q
        def f_pure(x): return x + i

        if (f5.__name__ != "f5" or f5.__qualname__ != "s1_fn_clean.<locals>.f5"
                or f5.__doc__ != "doc_f5" or f5.__module__ != __name__
                or f5.__defaults__ != (i, i + 1, i + 2, i + 3, i + 4)
                or f5.__kwdefaults__ != {"kw": f"k{i}"} or f5.__dict__ != {}
                or f5.__type_params__ != () or f5.__closure__ is not None
                or f5() != 5 * i + 10 + len(f"k{i}")):
            ok = False
        if i % 2 == 0:
            if f_ann.__annotations__ != {"p": int, "q": str, "r": float, "s": bytes, "t": bool, "return": int}:
                ok = False
            f_ann.__annotations__["leaked"] = i
        if inspect.iscoroutinefunction(f_gen) or (f_gen.__code__.co_flags & 0x100) or list(f_gen()) != [i] or f_rebind(5, 2) != 7:
            ok = False
        memo_vals.append((f_pure(10), f_pure(10)))

        # Mutate every mutable slot/override before dropping to POOL_USER_FUNCTION
        f5.__name__, f5.__qualname__ = f"mut_{i}", f"mut_q_{i}"
        f5.__doc__, f5.__module__ = f"mut_doc_{i}", f"mut_mod_{i}"
        f5.__defaults__, f5.__kwdefaults__ = (99, 98, 97, 96, 95), {"kw": "mut"}
        f5.__type_params__, f5.custom = (f"T{i}",), [i]
        old_dict = f5.__dict__
        f5.__dict__ = {"replaced": i}
        f_rebind.__code__ = _alt_code.__code__
        types.coroutine(f_gen)
        if f_rebind(5, 2) != 3 or not (f_gen.__code__.co_flags & 0x100): ok = False
        if i % 3 == 0:
            del f5.__doc__, f5.__module__, f5.__defaults__, f5.__kwdefaults__, f_ann.__annotations__
        del f5, f_ann, f_gen, f_rebind, f_pure, old_dict
        if i % 40 == 39: gc.collect()
    gc.collect()
    print("S1_fn_clean:", ok, memo_vals[0], memo_vals[60], memo_vals[-1], len(memo_vals))


# ── S2: POOL_USER_FUNCTION closures, cell detachment & weakref non-resurrection ──
def s2_fn_closures_weakref():
    cb_log, dead_refs, ok = [], [], True
    for i in range(150):
        c0, c1, c2, c3 = i, i + 10, i + 20, i + 30
        def closed():
            nonlocal c0, c1, c2, c3
            c0 += 1
            return (c0, c1, c2, c3)
        if closed() != (i + 1, i + 10, i + 20, i + 30) or len(closed.__closure__) != 4: ok = False
        if i % 3 == 0:
            tmp_r = weakref.ref(closed); ok = ok and (tmp_r() is closed); del tmp_r
        elif i % 3 == 1:
            dead_refs.extend((weakref.ref(closed, lambda r, k=i: cb_log.append((k, 1))),
                              weakref.ref(closed, lambda r, k=i: cb_log.append((k, 2)))))
        else:
            cyc_ref = None
            def cyc_fn(): return cyc_ref
            cyc_ref = cyc_fn; cyc_fn.loop = cyc_fn
            dead_refs.append(weakref.ref(cyc_fn, lambda r, k=i: cb_log.append((k, 3))))
            del cyc_fn, cyc_ref
        del closed
    gc.collect()
    churn = []
    for i in range(200):
        v = i * 3
        def fresh_closed(x=i): return x + v
        def fresh_plain(x=i): return x
        if (fresh_plain.__closure__ is not None or fresh_plain.__dict__ != {}
                or weakref.getweakrefcount(fresh_closed) != 0 or weakref.getweakrefcount(fresh_plain) != 0
                or fresh_closed() != i * 4 or fresh_plain() != i): ok = False
        churn.extend((fresh_closed, fresh_plain))
    all_dead = all(r() is None for r in dead_refs)
    lifo_ok = all(cb_log[j][1] == 2 and cb_log[j + 1][1] == 1
                  for j in range(len(cb_log) - 1) if cb_log[j][0] == cb_log[j + 1][0])
    churn.clear(); gc.collect()
    print("S2_fn_closure_wr:", ok, all_dead, lifo_ok, len(dead_refs), len(cb_log))


# ── S3: POOL_SET heavy mutation, custom hash keys, weakrefs & re-entrant __del__ ──
def s3_set_pool():
    reentrant = [0]
    class ReentrantKey:
        def __init__(self, tag): self.tag = tag
        def __hash__(self): return self.tag % 7
        def __eq__(self, other): return isinstance(other, ReentrantKey) and self.tag == other.tag
        def __del__(self):
            tmp = {1, 2, 3, self.tag}
            tmp.discard(2)
            if len(tmp) >= 2: reentrant[0] += 1

    cb_count, dead_refs, ok = [0], [], True
    for i in range(200):
        if i % 4 == 0:
            s = set(range(i % 20 + 1))
            s.add(CollKey(i, 1)); s.add(CollKey(i + 1000, 1)); s.discard(0)
            tmp_r = weakref.ref(s); del tmp_r  # allow POOL_SET recycle
        elif i % 4 == 1:
            s = set(list(range(140))); s.remove(50)  # > POOL_SET_MAX_CAP (128)
            dead_refs.append(weakref.ref(s, lambda r: cb_count.__setitem__(0, cb_count[0] + 1)))
        elif i % 4 == 2:
            k = CollKey(i, i % 5); s = {k, (i, "t")}; k.ref = s
            dead_refs.append(weakref.ref(s, lambda r: cb_count.__setitem__(0, cb_count[0] + 1)))
            del k
        else: s = {ReentrantKey(i), i, f"s{i}"}
        del s
        if i % 50 == 49: gc.collect()
    gc.collect()
    fresh = [set(), {1, 2}, set([3, 4, 5]), set((6, 7))]
    for i in range(64):
        fs = set()
        if len(fs) != 0 or weakref.getweakrefcount(fs) != 0: ok = False
        fs.add(i); ok = ok and (fs == {i}); fresh.append(fs)
    all_dead = all(r() is None for r in dead_refs); fresh.clear()
    print("S3_set_pool:", ok, all_dead, len(dead_refs), cb_count[0], reentrant[0])


# ── S4: POOL_LIST & POOL_DICT small/large recycle, key-table modes & cycles ──
def s4_list_dict_pool():
    ok = True
    for i in range(300):
        ls = [i, i + 1, i + 2]; ls.extend((i + 3, i + 4)); ls.pop()
        ll = list(range(24)); ll.clear()
        du = {"a": i, "b": i + 1, "c": i + 2}; del du["b"]
        di = {1: i, 2: i + 1, 3: i + 2}
        dm = {"x": 1, CollKey(i, 3): 2, CollKey(i + 500, 3): 3}; del dm["x"]
        dkw = _kw_cap()
        if dkw != {} or len(dkw) != 0: ok = False
        if i % 15 == 0:
            cyc_l, cyc_d = [], {}
            cyc_l.append(cyc_l); cyc_d["self"] = cyc_d
            dbig = {j: j for j in range(100)}
            del cyc_l, cyc_d, dbig
        del ls, ll, du, di, dm, dkw
        if i % 60 == 59: gc.collect()
    gc.collect()
    for i in range(64):
        fl, fd, fk = [], {}, dict.fromkeys(("a", "b"), i)
        if fl != [] or fd != {} or "p,q,r".split(",") != ["p", "q", "r"] or fk != {"a": i, "b": i} or list(fk) != ["a", "b"] or _kw_cap() != {}:
            ok = False
    print("S4_list_dict_pool:", ok)


# ── S5: POOL_BYTES & SmallBytes across all length bands (0, 1, 2..31, 32..128, 129+) ──
def s5_bytes_pool():
    ok, bands = True, (0, 1, 2, 15, 31, 32, 48, 96, 128, 129, 200)
    for i in range(240):
        n, fill = bands[i % len(bands)], (i % 251) + 1
        b1 = bytes(bytearray([fill] * n))
        b2 = bytes([fill]) * n
        b3 = io.BytesIO(b1).getvalue()
        if len(b1) != n or b1 != b2 or b1 != b3 or hash(b1) != hash(b2): ok = False
        del b1, b2, b3
        short_n = 32 + (i % 33)
        bs = bytes(bytearray(range(short_n)))
        if len(bs) != short_n or list(bs) != list(range(short_n)): ok = False
        del bs
        if i % 80 == 79: gc.collect()
    gc.collect()
    print("S5_bytes_pool:", ok)


# ── S6: POOL_INSTANCE_PLAIN, POOL_INSTANCE_AUX (__slots__), & EXC/STOP_ITER ──
def s6_instance_pools():
    cb_count, dead_refs, dead_cls, ok = [0], [], [], True
    for i in range(180):
        pa = PlainA(); pa.x, pa.y = i, f"v{i}"
        if i % 3 == 0: pa.__dict__["z"] = i
        elif i % 3 == 1:
            for k in range(20): setattr(pa, f"k{k}", k)
        else: pa.__dict__ = {"rep": i}
        if i % 2 == 0: tmp_r = weakref.ref(pa); del tmp_r
        else: dead_refs.append(weakref.ref(pa, lambda r: cb_count.__setitem__(0, cb_count[0] + 1)))
        del pa
        pb = PlainB()
        if pb.__dict__ != {} or hasattr(pb, "x") or hasattr(pb, "rep") or weakref.getweakrefcount(pb) != 0: ok = False
        del pb
        so = SlotsOnly(); so.a, so.b, so.c, so.d, so.e = i, i + 1, i + 2, i + 3, i + 4; del so
        so2 = SlotsOnly()
        if any(hasattr(so2, a) for a in ("a", "b", "c", "d", "e")): ok = False
        del so2
        sw = SlotsWeak(); sw.x, sw.y = i, [i]
        if i % 2 == 0: tmp_r = weakref.ref(sw); del tmp_r
        else: dead_refs.append(weakref.ref(sw, lambda r: cb_count.__setitem__(0, cb_count[0] + 1)))
        del sw
        sw2 = SlotsWeak()
        if hasattr(sw2, "x") or hasattr(sw2, "y") or weakref.getweakrefcount(sw2) != 0: ok = False
        del sw2

        try: raise ValueError(f"e{i}", i)
        except ValueError as err: err.extra = i
        ve = ValueError()
        if ve.args != () or ve.__traceback__ is not None or ve.__dict__ != {}: ok = False
        try: raise StopIteration(i)
        except StopIteration as si: si.note_attr = i
        si2 = StopIteration()
        if si2.args != () or si2.value is not None or si2.__traceback__ is not None or si2.__dict__ != {}: ok = False
        if i % 30 == 0:
            class LocalDyn: pass
            dead_cls.append(weakref.ref(LocalDyn))
            loc = LocalDyn(); loc.v = i; del loc, LocalDyn
        if i % 60 == 59: gc.collect()
    gc.collect()
    print("S6_inst_pool:", ok, all(r() is None for r in dead_refs),
          all(r() is None for r in dead_cls), len(dead_refs), cb_count[0])


# ── S7: __del__ resurrection interleaved with pooled drops & is_finalized reset ──
def s7_del_resurrection():
    resurrected, del_calls = [], []
    class Resurrector:
        def __init__(self, tag): self.tag = tag
        def __del__(self):
            del_calls.append(self.tag)
            resurrected.append(self)
            _l, _d, _s, _p = [self.tag, 1], {"t": self.tag}, {self.tag, 99}, PlainA()
            _p.v = self.tag

    for i in range(40):
        r = Resurrector(i); del r
        for j in range(8):
            p, s, b = PlainA(), {j, i}, bytes(bytearray([65] * 40))
            p.n = j
            def f_tmp(x=j): return x
            del p, s, b, f_tmp
    gc.collect()

    new_batch = [PlainA() for _ in range(40)] + [Resurrector(1000 + i) for i in range(10)]
    distinct_self = len({id(x) for x in resurrected}) == len(resurrected)
    distinct_new = all(a is not b and id(a) != id(b) for a in resurrected for b in new_batch)
    before = len(del_calls)
    resurrected.clear(); gc.collect()
    pep442_once = (len(del_calls) == before)
    new_batch.clear(); gc.collect(); resurrected.clear(); gc.collect()

    dyn_hits = []
    class DynDel:
        def __del__(self): dyn_hits.append("old"); resurrected.append(self)
    dd = DynDel(); del dd; gc.collect()
    del DynDel.__del__
    resurrected.clear(); gc.collect()  # finalized shell may now enter POOL_INSTANCE_PLAIN

    class FreshDel:
        def __init__(self, k): self.k = k
        def __del__(self): dyn_hits.append(self.k)
    for k in range(32):
        fd_inst = FreshDel(k); del fd_inst
    gc.collect()

    # Refcount-0 vs cycle resurrection weakref semantics (PEP 442)
    rc_w_cbs, cyc_w_cbs = [], []
    r1 = Resurrector(2001)
    w_rc = weakref.ref(r1, lambda r: rc_w_cbs.append(1))
    del r1; gc.collect()
    rc_wr_alive = (w_rc() is resurrected[-1] and len(rc_w_cbs) == 0)
    resurrected.clear(); gc.collect()
    rc_wr_dead = (w_rc() is None and len(rc_w_cbs) == 1)
    r2 = Resurrector(2002); r2.loop = r2
    w_cy = weakref.ref(r2, lambda r: cyc_w_cbs.append(1))
    del r2; gc.collect()
    cyc_wr_dead = (w_cy() is None and len(cyc_w_cbs) == 1 and len(resurrected) == 1)
    resurrected.clear(); gc.collect()
    print("S7_del_resurrect:", distinct_self, distinct_new, pep442_once,
          before, len(dyn_hits), dyn_hits[0], dyn_hits[-1], rc_wr_alive, rc_wr_dead, cyc_wr_dead)


# ── S8: Cross-pool live-object boolean identity invariants, BoundMethod & weakref cycles ──
def s8_identity_invariants():
    gc.collect()
    live = []
    for i in range(40):
        def lf(x=i): return x
        pa, sw = PlainA(), SlotsWeak()
        pa.v, sw.x = i, i
        live.extend((lf, {i, i + 100}, [i, i + 1], {"k": i},
                     bytes(bytearray([66] * (32 + i))), pa, sw, ValueError(i)))
    id_set_ok = (len({id(x) for x in live}) == len(live))
    pairwise_ok = all(
        (live[idx] is live[idx]) and (id(live[idx]) == id(live[idx]))
        and (live[idx] is not live[(idx + 1) % len(live)])
        and (id(live[idx]) != id(live[(idx + 1) % len(live)]))
        for idx in range(len(live))
    )
    dedup_ok = all(
        (w1 := weakref.ref(o)) is weakref.ref(o) and w1 is not weakref.ref(o, lambda r: None) and w1() is o
        for o in (live[0], live[1], live[5], live[6])
    )
    refcnt_cbs, gc_cyc_cbs = [], []
    for i in range(30):
        o1 = PlainA(); o1.w = weakref.ref(o1, lambda r, k=i: refcnt_cbs.append(k)); del o1
        o2 = PlainA()
        w2 = CycRef(o2, lambda r, k=i: gc_cyc_cbs.append(k))
        w2.keep = o2; o2.w = w2  # genuine cycle including weakref -> bpo-38006 suppresses callback
        del o2, w2
    # BoundMethod weakrefs across POOL_OPAQUE churn + gc.is_tracked on recycled containers
    bm_host, bm_refs, bm_cbs = CollKey(0, 0), [], []
    for i in range(160):
        bm = bm_host.__hash__
        bm_refs.append(weakref.ref(bm, lambda r, k=i: bm_cbs.append(k)))
        del bm
    bm_live = [bm_host.__hash__ for _ in range(160)]
    bm_ok = all(r() is None for r in bm_refs) and len(bm_cbs) == 160 and len({id(b) for b in bm_live}) == 160
    tracked = (gc.is_tracked({}), gc.is_tracked({"a": 1}), gc.is_tracked({"a": []}), gc.is_tracked(set()), gc.is_tracked([]))
    bm_live.clear(); gc.collect(); live.clear(); gc.collect()
    print("S8_identity_invariants:", id_set_ok, pairwise_ok, dedup_ok, len(refcnt_cbs), len(gc_cyc_cbs), bm_ok, tracked)


for _fn in (s1_fn_clean, s2_fn_closures_weakref, s3_set_pool, s4_list_dict_pool,
            s5_bytes_pool, s6_instance_pools, s7_del_resurrection, s8_identity_invariants):
    _fn()
