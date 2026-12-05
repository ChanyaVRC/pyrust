"""Parity tests for typed DirectContainerMethod site handles on hot str methods (#3829)."""


class SubStr(str):
    def upper(self):
        return "SUB_UPPER:" + super().upper()

    def lower(self):
        return "SUB_LOWER:" + super().lower()

    def strip(self, chars=None):
        return "SUB_STRIP:" + super().strip(chars)

    def split(self, sep=None, maxsplit=-1):
        return ["SUB_SPLIT", *super().split(sep, maxsplit)]

    def join(self, it):
        return "SUB_JOIN:" + super().join(it)

    def startswith(self, prefix, *rest):
        return ("SUB_SW", super().startswith(prefix, *rest))

    def endswith(self, suffix, *rest):
        return ("SUB_EW", super().endswith(suffix, *rest))

    def replace(self, old, new, count=-1):
        return "SUB_REPLACE:" + super().replace(old, new, count)

    def find(self, sub, *rest):
        return 1000 + super().find(sub, *rest)

    def format(self, *args, **kwargs):
        return "SUB_FMT:" + super().format(*args, **kwargs)


class PlainSubStr(str):
    pass


class FakeUpper:
    def upper(self):
        return "FAKE_UPPER"


class BadObj:
    pass


class CustomFmt:
    def __format__(self, spec):
        return f"CF({spec})"


def upper(x):
    return f"global_upper:{x}"


def expect_exc(fn, exc_type, expected_msg=None):
    try:
        fn()
    except exc_type as e:
        if expected_msg is not None:
            assert str(e) == expected_msg, f"got {str(e)!r}, expected {expected_msg!r}"
        return
    assert False, f"expected {exc_type.__name__}"


def test_all_ten_methods_warm_sites():
    # Inline (<= 5 bytes), owned (> 5 bytes), empty, sliced, and Unicode strings
    inline_s = "hello"
    owned_s = "hello world from pyrust"
    slice_s = "xxHello Worldxx"[2:-2]
    uni_s = "café ß \u03a3\u03a3"
    sur_s = "\ud800abC\udfff"

    for _ in range(5):
        # 1. upper
        assert "".upper() == ""
        assert inline_s.upper() == "HELLO"
        assert inline_s.upper().isascii()
        assert owned_s.upper() == "HELLO WORLD FROM PYRUST"
        assert owned_s.upper().isascii()
        assert slice_s.upper() == "HELLO WORLD"
        assert uni_s.upper() == "CAFÉ SS \u03a3\u03a3"
        assert sur_s.upper() == "\ud800ABC\udfff"

        # 2. lower
        assert "".lower() == ""
        assert "HELLO".lower() == "hello"
        assert "HELLO".lower().isascii()
        assert "HELLO WORLD FROM PYRUST".lower() == "hello world from pyrust"
        assert "HELLO WORLD FROM PYRUST".lower().isascii()
        assert slice_s.lower() == "hello world"
        assert "CAFÉ \u03a3".lower() == "café \u03c3"
        assert "A\u03a3".lower() == "a\u03c2"
        assert sur_s.lower() == "\ud800abc\udfff"

        # 3. strip (0-arg, None, 1-byte ASCII, multi-byte ASCII, Unicode, empty)
        assert "".strip() == ""
        assert "   ".strip() == ""
        assert "  \t\n\r\x0b\x0c\x1c\x1d\x1e\x1fhi\x1f  ".strip() == "hi"
        assert "no_ws_here".strip() == "no_ws_here"
        assert "\u00a0\u2003café\u3000".strip() == "café"
        assert "\ud800 hi \udfff".strip() == "\ud800 hi \udfff"
        assert "  hi  ".strip(None) == "hi"
        assert "xxhixx".strip("") == "xxhixx"
        assert "xxhixx".strip("x") == "hi"
        assert "x\ud800x".strip("x") == "\ud800"
        assert "abc_hello_cba".strip("abc") == "_hello_"
        assert "abcéhelloéabc".strip("abc") == "éhelloé"
        assert "ééhelloéé".strip("é") == "hello"
        assert "xxhixx".strip(PlainSubStr("x")) == "hi"

        # 4. split (0-arg, 1-arg, 2-arg)
        assert "a b c".split() == ["a", "b", "c"]
        assert "a,b,c".split(",") == ["a", "b", "c"]
        assert "a,b,c".split(",", 1) == ["a", "b,c"]
        assert "a b c".split(None, -1) == ["a", "b", "c"]
        assert "a b c".split(None, 1) == ["a", "b c"]

        # 5. join
        assert "-".join(["a", "b", "c"]) == "a-b-c"
        assert "-".join(("x", "y")) == "x-y"
        assert "-".join([PlainSubStr("p"), "q"]) == "p-q"
        assert "-".join(c for c in "ab") == "a-b"

        # 6. startswith (1-arg str, tuple, short-circuit, 2/3-arg, subclass)
        assert "hello".startswith("he") is True
        assert "hello".startswith("lo") is False
        assert "hello".startswith("") is True
        assert "hello".startswith(("x", "he")) is True
        assert "hello".startswith(("x", "y")) is False
        assert "hello".startswith(("he", 123)) is True
        assert "hello".startswith("ll", 2) is True
        assert "hello".startswith("ll", 2, 4) is True
        assert "hello".startswith("ll", 2, 3) is False
        assert "hello".startswith("ll", 4, 2) is False
        assert "hello".startswith(PlainSubStr("he")) is True
        assert "hello".startswith((PlainSubStr("he"),)) is True
        assert "\ud800abc".startswith("\ud800") is True

        # 7. endswith (1-arg str, tuple, short-circuit, 2/3-arg, subclass)
        assert "hello".endswith("lo") is True
        assert "hello".endswith("he") is False
        assert "hello".endswith("") is True
        assert "hello".endswith(("x", "lo")) is True
        assert "hello".endswith(("x", "y")) is False
        assert "hello".endswith(("lo", 123)) is True
        assert "hello".endswith("ll", 0, 4) is True
        assert "hello".endswith("ll", 3, 4) is False
        assert "hello".endswith("ll", 4, 2) is False
        assert "hello".endswith(PlainSubStr("lo")) is True
        assert "hello".endswith((PlainSubStr("lo"),)) is True
        assert "abc\udfff".endswith("\udfff") is True

        # 8. replace (2-arg, 3-arg, empty old, no match, equal old/new, subclass)
        assert "aabaa".replace("a", "x") == "xxbxx"
        assert "aabaa".replace("z", "x") == "aabaa"
        assert "aabaa".replace("a", "a") == "aabaa"
        assert "ab".replace("", "-") == "-a-b-"
        assert "aabaa".replace("a", "x", 2) == "xxbaa"
        assert "aabaa".replace("a", "x", 0) == "aabaa"
        assert "aabaa".replace("a", "x", -1) == "xxbxx"
        assert "café café".replace("é", "e") == "cafe cafe"
        assert "\ud800a\udfff".replace("a", "b") == "\ud800b\udfff"
        assert "aab".replace(PlainSubStr("a"), PlainSubStr("x")) == "xxb"

        # 9. find (1-arg, 2-arg, 3-arg, unicode char offset, empty, surrogate, subclass)
        assert "hello".find("ll") == 2
        assert "hello".find("zz") == -1
        assert "hello".find("") == 0
        assert "\ud800abc".find("") == 0
        assert "café!".find("!") == 4
        assert "😀abc".find("b") == 2
        assert "hello".find("l", 3) == 3
        assert "hello".find("l", 0, 2) == -1
        assert "hello".find(PlainSubStr("lo")) == 3

        # 10. format (0-arg, positional, kwargs, specs, custom __format__)
        assert "plain".format() == "plain"
        assert "{}-{}".format(1, "a") == "1-a"
        assert "{1}:{0:04d}".format(7, "k") == "k:0007"
        assert "{x}-{y}".format(x=10, y=20) == "10-20"
        assert "{:spec}".format(CustomFmt()) == "CF(spec)"


def test_polymorphic_sites():
    def call_upper(x):
        return x.upper()

    def call_lower(x):
        return x.lower()

    def call_strip(x):
        return x.strip()

    def call_split(x):
        return x.split()

    def call_join(x, seq):
        return x.join(seq)

    def call_startswith(x, p):
        return x.startswith(p)

    def call_endswith(x, p):
        return x.endswith(p)

    def call_replace(x, a, b):
        return x.replace(a, b)

    def call_find(x, sub):
        return x.find(sub)

    def call_format(x, v):
        return x.format(v)

    # Warm every site with exact str first, then transition to SubStr -> bytes -> exact str -> user obj
    for _ in range(4):
        assert call_upper("abc") == "ABC"
        assert call_lower("ABC") == "abc"
        assert call_strip(" a ") == "a"
        assert call_split("a b") == ["a", "b"]
        assert call_join("-", ["a", "b"]) == "a-b"
        assert call_startswith("abc", "a") is True
        assert call_endswith("abc", "c") is True
        assert call_replace("abc", "b", "x") == "axc"
        assert call_find("abc", "b") == 1
        assert call_format("v={}", 3) == "v=3"

    # Transition to str subclass overriding every method
    assert call_upper(SubStr("abc")) == "SUB_UPPER:ABC"
    assert call_lower(SubStr("ABC")) == "SUB_LOWER:abc"
    assert call_strip(SubStr(" a ")) == "SUB_STRIP:a"
    assert call_split(SubStr("a b")) == ["SUB_SPLIT", "a", "b"]
    assert call_join(SubStr("-"), ["a", "b"]) == "SUB_JOIN:a-b"
    assert call_startswith(SubStr("abc"), "a") == ("SUB_SW", True)
    assert call_endswith(SubStr("abc"), "c") == ("SUB_EW", True)
    assert call_replace(SubStr("abc"), "b", "x") == "SUB_REPLACE:axc"
    assert call_find(SubStr("abc"), "b") == 1001
    assert call_format(SubStr("v={}"), 3) == "SUB_FMT:v=3"

    # Transition to bytes
    assert call_upper(b"abc") == b"ABC"
    assert call_lower(b"ABC") == b"abc"
    assert call_strip(b" a ") == b"a"
    assert call_split(b"a b") == [b"a", b"b"]
    assert call_join(b"-", [b"a", b"b"]) == b"a-b"
    assert call_startswith(b"abc", b"a") is True
    assert call_endswith(b"abc", b"c") is True
    assert call_replace(b"abc", b"b", b"x") == b"axc"
    assert call_find(b"abc", b"b") == 1

    # Transition to plain user object & back to exact str
    assert call_upper(FakeUpper()) == "FAKE_UPPER"
    assert call_upper("xyz") == "XYZ"
    assert call_upper(SubStr("xyz")) == "SUB_UPPER:XYZ"


def test_monkeypatched_globals():
    global upper
    assert upper("abc") == "global_upper:abc"
    for _ in range(4):
        assert "abc".upper() == "ABC"
    orig = upper
    try:
        upper = lambda x: f"patched:{x}"
        assert upper("abc") == "patched:abc"
        assert "abc".upper() == "ABC"
        assert SubStr("abc").upper() == "SUB_UPPER:ABC"
    finally:
        upper = orig


def test_bound_str_methods():
    def run0(fn):
        return fn()

    def run1(fn, a):
        return fn(a)

    def run2(fn, a, b):
        return fn(a, b)

    u = "hello".upper
    l = "HELLO".lower
    st = "  hi  ".strip
    sw = "hello".startswith
    ew = "hello".endswith
    fn_find = "hello".find
    fn_rep = "aab".replace
    fn_fmt = "{}-{}".format
    fn_fmt_kw = "{k}".format

    for _ in range(4):
        assert run0(u) == "HELLO"
        assert run0(l) == "hello"
        assert run0(st) == "hi"
        assert run1(sw, "he") is True
        assert run1(ew, "lo") is True
        assert run1(fn_find, "ll") == 2
        assert run2(fn_rep, "a", "x") == "xxb"
        assert run2(fn_fmt, 1, 2) == "1-2"
        assert fn_fmt_kw(k=42) == "42"

    # Switch bound method receiver at same call site
    assert run0(SubStr("hello").upper) == "SUB_UPPER:HELLO"
    assert run0(b"hello".upper) == b"HELLO"
    assert run0("world".upper) == "WORLD"


def test_wrong_arg_types_and_counts():
    # Warm sites first so errors are tested through the cached Container path
    def do_upper(s, *a):
        return s.upper(*a)

    def do_upper_1(s, x):
        return s.upper(x)

    def do_lower_1(s, x):
        return s.lower(x)

    def do_strip_1(s, x):
        return s.strip(x)

    def do_strip_2(s, a, b):
        return s.strip(a, b)

    def do_split_1(s, x):
        return s.split(x)

    def do_split_2(s, a, b):
        return s.split(a, b)

    def do_join_1(s, x):
        return s.join(x)

    def do_sw_1(s, x):
        return s.startswith(x)

    def do_ew_1(s, x):
        return s.endswith(x)

    def do_rep_2(s, a, b):
        return s.replace(a, b)

    def do_rep_3(s, a, b, c):
        return s.replace(a, b, c)

    def do_find_1(s, x):
        return s.find(x)

    # Warm sites with valid args
    for _ in range(3):
        assert do_strip_1("xxax", "x") == "a"
        assert do_split_1("a,b", ",") == ["a", "b"]
        assert do_split_2("a,b", ",", 1) == ["a", "b"]
        assert do_join_1("-", ["a", "b"]) == "a-b"
        assert do_sw_1("abc", "a") is True
        assert do_ew_1("abc", "c") is True
        assert do_rep_2("abc", "b", "x") == "axc"
        assert do_rep_3("abc", "b", "x", 1) == "axc"
        assert do_find_1("abc", "b") == 1

    # Wrong arg counts
    expect_exc(lambda: do_upper_1("abc", 1), TypeError, "str.upper() takes no arguments (1 given)")
    expect_exc(lambda: do_lower_1("abc", 1), TypeError, "str.lower() takes no arguments (1 given)")
    expect_exc(lambda: do_strip_2("abc", "a", "b"), TypeError, "strip expected at most 1 argument, got 2")
    expect_exc(lambda: "abc".startswith(), TypeError, "startswith() takes at least 1 argument (0 given)")
    expect_exc(lambda: "abc".endswith(), TypeError, "endswith() takes at least 1 argument (0 given)")
    expect_exc(lambda: "abc".replace(), TypeError, "replace expected at least 2 arguments, got 0")
    expect_exc(lambda: "abc".replace("a"), TypeError, "replace expected at least 2 arguments, got 1")
    expect_exc(lambda: "abc".find(), TypeError)
    expect_exc(lambda: "-".join(), TypeError, "str.join() takes exactly one argument (0 given)")
    expect_exc(lambda: "-".join(["a"], ["b"]), TypeError, "str.join() takes exactly one argument (2 given)")

    # Wrong arg types / values
    expect_exc(lambda: do_strip_1("abc", 123), TypeError, "strip arg must be None or str")
    expect_exc(lambda: do_strip_1("abc", BadObj()), TypeError, "strip arg must be None or str")
    expect_exc(lambda: do_split_1("abc", ""), ValueError, "empty separator")
    expect_exc(lambda: do_split_1("abc", 123), TypeError, "must be str or None, not int")
    expect_exc(lambda: do_split_2("abc", None, "x"), TypeError, "'str' object cannot be interpreted as an integer")
    expect_exc(lambda: do_join_1("-", ["a", 1]), TypeError, "sequence item 1: expected str instance, int found")
    expect_exc(lambda: do_join_1("-", [BadObj()]), TypeError, "sequence item 0: expected str instance, BadObj found")
    expect_exc(lambda: do_join_1("-", 123), TypeError, "can only join an iterable")
    expect_exc(lambda: do_sw_1("abc", 123), TypeError, "startswith first arg must be str or a tuple of str, not int")
    expect_exc(lambda: do_sw_1("abc", ("z", 123)), TypeError, "tuple for startswith must only contain str, not int")
    expect_exc(lambda: do_ew_1("abc", 123), TypeError, "endswith first arg must be str or a tuple of str, not int")
    expect_exc(lambda: do_ew_1("abc", ("z", 123)), TypeError, "tuple for endswith must only contain str, not int")
    expect_exc(lambda: do_rep_2("abc", 1, "x"), TypeError, "replace() argument 1 must be str, not int")
    expect_exc(lambda: do_rep_2("abc", "a", 2), TypeError, "replace() argument 2 must be str, not int")
    expect_exc(lambda: do_rep_3("abc", "a", "x", "z"), TypeError, "'str' object cannot be interpreted as an integer")
    expect_exc(lambda: do_find_1("abc", 123), TypeError, "must be str, not int")
    expect_exc(lambda: "{0} {1}".format("only_one"), IndexError)
    expect_exc(lambda: "{missing}".format(), KeyError)


test_all_ten_methods_warm_sites()
test_polymorphic_sites()
test_monkeypatched_globals()
test_bound_str_methods()
test_wrong_arg_types_and_counts()
print("ALL_STR_METHOD_SITE_CACHE_TESTS_OK")
