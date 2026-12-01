"""Parity & edge-case tests for str.split(), str.rsplit(), str.join(), and str(int) hot paths (#3634)."""


class MyStr(str):
    pass


class CustomStr(str):
    def __str__(self):
        return f"custom:{super().__str__()}"


class MyInt(int):
    pass


class CustomInt(int):
    def __str__(self):
        return f"int:{int.__str__(self)}"


class BadObj:
    pass


# --- 1. str.split() & str.rsplit() ---

def test_split_ascii_whitespace():
    assert "".split() == []
    assert "   \t\n\r\x0b\x0c\x1c\x1d\x1e\x1f  ".split() == []
    assert "hello".split() == ["hello"]
    assert "longwordwithoutspaces".split() == ["longwordwithoutspaces"]
    assert "  the quick\tbrown\nfox\r\x0b\x0c\x1c\x1d\x1e\x1fover  ".split() == [
        "the",
        "quick",
        "brown",
        "fox",
        "over",
    ]
    # Slicing a Layout B slice (slice-of-slice)
    base = "prefix:alpha beta gamma delta epsilon:suffix"
    sub = base[7:-7]
    assert sub.split() == ["alpha", "beta", "gamma", "delta", "epsilon"]
    assert sub.split(None) == ["alpha", "beta", "gamma", "delta", "epsilon"]
    assert sub.split(None, 0) == ["alpha beta gamma delta epsilon"]
    assert sub.split(None, 2) == ["alpha", "beta", "gamma delta epsilon"]
    assert sub.rsplit() == ["alpha", "beta", "gamma", "delta", "epsilon"]
    assert sub.rsplit(None, 0) == ["alpha beta gamma delta epsilon"]
    assert sub.rsplit(None, 2) == ["alpha beta gamma", "delta", "epsilon"]
    assert "  a  b  c  ".split(None, 1) == ["a", "b  c  "]
    assert "  a  b  c  ".rsplit(None, 1) == ["  a  b", "c"]


def test_split_unicode_whitespace_and_surrogates():
    # Every Unicode whitespace category must bypass the ASCII fast path
    for ws in ["\u0085", "\u00a0", "\u1680", "\u2000", "\u2003", "\u200a", "\u2028", "\u2029", "\u202f", "\u205f", "\u3000"]:
        s = f"{ws}alpha{ws}{ws}beta{ws}gamma{ws}"
        assert s.split() == ["alpha", "beta", "gamma"]
        assert s.split(None, 1) == ["alpha", f"beta{ws}gamma{ws}"]
        assert s.rsplit(None, 1) == [f"{ws}alpha{ws}{ws}beta", "gamma"]
    # Lone surrogates are non-whitespace codepoints
    assert "\ud800 \udfff".split() == ["\ud800", "\udfff"]
    assert "\ud800,\udfff".split(",") == ["\ud800", "\udfff"]
    assert "\ud800,\udfff".rsplit(",") == ["\ud800", "\udfff"]


def test_split_explicit_sep():
    assert "".split(",") == [""]
    assert ",,,".split(",") == ["", "", "", ""]
    assert "a,b,c".split(",") == ["a", "b", "c"]
    assert "a,b,c".split(",", 0) == ["a,b,c"]
    assert "a,b,c".split(",", 1) == ["a", "b,c"]
    assert "a,b,c".split(",", -1) == ["a", "b", "c"]
    assert "a,b,c".rsplit(",", 0) == ["a,b,c"]
    assert "a,b,c".rsplit(",", 1) == ["a,b", "c"]
    assert "a,b,c".rsplit(",") == ["a", "b", "c"]
    assert "no_comma_here_long".split(",") == ["no_comma_here_long"]
    # Non-ASCII receiver with single-byte ASCII sep
    assert "héllo,wörld,😀".split(",") == ["héllo", "wörld", "😀"]
    assert "héllo,wörld,😀".rsplit(",", 1) == ["héllo,wörld", "😀"]
    # Multi-byte & overlapping separators
    assert "a::b::c".split("::") == ["a", "b", "c"]
    assert "a::b::c".rsplit("::", 1) == ["a::b", "c"]
    assert "aaa".split("aa") == ["", "a"]
    assert "aaa".rsplit("aa") == ["a", ""]
    assert "a😀b😀c".split("😀") == ["a", "b", "c"]
    assert "a😀b😀c".rsplit("😀", 1) == ["a😀b", "c"]
    # Keyword arguments
    assert "a,b,c".split(sep=",", maxsplit=1) == ["a", "b,c"]
    assert "a,b,c".rsplit(sep=",", maxsplit=1) == ["a,b", "c"]
    # Empty separator -> ValueError
    for fn in (lambda: "abc".split(""), lambda: "abc".rsplit("")):
        try:
            fn()
            assert False, "expected ValueError"
        except ValueError as e:
            assert str(e) == "empty separator"
    # Wrong sep type -> TypeError
    for arg, ty in [(123, "int"), (BadObj(), "BadObj")]:
        try:
            "abc".split(arg)
            assert False, "expected TypeError"
        except TypeError as e:
            assert str(e) == f"must be str or None, not {ty}"
    # str subclass receiver & separator
    assert MyStr("a b c").split() == ["a", "b", "c"]
    assert "a,b,c".split(MyStr(",")) == ["a", "b", "c"]
    assert "a,b,c".rsplit(MyStr(",")) == ["a", "b", "c"]


def test_split_warm_site_polymorphism():
    def do_split(x):
        return x.split()

    def do_split_arg(x, sep):
        return x.split(sep)

    # Warm as str, then switch to bytes, str subclass, custom object
    for _ in range(5):
        assert do_split("a b c") == ["a", "b", "c"]
        assert do_split_arg("a,b,c", ",") == ["a", "b", "c"]
    assert do_split(b"a b c") == [b"a", b"b", b"c"]
    assert do_split(MyStr("x y")) == ["x", "y"]
    assert do_split_arg("a,b", MyStr(",")) == ["a", "b"]
    assert do_split_arg("a b", None) == ["a", "b"]


# --- 2. str.join() ---

def test_join_exact_list_and_tuple():
    for seq_type in (list, tuple):
        assert "-".join(seq_type([])) == ""
        single = "hello world"
        res1 = "-".join(seq_type([single]))
        assert res1 == single
        assert type(res1) is str
        assert "".join(seq_type(["a", "bc", "def", "ghijkl"])) == "abcdefghijkl"
        assert "-".join(seq_type(["the", "quick", "brown", "fox"])) == "the-quick-brown-fox"
        assert "::".join(seq_type(["alpha", "beta", "gamma"])) == "alpha::beta::gamma"
        assert "—".join(seq_type(["a", "b", "c"])) == "a—b—c"
        assert "-".join(seq_type(["café", "naïve", "😀"])) == "café-naïve-😀"
    # Joining slices produced by split() (Layout B slices + inline strings)
    long_text = "alpha_word beta_word gamma_word delta_word a bb ccc"
    assert "-".join(long_text.split()) == "alpha_word-beta_word-gamma_word-delta_word-a-bb-ccc"
    assert ",".join(long_text.split()).isascii()
    assert not "-".join(["ascii", "héllo"]).isascii()


def test_join_subclasses_iterables_and_errors():
    # str subclass items must coerce to exact str
    r_single = "-".join([MyStr("only")])
    assert r_single == "only" and type(r_single) is str
    assert "-".join([MyStr("a"), "b", MyStr("c")]) == "a-b-c"
    assert "-".join((MyStr("a"), "b")) == "a-b"
    assert MyStr("-").join(["a", "b"]) == "a-b"
    # Generators, dicts, strs
    assert "-".join(x for x in ["a", "b", "c"]) == "a-b-c"
    assert "-".join({"k1": 1, "k2": 2}) == "k1-k2"
    assert "-".join("abc") == "a-b-c"
    # Exact TypeError index and type name
    error_cases = [
        ([1], "sequence item 0: expected str instance, int found"),
        (["a", 2], "sequence item 1: expected str instance, int found"),
        (("a", None), "sequence item 1: expected str instance, NoneType found"),
        ([BadObj()], "sequence item 0: expected str instance, BadObj found"),
        (["a", BadObj()], "sequence item 1: expected str instance, BadObj found"),
        ([MyStr("a"), 99], "sequence item 1: expected str instance, int found"),
        ([99, MyStr("a")], "sequence item 0: expected str instance, int found"),
        ([MyStr("a"), BadObj()], "sequence item 1: expected str instance, BadObj found"),
    ]
    for seq, expected_msg in error_cases:
        try:
            "-".join(seq)
            assert False, f"expected TypeError for {seq!r}"
        except TypeError as e:
            assert str(e) == expected_msg, f"got {str(e)!r}, expected {expected_msg!r}"
    # Non-iterable
    try:
        "-".join(42)
        assert False, "expected TypeError"
    except TypeError as e:
        assert str(e) == "can only join an iterable"


def test_join_warm_site_polymorphism():
    def do_join(sep, seq):
        return sep.join(seq)

    for _ in range(5):
        assert do_join("-", ["a", "b", "c"]) == "a-b-c"
    assert do_join("-", ("x", "y")) == "x-y"
    assert do_join("-", (c for c in "pq")) == "p-q"
    assert do_join("-", [MyStr("m"), "n"]) == "m-n"
    assert do_join(b"-", [b"a", b"b"]) == b"a-b"


# --- 3. str(int) & str(...) ---

def test_str_int_boundaries_and_types():
    values = [
        0, 1, 5, 9, 10, 42, 99, 100, 999, 1000, 9999, 10000, 99999, 100000,
        -1, -5, -9, -10, -42, -99, -100, -999, -1000, -9999, -10000, -99999, -100000,
        (1 << 47) - 1, -(1 << 47), 1 << 47, -(1 << 47) - 1,
        (1 << 63) - 1, -(1 << 63), 1 << 63, -(1 << 63) - 1,
        10**30, -(10**30),
    ]
    # Run twice so the call site warms up through the vectorcall cache
    for _ in range(3):
        for v in values:
            s = str(v)
            assert type(s) is str
            assert s == f"{v}"
            assert int(s) == v
            assert s.isascii()

    # bool, exact str, subclasses, 0-arg, 2/3-arg, kwargs
    assert str() == ""
    assert str(True) == "True"
    assert str(False) == "False"
    s = "hello world"
    assert str(s) is s
    assert str(MyInt(42)) == "42"
    assert str(CustomInt(42)) == "int:42"
    ms = MyStr("abc")
    assert str(ms) == "abc" and type(str(ms)) is str
    assert str(CustomStr("abc")) == "custom:abc"
    assert str(b"hello", "utf-8") == "hello"
    assert str(b"hi\xff", "utf-8", "replace") == "hi\ufffd"
    assert str(object=123) == "123"
    assert str(b"abc", encoding="ascii", errors="strict") == "abc"


test_split_ascii_whitespace()
test_split_unicode_whitespace_and_surrogates()
test_split_explicit_sep()
test_split_warm_site_polymorphism()
test_join_exact_list_and_tuple()
test_join_subclasses_iterables_and_errors()
test_join_warm_site_polymorphism()
test_str_int_boundaries_and_types()
print("ALL_STR_HOT_PATH_TESTS_OK")
