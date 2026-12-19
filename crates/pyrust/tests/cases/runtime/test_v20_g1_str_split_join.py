# CPython 3.12.3 parity suite for PyRust v20 Wave 1 Unit G1 (#4236):
#   1. str.split / str.rsplit outlining & single-byte ASCII fast path:
#      - empty separator ValueError (including maxsplit=0)
#      - non-str / non-None separator TypeError (primitives & custom classes)
#      - str subclass receiver & separator (always returns list[exact str])
#      - empty string, no-match, leading/trailing/consecutive separators
#      - short (<24B) and SWAR (>=24B) single-byte scans, rsplit SWAR borrow
#        edge cases (0x00/0x01 adjacent bytes relative to separator)
#      - inline (0..5B) & heap (>5B) part boundaries, sliced Layout B receivers
#      - multi-byte UTF-8, emoji, lone surrogates, overlapping multi-byte sep
#      - maxsplit = 0, -1, -100, 1, 2, large, sys.maxsize
#      - bound-method sites (f = s.split; f(","))
#      - gc.is_tracked() parity on all returned lists
#   2. str.join zero-drop stack fast path (<=16 items) & zero-alloc >16 path:
#      - empty list/tuple/str/dict/generator
#      - 1-element exact str identity (`sep.join([s]) is s`) vs str subclass
#        coercion (MUST return base `str`, NOT subclass!)
#      - 2..=16 items (stack array) and 17/20/64 items (zero-alloc two-pass)
#      - empty/1-byte/multi-byte/UTF-8/surrogate separators and parts
#      - exact TypeError item index at 0, middle, 15, 16, 19 (list, tuple, dict)
#      - SmallTuple1/2/3, large tuple, str subclass at every boundary index
#      - ASCII flag propagation (all-ASCII, mixed, non-ASCII slice -> ASCII)

import gc
import sys


class MyStr(str):
    pass


class NotStr:
    pass


# ── 1. str.split / str.rsplit ────────────────────────────────────────────────


def _test_split_errors():
    for s in ("", "abc", "a,b,c", "x" * 64):
        for fn in (
            lambda x=s: x.split(""),
            lambda x=s: x.split("", 0),
            lambda x=s: x.split("", 1),
            lambda x=s: x.split("", -1),
            lambda x=s: x.rsplit(""),
            lambda x=s: x.rsplit("", 0),
            lambda x=s: x.rsplit("", 1),
            lambda x=s: x.rsplit("", -1),
        ):
            try:
                fn()
                assert False, "expected ValueError"
            except ValueError as exc:
                assert str(exc) == "empty separator", repr(str(exc))

    for bad, expected_type in (
        (123, "int"),
        (b",", "bytes"),
        (3.14, "float"),
        (NotStr(), "NotStr"),
    ):
        for fn in (
            lambda b=bad: "a,b".split(b),
            lambda b=bad: "a,b".split(b, 1),
            lambda b=bad: "a,b".rsplit(b),
            lambda b=bad: "a,b".rsplit(b, 1),
        ):
            try:
                fn()
                assert False, f"expected TypeError for {bad!r}"
            except TypeError as exc:
                assert str(exc) == f"must be str or None, not {expected_type}", repr(
                    str(exc)
                )


def _test_split_basic_and_boundaries():
    # Empty string
    assert "".split() == []
    assert "".split(None) == []
    assert "".split(None, 0) == []
    assert "".rsplit() == []
    assert "".rsplit(None, 0) == []
    assert "".split(",") == [""]
    assert "".split(",", 0) == [""]
    assert "".split(",", 1) == [""]
    assert "".rsplit(",") == [""]
    assert "".rsplit(",", 0) == [""]
    assert "".rsplit(",", 1) == [""]

    # Single separator, leading/trailing/consecutive separators
    assert ",".split(",") == ["", ""]
    assert ",".rsplit(",") == ["", ""]
    assert ",".split(",", 0) == [","]
    assert ",".rsplit(",", 0) == [","]
    assert ",,,".split(",") == ["", "", "", ""]
    assert ",,,".split(",", 2) == ["", "", ","]
    assert ",,,".rsplit(",", 2) == [",", "", ""]
    assert ",a,,b,".split(",") == ["", "a", "", "b", ""]
    assert ",a,,b,".split(",", 2) == ["", "a", ",b,"]
    assert ",a,,b,".rsplit(",", 2) == [",a,", "b", ""]

    # No-match paths (short & long >= 24B)
    for text in ("a", "hello", "hello_world_no_comma", "x" * 64):
        assert text.split(",") == [text]
        assert text.rsplit(",") == [text]
        assert text.split(",", 1) == [text]
        assert text.rsplit(",", 1) == [text]
        assert text.split(",", 0) == [text]
        assert text.rsplit(",", 0) == [text]

    # Exact inline (0..5B) and heap (>5B) part lengths across short & SWAR paths
    parts = ["", "a", "ab", "abc", "abcd", "abcde", "abcdef", "abcdefg", "0123456789abcdef"]
    joined = ",".join(parts)
    assert joined.split(",") == parts
    assert joined.rsplit(",") == parts
    for maxsplit in (-100, -1, 0, 1, 2, 5, len(parts), len(parts) + 10, sys.maxsize):
        if maxsplit < 0:
            expected_l = parts
            expected_r = parts
        elif maxsplit == 0:
            expected_l = [joined]
            expected_r = [joined]
        else:
            # Build expected by hand from parts
            if maxsplit >= len(parts) - 1:
                expected_l = parts
                expected_r = parts
            else:
                expected_l = parts[:maxsplit] + [",".join(parts[maxsplit:])]
                expected_r = [",".join(parts[: len(parts) - maxsplit])] + parts[
                    len(parts) - maxsplit :
                ]
        assert joined.split(",", maxsplit) == expected_l, (maxsplit, joined.split(",", maxsplit))
        assert joined.rsplit(",", maxsplit) == expected_r, (maxsplit, joined.rsplit(",", maxsplit))

    # SWAR rfind borrow edge case: bytes equal to (needle ^ 0x01) right after needle!
    # For needle = ',' (0x2C), 0x2C ^ 0x01 = 0x2D ('-').
    # Put ',-' at every alignment inside an 8-byte SWAR chunk!
    for pad_l in range(12):
        for pad_r in range(12):
            s = ("a" * pad_l) + ",-" + ("-" * 10) + ",-" + ("b" * pad_r)
            got_r1 = s.rsplit(",", 1)
            idx = s.rfind(",")
            assert got_r1 == [s[:idx], s[idx + 1 :]], (pad_l, pad_r, got_r1)
            got_all = s.split(",")
            assert got_all == s.rsplit(",")
            assert ",".join(got_all) == s

    # Whitespace split & rsplit (ASCII and Unicode whitespace)
    assert "a b c d e".split() == ["a", "b", "c", "d", "e"]
    assert "a b c d e".split(None) == ["a", "b", "c", "d", "e"]
    assert "a b c d e".rsplit() == ["a", "b", "c", "d", "e"]
    assert "a b c d e".rsplit(None) == ["a", "b", "c", "d", "e"]
    assert "  a\tb\nc\rd  ".split(None, 2) == ["a", "b", "c\rd  "]
    assert "  a\tb\nc\rd  ".rsplit(None, 2) == ["  a\tb", "c", "d"]
    assert "   ".split() == []
    assert "   ".rsplit(None, 1) == []

    # Layout B sliced receiver
    big = "PREFIX__" + ",".join(f"item{i:02d}" for i in range(25)) + "__SUFFIX"
    sliced = big[8:-8]
    assert sliced.split(",") == [f"item{i:02d}" for i in range(25)]
    assert sliced.rsplit(",", 3) == [
        ",".join(f"item{i:02d}" for i in range(22)),
        "item22",
        "item23",
        "item24",
    ]


def _test_split_unicode_surrogates_and_subclasses():
    # Non-ASCII UTF-8 & emoji with 1-byte ASCII sep (short and long >= 24B)
    u = "héllo,wörld,🦀,🎉🎉,end," + ",".join(["café", "日本語", "🚀"] * 4)
    u_parts = u.split(",")
    assert u_parts[0] == "héllo"
    assert u_parts[2] == "🦀"
    assert u_parts[3] == "🎉🎉"
    assert u.rsplit(",") == u_parts
    assert u.rsplit(",", 2) == [",".join(u_parts[:-2]), u_parts[-2], u_parts[-1]]

    # Lone surrogates with ASCII sep and lone surrogate sep
    sur = "\ud800,\udfff,a,\ud800\udc00,long_surrogate_\ud83d_part_for_swar_scan"
    sur_parts = sur.split(",")
    assert sur_parts == [
        "\ud800",
        "\udfff",
        "a",
        "\ud800\udc00",
        "long_surrogate_\ud83d_part_for_swar_scan",
    ]
    assert sur.rsplit(",") == sur_parts
    assert sur.rsplit(",", 2) == [
        "\ud800,\udfff,a",
        "\ud800\udc00",
        "long_surrogate_\ud83d_part_for_swar_scan",
    ]
    assert "a\ud800b\ud800c".split("\ud800") == ["a", "b", "c"]
    assert "a\ud800b\ud800c".rsplit("\ud800", 1) == ["a\ud800b", "c"]

    # Overlapping multi-byte separator (split != rsplit!)
    assert "aaa".split("aa") == ["", "a"]
    assert "aaa".rsplit("aa") == ["a", ""]
    assert "aaaaa".split("aa") == ["", "", "a"]
    assert "aaaaa".rsplit("aa") == ["a", "", ""]
    assert "a€b€c".split("€") == ["a", "b", "c"]
    assert "a€b€c".rsplit("€", 1) == ["a€b", "c"]

    # str subclasses: receiver & sep MUST produce list of exact `str`
    ms = MyStr("a,b,c")
    for res in (
        ms.split(","),
        ms.split(",", 0),
        ms.split("z"),
        ms.split(),
        ms.rsplit(",", 1),
        "a,b,c".split(MyStr(",")),
        "a,b,c".rsplit(MyStr(",")),
        ms.split(MyStr(",")),
    ):
        assert type(res) is list
        assert all(type(item) is str for item in res), [type(x) for x in res]

    # Bound method direct fast path
    bound_split = "a,b,c,d,e".split
    bound_rsplit = "a,b,c,d,e".rsplit
    assert bound_split() == ["a,b,c,d,e"]
    assert bound_split(",") == ["a", "b", "c", "d", "e"]
    assert bound_split(None) == ["a,b,c,d,e"]
    assert bound_rsplit(",") == ["a", "b", "c", "d", "e"]
    assert bound_rsplit(MyStr(",")) == ["a", "b", "c", "d", "e"]


def _test_split_gc_tracking():
    cases = [
        "a,b,c,d,e".split(","),
        "a,b,c,d,e".rsplit(","),
        "a,b,c,d,e".split(",", 0),
        "a,b,c,d,e".rsplit(",", 0),
        "a,b,c,d,e".split(",", 2),
        "a,b,c,d,e".rsplit(",", 2),
        "no_sep".split(","),
        "".split(","),
        "".split(),
        "a b c".split(),
        "a b c".rsplit(None, 1),
        ("x," * 30).split(","),
    ]
    for lst in cases:
        assert type(lst) is list
        assert gc.is_tracked(lst) is True


# ── 2. str.join ──────────────────────────────────────────────────────────────


def _test_join_basic_and_sizes():
    # Empty iterables
    for sep in ("", ",", ", ", "—", "\ud800"):
        assert sep.join([]) == ""
        assert sep.join(()) == ""
        assert sep.join("") == ""
        assert sep.join({}) == ""
        assert sep.join(x for x in ()) == ""
    r_sub_empty = MyStr(",").join([])
    assert r_sub_empty == "" and type(r_sub_empty) is str

    # 1-element exact str identity vs str subclass coercion
    long_s = "singleton_identity_preserved_string"
    assert ",".join([long_s]) is long_s
    assert ",".join((long_s,)) is long_s
    ms = MyStr("subclass_singleton")
    r_ms_list = ",".join([ms])
    r_ms_tuple = ",".join((ms,))
    assert r_ms_list == "subclass_singleton" and type(r_ms_list) is str
    assert r_ms_tuple == "subclass_singleton" and type(r_ms_tuple) is str

    # All-empty items (total == 0) across <= 16 and > 16
    assert "".join(["", "", ""]) == ""
    assert "".join([""] * 25) == ""
    assert ",".join(["", "", ""]) == ",,"
    assert ",".join([""] * 20) == "," * 19

    # Sweep lengths across SmallTuple1/2/3, <= 16 stack path, 16/17 boundary, > 16 path
    for n in (1, 2, 3, 4, 5, 15, 16, 17, 20, 40):
        single_byte = [chr(ord("a") + (i % 26)) for i in range(n)]
        varied_n = [("", "x", "ab", "hello", f"word_{i:02d}")[i % 5] for i in range(n)]
        for items in (single_byte, varied_n):
            tup = tuple(items)
            for sep in ("", ",", "::", "—"):
                expected = ""
                for idx, item in enumerate(items):
                    if idx:
                        expected += sep
                    expected += item
                assert sep.join(items) == expected, (n, sep)
                assert sep.join(tup) == expected, (n, sep)
                assert sep.join(x for x in items) == expected, (n, sep)

    # Bound method join
    bound_join = ",".join
    assert bound_join(["a", "b", "c", "d", "e"]) == "a,b,c,d,e"
    assert bound_join(("a", "b", "c")) == "a,b,c"
    assert bound_join([f"w{i}" for i in range(20)]) == ",".join(
        tuple(f"w{i}" for i in range(20))
    )


def _test_join_subclasses_unicode_and_ascii():
    # str subclass items at boundary indices (0, 5, 15, 16, 19)
    for n, sub_idx in ((2, 0), (5, 3), (16, 15), (17, 0), (17, 16), (20, 19)):
        items = [f"p{i}" for i in range(n)]
        items[sub_idx] = MyStr(f"sub{sub_idx}")
        res_list = ",".join(items)
        res_tup = ",".join(tuple(items))
        expected = ",".join(str(x) for x in items)
        assert res_list == expected and type(res_list) is str
        assert res_tup == expected and type(res_tup) is str

    # Unicode, emoji, lone surrogates, and ASCII flag propagation
    assert ",".join(["a", "b", "c"]).isascii() is True
    assert ",".join(["a", "é", "c"]).isascii() is False
    assert "—".join(["a", "b", "c"]).isascii() is False
    assert ",".join(["\ud800", "a", "\udfff"]) == "\ud800,a,\udfff"
    assert ",".join(["\ud800", "a", "\udfff"]).isascii() is False
    assert "\ud800".join(["a", "b", "c"]) == "a\ud800b\ud800c"

    # ASCII slices taken from a non-ASCII parent (str_is_ascii_known() == None)
    non_ascii_parent = "é" + "abcdefghij" + "🦀"
    ascii_slice = non_ascii_parent[1:11]
    joined_from_slices = ",".join([ascii_slice, "xyz", ascii_slice])
    assert joined_from_slices == "abcdefghij,xyz,abcdefghij"
    assert joined_from_slices.isascii() is True

    # Dict and str iterables
    assert ",".join({"a": 1, "b": 2, "c": 3}) == "a,b,c"
    assert "-".join("abc") == "a-b-c"
    assert "-".join("a\ud800b") == "a-\ud800-b"


def _test_join_errors():
    # Exact sequence item index across 0, middle, 15, 16, 19
    for n, bad_idx, bad_val, bad_type in (
        (1, 0, 42, "int"),
        (1, 0, NotStr(), "NotStr"),
        (5, 0, None, "NoneType"),
        (5, 3, 1.5, "float"),
        (5, 4, NotStr(), "NotStr"),
        (16, 15, b"x", "bytes"),
        (17, 16, 99, "int"),
        (20, 0, [], "list"),
        (20, 19, NotStr(), "NotStr"),
    ):
        items = ["ok"] * n
        items[bad_idx] = bad_val
        expected_msg = f"sequence item {bad_idx}: expected str instance, {bad_type} found"
        for seq in (items, tuple(items)):
            try:
                ",".join(seq)
                assert False, f"expected TypeError for {seq!r}"
            except TypeError as exc:
                assert str(exc) == expected_msg, (str(exc), expected_msg)

    # Dict non-str key error index
    try:
        ",".join({"a": 1, 2: 3})
        assert False, "expected TypeError"
    except TypeError as exc:
        assert str(exc) == "sequence item 1: expected str instance, int found", str(exc)

    # Non-iterable
    try:
        ",".join(123)
        assert False, "expected TypeError"
    except TypeError as exc:
        assert str(exc) == "can only join an iterable", str(exc)


_test_split_errors()
_test_split_basic_and_boundaries()
_test_split_unicode_surrogates_and_subclasses()
_test_split_gc_tracking()
_test_join_basic_and_sizes()
_test_join_subclasses_unicode_and_ascii()
_test_join_errors()
print("v20_g1_str_split_join: ALL PASS")
