# CPython 3.12.3 parity suite: pickle protocol 5, PickleBuffer, builtin
# subclasses, cycles, dispatch_table, reducer_override, persistent_id/load,
# restricted find_class, _compat_pickle fix_imports, pickletools (issue #4268).

import collections
import copyreg
import io
import pickle
import pickletools
import queue

PROTOS = range(pickle.HIGHEST_PROTOCOL + 1)


def show_err(label, fn):
    try:
        res = fn()
    except BaseException as exc:
        print(label, "ERR", type(exc).__name__, str(exc))
    else:
        print(label, "OK", repr(res))


# 1. Builtin scalar subclasses (int, str, bytes) with reduce/state hooks
class TaggedInt(int):
    def __new__(cls, val, tag="i"):
        obj = super().__new__(cls, val)
        obj.tag = tag
        return obj

    def __reduce_ex__(self, proto):
        return (TaggedInt, (int(self), f"{self.tag}:p{proto}"))


class StatefulStr(str):
    def __new__(cls, text, meta=None):
        obj = super().__new__(cls, text)
        obj.meta = meta
        return obj

    def __getstate__(self):
        return {"meta": self.meta, "len": len(self)}

    def __setstate__(self, state):
        self.meta = (state["meta"], state["len"])


class CustomBytes(bytes):
    def __new__(cls, data, label="b"):
        obj = super().__new__(cls, data)
        obj.label = label
        return obj

    def __reduce__(self):
        return (CustomBytes, (bytes(self), self.label), {"extra": len(self)})

    def __setstate__(self, state):
        self.extra = state["extra"]


for proto in PROTOS:
    ti = pickle.loads(pickle.dumps(TaggedInt(42, "num"), proto))
    ss = pickle.loads(pickle.dumps(StatefulStr("hello", "m"), proto))
    cb = pickle.loads(pickle.dumps(CustomBytes(b"\x00\x01ab", "raw"), proto))
    print("s1", proto, (type(ti).__name__, int(ti), ti.tag),
          (type(ss).__name__, str(ss), ss.meta),
          (type(cb).__name__, bytes(cb), cb.label, cb.extra))


# 2. Builtin container subclasses (list, dict, tuple) with reduce/state hooks
class AnnotatedList(list):
    def __init__(self, items=(), note=""):
        super().__init__(items)
        self.note = note

    def __getstate__(self):
        return {"note": self.note}

    def __setstate__(self, state):
        self.note = "restored:" + state["note"]


class ReducedDict(dict):
    def __init__(self, *args, owner="anon", **kwargs):
        super().__init__(*args, **kwargs)
        self.owner = owner

    def __reduce_ex__(self, proto):
        return (ReducedDict, (), {"owner": f"{self.owner}:{proto}"}, None, iter(self.items()))


class NamedPair(tuple):
    def __new__(cls, a, b, label="pair"):
        obj = super().__new__(cls, (a, b))
        obj.label = label
        return obj

    def __reduce__(self):
        return (NamedPair, (self[0], self[1], self.label))


for proto in PROTOS:
    al = pickle.loads(pickle.dumps(AnnotatedList([1, 2, 3], "seq"), proto))
    rd = pickle.loads(pickle.dumps(ReducedDict([("k1", 10), ("k2", 20)], owner="me"), proto))
    np = pickle.loads(pickle.dumps(NamedPair("x", 99, "lbl"), proto))
    print("s2", proto, (type(al).__name__, list(al), al.note),
          (type(rd).__name__, list(rd.items()), rd.owner),
          (type(np).__name__, tuple(np), np.label))


# 3. Recursive and cyclic structures across protocols 0-5
class Node:
    def __init__(self, name):
        self.name = name
        self.next = None


for proto in PROTOS:
    cyc_list = ["head"]
    cyc_list.append(cyc_list)
    cyc_dict = {"tag": "root"}
    cyc_dict["self"] = cyc_dict
    n1, n2 = Node("a"), Node("b")
    n1.next, n2.next = n2, n1
    holder = []
    tup_cyc = (holder, "end")
    holder.append(tup_cyc)
    rl, rd, rn, rt = pickle.loads(pickle.dumps((cyc_list, cyc_dict, n1, tup_cyc), proto))
    print("s3", proto, rl[0], rl[1] is rl, rd["tag"], rd["self"] is rd,
          (rn.name, rn.next.name, rn.next.next is rn), (rt[1], rt[0][0] is rt))


# 4. Per-Pickler dispatch_table (copyreg-style class table & instance table)
class Box:
    def __init__(self, val):
        self.val = val


class Crate:
    def __init__(self, val):
        self.val = val


def rebuild_box(tag, val):
    return Box((tag, val))


def reduce_box_class(obj):
    return (rebuild_box, ("cls-dt", obj.val))


def reduce_box_inst(obj):
    return (rebuild_box, ("inst-dt", obj.val * 2))


class TablePickler(pickle.Pickler):
    dispatch_table = copyreg.dispatch_table.copy()
    dispatch_table[Box] = reduce_box_class


for proto in PROTOS:
    b1 = io.BytesIO()
    TablePickler(b1, proto).dump([Box(5), Crate(7)])
    r1 = pickle.loads(b1.getvalue())
    b2 = io.BytesIO()
    p2 = pickle.Pickler(b2, proto)
    p2.dispatch_table = {Box: reduce_box_inst}
    p2.dump([Box(5), Crate(7)])
    r2 = pickle.loads(b2.getvalue())
    print("s4", proto, r1[0].val, r1[1].val, r2[0].val, r2[1].val)


# 5. Pickler.reducer_override(obj): NotImplemented vs custom reduce tuples
def apply_custom_state(obj, state):
    obj.val = ("setter", state)


class OverridePickler(pickle.Pickler):
    dispatch_table = {Box: reduce_box_class}

    def reducer_override(self, obj):
        if isinstance(obj, Box):
            return (rebuild_box, ("override", obj.val + 100))
        if isinstance(obj, Crate):
            return (Crate, (obj.val,), {"via": "override-6"}, None, None, apply_custom_state)
        return NotImplemented


for proto in PROTOS:
    buf = io.BytesIO()
    OverridePickler(buf, proto).dump([Box(3), Crate(4), Node("fallback")])
    r_box, r_crate, r_node = pickle.loads(buf.getvalue())
    print("s5", proto, r_box.val, r_crate.val, r_node.name)


# 6. persistent_id / persistent_load (incl. unknown id -> UnpicklingError)
class ExternalRef:
    def __init__(self, key):
        self.key = key


DB = {"alpha": ExternalRef("alpha"), "beta": ExternalRef("beta")}


class PersPickler(pickle.Pickler):
    def __init__(self, file, protocol, rich=False):
        super().__init__(file, protocol)
        self.rich = rich

    def persistent_id(self, obj):
        if isinstance(obj, ExternalRef):
            return ("ref", obj.key) if self.rich else f"ref:{obj.key}"
        return None


class PersUnpickler(pickle.Unpickler):
    def persistent_load(self, pid):
        key = pid[1] if isinstance(pid, tuple) else pid.split(":", 1)[1]
        if key not in DB:
            raise pickle.UnpicklingError(f"unknown persistent id: {pid!r}")
        return DB[key]


for proto in PROTOS:
    rich = proto >= 1
    buf = io.BytesIO()
    PersPickler(buf, proto, rich=rich).dump([DB["alpha"], {"b": DB["beta"]}, DB["alpha"]])
    raw = buf.getvalue()
    loaded = PersUnpickler(io.BytesIO(raw)).load()
    print("s6", proto, loaded[0] is DB["alpha"], loaded[1]["b"] is DB["beta"], loaded[0] is loaded[2])
    bad_buf = io.BytesIO()
    PersPickler(bad_buf, proto, rich=rich).dump(ExternalRef("missing"))
    show_err(f"s6 unknown p{proto}", lambda d=bad_buf.getvalue(): PersUnpickler(io.BytesIO(d)).load())
    show_err(f"s6 no_hook p{proto}", lambda d=raw: pickle.loads(d))


# 7. Protocol 5 PickleBuffer: raw(), release(), errors, non-contiguous check
pb_ro = pickle.PickleBuffer(b"abcdef")
pb_rw = pickle.PickleBuffer(bytearray(b"123456"))
raw_ro, raw_rw = pb_ro.raw(), pb_rw.raw()
print("s7 raw:", bytes(raw_ro), raw_ro.readonly, raw_ro.format, raw_ro.ndim,
      bytes(raw_rw), raw_rw.readonly)
raw_rw[0] = ord("9")
print("s7 mutated:", bytes(pb_rw.raw()))
raw_ro.release()
raw_rw.release()

pb_rel = pickle.PickleBuffer(b"ephemeral")
pb_rel.release()
pb_rel.release()
show_err("s7 released raw", lambda: pb_rel.raw())
show_err("s7 released bytes", lambda: bytes(pb_rel))
show_err("s7 released dumps", lambda: pickle.dumps(pb_rel, protocol=5))

pb_nc = pickle.PickleBuffer(memoryview(b"abcdef")[::2])
show_err("s7 non_contig raw", lambda: pb_nc.raw())
show_err("s7 non_contig dumps", lambda: pickle.dumps(pb_nc, protocol=5))

pb_cast = pickle.PickleBuffer(memoryview(b"abcdefgh").cast("H"))
pb_slice = pickle.PickleBuffer(memoryview(bytearray(b"0123456789"))[2:7])
print("s7 cast/slice:", pb_cast.raw().format, pb_cast.raw().ndim, bytes(pb_cast.raw()),
      bytes(pb_slice.raw()), pb_slice.raw().readonly)


# 8. Protocol 5 out-of-band buffer_callback & buffers= (dumps/loads & Pickler)
class ZeroCopyBlob:
    def __init__(self, data):
        self.data = data

    def __reduce_ex__(self, protocol):
        if protocol >= 5:
            return (ZeroCopyBlob, (pickle.PickleBuffer(self.data),))
        return (ZeroCopyBlob, (bytes(self.data),))


blobs = [ZeroCopyBlob(b"readonly-payload"), ZeroCopyBlob(bytearray(b"writable-payload"))]
oob = []
p5_data = pickle.dumps(blobs, protocol=5, buffer_callback=oob.append)
restored = pickle.loads(p5_data, buffers=oob)
print("s8 dumps/loads:", len(oob), [bytes(b.raw()) for b in oob],
      [bytes(x.data) for x in restored], [memoryview(x.data).readonly for x in restored])

supplied = [bytearray(b"MUTABLE-NOW-RO!!"), bytearray(b"STILL-WRITABLE!!")]
restored_ro = pickle.loads(p5_data, buffers=supplied)
print("s8 readonly_enforce:",
      type(restored_ro[0].data).__name__, memoryview(restored_ro[0].data).readonly, bytes(restored_ro[0].data),
      type(restored_ro[1].data).__name__, memoryview(restored_ro[1].data).readonly, bytes(restored_ro[1].data))

small_pb = pickle.PickleBuffer(b"tiny")
large_pb = pickle.PickleBuffer(bytearray(b"LARGE-OOB-BUFFER"))
stream_oob = []


def selective_cb(buf):
    if len(buf.raw()) < 8:
        return True
    stream_oob.append(buf)
    return False


f_p5 = io.BytesIO()
pickle.Pickler(f_p5, protocol=5, buffer_callback=selective_cb).dump([small_pb, large_pb])
f_p5.seek(0)
res_sel = pickle.Unpickler(f_p5, buffers=stream_oob).load()
print("s8 selective:", len(stream_oob), [bytes(x) for x in res_sel], [type(x).__name__ for x in res_sel])


# 9. Protocol < 5 error gates for PickleBuffer & buffer_callback + bad buffers
pb_gate = pickle.PickleBuffer(b"gate")
for proto in range(5):
    show_err(f"s9 pb dumps p{proto}", lambda p=proto: pickle.dumps(pb_gate, protocol=p))
    show_err(f"s9 pb Pickler p{proto}", lambda p=proto: pickle.Pickler(io.BytesIO(), protocol=p).dump(pb_gate))
    show_err(f"s9 cb dumps p{proto}", lambda p=proto: pickle.dumps([1], protocol=p, buffer_callback=lambda b: None))
    show_err(f"s9 cb Pickler p{proto}", lambda p=proto: pickle.Pickler(io.BytesIO(), protocol=p, buffer_callback=lambda b: None))

show_err("s9 missing buffers loads", lambda: pickle.loads(p5_data))
show_err("s9 short buffers loads", lambda: pickle.loads(p5_data, buffers=[b"only-one"]))
show_err("s9 missing buffers Unpickler", lambda: pickle.Unpickler(io.BytesIO(p5_data)).load())
show_err("s9 short buffers Unpickler", lambda: pickle.Unpickler(io.BytesIO(p5_data), buffers=iter([])).load())


# 10. Restricted Unpickler.find_class sandbox across protocols 0-5
class RestrictedUnpickler(pickle.Unpickler):
    SAFE_BUILTINS = frozenset({"range", "complex", "frozenset", "slice", "object"})
    SAFE_PY2 = frozenset({"xrange", "complex", "slice", "object"})

    def find_class(self, module, name):
        if module == "builtins" and name in self.SAFE_BUILTINS:
            return super().find_class(module, name)
        if module == "__builtin__" and name in self.SAFE_PY2:
            return super().find_class(module, name)
        if module in ("copyreg", "copy_reg") and name == "_reconstructor":
            return super().find_class(module, name)
        if module == __name__ and name == "Box":
            return Box
        raise pickle.UnpicklingError(f"blocked global {module}.{name}")


for proto in PROTOS:
    for ok_obj in (range(1, 5), complex(2, 3), slice(0, 10, 2), Box("safe")):
        val = RestrictedUnpickler(io.BytesIO(pickle.dumps(ok_obj, proto))).load()
        print("s10 allow", proto, type(val).__name__, val.val if isinstance(val, Box) else val)
    for bad_obj in (eval, Crate("blocked")):
        data = pickle.dumps(bad_obj, proto)
        show_err(f"s10 block p{proto} {type(bad_obj).__name__}", lambda d=data: RestrictedUnpickler(io.BytesIO(d)).load())

for label, payload in (
    ("proto0_GLOBAL", b"cos\nsystem\n(Vecho\ntR."),
    ("proto4_STACK_GLOBAL", b"\x80\x04\x8c\x02os\x8c\x06system\x93\x8c\x04echo\x85R."),
    ("proto5_STACK_GLOBAL", b"\x80\x05\x8c\x02os\x8c\x06system\x93\x8c\x04echo\x85R."),
):
    show_err(f"s10 os.system {label}", lambda d=payload: RestrictedUnpickler(io.BytesIO(d)).load())


# 11. fix_imports=True/False with _compat_pickle Python 2 -> 3 remappings
py2_globals = [
    ("copy_reg._reconstructor", b"ccopy_reg\n_reconstructor\n.", copyreg._reconstructor),
    ("__builtin__.xrange", b"c__builtin__\nxrange\n(I0\nI4\nI1\ntR.", range(4)),
    ("UserDict.UserDict", b"cUserDict\nUserDict\n.", collections.UserDict),
    ("Queue.Queue", b"cQueue\nQueue\n.", queue.Queue),
    ("cPickle.UnpicklingError", b"ccPickle\nUnpicklingError\n.", pickle.UnpicklingError),
    ("exceptions.ValueError", b"cexceptions\nValueError\n.", ValueError),
]
for label, payload, expected in py2_globals:
    res_true = pickle.loads(payload, fix_imports=True)
    print("s11 fix=True", label, res_true is expected or res_true == expected)
    show_err(f"s11 fix=False {label}", lambda d=payload: pickle.loads(d, fix_imports=False))

for proto in (0, 1, 2, 3):
    for fix in (True, False):
        d_q = pickle.dumps(queue.Queue, proto, fix_imports=fix)
        d_ud = pickle.dumps(collections.UserDict, proto, fix_imports=fix)
        d_r = pickle.dumps(range(3), proto, fix_imports=fix)
        print("s11 dump", proto, fix, b"Queue" in d_q, b"UserDict" in d_ud, b"xrange" in d_r)


# 12. pickletools.genops() across protocols 0-5 (incl. proto 5 & persistent)
sample_payload = [1, "hi", b"xy", (2, 3), {"a": True, "b": None}]
for proto in PROTOS:
    raw = pickle.dumps(sample_payload, protocol=proto)
    ops = [(op.name, arg) for op, arg, _ in pickletools.genops(raw)]
    positions = [pos for _, _, pos in pickletools.genops(raw)]
    print("s12 genops", proto, ops, positions == sorted(positions))

p5_ops_data = pickle.dumps(
    [bytearray(b"ba"), pickle.PickleBuffer(b"ro"), pickle.PickleBuffer(bytearray(b"rw"))],
    protocol=5,
    buffer_callback=lambda b: False,
)
print("s12 p5_ops:", [(op.name, arg) for op, arg, _ in pickletools.genops(p5_ops_data)])


# 13. pickletools.dis() exact disassembly across protocols 0-5
small_obj = {"k": [1, "v"], "t": (True, None)}
for proto in PROTOS:
    buf = io.StringIO()
    pickletools.dis(pickle.dumps(small_obj, protocol=proto), out=buf)
    print(f"--- s13 dis p{proto} ---")
    print(buf.getvalue(), end="")

buf_p5 = io.StringIO()
pickletools.dis(p5_ops_data, out=buf_p5, indentlevel=2, annotate=1)
print("--- s13 dis p5 oob annotated ---")
print(buf_p5.getvalue(), end="")


# 14. pickletools.optimize() across protocols 0-5 (incl. proto 5 OOB)
for proto in PROTOS:
    shared = ["shared-node", 7]
    graph = [shared, {"ref": shared, "other": (1, 2, "txt")}, [shared]]
    raw = pickle.dumps(graph, protocol=proto)
    opt = pickletools.optimize(raw)
    opt2 = pickletools.optimize(opt)
    back = pickle.loads(opt)
    print("s14 opt", proto, len(opt) <= len(raw), opt == opt2, back == graph,
          back[0] is back[1]["ref"] and back[0] is back[2][0],
          [(op.name, arg) for op, arg, _ in pickletools.genops(opt)])

opt_p5 = pickletools.optimize(p5_ops_data)
back_p5 = pickle.loads(opt_p5, buffers=[b"ro", bytearray(b"rw")])
print("s14 opt_p5:", len(opt_p5) <= len(p5_ops_data), opt_p5 == pickletools.optimize(opt_p5),
      (back_p5[0], bytes(back_p5[1]), bytes(back_p5[2])))

# Small-frame threshold (<4 bytes omits FRAME) and >64KB frameless chunk boundary
for p in (4, 5):
    for small in (None, True, 1, "a"):
        raw_s = pickle.dumps(small, protocol=p)
        opt_s = pickletools.optimize(raw_s)
        print("s14 small_frame", p, repr(small), opt_s, len(opt_s) <= len(raw_s))
    big = [b"a" * 70000, bytearray(b"b" * 70000)]
    raw_b = pickle.dumps(big, protocol=p)
    opt_b = pickletools.optimize(raw_b)
    print("s14 big_frame", p, len(raw_b), len(opt_b), len(opt_b) <= len(raw_b), pickle.loads(opt_b) == big)
