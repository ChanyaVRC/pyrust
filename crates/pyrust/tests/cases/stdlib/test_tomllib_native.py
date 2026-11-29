# CPython 3.12.3 parity for the native Rust `tomllib` (issue #3531): every
# TOML 1.0.0 value type, `load` / `loads` argument handling, exact
# `TOMLDecodeError` messages and coordinates, exception chaining, the
# `cached_tz` timezone cache and the recursion depth of nested values.

import datetime
import decimal
import io
import math
import sys
import tomllib


def show(label, toml, **kw):
    try:
        print(label, repr(tomllib.loads(toml, **kw)))
    except Exception as e:
        print(label, "->", type(e).__name__, e)


# --- Module surface -------------------------------------------------------
print("all:", tomllib.__all__, type(tomllib.__all__).__name__)
print("doc:", tomllib.__doc__)
err = tomllib.TOMLDecodeError
print("err:", err.__name__, err.__qualname__, err.__module__, err.__doc__)
print("mro:", [c.__name__ for c in err.__mro__])
print("args:", err("boom").args, str(err("boom")))
print("fn docs:", tomllib.loads.__doc__, "|", tomllib.load.__doc__)
print("fn names:", tomllib.loads.__name__, tomllib.load.__name__)
print("public:", [n for n in vars(tomllib) if not n.startswith("_")])

# --- Basic strings --------------------------------------------------------
show("basic", r'''
esc = "\b\t\n\f\r\"\\"
u4 = "\u0041\u00e9\u03B1\u2603"
u8 = "\U00000041\U0001F600\U0010FFFF"
tab = "a	b"
empty = ""
quote_in = "say \"hi\""
unicode = "日本語 ✓"
''')

# --- Multiline basic strings ----------------------------------------------
show("ml_basic", r'''
trim = """
first line
second"""
cont = """\
  The quick brown \


  fox jumps over \
    the lazy dog.\
"""
spaces = """a \
   b"""
one = """a"b"c"""
two = """a""b"""
four = """x""""
five = """x"""""
empty = """"""
newline_only = """
"""
escapes = """\u0041\t\"\\"""
''')
show("ml_crlf", 'a = """\r\nline1\r\nline2"""\r\nb = 1\r\n')
show("ml_ws_backslash", 'a = """a \\   \n   b"""\nb = """x\\\t \t\n\n  y"""\n')

# --- Literal strings ------------------------------------------------------
show("literal", r"""
win = 'C:\Users\nodejs\templates'
quoted = 'Tom "Dubs" Preston-Werner'
regex = '<\i\c*\s*>'
empty = ''
tab = 'a	b'
""")
show("ml_literal", """
regex = '''I [dw]on't need \\d{2} apples'''
lines = '''
The first newline is
trimmed in raw strings.
   All other whitespace
   is preserved.
'''
four = ''''x''''
five = '''x'''''
""")

# --- Keys -----------------------------------------------------------------
show("keys", r'''
bare_key = 1
bare-key = 2
1234 = 3
"127.0.0.1" = 4
"quoted \u0041" = 5
'single' = 6
"" = 7
a . b . c = 8
site."google.com" = true
3.14159 = "pi"
-_- = "dash"
''')

# --- Integers -------------------------------------------------------------
show("ints", """
dec = [+99, 42, 0, -17, +0, -0, 1_000, 5_349_221, 1_2_3]
hex = [0xDEADBEEF, 0xdeadbeef, 0xdead_beef, 0x0, 0x00ff]
oct = [0o01234567, 0o755, 0o0]
bin = [0b11010110, 0b1101_0110, 0b0]
big = [9223372036854775807, -9223372036854775808, 9223372036854775808, -9223372036854775809]
huge = 123456789012345678901234567890123456789
hugehex = 0xFFFF_FFFF_FFFF_FFFF_FFFF_FFFF
""")
ints = tomllib.loads("a = 1\nb = 0x10\nc = 99999999999999999999999\n")
print("int types:", [type(v).__name__ for v in ints.values()])
try:
    tomllib.loads("a = " + "1" * 5000)
except ValueError as e:
    print("digit limit:", type(e).__name__, e)
print("hex exempt:", tomllib.loads("a = 0x" + "f" * 5000)["a"].bit_length())

# --- Floats ---------------------------------------------------------------
fl = tomllib.loads("""
f = [+1.0, 3.1415, -0.01, 5e+22, 1e06, -2E-2, 6.626e-34, 224_617.445_991_228]
z = [0.0, -0.0, +0.0, 0e0, 1e400, -1e400, 1e-400]
s = [inf, +inf, -inf, nan, +nan, -nan]
e = [1E5, 1e+5, 1e-5, 1_0e1_0, 0.1e1]
""")
print("floats:", fl["f"], fl["e"])
print("zeros:", fl["z"], [math.copysign(1.0, v) for v in fl["z"]])
print("specials:", fl["s"][:3], [math.isnan(v) for v in fl["s"][3:]])
print("float types:", {type(v).__name__ for v in fl["f"] + fl["s"]})

# --- parse_float ----------------------------------------------------------
calls = []


def record(text):
    calls.append(text)
    return decimal.Decimal(text)


pf = tomllib.loads(
    "a = 1.5\nb = 1_000.25\nc = [inf, -nan, +inf, 1e5, 2E-3]\nd = 42\ne = 0x1f\n",
    parse_float=record,
)
print("pf calls:", calls)
print("pf values:", pf)
print("pf str:", tomllib.loads("x = 1_2.3_4e+5_6\ny = -inf\n", parse_float=str))
print("pf tuple:", tomllib.loads("x = 1.5\n", parse_float=lambda s: (s,)))


class MyFloat(float):
    pass


print("pf subclass:", type(tomllib.loads("x = 2.5", parse_float=MyFloat)["x"]).__name__)
print("pf explicit float:", tomllib.loads("x = 2.5", parse_float=float))
print("pf None unused:", tomllib.loads("x = 1", parse_float=None))
for bad in (dict, list, lambda s: {}, lambda s: [s]):
    try:
        tomllib.loads("x = [1, 2.5]", parse_float=bad)
    except ValueError as e:
        print("pf bad:", type(e).__name__, e)


class DictSub(dict):
    pass


try:
    tomllib.loads("x = 2.5", parse_float=lambda s: DictSub())
except ValueError as e:
    print("pf dict subclass:", e)
try:
    tomllib.loads("x = 2.5", parse_float=None)
except TypeError as e:
    print("pf not callable:", e)


def boom(text):
    raise RuntimeError("boom " + text)


try:
    tomllib.loads("a = 1\nb = 3.0\n", parse_float=boom)
except RuntimeError as e:
    print("pf raises:", e)

# --- Booleans -------------------------------------------------------------
show("bools", "t = true\nf = false\narr = [true, false]\n")

# --- Dates and times ------------------------------------------------------
dt = tomllib.loads("""
odt1 = 1979-05-27T07:32:00Z
odt2 = 1979-05-27T00:32:00-07:00
odt3 = 1979-05-27T00:32:00.999999-07:00
odt4 = 1979-05-27 07:32:00Z
odt5 = 1979-05-27t07:32:00z
odt6 = 1979-05-27T07:32:00+05:30
odt7 = 1979-05-27T07:32:00.123456789+00:00
odt8 = 1979-05-27T07:32:00-00:00
odt9 = 1979-05-27T07:32:00+23:59
odt10 = 1979-05-27T07:32:00.1-23:59
ldt1 = 1979-05-27T07:32:00
ldt2 = 1979-05-27T00:32:00.999999
ldt3 = 1979-05-27 07:32:00.5
ld1 = 1979-05-27
ld2 = 2024-02-29
ld3 = 2000-02-29
ld4 = 0001-01-01
ld5 = 9999-12-31
lt1 = 07:32:00
lt2 = 00:32:00.999999
lt3 = 23:59:59.1
lt4 = 12:34:56.123456999
lt5 = 00:00:00.000001
""")
for k, v in dt.items():
    print(k, repr(v), type(v).__name__)
print("utc is:", [dt[k].tzinfo is datetime.timezone.utc for k in ("odt1", "odt5", "odt7", "odt8")])
print("offsets:", dt["odt2"].utcoffset(), dt["odt6"].utcoffset(), dt["odt10"].utcoffset())
print("naive:", dt["ldt1"].tzinfo is None)
again = tomllib.loads("x = 2001-01-01T00:00:00-07:00\ny = 2002-02-02T02:02:02+05:30\n")
print("cached_tz:", again["x"].tzinfo is dt["odt2"].tzinfo, again["y"].tzinfo is dt["odt6"].tzinfo)
print("dt arrays:", tomllib.loads("a = [1979-05-27, 07:32:00, 1979-05-27T07:32:00Z]\n"))

for label, value in (
    ("feb29", "2023-02-29"),
    ("feb29_1900", "1900-02-29"),
    ("apr31", "2023-04-31"),
    ("year0", "0000-01-01"),
    ("year0_dt", "0000-01-01T00:00:00"),
    ("bad_day_dt", "2023-02-30T00:00:00Z"),
    ("bad_day_off", "2023-06-31 12:00:00+01:00"),
):
    try:
        tomllib.loads("d = " + value)
    except tomllib.TOMLDecodeError as e:
        print("bad date:", label, e, repr(e.__cause__), e.__suppress_context__)

# --- Arrays ---------------------------------------------------------------
show("arrays", """
empty = []
ints = [ 1, 2, 3 ]
nested = [ [ 1, 2 ], [3, [4, [5]]] ]
mixed = [ 0.1, "two", 3, true, [], {} ]
trailing = [
  1, # first
  2, # second
  3, # trailing comma
]
comments_only = [ # just a comment
]
inline_tables = [ { x = 1 }, { x = 2, y.z = 3 } ]
ws = [	1	,	2	]
""")

# --- Inline tables --------------------------------------------------------
show("inline", """
empty = {}
name = { first = "Tom", last = "Preston-Werner" }
point = { x = 1, y = 2 }
animal = { type.name = "pug", type.age = 3 }
nested = { a = { b = { c = [1, 2] } } }
dotted = { a.b.c = 1, a.b.d = 2, a.e = 3 }
quoted = { "a b" = 1, 'c.d' = 2 }
""")

# --- Tables and arrays of tables ------------------------------------------
show("tables", """
top = 0
[table-1]
key1 = "some string"
[ dog . "tater.man" ]
type.name = "pug"
[a.b.c]
d = 1
[a]
e = 2
[x.y.z.w]
[x]
v = 3
[a.b.f]
g = 4
""")
show("aot", """
[[products]]
name = "Hammer"
[[products]]  # empty table within the array
[[products]]
name = "Nail"
[[fruits]]
name = "apple"
[fruits.physical]
color = "red"
[[fruits.varieties]]
name = "red delicious"
[[fruits.varieties]]
name = "granny smith"
[[fruits]]
name = "banana"
[[fruits.varieties]]
name = "plantain"
""")
show("aot_reopen", "[[a]]\nb.c = 1\n[a.d]\ne = 1\n[[a]]\nb.c = 2\n[a.d]\ne = 2\n")
show("deep_header", "[" + ".".join("k%d" % i for i in range(50)) + "]\nv = 1\n")
show("crlf", "a = 1\r\n[t]\r\nb = 'x'\r\n# c\r\n")
show("whitespace_only", " \t\n\n\t # comment\n")
show("empty", "")

# --- Lone surrogates in the source str ------------------------------------
sur = tomllib.loads('a = "x\ud800y"\nb = \'\udfff\'\n"\ud83d" = 1\n')
print("surrogates:", repr(sur))
show("surrogate_col", 'a = "\ud800\x01"')
show("surrogate_key_col", '"\ud800" = 1 x')

# --- load() ---------------------------------------------------------------
print("load:", tomllib.load(io.BytesIO(b'title = "TOML"\n[owner]\nname = "Alice"\npi = 3.14\n')))
print("load utf8:", tomllib.load(io.BytesIO("a = 'é✓'\r\n".encode())))
print("load parse_float:", tomllib.load(io.BytesIO(b"v = 2.5\n"), parse_float=decimal.Decimal))
try:
    tomllib.load(io.BytesIO(b"\xef\xbb\xbfa = 1"))
except tomllib.TOMLDecodeError as e:
    print("load bom:", e)
try:
    tomllib.load(io.BytesIO(b"a = '\xff'"))
except UnicodeDecodeError as e:
    print("load bad utf8:", type(e).__name__, e.reason, e.start)
try:
    tomllib.load(io.StringIO("a = 1"))
except TypeError as e:
    print("load text:", e)
    print("load text chain:", e.__cause__, e.__suppress_context__, type(e.__context__).__name__, e.__context__)


class ByteArrayReader:
    def read(self):
        return bytearray(b"a = [1, 2]")


class ViewReader:
    def read(self):
        return memoryview(b"a = 1")


print("load bytearray:", tomllib.load(ByteArrayReader()))
try:
    tomllib.load(ViewReader())
except TypeError as e:
    print("load memoryview:", e)
try:
    tomllib.load(42)
except AttributeError as e:
    print("load no read:", e)
try:
    tomllib.load(io.BytesIO(b"a = ["))
except tomllib.TOMLDecodeError as e:
    print("load decode error:", e)

# --- loads() argument handling --------------------------------------------
for bad in (b"a = 1", bytearray(b"a = 1"), 123, None, ["a = 1"]):
    try:
        tomllib.loads(bad)
    except (TypeError, AttributeError) as e:
        print("loads non-str:", type(bad).__name__, type(e).__name__, e)


class S(str):
    pass


print("loads str subclass:", tomllib.loads(S("a = 1\r\nb = 2")))
for call in (
    lambda: tomllib.loads(),
    lambda: tomllib.loads("a = 1", float),
    lambda: tomllib.loads("a = 1", float, parse_float=float),
    lambda: tomllib.loads(s="a = 1"),
    lambda: tomllib.loads("a = 1", foo=1),
    lambda: tomllib.loads(foo=1, s="a"),
    lambda: tomllib.loads(parse_float=float),
    lambda: tomllib.load(),
    lambda: tomllib.load(fp=io.BytesIO(b"")),
    lambda: tomllib.load(io.BytesIO(b""), float),
    lambda: tomllib.load(io.BytesIO(b""), bar=2),
):
    try:
        call()
    except TypeError as e:
        print("arg error:", e)

# --- Invalid documents: exact messages and coordinates --------------------
invalid = [
    # statements
    ("invalid_statement", "a = 1\n= 2\n"),
    ("dot_statement", ".a = 1"),
    ("non_ascii_statement", "é = 1"),
    ("lone_cr_statement", "a = 1\n\rb = 2\n"),
    ("lone_cr_after_value", "a = 1\r"),
    ("trailing_garbage", "a = 1 b"),
    ("two_kv_same_line", "a = 1 b = 2\n"),
    ("table_trailing", "[a] b\n"),
    ("bad_bool_suffix", "a = truefalse\n"),
    ("tru", "a = tru\n"),
    # keys
    ("missing_eq", "a 1\n"),
    ("key_space", "a b = 1\n"),
    ("missing_value", "a =\n"),
    ("missing_value_eof", "a ="),
    ("dotted_empty_part", "a..b = 1\n"),
    ("dotted_trailing", "a. = 1\n"),
    ("ml_key", '"""a""" = 1\n'),
    ("bad_key_char", "a.é = 1\n"),
    ("table_empty", "[]\n"),
    ("aot_empty", "[[]]\n"),
    ("table_unclosed", "[a\n"),
    ("table_space", "[a b]\n"),
    ("aot_unclosed", "[[a]\n"),
    ("aot_space", "[[a] ]\n"),
    ("table_dot_end", "[a.]\n"),
    # redefinitions
    ("dup_key", "a = 1\na = 2\n"),
    ("dup_dotted", "a.b = 1\na.b = 2\n"),
    ("dup_table", "[a]\nx = 1\n[a]\ny = 2\n"),
    ("dup_table_nested", "[x]\n[x.y.z]\n[x.y.z]\n"),
    ("dotted_then_table", "a.b = 1\n[a]\n"),
    ("dotted_then_subtable", "a.b = 1\n[other]\n[a.b]\n"),
    ("table_then_dotted", "[a.b]\nx = 1\n[a]\nb.y = 2\n"),
    ("dotted_in_table_then_table", "[a]\nb.c = 1\n[a.b]\n"),
    ("scalar_then_table", "a = 1\n[a]\n"),
    ("scalar_then_aot", "a = 1\n[[a]]\n"),
    ("scalar_then_dotted", "a = 1\na.b.c = 2\n"),
    ("table_then_aot", "[a]\n[[a]]\n"),
    ("aot_then_table", "[[a]]\n[a]\n"),
    ("subtable_overwrite", "[a.b]\n[a]\nb = 1\n"),
    ("inline_then_dotted", "a = { b = 1 }\na.c = 2\n"),
    ("inline_then_table", "a = { b = 1 }\n[a]\n"),
    ("inline_then_subtable", "a = {}\n[a.b]\n"),
    ("inline_then_aot", "a = {}\n[[a]]\n"),
    ("inline_nested_then_dotted", "a = { b = { c = 1 } }\na.b.d = 2\n"),
    ("array_then_aot", "a = [1]\n[[a]]\n"),
    ("array_then_aot_sub", "a = [{}]\n[[a.b]]\n"),
    ("array_then_dotted", "a = []\na.b = 1\n"),
    ("table_in_aot_frozen", "[[t]]\nx = { y = 1 }\n[t.x]\n"),
    # inline tables
    ("inline_trailing_comma", "a = { b = 1, }\n"),
    ("inline_newline", "a = {\nb = 1\n}\n"),
    ("inline_newline_after_comma", "a = { b = 1,\nc = 2 }\n"),
    ("inline_dup", "a = { b = 1, b = 2 }\n"),
    ("inline_dup_quoted", "a = { 'b' = 1, \"b\" = 2 }\n"),
    ("inline_mutate_nested", "a = { b = { c = 1 }, b.d = 2 }\n"),
    ("inline_mutate_array", "a = { b = [1], b = 2 }\n"),
    ("inline_dotted_then_key", "a = { b.c = 1, b = 2 }\n"),
    ("inline_scalar_then_dotted", "a = { b = 1, b.c = 2 }\n"),
    ("inline_unclosed", "a = { b = 1\n"),
    ("inline_unclosed_eof", "a = { b = 1"),
    ("inline_no_comma", "a = { b = 1 c = 2 }\n"),
    ("inline_comment", "a = { b = 1 # c\n}\n"),
    # arrays
    ("array_unclosed", "a = [1, 2\n"),
    ("array_unclosed_eof", "a = [1,"),
    ("array_double_comma", "a = [1,, 2]\n"),
    ("array_no_comma", "a = [1 2]\n"),
    ("array_leading_comma", "a = [, 1]\n"),
    ("array_bad_comment", "a = [1, # bad\x01\n2]\n"),
    # numbers
    ("leading_zero", "a = 01\n"),
    ("leading_zero_neg", "a = -01\n"),
    ("leading_zero_double", "a = 00\n"),
    ("leading_zero_float", "a = 01.5\n"),
    ("leading_underscore", "a = _1\n"),
    ("trailing_underscore", "a = 1_\n"),
    ("double_underscore", "a = 1__2\n"),
    ("signed_hex", "a = +0x1\n"),
    ("signed_oct", "a = -0o7\n"),
    ("signed_bin", "a = +0b1\n"),
    ("hex_no_digits", "a = 0x\n"),
    ("hex_bad_digit", "a = 0xg\n"),
    ("hex_leading_underscore", "a = 0x_1\n"),
    ("hex_trailing_underscore", "a = 0x1_\n"),
    ("capital_hex_prefix", "a = 0X1\n"),
    ("oct_bad_digit", "a = 0o8\n"),
    ("bin_bad_digit", "a = 0b2\n"),
    ("float_no_frac", "a = 1.\n"),
    ("float_no_int", "a = .5\n"),
    ("float_underscore_dot", "a = 1_.5\n"),
    ("float_dot_underscore", "a = 1._5\n"),
    ("float_bad_exp", "a = 1e\n"),
    ("float_exp_underscore", "a = 1e_5\n"),
    ("float_exp_sign_only", "a = 1e+\n"),
    ("float_frac_then_e", "a = 1.5e\n"),
    ("float_double_dot", "a = 1.2.3\n"),
    ("capital_inf", "a = Inf\n"),
    ("capital_nan", "a = NaN\n"),
    ("infinity", "a = infinity\n"),
    ("sign_only", "a = +\n"),
    # dates and times
    ("bad_month", "d = 2023-13-01\n"),
    ("bad_month_zero", "d = 2023-00-01\n"),
    ("bad_day_zero", "d = 2023-01-00\n"),
    ("bad_day_32", "d = 2023-01-32\n"),
    ("short_year", "d = 123-01-01\n"),
    ("date_t_only", "d = 1979-05-27T\n"),
    ("date_no_seconds", "d = 1979-05-27 07:32\n"),
    ("bad_hour", "t = 24:00:00\n"),
    ("bad_minute", "t = 12:60:00\n"),
    ("bad_second", "t = 12:00:60\n"),
    ("time_no_seconds", "t = 07:32\n"),
    ("time_dot_only", "t = 07:32:00.\n"),
    ("bad_offset_hour", "d = 1979-05-27T07:32:00+24:00\n"),
    ("bad_offset_minute", "d = 1979-05-27T07:32:00+05:60\n"),
    ("offset_no_colon", "d = 1979-05-27T07:32:00+0530\n"),
    ("offset_on_time", "t = 07:32:00Z\n"),
    ("time_frac_then_offset", "d = 1979-05-27T07:32:00.Z\n"),
    # basic strings
    ("invalid_escape", 's = "\\a"\n'),
    ("invalid_escape_nonascii", 's = "\\é"\n'),
    ("escape_space_single_line", 's = "\\ "\n'),
    ("backslash_eof", 's = "\\'),
    ("unicode_short", 's = "\\u123"\n'),
    ("unicode_bad_hex", 's = "\\uzzzz"\n'),
    ("unicode_short_eof", 's = "\\u12'),
    ("unicode_surrogate", 's = "\\uD800"\n'),
    ("unicode_low_surrogate", 's = "\\uDFFF"\n'),
    ("unicode_too_big", 's = "\\U00110000"\n'),
    ("unicode_max", 's = "\\UFFFFFFFF"\n'),
    ("unicode_8_short", 's = "\\U0001F60"\n'),
    ("unterminated_basic", 's = "hello'),
    ("newline_in_basic", 's = "hello\nworld"\n'),
    ("ctrl_in_basic", 's = "a\x00b"\n'),
    ("del_in_basic", 's = "a\x7fb"\n'),
    ("cr_in_basic", 's = "a\rb"\n'),
    ("nonascii_then_ctrl", 's = "日本\x01"\n'),
    # multiline basic strings
    ("unterminated_ml_basic", 's = """hello'),
    ("unterminated_ml_basic_two_quotes", 's = """hello""'),
    ("six_quotes", 's = """a""""""\n'),
    ("ml_escape_ws_text", 's = """a\\   x"""\n'),
    ("ml_escape_ws_eof", 's = """a\\   '),
    ("ml_escape_eof", 's = """a\\'),
    ("ml_bad_escape", 's = """\\q"""\n'),
    ("ctrl_in_ml_basic", 's = """a\x01b"""\n'),
    ("cr_in_ml_basic", 's = """a\rb"""\n'),
    # literal strings
    ("unterminated_literal", "s = 'hello"),
    ("newline_in_literal", "s = 'hello\nworld'\n"),
    ("ctrl_in_literal", "s = 'a\x07b'\n"),
    ("unterminated_ml_literal", "s = '''hello"),
    ("unterminated_ml_literal_two", "s = '''hello''"),
    ("six_apos", "s = '''a''''''\n"),
    ("ctrl_in_ml_literal", "s = '''a\x0bb'''\n"),
    ("cr_in_ml_literal", "s = '''a\rb'''\n"),
    # comments
    ("ctrl_in_comment", "# bad\x08comment\n"),
    ("del_in_comment", "a = 1 # x\x7f\n"),
    ("cr_in_comment", "# x\r\n# y\ry\n"),
    ("ctrl_in_comment_eof", "# x\x00"),
    # positions after non-ASCII text and CRLF
    ("col_after_nonascii", "a = 'αβγ' x\n"),
    ("col_line3", "a = 1\r\nb = 2\r\nc = = 3\r\n"),
    ("col_after_emoji", "k = \"😀😀\" ?\n"),
]
for name, doc in invalid:
    try:
        res = tomllib.loads(doc)
        print("NO ERROR:", name, res)
    except tomllib.TOMLDecodeError as e:
        print("err:", name, "|", e)

# --- Exception chaining ---------------------------------------------------
for name, doc in (
    ("unterminated", 'a = "x'),
    ("bad_escape", 'a = "\\x"'),
    ("nest_key", "a = 1\na.b = 2"),
    ("not_a_list", "[a]\n[[a]]"),
    ("expected_quote", "a = 'x"),
    ("plain", "a = 1\na = 2"),
    ("bad_date", "a = 2023-02-30"),
):
    try:
        tomllib.loads(doc)
    except tomllib.TOMLDecodeError as e:
        print(
            "chain:",
            name,
            repr(e.__cause__),
            repr(e.__context__),
            e.__suppress_context__,
        )

# While the caller handles an exception, it becomes the implicit context of
# the exception the parser itself was handling.
for name, doc in (
    ("outer_unterminated", 'a = "x'),
    ("outer_plain", "a = 1\na = 2"),
    ("outer_bad_date", "a = 2023-02-30"),
):
    try:
        raise KeyError("outer")
    except KeyError:
        try:
            tomllib.loads(doc)
        except tomllib.TOMLDecodeError as e:
            inner = e.__context__
            print("chain:", name, repr(inner), repr(getattr(inner, "__context__", None)))
try:
    raise KeyError("outer")
except KeyError:
    try:
        tomllib.load(io.StringIO("x"))
    except TypeError as e:
        print("chain: outer_load", repr(e.__context__), repr(e.__context__.__context__))

# --- Recursion depth of nested values -------------------------------------


def max_depth(make):
    lo, hi = 1, 1200
    while lo < hi:
        mid = (lo + hi + 1) // 2
        try:
            tomllib.loads(make(mid))
            lo = mid
        except RecursionError:
            hi = mid - 1
    return lo


print("depth arrays:", max_depth(lambda n: "a = " + "[" * n + "]" * n))
print("depth arrays ws:", max_depth(lambda n: "a = " + "[ #c\n" * n + "]" * n))
print("depth tables:", max_depth(lambda n: "a = " + "{b = " * n + "1" + "}" * n))
print("depth quoted:", max_depth(lambda n: "a = " + '{"b" = ' * n + "1" + "}" * n))
print("depth mixed:", max_depth(lambda n: "a = " + "[{b = " * n + "1" + "}]" * n))
try:
    tomllib.loads("a = " + "[" * 5000 + "]" * 5000)
except RecursionError as e:
    print("recursion:", e)

old_limit = sys.getrecursionlimit()
sys.setrecursionlimit(20000)
deep = tomllib.loads("a = " + "[" * 3000 + "1" + "]" * 3000)["a"]
level = 0
while isinstance(deep, list):
    deep = deep[0]
    level += 1
print("raised limit:", level, deep)
sys.setrecursionlimit(old_limit)

print("tomllib native parity ok")
