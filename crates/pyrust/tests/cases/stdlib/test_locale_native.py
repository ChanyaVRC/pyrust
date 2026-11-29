# CPython 3.12.3 parity for the native `locale` / `_locale` port (#3539).
#
# Everything printed is deterministic on Ubuntu (glibc) and Windows (UCRT)
# CPython alike: only the "C" locale is ever activated, real-locale data
# comes from `_override_localeconv` or a patched `localeconv`, and the
# environment-dependent paths (`getdefaultlocale`, `resetlocale`, mixed
# category settings) run on POSIX only with a controlled environment.
import os
import sys
import warnings
import locale
import _locale

POSIX = sys.platform != "win32"


def show(label, *values):
    print(label, *values)


def attempt(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "->", type(exc).__name__ + ":", exc)
    else:
        print(label, "=", repr(result))


# 1. Module surface -----------------------------------------------------------
show("all", locale.__all__)
expected = {
    "__doc__", "sys", "_builtin_str", "__all__", "_strcoll", "_strxfrm", "setlocale",
    "localeconv", "strcoll", "strxfrm", "getencoding", "LC_CTYPE", "LC_TIME", "LC_COLLATE",
    "LC_MONETARY", "LC_MESSAGES", "LC_NUMERIC", "LC_ALL", "CHAR_MAX", "Error", "_localeconv",
    "_override_localeconv", "_grouping_intervals", "_group", "_strip_padding", "_format",
    "_localize", "format_string", "currency", "str", "delocalize", "localize", "atof", "atoi",
    "_setlocale", "_replace_encoding", "_append_modifier", "normalize", "_parse_localename",
    "_build_localename", "getdefaultlocale", "_getdefaultlocale", "getlocale", "resetlocale",
    "getpreferredencoding", "locale_encoding_alias", "locale_alias", "windows_locale",
}
show("namespace", [name for name in vars(locale) if name in expected])
# (`_locale._getdefaultlocale` is the Win32-only API; pyrust's emulated C
# library does not provide it, so `locale` takes its POSIX fallback.)
show("c_namespace", [name for name in vars(_locale)
                     if name in expected and name != "_getdefaultlocale"])
show("CHAR_MAX", locale.CHAR_MAX, _locale.CHAR_MAX)
show("constants", all(getattr(locale, n) == getattr(_locale, n) for n in (
    "LC_ALL", "LC_CTYPE", "LC_COLLATE", "LC_MONETARY", "LC_NUMERIC", "LC_TIME")))
show("constants_distinct", len({locale.LC_ALL, locale.LC_CTYPE, locale.LC_COLLATE,
                                locale.LC_MONETARY, locale.LC_NUMERIC, locale.LC_TIME}))
show("Error", locale.Error, locale.Error.__module__, locale.Error.__qualname__,
     locale.Error.__doc__, locale.Error.__mro__, locale.Error is _locale.Error)
show("shared", locale.strcoll is _locale.strcoll, locale.strxfrm is _locale.strxfrm,
     locale.getencoding is _locale.getencoding, locale._localeconv is _locale.localeconv,
     locale._setlocale is _locale.setlocale, locale.setlocale is _locale.setlocale,
     locale.localeconv is _locale.localeconv)
show("bindings", locale._builtin_str is str, locale.sys is sys, locale._override_localeconv)
show("c_doc", _locale.__doc__)
for name in ("setlocale", "localeconv", "strcoll", "strxfrm", "getencoding"):
    show("c_doc", name, repr(getattr(_locale, name).__doc__))
for name in ("normalize", "format_string", "currency", "str", "delocalize", "localize",
             "atof", "atoi", "getlocale", "setlocale", "resetlocale", "getdefaultlocale",
             "localeconv", "_parse_localename", "_build_localename", "_strcoll", "_strxfrm"):
    show("doc", name, repr(getattr(locale, name).__doc__))
show("module_doc", locale.__doc__.splitlines()[0])

# 2. Data tables --------------------------------------------------------------
show("tables", len(locale.locale_alias), len(locale.locale_encoding_alias),
     len(locale.windows_locale))
show("alias_head", list(locale.locale_alias.items())[:4])
show("alias_tail", list(locale.locale_alias.items())[-4:])
for key in ("c", "posix", "en_us", "ja_jp", "sr_rs@latin", "zh_tw", "bokm\xe5l", "c.utf8",
            "de_de@euro", "universal.utf8@ucs4", "nonexistent"):
    show("alias", ascii(key), repr(locale.locale_alias.get(key)))
show("encoding_alias", list(locale.locale_encoding_alias.items())[:6])
show("encoding_alias_tail", list(locale.locale_encoding_alias.items())[-6:])
for key in (0x0409, 0x0411, 0x0804, 0x0c0a, 0x0435, 0x9999):
    show("windows_locale", hex(key), locale.windows_locale.get(key))
show("windows_locale_head", list(locale.windows_locale.items())[:5])

# 3. normalize / _parse_localename / _build_localename -----------------------
for name in ("en_US", "en_US.utf8", "en_US.UTF-8", "EN_us.Utf-8", "sr_RS@latin",
             "sr_RS.UTF-8@latin", "de_DE.ISO8859-1@euro", "de_DE@euro", "de_DE.utf8@euro",
             "C", "POSIX", "c", "C.UTF-8", "ja_JP", "ja_JP.SJIS", "ja_JP.cp932", "ja_JP.eucJP",
             "zh_CN.utf8", "zh_TW.Big5", "ca_ES@valencia", "ca_ES.utf8@valencia",
             "be_BY@latin", "uz_UZ@cyrillic", "fr_FR.ISO-8859-15@euro", "nl_BE@euro",
             "en_US.88591", "en_US:utf8", "de_DE.latin-1", "pt_BR.cp1252", "iw_IL", "no_NO",
             "fran\xe7ais", "bokm\xe5l", "xx_YY", "xx_YY.utf8", "en_US.foo@bar", "a.b.c",
             "a@b@c", "", "Japanese_Japan.932"):
    attempt("normalize " + ascii(name), locale.normalize, name)
    attempt("parse " + ascii(name), locale._parse_localename, name)
attempt("normalize int", locale.normalize, 5)
attempt("normalize none", locale.normalize, None)
for value in (("en_US", "UTF-8"), (None, None), ("C", None), (None, "UTF-8"), ["de_DE", "L1"],
              ("a", "b", "c"), ("x",), 5, "ab", ("en", 5), (5, None)):
    attempt("build " + repr(value), locale._build_localename, value)
for code, encoding in (("en_US.ISO8859-1", "utf8"), ("ja_JP", "sjis"), ("de", "latin-1"),
                       ("x.y", "koi8-r"), ("zz", "UNKNOWN-ENC"), ("a", "ascii"), ("a", "C")):
    attempt("replace_encoding", locale._replace_encoding, code, encoding)
for code, modifier in (("de_DE", "euro"), ("de_DE.ISO8859-1", "euro"), ("de_DE.UTF-8", "euro"),
                       ("de_DE.cp1252", "euro"), ("sr_RS", "latin")):
    attempt("append_modifier", locale._append_modifier, code, modifier)

# Additions to the live tables are honoured.
locale.locale_alias["pyrust_alias"] = "pt_PT.UTF-8"
attempt("normalize added", locale.normalize, "pyrust_alias")
attempt("normalize added enc", locale.normalize, "pyrust_alias.latin1")
del locale.locale_alias["pyrust_alias"]
locale.locale_encoding_alias["pyrustenc"] = "PYRUST-ENC"
attempt("normalize added encoding", locale.normalize, "de_DE.pyrustenc")
del locale.locale_encoding_alias["pyrustenc"]

# 4. setlocale / getlocale in the C locale -----------------------------------
saved = locale.setlocale(locale.LC_ALL)
try:
    show("setlocale C", locale.setlocale(locale.LC_ALL, "C"))
    for cat in ("LC_CTYPE", "LC_COLLATE", "LC_TIME", "LC_MONETARY", "LC_NUMERIC"):
        show("query", cat, locale.setlocale(getattr(locale, cat)),
             locale.getlocale(getattr(locale, cat)))
    show("query LC_ALL", locale.setlocale(locale.LC_ALL), locale.getlocale(locale.LC_ALL))
    show("getlocale default", locale.getlocale())
    attempt("getlocale kw", locale.getlocale, category=locale.LC_NUMERIC)
    attempt("setlocale tuple", locale.setlocale, locale.LC_ALL, ("C", None))
    attempt("setlocale tuple none", locale.setlocale, locale.LC_NUMERIC, (None, None))
    attempt("setlocale empty tuple", locale.setlocale, locale.LC_ALL, ())
    attempt("setlocale bad tuple", locale.setlocale, locale.LC_ALL, ["C", "x", "y"])
    attempt("setlocale int locale", locale.setlocale, locale.LC_ALL, 5)
    attempt("setlocale false", locale.setlocale, locale.LC_ALL, 0)
    attempt("setlocale bad name", locale.setlocale, locale.LC_ALL, "no_such_locale_ZZ_9")
    attempt("setlocale bad name cat", locale.setlocale, locale.LC_NUMERIC, "no_such_locale_ZZ_9")
    attempt("setlocale bad category", locale.setlocale, 12345, "C")
    attempt("query bad category", locale.setlocale, 12345)
    attempt("getlocale bad category", locale.getlocale, 12345)
    attempt("setlocale str category", locale.setlocale, "x", "C")
    attempt("setlocale missing", locale.setlocale)
    attempt("_setlocale kw", _locale.setlocale, category=locale.LC_ALL)
    attempt("_setlocale many", _locale.setlocale, 1, "C", 3)
    attempt("_setlocale none", _locale.setlocale)
    attempt("_setlocale float", _locale.setlocale, 1.5)
    attempt("_setlocale huge", _locale.setlocale, 2 ** 70)
    attempt("_setlocale tuple", _locale.setlocale, locale.LC_ALL, ("C", None))
    attempt("_setlocale nul", _locale.setlocale, locale.LC_ALL, "C\0")
    show("still C", locale.setlocale(locale.LC_ALL))

    # getlocale(LC_ALL) on a composite setting, through the `_setlocale` global
    original_setlocale = locale._setlocale
    locale._setlocale = lambda category, value=None: "LC_CTYPE=C;LC_NUMERIC=C"
    try:
        attempt("getlocale LC_ALL composite", locale.getlocale, locale.LC_ALL)
        attempt("getlocale LC_CTYPE composite", locale.getlocale, locale.LC_CTYPE)
    finally:
        locale._setlocale = original_setlocale

    if POSIX:
        show("C.UTF-8", locale.setlocale(locale.LC_CTYPE, "C.UTF-8"))
        show("getlocale C.UTF-8", locale.getlocale(locale.LC_CTYPE))
        composite = locale.setlocale(locale.LC_ALL)
        show("composite", ";" in composite, "LC_CTYPE=C.UTF-8" in composite)
        attempt("getlocale LC_ALL mixed", locale.getlocale, locale.LC_ALL)
        show("composite roundtrip", locale.setlocale(locale.LC_ALL, composite) == composite)
        show("setlocale C again", locale.setlocale(locale.LC_ALL, "C"))
        attempt("composite partial", locale.setlocale, locale.LC_ALL, "LC_CTYPE=C;LC_NUMERIC=C")
        attempt("composite bogus", locale.setlocale, locale.LC_ALL, "LC_BOGUS=C;LC_CTYPE=C")

    # localeconv() of the C locale: exact keys, order and values
    conv = locale.localeconv()
    show("localeconv", list(conv.items()))
    show("localeconv len", len(conv), conv == _locale.localeconv())
    show("localeconv fresh", locale.localeconv() is not conv)
    conv["grouping"].append(3)
    show("localeconv copy", locale.localeconv()["grouping"])
    attempt("localeconv args", locale.localeconv, 1)
    attempt("_localeconv args", _locale.localeconv, 1)

    # 5. Collation and encodings ----------------------------------------------
    show("strcoll", [(x > 0) - (x < 0) for x in (
        locale.strcoll("apple", "banana"), locale.strcoll("banana", "apple"),
        locale.strcoll("same", "same"), locale.strcoll("abc", "ab"), locale.strcoll("", "a"))])
    show("strxfrm order", locale.strxfrm("apple") < locale.strxfrm("banana"),
         locale.strxfrm("b") > locale.strxfrm("a"))
    attempt("strcoll arg1", locale.strcoll, 1, "a")
    attempt("strcoll arg2", locale.strcoll, "a", 1)
    attempt("strcoll arity", locale.strcoll, "a")
    attempt("strcoll kw", locale.strcoll, "a", b="b")
    attempt("strcoll nul", locale.strcoll, "a\0b", "a")
    attempt("strxfrm arg", locale.strxfrm, 1)
    attempt("strxfrm arity", locale.strxfrm)
    attempt("strxfrm nul", locale.strxfrm, "a\0b")
    show("_strcoll", locale._strcoll("a", "b"), locale._strcoll("b", "a"),
         locale._strcoll("a", "a"), locale._strcoll(2, 1))
    show("_strxfrm", locale._strxfrm("abc"), locale._strxfrm([1]))
    enc = locale.getencoding()
    pref = locale.getpreferredencoding(False)
    show("encodings", type(enc).__name__, len(enc) > 0, type(pref).__name__, len(pref) > 0)
    show("preferred", type(locale.getpreferredencoding()).__name__)
    show("after preferred", locale.setlocale(locale.LC_ALL))
    attempt("getencoding args", locale.getencoding, 1)

    # 6. format_string in the C locale ------------------------------------------
    for fmt, val in (("%d", 1234567), ("%5d", 42), ("%-8d|", 42), ("%+d", 5),
                     ("%.3f", 3.14159), ("%10.2f", -1234.5), ("%e", 12345.678),
                     ("%g", 0.00001234), ("%G", 1e20), ("%x", 255), ("%o", 8), ("%c", 65),
                     ("%r", "a"), ("%s", "x"), ("%%", ()), ("%i", 7), ("%u", 7), ("%5%", ()),
                     ("%(a)s-%(b)d", {"a": "x", "b": 2}), ("%(a)s %%", {"a": 1}),
                     ("%*d", (5, 3)), ("%-*.*f|", (9, 3, 2.5)), ("%d and %s", (1, "two")),
                     ("no percent", ()), ("%z", ()), ("% d", 3), ("%(k)s)", {"k": "v"}),
                     ("%(a)z)d", {"a)z": 4}), ("%ld", 3), ("%#x", 255), ("%05.1f", 2.25),
                     ("%d", "x"), ("%d %d", (1,)), ("%d", {"a": 1})):
        attempt("fmt " + repr(fmt), locale.format_string, fmt, val)
        attempt("fmt grouping " + repr(fmt), locale.format_string, fmt, val, True)
    attempt("fmt not str", locale.format_string, 5, 1)
    attempt("fmt bytes", locale.format_string, b"%d", 1)
    attempt("fmt missing", locale.format_string, "%d")
    attempt("fmt extra", locale.format_string, "%d", 1, 2, 3, 4)
    attempt("fmt bad kw", locale.format_string, "%d", 1, bogus=1)
    show("str", locale.str(3.14), locale.str(1000.5), locale.str(1.0 / 3), locale.str(1e20),
         locale.str(12))
    attempt("str bad", locale.str, "x")
    show("atof/atoi", locale.atof("3.14"), locale.atof("2.5", str), locale.atoi("42"),
         locale.atoi("-7"))
    attempt("atoi bad", locale.atoi, "abc")
    attempt("atof bad", locale.atof, "abc")
    show("delocalize/localize", locale.delocalize("1234.56"), locale.localize("1234.56"),
         locale.localize("1234.56", True), locale.localize("1e5"))
    attempt("localize int", locale.localize, 5)
    attempt("delocalize int", locale.delocalize, 5)
    attempt("currency C", locale.currency, 12.34)
    show("_format", locale._format("%d", 1234567, True), locale._format("%*d", 5, False, False, 7),
         locale._format(percent="%.1f", value=2.25))
    attempt("_format missing", locale._format, "%d")
    attempt("_format dup", locale._format, "%d", 1, percent="%d")
    show("_localize", locale._localize("1234.5", True), locale._localize("12"))
    show("_group C", locale._group("1234567"), locale._group(""))

    # 7. Locale conventions via _override_localeconv ---------------------------
    CONVS = {
        "eu": {"decimal_point": ",", "thousands_sep": ".", "grouping": [3, 0],
               "mon_decimal_point": ",", "mon_thousands_sep": ".", "mon_grouping": [3, 0],
               "currency_symbol": "EUR", "int_curr_symbol": "EUR ", "int_frac_digits": 2,
               "frac_digits": 2, "p_cs_precedes": 0, "p_sep_by_space": 1, "n_cs_precedes": 0,
               "n_sep_by_space": 1, "p_sign_posn": 1, "n_sign_posn": 1, "positive_sign": "",
               "negative_sign": "-"},
        "in": {"decimal_point": ".", "thousands_sep": ",", "grouping": [3, 2, 0],
               "mon_decimal_point": ".", "mon_thousands_sep": ",", "mon_grouping": [3, 2, 0],
               "currency_symbol": "Rs", "int_curr_symbol": "INR ", "int_frac_digits": 2,
               "frac_digits": 2, "p_cs_precedes": 1, "p_sep_by_space": 1, "n_cs_precedes": 1,
               "n_sep_by_space": 1, "p_sign_posn": 4, "n_sign_posn": 3, "positive_sign": "",
               "negative_sign": "-"},
        "ch": {"decimal_point": ".", "thousands_sep": "'", "grouping": [3, 127],
               "mon_decimal_point": ".", "mon_thousands_sep": "'", "mon_grouping": [2, 127],
               "currency_symbol": "Fr", "int_curr_symbol": "CHF", "int_frac_digits": 3,
               "frac_digits": 0, "p_cs_precedes": 0, "p_sep_by_space": 0, "n_cs_precedes": 1,
               "n_sep_by_space": 0, "p_sign_posn": 2, "n_sign_posn": 0, "positive_sign": "+",
               "negative_sign": "~"},
        "wide": {"decimal_point": "<dp>", "thousands_sep": "--", "grouping": [1],
                 "mon_decimal_point": "", "mon_thousands_sep": "", "mon_grouping": [],
                 "currency_symbol": "", "int_curr_symbol": "", "int_frac_digits": 1,
                 "frac_digits": 1, "p_cs_precedes": 1, "p_sep_by_space": 1,
                 "n_cs_precedes": 0, "n_sep_by_space": 1, "p_sign_posn": 7,
                 "n_sign_posn": 127, "positive_sign": "P", "negative_sign": "N"},
    }
    for name, overrides in CONVS.items():
        locale._override_localeconv = overrides
        show(name, "localeconv", sorted(locale.localeconv().items()))
        for fmt, val in (("%d", 1234567), ("%d", -1234567), ("%12d", 1234567),
                         ("%-12d|", 1234567), ("%.2f", 1234567.891), ("%15.2f", -1234567.891),
                         ("%-15.2f|", 1234567.891), ("%e", 1234567.0), ("%g", 1234567.0),
                         ("%s", 1234567), ("%x", 1234567), ("%d %f", (1234, 5678.5)),
                         ("%(v)d|%(v)10.1f", {"v": 98765}), ("%*d", (10, 123456)),
                         ("%08.2f", 12345.6), ("%+.1f", 99999.9), ("%d", 0), ("%10d", -12),
                         ("%d%%", 1234)):
            print(name, "fmt", repr(fmt), repr(locale.format_string(fmt, val)),
                  repr(locale.format_string(fmt, val, grouping=True)),
                  repr(locale.format_string(fmt, val, True, True)))
        for v in (0, 1234.5, -1234.5, 1234567.891, -0.004, 10 ** 9):
            for sym in (True, False):
                for grp in (True, False):
                    for intl in (True, False):
                        attempt("%s currency %r sym=%d grp=%d intl=%d" % (name, v, sym, grp, intl),
                                locale.currency, v, sym, grp, intl)
        for s in ("1234567.891", "-1234567", "12345.67e+02", "  1234", "1234  ", ".5", "123.",
                  "abc", "1.2.3", "-"):
            attempt(name + " localize " + repr(s), locale.localize, s)
            attempt(name + " localize grouping " + repr(s), locale.localize, s, True)
            attempt(name + " localize monetary " + repr(s), locale.localize, s, True, True)
        for s in ("1.234.567,89", "1,234,567.89", "1--234<dp>5", "12 345,6"):
            print(name, "delocalize", repr(s), repr(locale.delocalize(s)))
            attempt(name + " atof " + repr(s), locale.atof, s)
        attempt(name + " atoi", locale.atoi, "1.234.567")
        for v in (1234.5, 1e20, 0.1, -123456.789, 12):
            print(name, "str", repr(v), repr(locale.str(v)))
        for s in ("1234567", "  1234567", "1234567  ", "-1234567", "12", "abc", "12ab34"):
            attempt(name + " _group " + repr(s), locale._group, s)
            attempt(name + " _group monetary " + repr(s), locale._group, s, True)
        attempt(name + " _group empty", locale._group, "")
    locale._override_localeconv = {}

    # 8. _strip_padding / _grouping_intervals ---------------------------------
    for s, amount in (("  ab  ", 2), ("  ab  ", 3), ("  ab  ", 4), ("ab", 0), ("   ", 2),
                      ("   ", 4), ("a  ", 1), ("  a", 1), ("xx", 1)):
        attempt("strip_padding %r %r" % (s, amount), locale._strip_padding, s, amount)
    for grouping in ([3, 0], [3, 127], [], [0], [1, 2, 3], [2, 0], (4, 3, 127, 5), iter([2, 1])):
        it = locale._grouping_intervals(grouping)
        out = []
        try:
            for _ in range(7):
                out.append(next(it))
        except StopIteration:
            out.append("stop")
        except ValueError as exc:
            out.append("ValueError: %s" % exc)
        show("grouping_intervals", out)
    show("grouping_intervals iter", iter(locale._grouping_intervals([1])) is not None)

    # 9. Patched module globals are honoured -----------------------------------
    original_localeconv = locale.localeconv
    locale.localeconv = lambda: {
        "decimal_point": "!", "thousands_sep": "_", "grouping": [2, 0],
        "mon_decimal_point": "?", "mon_thousands_sep": "~", "mon_grouping": [1, 0],
        "frac_digits": 1, "int_frac_digits": 2, "currency_symbol": "$",
        "int_curr_symbol": "USD ", "p_cs_precedes": 0, "n_cs_precedes": 1,
        "p_sep_by_space": 1, "n_sep_by_space": 0, "p_sign_posn": 2, "n_sign_posn": 0,
        "positive_sign": "+", "negative_sign": "-"}
    try:
        show("patched fmt", locale.format_string("%.2f", 123456.789, True),
             locale.format_string("%.2f", 123456.789, True, True))
        show("patched currency", locale.currency(1234.5, grouping=True),
             locale.currency(-1234.5, grouping=True, international=True))
        show("patched delocalize", locale.delocalize("12_34_56!7"), locale.atof("12_34_56!7"))
        show("patched str", locale.str(12345.5))
    finally:
        locale.localeconv = original_localeconv
    original_normalize = locale.normalize
    locale.normalize = lambda name: "xx_YY." + name
    try:
        show("patched parse", locale._parse_localename("abc"))
        show("patched getlocale", locale.getlocale(locale.LC_NUMERIC))
    finally:
        locale.normalize = original_normalize
    original_format = locale._format
    locale._format = lambda percent, value, *rest: "<" + percent + ">"
    try:
        show("patched _format", locale.format_string("%d-%s", (1, 2)), locale.str(1.5))
    finally:
        locale._format = original_format
    original_intervals = locale._grouping_intervals
    locale._grouping_intervals = lambda grouping: iter([1, 2])
    locale._override_localeconv = {"thousands_sep": ",", "grouping": [3, 0]}
    try:
        show("patched intervals", locale.format_string("%d", 123456789, True))
    finally:
        locale._grouping_intervals = original_intervals
        locale._override_localeconv = {}
    locale._override_localeconv = [("decimal_point", ",")]
    try:
        show("override pairs", locale.format_string("%.1f", 2.5))
    finally:
        locale._override_localeconv = {}

    # 10. getdefaultlocale / resetlocale (POSIX: the environment fallback) -----
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        result = locale.getdefaultlocale(("PYRUST_LOCALE_UNSET_VARIABLE",))
        if POSIX:
            show("getdefaultlocale unset", result)
        names = ("LC_ALL", "LC_CTYPE", "LANG", "LANGUAGE", "PYRUST_LOCALE_TEST")
        saved_env = {name: os.environ.get(name) for name in names}
        try:
            for name in names:
                if name in os.environ:
                    del os.environ[name]
            if POSIX:
                for value in ("de_DE.UTF-8", "fr_FR@euro", "gibberish_zz", "C", "UTF-8", ""):
                    os.environ["PYRUST_LOCALE_TEST"] = value
                    attempt("getdefaultlocale " + repr(value), locale.getdefaultlocale,
                            ("PYRUST_LOCALE_TEST", "PYRUST_LOCALE_UNSET_VARIABLE"))
                os.environ["LANGUAGE"] = "ja_JP.eucJP:en_US"
                attempt("getdefaultlocale LANGUAGE", locale.getdefaultlocale,
                        ("PYRUST_LOCALE_UNSET_VARIABLE", "LANGUAGE"))
                attempt("_getdefaultlocale", locale._getdefaultlocale, ["LANGUAGE"])
                os.environ["LC_ALL"] = "C"
                locale.resetlocale(locale.LC_NUMERIC)
                show("after resetlocale", locale.setlocale(locale.LC_NUMERIC))
        finally:
            for name, value in saved_env.items():
                if value is None:
                    if name in os.environ:
                        del os.environ[name]
                else:
                    os.environ[name] = value
        show("warnings", sorted({(w.category.__name__, str(w.message)) for w in caught}))
        show("warning file", sorted({os.path.basename(w.filename) for w in caught}))
finally:
    locale._override_localeconv = {}
    locale.setlocale(locale.LC_ALL, "C")
    try:
        locale.setlocale(locale.LC_ALL, saved)
    except locale.Error:
        pass
