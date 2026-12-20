# Dedicated shelve and dbm.dumb round-trip parity suite (issue #4269, T10).
# Covers CRUD/reopen, writeback/sync, pickle protocols 0..5, flag modes, views,
# closed-shelf errors, context manager, custom Shelf/keyencoding/BsdDbShelf, dbm.dumb.
import collections.abc
import dbm
import dbm.dumb
import os
import shelve
import tempfile


def assert_raises(exc_type, fn):
    try:
        fn()
    except exc_type as exc:
        return exc
    raise AssertionError(f"expected {exc_type}")


with tempfile.TemporaryDirectory(prefix="pyrust_t10_shelve_") as tmpdir:
    # 1. CRUD, MutableMapping ops, and reopen persistence
    p1 = os.path.join(tmpdir, "s1_crud")
    with shelve.open(p1, "c") as s:
        assert isinstance(s, (collections.abc.MutableMapping, shelve.Shelf, shelve.DbfilenameShelf))
        assert isinstance(s, collections.abc.MutableMapping) and isinstance(s, shelve.DbfilenameShelf)
        assert len(s) == 0
        s["a"], s["b"], s["c"] = 1, "two", [10, 20]
        s["a"] = 100
        assert s["a"] == 100 and "a" in s and "z" not in s and len(s) == 3
        assert s.get("b") == "two" and s.get("z") is None and s.get("z", -1) == -1
        assert s.setdefault("a", 999) == 100 and s.setdefault("d", 4) == 4 and s["d"] == 4
        assert s.pop("b") == "two" and "b" not in s and s.pop("missing", "fb") == "fb"
        assert_raises(KeyError, lambda: s.pop("missing"))
        del s["c"]
        assert "c" not in s and len(s) == 2
        pk, pv = s.popitem()
        assert (pk, pv) in {("a", 100), ("d", 4)} and pk not in s and len(s) == 1
        s.update({"x": 10}, y=20)
        expected_s1 = sorted(s.items())
    with shelve.open(p1, "r") as s:
        assert sorted(s.items()) == expected_s1
    with shelve.open(p1, "w") as s:
        s.clear()
        assert len(s) == 0
    with shelve.open(p1, "r") as s:
        assert len(s) == 0 and list(s) == []
    print("1_crud_roundtrip_ok", len(expected_s1))

    # 2. writeback=False vs writeback=True, nested mutations, sync(), cache invalidation
    p2 = os.path.join(tmpdir, "s2_writeback")
    with shelve.open(p2, "n", writeback=False) as s:
        s["lst"], s["cfg"] = [1, 2], {"nested": {"k": "v1"}}
        s["lst"].append(99)
        s["cfg"]["nested"]["k"] = "mutated"
        s.setdefault("sd", []).append(123)
        s.sync()
        assert s.cache == {} and s["lst"] == [1, 2] and s["cfg"]["nested"]["k"] == "v1" and s["sd"] == []
    with shelve.open(p2, "r") as s:
        assert s["lst"] == [1, 2] and s["cfg"]["nested"]["k"] == "v1" and s["sd"] == []
    with shelve.open(p2, "w", writeback=True) as s:
        s["lst"].append(3)
        s["cfg"]["nested"]["k"] = "v2"
        assert sorted(s.cache.keys()) == ["cfg", "lst"]
        s.sync()
        assert s.cache == {}
        s["lst"].append(4)
        s.setdefault("sd2", []).append(7)
        assert sorted(s.cache.keys()) == ["lst", "sd2"]
    with shelve.open(p2, "r") as s:
        assert s["lst"] == [1, 2, 3, 4] and s["cfg"]["nested"]["k"] == "v2" and s["sd2"] == [7]
    print("2_writeback_sync_ok")

    # 3. Pickle protocols 0..5 round-trip with complex nested builtin types
    payload = {
        "none": None, "bools": (True, False), "ints": [0, -42, 10**30],
        "floats": [0.0, -3.25], "complex": complex(1.5, -2.5),
        "text": "caf\xe9 \u65e5\u672c\u8a9e", "bytes": b"\x00\x01\xfe\xff",
        "ba": bytearray(b"mut\x00bytes"), "sets": ({1, 2, 3}, frozenset({"a", "b"})),
        "nested": {"t": (1, [2, {"k": (3, 4)}])},
    }
    for proto in range(6):
        pp = os.path.join(tmpdir, f"s3_proto_{proto}")
        with shelve.open(pp, "n", protocol=proto) as s:
            assert s._protocol == proto
            s["data"] = payload
        with shelve.open(pp, "r") as s:
            got = s["data"]
            assert got == payload and type(got["ba"]) is bytearray
            assert type(got["sets"][1]) is frozenset and type(got["complex"]) is complex
    print("3_protocols_0_5_ok")

    # 4. Flag modes ('c', 'n', 'r', 'w') and missing-file / read-only errors
    missing_p = os.path.join(tmpdir, "s4_missing")
    assert_raises(dbm.error, lambda: shelve.open(missing_p, "r"))
    assert_raises(dbm.error, lambda: shelve.open(missing_p, "w"))
    p4 = os.path.join(tmpdir, "s4_flags")
    with shelve.open(p4, "c") as s:
        s["k1"] = "v1"
    with shelve.open(p4, "c") as s:
        assert s["k1"] == "v1"
        s["k2"] = "v2"
    with shelve.open(p4, "w") as s:
        assert sorted(s.keys()) == ["k1", "k2"]
        s["k1"] = "v1_updated"
    with shelve.open(p4, "r") as s:
        assert s["k1"] == "v1_updated" and s["k2"] == "v2"
        assert_raises(dbm.error, lambda: s.__setitem__("k3", "nope"))
        assert_raises(dbm.error, lambda: s.__delitem__("k1"))
    with shelve.open(p4, "n") as s:
        assert len(s) == 0
    with shelve.open(p4, "r") as s:
        assert len(s) == 0
    print("4_flag_modes_ok")

    # 5. KeysView, ValuesView, ItemsView
    p5 = os.path.join(tmpdir, "s5_views")
    with shelve.open(p5, "n") as s:
        s["b"], s["a"], s["c"] = 2, 1, 3
        kv, vv, iv = s.keys(), s.values(), s.items()
        assert isinstance(kv, collections.abc.KeysView)
        assert isinstance(vv, collections.abc.ValuesView)
        assert isinstance(iv, collections.abc.ItemsView)
        assert len(kv) == len(vv) == len(iv) == 3
        assert sorted(kv) == ["a", "b", "c"] and sorted(vv) == [1, 2, 3]
        assert sorted(iv) == [("a", 1), ("b", 2), ("c", 3)]
        assert "a" in kv and "z" not in kv and 2 in vv and 99 not in vv
        assert ("b", 2) in iv and ("b", 99) not in iv
        s["d"] = 4
        del s["a"]
        assert len(kv) == 3 and "d" in kv and "a" not in kv
        assert sorted(iv) == [("b", 2), ("c", 3), ("d", 4)]
    print("5_views_ok")

    # 6. Closed-shelf error handling
    p6 = os.path.join(tmpdir, "s6_closed")
    s6 = shelve.open(p6, "n")
    s6["a"] = 1
    s6.close()
    s6.close()
    s6.sync()
    assert repr(s6.dict) == "<Closed Dictionary>"
    it6 = iter(s6)  # Shelf.__iter__ is a generator; raises ValueError on next()
    for op in (
        lambda: s6["a"], lambda: s6.__setitem__("a", 2), lambda: s6.__delitem__("a"),
        lambda: len(s6), lambda: "a" in s6, lambda: s6.get("a"), lambda: s6.get("a", "fb"),
        lambda: next(it6), lambda: list(s6), lambda: list(s6.keys()), lambda: len(s6.keys()),
        lambda: "a" in s6.keys(), lambda: list(s6.items()), lambda: list(s6.values()),
        lambda: s6.pop("a"), lambda: s6.pop("a", None), lambda: s6.popitem(),
        lambda: s6.setdefault("a", 1), lambda: s6.clear(),
    ):
        assert_raises(ValueError, op)
    print("6_closed_errors_ok")

    # 7. Context manager lifecycle and automatic close/flush on exception
    p7 = os.path.join(tmpdir, "s7_ctx")
    with shelve.open(p7, "n", writeback=True) as s7:
        s7["items"] = [1]
    assert_raises(ValueError, lambda: len(s7))
    caught = False
    try:
        with shelve.open(p7, "w", writeback=True) as s7b:
            s7b["items"].append(2)
            raise RuntimeError("abort_inside_with")
    except RuntimeError as e:
        caught = str(e) == "abort_inside_with"
    assert caught and assert_raises(ValueError, lambda: s7b["items"]) is not None
    with shelve.open(p7, "r") as s7c:
        assert s7c["items"] == [1, 2]
    print("7_context_manager_ok")

    # 8. In-memory Shelf, keyencoding/non-ASCII keys, Shelf(dbm.dumb), BsdDbShelf
    mem_utf8 = {}
    sh_u = shelve.Shelf(mem_utf8, writeback=True)
    sh_u["caf\xe9"], sh_u["\u65e5\u672c\u8a9e"], sh_u["\u043a\u043b\u044e\u0447"] = 1, [2], {"ok": True}
    assert "caf\xe9".encode("utf-8") in mem_utf8 and "\u65e5\u672c\u8a9e".encode("utf-8") in mem_utf8
    sh_u["\u65e5\u672c\u8a9e"].append(3)
    sh_u.sync()
    assert sorted(sh_u.keys()) == ["caf\xe9", "\u043a\u043b\u044e\u0447", "\u65e5\u672c\u8a9e"]
    sh_u.close()

    mem_l1 = {}
    sh_l1 = shelve.Shelf(mem_l1, keyencoding="latin-1")
    sh_l1["na\xefve"] = "ok"
    assert b"na\xefve" in mem_l1
    assert_raises(UnicodeEncodeError, lambda: sh_l1.__setitem__("\u65e5", 1))
    sh_l1.close()

    p8_dumb = os.path.join(tmpdir, "s8_dumb_shelf")
    with shelve.Shelf(dbm.dumb.open(p8_dumb, "n"), writeback=True) as sd:
        sd["\u03b1"] = {"n": [10]}
        sd["\u03b1"]["n"].append(20)
    with shelve.Shelf(dbm.dumb.open(p8_dumb, "r")) as sd:
        assert sd["\u03b1"] == {"n": [10, 20]}

    class OrderedBsd(dict):
        def _ord(self): return sorted(self.items())
        def first(self): self._i = 0; return self._ord()[0]
        def last(self): items = self._ord(); self._i = len(items) - 1; return items[self._i]
        def __next__(self): self._i += 1; return self._ord()[self._i]
        def previous(self): self._i -= 1; return self._ord()[self._i]
        def set_location(self, key):
            for idx, pair in enumerate(self._ord()):
                if pair[0] >= key:
                    self._i = idx
                    return pair
            raise KeyError(key)

    bsd = shelve.BsdDbShelf(OrderedBsd())
    bsd["b"], bsd["a"], bsd["caf\xe9"] = 2, 1, 3
    assert bsd.first() == ("a", 1) and bsd.next() == ("b", 2)
    assert bsd.last() == ("caf\xe9", 3) and bsd.previous() == ("b", 2)
    assert bsd.set_location(b"b") == ("b", 2)
    bsd.close()
    print("8_shelf_encoding_bsddb_ok")

    # 9. Direct dbm.dumb round-trip
    assert dbm.dumb.error is OSError
    p9 = os.path.join(tmpdir, "s9_dumb")
    assert_raises(dbm.dumb.error, lambda: dbm.dumb.open(p9, "r"))
    assert_raises(dbm.dumb.error, lambda: dbm.dumb.open(p9, "w"))
    assert_raises(ValueError, lambda: dbm.dumb.open(p9, "x"))
    with dbm.dumb.open(p9, "n") as d:
        assert isinstance(d, collections.abc.MutableMapping)
        d["str_k"], d[b"bin_k\x00\xff"] = "str_v", b"bin_v\x00\x01\xff"
        d["caf\xe9"], d["big"] = "na\xefve", b"B" * 1100
        assert d["str_k"] == b"str_v" and d[b"str_k"] == b"str_v"
        assert d["caf\xe9"] == "na\xefve".encode("utf-8")
        sd_str, sd_bytes = d.setdefault("sd_s", "hello"), d.setdefault("sd_b", b"world")
        assert sd_str == "hello" and type(sd_str) is str and d["sd_s"] == b"hello"
        assert sd_bytes == b"world" and type(sd_bytes) is bytes
        d["big"], d["str_k"] = b"tiny", b"Z" * 1200  # shrink + grow overwrites
        del d["sd_b"]
        d.sync()
        keys_before = d.keys()
    assert dbm.whichdb(p9) == "dbm.dumb"
    with dbm.dumb.open(p9, "r") as d:
        assert d.keys() == keys_before and d["str_k"] == b"Z" * 1200 and d["big"] == b"tiny"
        assert d[b"bin_k\x00\xff"] == b"bin_v\x00\x01\xff" and d["sd_s"] == b"hello" and "sd_b" not in d
        assert_raises(dbm.dumb.error, lambda: d.__setitem__("ro", "no"))
        assert_raises(dbm.dumb.error, lambda: d.__delitem__("big"))
    for op in (lambda: d["big"], lambda: d.keys(), lambda: len(d)):
        assert_raises(dbm.dumb.error, op)
    print("9_dbm_dumb_roundtrip_ok", len(keys_before))
