# CPython 3.12.3 parity for the native `configparser` port (#3540).
#
# Covers the module surface, the exception hierarchy (attributes, messages,
# pickling), INI parsing options, BasicInterpolation / ExtendedInterpolation
# / LegacyInterpolation, RawConfigParser vs ConfigParser, the read_* entry
# points, getters and converters, the SectionProxy / ConfigParser mapping
# protocol, write() round trips and late binding through subclasses and
# instance attributes.  Everything printed is platform independent.
import collections
import collections.abc
import configparser
import io
import os
import pathlib
import pickle
import sys
import tempfile
import warnings
from configparser import (
    BasicInterpolation,
    ConfigParser,
    ConverterMapping,
    DuplicateOptionError,
    DuplicateSectionError,
    Error,
    ExtendedInterpolation,
    Interpolation,
    InterpolationDepthError,
    InterpolationError,
    InterpolationMissingOptionError,
    InterpolationSyntaxError,
    MissingSectionHeaderError,
    NoOptionError,
    NoSectionError,
    ParsingError,
    RawConfigParser,
    SectionProxy,
)


def show(label, *values):
    print(label, *values)


def attempt(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "->", type(exc).__name__ + ":", exc)
    else:
        print(label, "=", repr(result))


def dump(cp):
    for name in cp:
        print("  [%s]" % name, [(k, cp[name].get(k, raw=True)) for k in cp[name]])


def class_keys(cls):
    return [k for k in vars(cls) if k not in ("__dict__", "__weakref__")]


# 1. Module surface -------------------------------------------------------------
show("all:", type(configparser.__all__).__name__, configparser.__all__)
show("consts:", configparser.DEFAULTSECT, configparser.MAX_INTERPOLATION_DEPTH)
show("default_dict:", configparser._default_dict is dict)
show("unset:", type(configparser._UNSET).__name__)
show("chainmap:", configparser._ChainMap is collections.ChainMap)
show("mutable_mapping:", configparser.MutableMapping is collections.abc.MutableMapping)
show("imports:", [configparser.io is io, configparser.os is os, configparser.sys is sys])
show("public:", sorted(n for n in dir(configparser) if not n.startswith("__")))
show("doc:", configparser.__doc__.splitlines()[0])
for cls in [
    Error, NoSectionError, DuplicateSectionError, DuplicateOptionError,
    NoOptionError, InterpolationError, InterpolationMissingOptionError,
    InterpolationSyntaxError, InterpolationDepthError, ParsingError,
    MissingSectionHeaderError, Interpolation, BasicInterpolation,
    ExtendedInterpolation, configparser.LegacyInterpolation, RawConfigParser,
    ConfigParser, SectionProxy, ConverterMapping,
]:
    show(
        "class:",
        cls.__name__,
        cls.__module__,
        cls.__qualname__,
        [b.__name__ for b in cls.__bases__],
        type(cls).__name__,
        (cls.__doc__ or "").splitlines()[0],
    )
    show("  keys:", class_keys(cls))
show("mro:", [c.__name__ for c in ConfigParser.__mro__])
show("str_is_repr:", Error.__str__ is Error.__repr__)
show("abc:", issubclass(RawConfigParser, collections.abc.MutableMapping),
     isinstance(ConfigParser(), collections.abc.Mapping),
     issubclass(SectionProxy, collections.abc.MutableMapping),
     issubclass(ConverterMapping, collections.abc.MutableMapping))
show("abstract:", RawConfigParser.__abstractmethods__, SectionProxy.__abstractmethods__)
show("patterns:", RawConfigParser.SECTCRE.pattern == RawConfigParser._SECT_TMPL,
     RawConfigParser.OPTCRE.pattern == RawConfigParser._OPT_TMPL.format(delim="=|:"),
     RawConfigParser.OPTCRE_NV.pattern == RawConfigParser._OPT_NV_TMPL.format(delim="=|:"),
     RawConfigParser.NONSPACECRE.pattern,
     BasicInterpolation._KEYCRE.pattern,
     ExtendedInterpolation._KEYCRE.pattern,
     configparser.LegacyInterpolation._KEYCRE.pattern,
     ConverterMapping.GETTERCRE.pattern)
show("boolean_states:", RawConfigParser.BOOLEAN_STATES)
show("default_interp:", type(RawConfigParser._DEFAULT_INTERPOLATION).__name__,
     type(ConfigParser._DEFAULT_INTERPOLATION).__name__)
show("method_docs:", RawConfigParser.get.__doc__.splitlines()[0],
     RawConfigParser.read.__doc__.splitlines()[0],
     ConfigParser.set.__doc__.splitlines()[0],
     SectionProxy.get.__doc__.splitlines()[0],
     RawConfigParser.getint.__doc__, RawConfigParser.optionxform.__doc__)
show("names:", RawConfigParser.get.__name__, RawConfigParser.get.__qualname__,
     Error.__str__.__name__, SectionProxy.__init__.__qualname__)

# 2. Exceptions -----------------------------------------------------------------
def show_exc(label, exc, *attrs):
    print(label, type(exc).__name__, repr(str(exc)), repr(repr(exc)), exc.args,
          [getattr(exc, a) for a in attrs])
    clone = pickle.loads(pickle.dumps(exc))
    print("  pickled:", type(clone).__name__, clone.args, str(clone) == str(exc),
          [getattr(clone, a) for a in attrs])


show_exc("error:", Error("boom"), "message")
show_exc("error_default:", Error(), "message")
show_exc("no_section:", NoSectionError("sect"), "section", "message")
show_exc("dup_section:", DuplicateSectionError("s"), "section", "source", "lineno")
show_exc("dup_section_src:", DuplicateSectionError("s", "file.ini"), "source", "lineno")
show_exc("dup_section_line:", DuplicateSectionError("s", "file.ini", 7), "lineno")
show_exc("dup_section_line3:", DuplicateSectionError("s", "file.ini", 123), "lineno")
show_exc("dup_option:", DuplicateOptionError("s", "o"), "section", "option")
show_exc("dup_option_line:", DuplicateOptionError("s", "o", "<x>", 2), "source", "lineno")
show_exc("no_option:", NoOptionError("opt", "sect"), "option", "section")
show_exc("interp_error:", InterpolationError("o", "s", "msg"), "option", "section")
show_exc("interp_missing:", InterpolationMissingOptionError("o", "s", "%(x)s", "x"),
         "option", "section", "reference")
show_exc("interp_syntax:", InterpolationSyntaxError("o", "s", "bad"), "option", "section")
show_exc("interp_depth:", InterpolationDepthError("o", "s", "%(o)s"), "option", "section")
show_exc("parsing:", ParsingError("src"), "source", "errors")
pe = ParsingError("<file>")
pe.append(3, "'bad line'")
pe.append(12, "'other'")
show_exc("parsing_append:", pe, "source", "errors", "message")
show_exc("missing_header:", MissingSectionHeaderError("f.ini", 4, "x = 1\n"),
         "source", "lineno", "line", "errors" if hasattr(MissingSectionHeaderError("a", 1, "b"), "errors") else "source")
show("issubclass:", [issubclass(c, Error) for c in (NoSectionError, ParsingError,
     MissingSectionHeaderError, InterpolationDepthError)],
     issubclass(InterpolationMissingOptionError, InterpolationError),
     issubclass(Error, Exception))
attempt("no_section_noargs", NoSectionError)
attempt("no_option_extra", NoOptionError, "a", "b", "c")
attempt("dup_kw", DuplicateSectionError, "a", lineno=5)
attempt("parsing_kw", ParsingError, source="kw")

# 3. Parsing ----------------------------------------------------------------------
basic = """
# full-line comment
; another comment
[DEFAULT]
base = /opt
Mode = Fast

[Section One]
key1 = value1
Key2: value2
spaced   =   padded value
empty =
multi = first
    second

    fourth
colon:with=both
=novalue_key

[Second]
x=1
  indented continuation
y : 2
"""
cp = ConfigParser()
try:
    cp.read_string(basic)
except ParsingError as e:
    show("parse_error:", e.source, e.errors)
    show("parse_error_msg:", repr(str(e)))
show("sections:", cp.sections())
dump(cp)
show("defaults:", dict(cp.defaults()))
show("multi:", repr(cp["Section One"]["multi"]))
show("x:", repr(cp["Second"]["x"]))

nv = RawConfigParser(allow_no_value=True)
nv.read_string("[s]\nflag\nother = 1\n  cont\nkey:\n")
show("allow_no_value:", list(nv["s"].items()))
attempt("no_value_strict", RawConfigParser().read_string, "[s]\nflag\n")

delims = RawConfigParser(delimiters=("->", "=>", " is "))
delims.read_string("[d]\na -> 1\nb=>2\nc is 3\nd -> x => y\n")
show("delimiters:", list(delims["d"].items()), delims._delimiters)
delims_nv = RawConfigParser(delimiters=["::"], allow_no_value=True)
delims_nv.read_string("[d]\nalone\nk :: v\n")
show("delimiters_nv:", list(delims_nv["d"].items()))
show("optcre_reuse:", RawConfigParser(delimiters=("->",))._optcre is
     RawConfigParser(delimiters=("->",))._optcre,
     RawConfigParser()._optcre is RawConfigParser.OPTCRE,
     RawConfigParser(allow_no_value=True)._optcre is RawConfigParser.OPTCRE_NV,
     RawConfigParser(delimiters=["=", ":"])._optcre.pattern == RawConfigParser.OPTCRE.pattern)
empty_delims = RawConfigParser(delimiters=())
attempt("empty_delims_read", empty_delims.read_string, "[e]\nabc\n")

comments = ConfigParser(comment_prefixes=("//",), inline_comment_prefixes=("#", ";"))
comments.read_string(
    "[c]\n"
    "// full comment\n"
    "a = 1 # inline\n"
    "b = 2;not a comment\n"
    "c = 3 ; comment\n"
    "d = x#y #z\n"
    "e = # only comment\n"
    "# not a full comment here\n"
)
show("inline_comments:", list(comments["c"].items()))
nocomments = RawConfigParser(comment_prefixes=None)
nocomments.read_string("[n]\n#k = v\n;j = w\n")
show("no_comment_prefixes:", list(nocomments["n"].items()))

eliv = ConfigParser(empty_lines_in_values=False)
eliv.read_string("[s]\nk = a\n  b\n\n  c = 3\n")
show("empty_lines_false:", repr(eliv["s"]["k"]), list(eliv["s"]))
attempt("empty_lines_false_cont", ConfigParser(empty_lines_in_values=False).read_string,
        "[t]\nk = a\n\n  orphan\n")
elit = ConfigParser()
elit.read_string("[s]\nk = a\n\n  b\n  # comment inside\n\n  c\n\n\nnext = 1\n")
show("empty_lines_true:", repr(elit["s"]["k"]), elit["s"]["next"])

attempt("dup_section_strict", ConfigParser().read_string, "[a]\n[b]\n[a]\n")
attempt("dup_option_strict", ConfigParser().read_string, "[a]\nk=1\nK=2\n")
lax = ConfigParser(strict=False)
lax.read_string("[a]\nk=1\n[a]\nk=2\nj=3\n")
show("lax:", list(lax["a"].items()))
again = ConfigParser()
again.read_string("[a]\nk=1\n")
again.read_string("[a]\nk=2\n")
show("reread:", again["a"]["k"])
attempt("missing_header", ConfigParser().read_string, "\n\nkey = value\n", source="cfg.ini")
attempt("missing_header_file", ConfigParser().read_file, io.StringIO("k=v\n"))
attempt("parse_errors", ConfigParser().read_string, "[a]\nok = 1\nbad\n  [x\n=v\n")
try:
    ConfigParser().read_string("[a]\nbad line\nanother bad\n", "src.ini")
except ParsingError as e:
    show("parse_errors_attrs:", e.source, e.errors, e.args)
print("header_variants:", end=" ")
hv = RawConfigParser()
hv.read_string("[a]b]\nx=1\n[ spaced ]\ny=2\n[]]\nz=3\n")
print(hv.sections())
attempt("header_empty", RawConfigParser().read_string, "[]\nx=1\n")

ds = ConfigParser(default_section="general")
ds.read_string("[general]\nshared = yes\n[DEFAULT]\nplain = 1\n[other]\nown = 2\n")
show("default_section:", ds.default_section, ds.sections(), list(ds), dict(ds.defaults()),
     ds["other"]["shared"], list(ds["other"]))

# 4. BasicInterpolation -------------------------------------------------------------
bi = ConfigParser(defaults={"home": "/home/user", "Num": 42})
bi.read_string(
    "[paths]\n"
    "dir = %(home)s/dir\n"
    "nested = %(dir)s/nested\n"
    "percent = 100%%\n"
    "mixed = %(home)s is 100%% %(Num)s\n"
    "upper = %(HOME)s\n"
    "missing = %(nope)s\n"
    "badsyntax = %z\n"
    "badref = %(unclosed\n"
    "loop = %(loop)s\n"
    "trailing = 50%\n"
)
p = bi["paths"]
for key in ["dir", "nested", "percent", "mixed", "upper"]:
    show("basic:", key, repr(p[key]), repr(bi.get("paths", key, raw=True)))
for key in ["missing", "badsyntax", "badref", "loop", "trailing"]:
    attempt("basic_err_" + key, bi.get, "paths", key)
try:
    bi.get("paths", "missing")
except InterpolationMissingOptionError as e:
    show("missing_attrs:", e.option, e.section, e.reference, e.args,
         e.__suppress_context__, type(e.__context__).__name__, e.__cause__)
try:
    bi.get("paths", "loop")
except InterpolationDepthError as e:
    show("depth_attrs:", e.option, e.section, e.args)
show("vars:", bi.get("paths", "dir", vars={"home": "/tmp", "extra": 1}),
     bi.get("paths", "nope", vars={"nope": 5}), bi.get("paths", "dir", vars={}))
show("vars_raw:", bi.get("paths", "nested", raw=True, vars={"dir": "X"}))
bi.add_section("good")
bi["good"]["dir"] = "%(home)s/dir"
bi["good"]["nested"] = "%(dir)s/x"
show("items_vars:", bi.items("good", vars={"home": "/srv", "Extra": "e"}))
show("items_raw:", bi.items("paths", raw=True)[:2])
attempt("items_bad", bi.items, "paths")
show("defaults_str:", bi.defaults())
for value in ["ok", "100%%", "%(a)s", "%(a)s %%", "50%", "%(a", "%(a)s%", "a%%%"]:
    attempt("before_set " + repr(value), bi.set, "paths", "tmp", value)
deep = ConfigParser()
deep.read_dict({"d": {"k0": "end", **{"k%d" % i: "%%(k%d)s" % (i - 1) for i in range(1, 12)}}})
show("depth_ok:", deep["d"]["k9"])
attempt("depth_fail", deep.get, "d", "k11")
attempt("depth_fail_10", deep.get, "d", "k10")

# 5. ExtendedInterpolation ----------------------------------------------------------
ei = ConfigParser(interpolation=ExtendedInterpolation())
ei.read_string(
    "[DEFAULT]\n"
    "root = /srv\n"
    "[common]\n"
    "home = ${root}/home\n"
    "lib = ${home}/lib\n"
    "dollars = $$5 and $$$$\n"
    "[app]\n"
    "path = ${common:lib}/app\n"
    "via_default = ${root}\n"
    "cross_default = ${DEFAULT:root}\n"
    "missing = ${nope}\n"
    "missing_sect = ${nosect:key}\n"
    "missing_opt = ${common:nokey}\n"
    "too_many = ${a:b:c}\n"
    "bad = $x\n"
    "unclosed = ${open\n"
    "selfref = ${selfref}\n"
)
for key in ["path", "via_default", "cross_default"]:
    show("ext:", key, ei["app"][key])
show("ext_dollars:", ei["common"]["dollars"], ei["common"]["lib"])
for key in ["missing", "missing_sect", "missing_opt", "too_many", "bad", "unclosed", "selfref"]:
    attempt("ext_err_" + key, ei.get, "app", key)
for value in ["${a}", "$$", "$", "${a", "x$y"]:
    attempt("ext_set " + repr(value), ei.set, "app", "tmp", value)
show("ext_raw:", ei.get("app", "path", raw=True))

# 6. RawConfigParser vs ConfigParser ---------------------------------------------------
raw = RawConfigParser()
raw.add_section("r")
raw.set("r", "int", 5)
raw.set("r", "none", None)
raw.set("r", "pct", "%(x)s")
show("raw_values:", raw.get("r", "int"), raw.get("r", "none"), raw.get("r", "pct"))
attempt("raw_add_default", raw.add_section, "DEFAULT")
attempt("raw_add_int", raw.add_section, 7)
show("raw_int_section:", raw.has_section(7), raw.sections())
cfg = ConfigParser()
cfg.add_section("c")
attempt("cp_set_int", cfg.set, "c", "k", 5)
attempt("cp_set_int_key", cfg.set, "c", 5, "v")
attempt("cp_set_none", cfg.set, "c", "k", None)
attempt("cp_add_int", cfg.add_section, 5)
attempt("cp_set_missing_sect", cfg.set, "nope", "k", "v")
cfg_nv = ConfigParser(allow_no_value=True)
cfg_nv.add_section("c")
cfg_nv.set("c", "flag", None)
attempt("cp_nv_int", cfg_nv.set, "c", "k", 1)
show("cp_nv:", cfg_nv.get("c", "flag"))
cfg.set("", "empty_section_default", "d")
cfg.set(None, "none_section_default", "n")
show("set_default:", dict(cfg.defaults()))
attempt("bad_interpolation_type", ConfigParser, interpolation=object())
show("none_interpolation:", type(ConfigParser(interpolation=None)._interpolation).__name__)
attempt("init_positional", ConfigParser, None, dict, False, ("=",))
attempt("init_unknown_kw", RawConfigParser, nonsense=1)

# 7. Reading -------------------------------------------------------------------------
with tempfile.TemporaryDirectory() as tmp:
    one = os.path.join(tmp, "one.ini")
    two = pathlib.Path(tmp) / "two.ini"
    with open(one, "w", encoding="utf-8") as f:
        f.write("[one]\nkey = 1\n")
    two.write_text("[two]\nkey = 2\nname = café\n", encoding="utf-8")
    r = ConfigParser()
    ok = r.read([one, two, os.path.join(tmp, "missing.ini"), tmp], encoding="utf-8")
    show("read_list:", [os.path.basename(x) for x in ok], [type(x).__name__ for x in ok],
         r.sections(), r["two"]["name"])
    r2 = ConfigParser()
    ok2 = r2.read(two, encoding="utf-8")
    show("read_path:", [type(x).__name__ for x in ok2], r2.sections())
    r3 = ConfigParser()
    show("read_str:", [os.path.basename(x) for x in r3.read(one)], r3["one"]["key"])
    with open(one, encoding="utf-8") as f:
        r4 = ConfigParser()
        r4.read_file(f)
    show("read_file_name:", r4.sections())
    try:
        ConfigParser().read_file(open(one, encoding="utf-8"), source="custom")
    except Exception as e:
        show("unexpected:", e)
    with open(os.path.join(tmp, "bad.ini"), "w", encoding="utf-8") as f:
        f.write("no header\n")
    try:
        ConfigParser().read(os.path.join(tmp, "bad.ini"), encoding="utf-8")
    except MissingSectionHeaderError as e:
        show("read_bad:", os.path.basename(e.source), e.lineno, repr(e.line))
show("read_empty_list:", ConfigParser().read([]))
lines = ConfigParser()
lines.read_file(["[l]\n", "a = 1\n", "  more\n", "b = 2"], source="<list>")
show("read_file_list:", list(lines["l"].items()))
lines2 = ConfigParser()
lines2.read_file(iter(["[g]", "k = v", "    cont"]))
show("read_file_iter:", repr(lines2["g"]["k"]))
attempt("read_file_noname", ConfigParser().read_file, ["k=v"])
show("read_string_none:", ConfigParser().read_string(None))
attempt("read_string_int", ConfigParser().read_string, 5)


class Text(str):
    pass


sub = ConfigParser()
sub.read_string(Text("[t]\nk = v\n"))
show("read_string_str_subclass:", sub.sections(), dict(sub["t"]))
attempt("read_string_str_subclass_bad", ConfigParser().read_string, Text("k = v"))
crlf = ConfigParser()
crlf.read_string("[w]\r\nk = v\r\nm = a\r\n  b\r\n")
show("crlf:", list(crlf["w"].items()))
dd = ConfigParser(allow_no_value=True)
dd.read_dict({"s": {"a": 1, "B": None, 3: 4.5}, 7: {"x": True}, "DEFAULT": {"d": "D"}})
show("read_dict:", dd.sections(), list(dd["s"].items()), dd["7"]["x"])
attempt("read_dict_dup_strict", ConfigParser().read_dict, {"s": {"a": 1, "A": 2}})
lax_dict = ConfigParser(strict=False)
lax_dict.read_dict({"s": {"a": 1, "A": 2}})
show("read_dict_lax:", dict(lax_dict["s"]))
attempt("read_dict_bad", ConfigParser().read_dict, {"s": 5})
attempt("read_dict_source", ConfigParser().read_dict, {"s": {"k": 1, "K": 2}}, source="<src>")

# 8. Getters -------------------------------------------------------------------------------
g = ConfigParser()
g.read_string(
    "[g]\n"
    "int = 42\nneg = -7\nfloat = 2.5\nexp = 1e3\nbadint = 4.2\n"
    "b1 = 1\nb2 = yes\nb3 = TRUE\nb4 = On\nb5 = 0\nb6 = no\nb7 = False\nb8 = OFF\nb9 = maybe\n"
)
show("getint:", g.getint("g", "int"), g.getint("g", "neg"), g["g"].getint("int"))
show("getfloat:", g.getfloat("g", "float"), g.getfloat("g", "exp"), g["g"].getfloat("int"))
show("getboolean:", [g.getboolean("g", "b%d" % i) for i in range(1, 9)])
attempt("getboolean_bad", g.getboolean, "g", "b9")
attempt("getint_bad", g.getint, "g", "badint")
attempt("getint_missing", g.getint, "g", "nope")
attempt("getint_nosect", g.getint, "nosect", "x")
show("fallbacks:", g.getint("g", "nope", fallback=-1), g.getfloat("x", "y", fallback=None),
     g.getboolean("g", "nope", fallback="fb"), g.get("g", "nope", fallback=None),
     g.get("nosect", "x", fallback=0))
show("fallback_unset_is_default:",
     g.get("g", "int", fallback=configparser._UNSET))
attempt("fallback_unset_explicit", g.get, "g", "nope", fallback=configparser._UNSET)
show("proxy_get:", g["g"].get("int"), g["g"].get("nope"), g["g"].get("nope", "dflt"),
     g["g"].get("nope", fallback=3), g["g"].getboolean("nope", True))
show("proxy_get_raw:", g["g"].get("int", raw=True, vars={"int": "override"}))
attempt("get_missing_args", g.get)
attempt("get_positional_raw", g.get, "g", "int", True)
attempt("getint_kwargs", g.getint, "g", "int", bogus=1)
show("get_default_section:", g.get("DEFAULT", "x", fallback="nodef"))
show("has_option:", g.has_option("g", "INT"), g.has_option("g", "x"), g.has_option("nosect", "x"),
     g.has_option("", "x"), g.has_option(None, "x"))
show("options:", g.options("g")[:3])
attempt("options_missing", g.options, "nosect")
try:
    g.options("nosect")
except NoSectionError as e:
    show("options_ctx:", e.__suppress_context__, type(e.__context__).__name__, e.__cause__)
try:
    g.get("g", "nope")
except NoOptionError as e:
    show("get_ctx:", e.__suppress_context__, type(e.__context__).__name__, e.option, e.section)
show("items_default:", g.items("DEFAULT"))
attempt("items_nosect", g.items, "nosect")

# 9. Converters ------------------------------------------------------------------------------
conv = ConfigParser(converters={"list": lambda v: [x.strip() for x in v.split(",")],
                                "upper": str.upper})
conv.read_string("[c]\nitems = a, b ,c\nname = shout\n")
show("conv:", conv.getlist("c", "items"), conv["c"].getlist("items"), conv.getupper("c", "name"),
     conv["c"].getupper("name"), conv.getlist("c", "nope", fallback=[]),
     conv["c"].getlist("nope"))
show("conv_keys:", sorted(conv.converters), len(conv.converters), conv.converters["int"],
     "list" in conv.converters, conv.converters["list"] is not None)
show("conv_partial:", type(conv.getlist).__name__, conv.getlist.converter is conv.converters["list"],
     sorted(k for k in vars(conv["c"]) if k.startswith("get")))
conv.converters["len"] = len
conv.add_section("late")
conv["late"]["v"] = "abcd"
show("conv_added:", conv.getlen("c", "items"), conv["c"].getlen("items"), conv["late"].getlen("v"))
del conv.converters["len"]
show("conv_deleted:", hasattr(conv, "getlen"), hasattr(conv["c"], "getlen"), sorted(conv.converters))
attempt("conv_bad_key", conv.converters.__setitem__, 5, int)
attempt("conv_empty_key", conv.converters.__setitem__, "", int)
attempt("conv_del_missing", conv.converters.__delitem__, "nope")
attempt("conv_del_empty", conv.converters.__delitem__, "")
attempt("conv_getitem_missing", conv.converters.__getitem__, "nope")
del conv.converters["int"]
show("conv_del_builtin:", "int" in conv.converters, hasattr(conv, "getint"), conv.getint("c", "nope", fallback=9))


class WithGetter(ConfigParser):
    def getdecimal(self, section, option, **kwargs):
        return "decimal:" + self.get(section, option, **kwargs)

    getnotcallable = 5


wg = WithGetter()
wg.read_string("[w]\nv = 1.5\n")
show("subclass_getters:", sorted(wg.converters), wg["w"].getdecimal("v"))

# 10. Mapping protocol ------------------------------------------------------------------------
m = ConfigParser()
m.read_string("[DEFAULT]\nd = 0\n[a]\nx = 1\n[b]\ny = 2\n")
show("mapping:", len(m), list(m), "a" in m, "DEFAULT" in m, "zz" in m, 5 in m)
show("iter_type:", type(iter(m)).__name__)
show("keys_values:", list(m.keys()), [repr(v) for v in m.values()])
show("items:", [(k, repr(v)) for k, v in m.items()])
show("getitem_default:", repr(m["DEFAULT"]), m["DEFAULT"]["d"])
attempt("getitem_missing", m.__getitem__, "zz")
m["c"] = {"z": "3", "Q": "q"}
show("setitem:", m.sections(), dict(m["c"]))
m["a"] = {"new": "1"}
show("setitem_replace:", dict(m["a"]), m["a"].name)
m["a"] = m["a"]
show("setitem_self:", dict(m["a"]))
m["DEFAULT"] = {"fresh": "f"}
show("setitem_default:", dict(m.defaults()), dict(m["b"]))
del m["c"]
show("delitem:", m.sections())
attempt("del_default", m.__delitem__, "DEFAULT")
attempt("del_missing", m.__delitem__, "zz")
show("get_mapping:", m.get("a", "new"), m.get("a", "missing", fallback="fb"))
pop = m.pop("b")
show("pop:", repr(pop), m.sections())
show("popitem:", m.popitem()[0], m.sections())
attempt("popitem_empty", m.popitem)
m.update({"u1": {"k": "v"}, "u2": {}})
show("update:", m.sections())
show("setdefault:", repr(m.setdefault("u1")), repr(m.setdefault("DEFAULT")))
eq1 = ConfigParser()
eq1.read_string("[s]\nk = v\n")
eq2 = RawConfigParser()
eq2.read_string("[s]\nk = v\n")
eq3 = ConfigParser()
eq3.read_string("[s]\nk = other\n")
show("eq:", eq1 == eq2, eq1 == eq3, eq1 != eq3, eq1 == {"DEFAULT": {}, "s": {"k": "v"}})
m.clear()
show("clear:", m.sections(), len(m), dict(m.defaults()))

sp = ConfigParser()
sp.read_string("[DEFAULT]\ndflt = D\n[s]\na = 1\nB = 2\n")
s = sp["s"]
show("proxy:", repr(s), s.name, s.parser is sp, len(s), list(s), "a" in s, "dflt" in s,
     "zz" in s, s["A"], dict(s))
s["c"] = "3"
show("proxy_set:", sp.get("s", "c"), list(s))
attempt("proxy_set_int", s.__setitem__, "d", 4)
del s["c"]
attempt("proxy_del_missing", s.__delitem__, "c")
attempt("proxy_del_default", s.__delitem__, "dflt")
attempt("proxy_getitem_missing", s.__getitem__, "zz")
show("proxy_items:", list(s.items()), list(s.keys()), list(s.values()))
show("proxy_pop:", s.pop("b"), list(s), s.pop("zz", "dflt"))
s.update({"u": "1", "v": "2"})
show("proxy_update:", list(s))
s.clear()
show("proxy_clear:", list(s), dict(sp.defaults()))
d = sp["DEFAULT"]
show("proxy_default:", repr(d), list(d), len(d), type(iter(d)).__name__)
attempt("proxy_readonly", setattr, s, "name", "x")
attempt("proxy_parser_readonly", setattr, s, "parser", None)
stale = sp["s"]
sp.remove_section("s")
attempt("proxy_stale", stale.__getitem__, "a")
attempt("proxy_stale_len", len, stale)
show("proxy_eq:", sp["DEFAULT"] == {"dflt": "D"})

# 11. write ----------------------------------------------------------------------------------
w = ConfigParser(allow_no_value=True)
w.read_string("[DEFAULT]\nd = 1\n[s]\nflag\nmulti = a\n  b\n\n  c\nk = v\n[empty]\n")
for spaced in (True, False):
    out = io.StringIO()
    w.write(out, space_around_delimiters=spaced)
    show("write_%s:" % spaced, repr(out.getvalue()))
back = ConfigParser(allow_no_value=True)
back.read_string(out.getvalue())
show("roundtrip:", back == w, repr(back["s"]["multi"]))
wd = RawConfigParser(delimiters=(":", "="))
wd.read_dict({"s": {"a": "1", "n": 5}})
out = io.StringIO()
wd.write(out)
show("write_delim:", repr(out.getvalue()))
nodefault = RawConfigParser()
out = io.StringIO()
nodefault.write(out)
show("write_empty:", repr(out.getvalue()))
wn = RawConfigParser()
wn.add_section("x")
wn.set("x", "none", None)
out = io.StringIO()
wn.write(out)
show("write_none_value:", repr(out.getvalue()))


class Recorder:
    def __init__(self):
        self.calls = []

    def write(self, text):
        self.calls.append(text)


rec = Recorder()
w.write(rec)
show("write_calls:", rec.calls[:4], len(rec.calls))

# 12. Late binding -------------------------------------------------------------------------
cs = ConfigParser()
cs.optionxform = str
cs.read_string("[S]\nCamel = 1\ncamel = 2\n")
show("optionxform_str:", cs.options("S"), cs.get("S", "Camel"), cs.has_option("S", "CAMEL"),
     "Camel" in cs["S"])


class Upper(ConfigParser):
    def optionxform(self, optionstr):
        return optionstr.upper()


up = Upper()
up.read_dict({"s": {"Key": "%(OTHER)s!", "other": "x"}})
show("optionxform_subclass:", up.options("s"), up["s"]["key"])


class Brackets(RawConfigParser):
    import re as _re
    SECTCRE = _re.compile(r"\<(?P<header>[^>]+)\>")
    NONSPACECRE = _re.compile(r"[^ ]")


br = Brackets()
br.read_string("<sect>\nk = v\n  cont\n<two>\nx = [y]\n")
show("custom_sectcre:", br.sections(), list(br["sect"].items()), list(br["two"].items()))
try:
    Brackets().read_string("<s>\nk = v\n\ttab is not indentation here\n[notheader]\n")
except ParsingError as e:
    show("custom_nonspace:", e.errors)


class Booleans(ConfigParser):
    BOOLEAN_STATES = {"sure": True, "nah": False}


bo = Booleans()
bo.read_string("[b]\na = Sure\nb = nah\nc = yes\n")
show("boolean_states:", bo.getboolean("b", "a"), bo.getboolean("b", "b"))
attempt("boolean_states_yes", bo.getboolean, "b", "c")


class Tracing(Interpolation):
    def before_get(self, parser, section, option, value, defaults):
        print("  before_get", section, option, repr(value), type(defaults).__name__,
              sorted(defaults))
        return value.upper()

    def before_set(self, parser, section, option, value):
        print("  before_set", section, option, repr(value))
        return value + "!"

    def before_read(self, parser, section, option, value):
        print("  before_read", section, option, repr(value))
        return value

    def before_write(self, parser, section, option, value):
        print("  before_write", section, option, repr(value))
        return value


tr = ConfigParser(interpolation=Tracing(), defaults={"d": "dv"})
tr.read_string("[t]\nk = v\n")
tr.set("t", "n", "new")
show("tracing_get:", tr.get("t", "k", vars={"V": 1}), tr["t"]["n"])
show("tracing_items:", tr.items("t"))
tr.write(io.StringIO())


class SubBasic(BasicInterpolation):
    def _interpolate_some(self, parser, option, accum, rest, section, map, depth):
        accum.append("<%s:%d>" % (option, depth))
        return super()._interpolate_some(parser, option, accum, rest, section, map, depth)


sb = ConfigParser(interpolation=SubBasic())
sb.read_string("[s]\na = 1\nb = %(a)s-%(c)s\nc = %(a)s\n")
show("sub_basic:", sb["s"]["b"])


class MyDict(dict):
    created = 0

    def __init__(self, *args):
        MyDict.created += 1
        super().__init__(*args)


md = ConfigParser(dict_type=MyDict)
md.read_string("[a]\nk = 1\n[b]\nk = 2\n")
show("dict_type:", MyDict.created, type(md._sections).__name__, type(md._sections["a"]).__name__,
     type(md._defaults).__name__, type(md._proxies).__name__)
od = ConfigParser(dict_type=collections.OrderedDict)
od.read_string("[z]\nb = 1\na = 2\n[y]\n")
show("ordered:", od.sections(), od.options("z"), type(od.items("z")).__name__)


class CountingRead(ConfigParser):
    def _read(self, fp, fpname):
        lines = list(fp)
        print("  _read", fpname, len(lines))
        return super()._read(iter(lines), fpname)


cr = CountingRead()
cr.read_string("[c]\nk = v\n", source="<counted>")
show("override_read:", dict(cr["c"]))


class RecordingSet(ConfigParser):
    def set(self, section, option, value=None):
        print("  set", section, option, repr(value))
        super().set(section, option, value)


rs = RecordingSet(allow_no_value=True)
rs.read_dict({"s": {"a": 1, "b": None}})
rs["t"] = {"x": "y"}
show("override_set:", rs.sections())


class Unify(RawConfigParser):
    def _unify_values(self, section, vars):
        d = super()._unify_values(section, vars)
        print("  unify", type(d).__name__, len(d.maps))
        return d


un = Unify()
un.read_string("[u]\nk = v\n")
show("override_unify:", un.get("u", "k"))
cp_attrs = ConfigParser()
show("instance_attrs:", sorted(vars(cp_attrs)))
show("defaults_identity:", cp_attrs.default_section is configparser.DEFAULTSECT,
     cp_attrs._comment_prefixes, cp_attrs._inline_comment_prefixes, cp_attrs._delimiters)

# 13. LegacyInterpolation ---------------------------------------------------------------------
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    here = sys._getframe().f_lineno; legacy = configparser.LegacyInterpolation()  # noqa: E702
show("legacy_warn:", [(w.category.__name__, str(w.message), w.lineno == here,
                       os.path.basename(w.filename)) for w in caught])
with warnings.catch_warnings():
    warnings.simplefilter("ignore")
    lp = ConfigParser(interpolation=configparser.LegacyInterpolation())
lp.read_string("[l]\na = 1\nb = %(a)s-%(A)s\nc = %(nope)s\nd = 100%%\nloop = %(loop)s\n")
show("legacy:", lp["l"]["b"], lp["l"]["d"])
attempt("legacy_missing", lp.get, "l", "c")
attempt("legacy_depth", lp.get, "l", "loop")
lp.set("l", "free", "50%")
show("legacy_set:", lp.get("l", "free", raw=True))
attempt("legacy_args", configparser.LegacyInterpolation, 1)

# 14. Removal and misc -----------------------------------------------------------------------
rm = ConfigParser(defaults={"x": "1"})
rm.read_string("[a]\nk = v\n")
show("remove:", rm.remove_option("a", "K"), rm.remove_option("a", "k"),
     rm.remove_option("DEFAULT", "x"), rm.remove_option(None, "x"))
attempt("remove_nosect", rm.remove_option, "zz", "k")
show("remove_section:", rm.remove_section("a"), rm.remove_section("a"),
     rm.remove_section("DEFAULT"))
show("has_section:", rm.has_section("DEFAULT"), rm.has_section("a"))
ia = ConfigParser()
ia.read_string("[DEFAULT]\nd = 1\n[s]\nk = %(d)s\n")
show("items_all:", [(k, repr(v)) for k, v in ia.items()])
show("items_section:", ia.items("s"), ia.items("DEFAULT"))
show("converters_prop:", type(ia.converters).__name__, ia.converters is ia._converters)
show("validate:", ia._validate_value_types(), ia._validate_value_types(section="a", option="b",
     value="c"))
attempt("validate_bad", ia._validate_value_types, value=3)
attempt("validate_positional", ia._validate_value_types, "a")
show("handle_error:", repr(ia._handle_error(None, "<f>", 3, "line")))
show("convert_bool:", ia._convert_to_boolean("YES"))
attempt("convert_bool_bad", ia._convert_to_boolean, "?")
show("unify:", type(ia._unify_values("s", None)).__name__,
     ia._unify_values("s", {"V": 1}).maps[0])
attempt("unify_missing", ia._unify_values, "zz", None)
print("unicode:", end=" ")
uni = ConfigParser()
uni.read_string("[セクション]\nキー = 値 # inline?\nCafÉ = éè\n")
print(uni.sections(), list(uni.items("セクション")))
ws = ConfigParser(inline_comment_prefixes=("#",))
ws.read_string("[w]\nk = a　# fullwidth space before\nj = nbsp \n")
show("unicode_ws:", list(ws["w"].items()))

# 15. Pickling and copying whole parsers -----------------------------------------------------
import copy


def split_list(value):
    return value.split()


pk = ConfigParser(converters={"list": split_list}, defaults={"base": "b"})
pk.read_string("[p]\na = 1 2\nb = %(a)s %(base)s\n")
for label, clone in [("pickle", pickle.loads(pickle.dumps(pk))),
                     ("pickle0", pickle.loads(pickle.dumps(pk, protocol=0))),
                     ("deepcopy", copy.deepcopy(pk))]:
    show(label + "_parser:", clone == pk, clone["p"]["b"], clone.getlist("p", "a"),
         clone["p"].getlist("a"), clone["p"].parser is clone, sorted(clone.converters))
show("pickle_proxy:", repr(pickle.loads(pickle.dumps(pk["p"]))))
show("copy_shallow:", copy.copy(pk)._sections is pk._sections)
