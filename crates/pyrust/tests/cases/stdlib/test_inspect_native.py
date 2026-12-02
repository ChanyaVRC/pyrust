# CPython 3.12.3 parity for the native `inspect` module (issue #3696).
import abc
import asyncio
import copy
import functools
import inspect
import os
import pickle
import sys
import types


def attempt(fn, *args, **kwargs):
    try:
        return fn(*args, **kwargs)
    except Exception as e:
        return f"{type(e).__name__}: {e}"


def section(title):
    print(f"--- {title} ---")


# ---------------------------------------------------------------------------
section("module surface")
print(len(inspect.__all__), sorted(inspect.__all__) == inspect.__all__)
print([name for name in inspect.__all__ if not hasattr(inspect, name)])
print(inspect.__author__)
print(inspect.__doc__.splitlines()[0])
for name in ["CO_OPTIMIZED", "CO_NEWLOCALS", "CO_VARARGS", "CO_VARKEYWORDS", "CO_NESTED",
             "CO_GENERATOR", "CO_NOFREE", "CO_COROUTINE", "CO_ITERABLE_COROUTINE",
             "CO_ASYNC_GENERATOR", "TPFLAGS_IS_ABSTRACT"]:
    print(name, getattr(inspect, name))
print(inspect.GEN_CREATED, inspect.GEN_RUNNING, inspect.GEN_SUSPENDED, inspect.GEN_CLOSED)
print(inspect.CORO_CREATED, inspect.CORO_RUNNING, inspect.CORO_SUSPENDED, inspect.CORO_CLOSED)
print(inspect.AGEN_CREATED, inspect.AGEN_RUNNING, inspect.AGEN_SUSPENDED, inspect.AGEN_CLOSED)
print(inspect.modulesbyfile is inspect.modulesbyfile, type(inspect.modulesbyfile).__name__)
for helper in ["_signature_from_callable", "_signature_fromstr", "_signature_get_partial",
               "_signature_bound_method", "_signature_is_builtin", "_signature_is_functionlike",
               "_signature_strip_non_python_syntax", "_signature_from_builtin",
               "_signature_from_function", "_descriptor_get", "_signature_get_user_defined_method",
               "_has_code_flag", "_has_coroutine_mark", "_getmembers", "_findclass", "_finddoc",
               "_missing_arguments", "_too_many", "_get_code_position",
               "_get_code_position_from_tb", "_check_instance", "_check_class", "_shadowed_dict",
               "_static_getmro", "_get_dunder_dict_of_class", "_sentinel", "_is_coroutine_marker",
               "_void", "_empty", "_ParameterKind", "_POSITIONAL_ONLY", "_POSITIONAL_OR_KEYWORD",
               "_VAR_POSITIONAL", "_KEYWORD_ONLY", "_VAR_KEYWORD", "_Traceback", "_FrameInfo",
               "_NonUserDefinedCallables", "BlockFinder", "EndOfBlock", "ClassFoundException"]:
    assert hasattr(inspect, helper), helper
print(inspect.Parameter.__module__, inspect.Signature.__module__, inspect.BoundArguments.__module__)
print(inspect.Parameter.__qualname__, inspect.Signature.__name__, inspect.Traceback.__name__)
print(inspect.Parameter.__slots__, inspect.Signature.__slots__, inspect.BoundArguments.__slots__)
print(inspect.Signature._parameter_cls is inspect.Parameter,
      inspect.Signature._bound_arguments_cls is inspect.BoundArguments)
print(inspect.Parameter.empty is inspect._empty, inspect.Signature.empty is inspect._empty)
print(inspect._empty.__doc__, inspect._void.__doc__)
print(inspect.Parameter.__doc__.splitlines()[0])
print(inspect.Signature.__doc__.splitlines()[0])
print(inspect.BoundArguments.__doc__.splitlines()[0])
print(inspect.BlockFinder.__doc__)
print(issubclass(inspect.EndOfBlock, Exception), issubclass(inspect.ClassFoundException, Exception))
print(inspect.signature.__doc__)
print(inspect.getdoc(inspect.cleandoc))
print(inspect.getdoc(inspect.Signature.bind))
print(inspect.getdoc(inspect.Parameter.replace))
print(inspect.isgeneratorfunction.__name__, inspect.Signature.from_callable.__name__)
for func in [inspect.getmembers, inspect.signature, inspect.getcallargs, inspect.unwrap,
             inspect.getframeinfo, inspect.get_annotations, inspect._signature_from_callable,
             inspect._signature_get_partial, inspect.Signature.bind, inspect.Parameter.__init__,
             inspect.Signature.__init__, inspect.BoundArguments.apply_defaults]:
    print(func.__qualname__, inspect.signature(func))


section("parameter kinds")
K = inspect._ParameterKind
print([(m.name, m.value, m.description) for m in K])
print(str(K.POSITIONAL_ONLY), int(K.KEYWORD_ONLY), K.VAR_KEYWORD == 4, K(2).name)
print(repr(K.POSITIONAL_OR_KEYWORD), f"{K.VAR_POSITIONAL}")
print(K.POSITIONAL_ONLY < K.KEYWORD_ONLY, isinstance(K.KEYWORD_ONLY, int))
print(attempt(K, 7))
print(inspect.Parameter.POSITIONAL_ONLY is K.POSITIONAL_ONLY,
      inspect._KEYWORD_ONLY is inspect.Parameter.KEYWORD_ONLY)

section("buffer flags")
BF = inspect.BufferFlags
print([(name, int(member)) for name, member in BF.__members__.items()])
print(BF.CONTIG_RO is BF.ND, BF.STRIDED_RO is BF.STRIDES, int(BF.FULL), int(BF.READ | BF.WRITE))
print(isinstance(BF.WRITABLE, int), BF(9) == BF.CONTIG, BF.__module__)


# ---------------------------------------------------------------------------
section("predicates")


def plain(x):
    return x


def gen():
    yield 1


async def coro():
    return 1


async def agen():
    yield 1


lam = lambda: 0


class Slotted:
    __slots__ = ("slot",)


class Desc:
    def __get__(self, obj, owner=None):
        return 1


class DataDesc(Desc):
    def __set__(self, obj, value):
        pass


class DelDesc(Desc):
    def __delete__(self, obj):
        pass


class Base(abc.ABC):
    @abc.abstractmethod
    def run(self):
        pass

    @property
    @abc.abstractmethod
    def prop(self):
        pass


class Half(Base):
    def run(self):
        return 1


class Full(Half):
    @property
    def prop(self):
        return 2


class Meta(type):
    pass


class WithMeta(metaclass=Meta):
    def method(self):
        pass

    @classmethod
    def cmethod(cls):
        pass

    @staticmethod
    def smethod():
        pass


class Awaitable:
    def __await__(self):
        yield


@types.coroutine
def iterable_coro():
    yield


g, c, ag = gen(), coro(), agen()
ic = iterable_coro()
frame = sys._getframe()
try:
    raise ValueError("x")
except ValueError as exc:
    tb = exc.__traceback__

subjects = [
    ("module", sys), ("class", WithMeta), ("metaclass", Meta), ("instance", WithMeta()),
    ("function", plain), ("lambda", lam), ("method", WithMeta().method),
    ("unbound", WithMeta.method), ("classmethod", WithMeta.cmethod),
    ("staticmethod", WithMeta.smethod), ("gen", g), ("genfunc", gen), ("coro", c),
    ("corofunc", coro), ("agen", ag), ("agenfunc", agen), ("iterable_coro", ic),
    ("awaitable", Awaitable()), ("frame", frame), ("traceback", tb),
    ("code", plain.__code__), ("builtin", len), ("bound builtin", [].append),
    ("method descriptor", str.join), ("wrapper descriptor", int.__add__),
    ("method wrapper", [].__len__), ("getset", int.real), ("member", Slotted.slot),
    ("property", property(lambda s: 1)), ("desc", Desc()), ("datadesc", DataDesc()),
    ("deldesc", DelDesc()), ("partial", functools.partial(plain, 1)),
    ("partial gen", functools.partial(gen)), ("int", 1), ("none", None),
]
predicates = ["ismodule", "isclass", "ismethod", "isfunction", "isgeneratorfunction",
              "isgenerator", "iscoroutinefunction", "iscoroutine", "isasyncgenfunction",
              "isasyncgen", "isawaitable", "istraceback", "isframe", "iscode", "isbuiltin",
              "ismethodwrapper", "isroutine", "ismethoddescriptor", "isdatadescriptor",
              "isgetsetdescriptor", "ismemberdescriptor", "isabstract"]
for label, obj in subjects:
    hits = [name for name in predicates if getattr(inspect, name)(obj)]
    print(f"{label}: {hits}")
c.close()
ic.close()
print("abstract:", inspect.isabstract(Base), inspect.isabstract(Half), inspect.isabstract(Full),
      inspect.isabstract(abc.ABC), inspect.isabstract(int))


class Probe(abc.ABC):
    seen = []

    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        Probe.seen.append((cls.__name__, inspect.isabstract(cls)))

    @abc.abstractmethod
    def need(self):
        pass


class ProbeChild(Probe):
    @abc.abstractmethod
    def other(self):
        pass


class ProbeDone(ProbeChild):
    def need(self):
        pass

    def other(self):
        pass


print("isabstract during __init_subclass__:", Probe.seen)


@inspect.markcoroutinefunction
def marked():
    pass


class Marked:
    @inspect.markcoroutinefunction
    def method(self):
        pass


print("marked:", inspect.iscoroutinefunction(marked), inspect.iscoroutinefunction(Marked().method),
      inspect.iscoroutinefunction(functools.partial(marked)), inspect._has_coroutine_mark(marked),
      inspect.iscoroutine(marked()))
print("code flags:", inspect._has_code_flag(gen, inspect.CO_GENERATOR),
      inspect._has_code_flag(plain, inspect.CO_GENERATOR),
      inspect._has_code_flag(WithMeta().method, inspect.CO_VARARGS))


# ---------------------------------------------------------------------------
section("members")


class MemberBase:
    base_attr = "base"

    def base_method(self):
        pass


class Members(MemberBase):
    """Members doc."""
    count = 0
    data = [1, 2]

    def __init__(self):
        self.inst = 5

    @property
    def computed(self):
        Members.count += 1
        return "computed"

    @classmethod
    def build(cls):
        return cls()

    @staticmethod
    def helper():
        return 1

    def method(self):
        return 2

    @types.DynamicClassAttribute
    def dyn(self):
        return "dyn"


obj = Members()
public = lambda pairs: [(k, type(v).__name__) for k, v in pairs if not k.startswith("__")]
print(public(inspect.getmembers(Members)))
print(public(inspect.getmembers(obj)))
print("property evaluated:", Members.count)
Members.count = 0
print(public(inspect.getmembers_static(obj)))
print("static evaluated:", Members.count)
print([k for k, v in inspect.getmembers(obj, inspect.ismethod)])
print([k for k, v in inspect.getmembers(Members, inspect.isfunction)])
print([k for k, v in inspect.getmembers(obj, predicate=lambda v: isinstance(v, int))])
print([k for k, v in inspect._getmembers(Members, None, getattr) if not k.startswith("__")])
print([(a.name, a.kind, a.defining_class.__name__)
       for a in inspect.classify_class_attrs(Members) if not a.name.startswith("__")])
attr = [a for a in inspect.classify_class_attrs(Members) if a.name == "build"][0]
print(type(attr).__name__, attr._fields, isinstance(attr.object, classmethod))
print([c.__name__ for c in inspect.getmro(Members)])

print("static:", inspect.getattr_static(obj, "inst"), type(inspect.getattr_static(obj, "computed")).__name__,
      type(inspect.getattr_static(Members, "build")).__name__,
      type(inspect.getattr_static(Members, "helper")).__name__,
      inspect.getattr_static(obj, "base_attr"), inspect.getattr_static(obj, "missing", "dflt"),
      attempt(inspect.getattr_static, obj, "missing"), Members.count)

class MetaAttr(type):
    meta_value = "from metaclass"


class UsesMetaAttr(metaclass=MetaAttr):
    pass


print("static metaclass:", inspect.getattr_static(UsesMetaAttr, "meta_value"),
      attempt(inspect.getattr_static, UsesMetaAttr(), "meta_value"))


class Shadow:
    data = DataDesc()
    plain = Desc()


shadow = Shadow()
shadow.__dict__["data"] = "instance data"
shadow.__dict__["plain"] = "instance plain"
print("data descriptor wins:", type(inspect.getattr_static(shadow, "data")).__name__,
      inspect.getattr_static(shadow, "plain"))


def wrapped_inner():
    pass


@functools.wraps(wrapped_inner)
def wrapped_outer():
    pass


def deeper():
    pass


deeper.__wrapped__ = wrapped_outer
print("unwrap:", inspect.unwrap(deeper).__name__, inspect.unwrap(deeper, stop=lambda f: f is wrapped_outer) is wrapped_outer)
loop_a, loop_b = (lambda: 0), (lambda: 1)
loop_a.__wrapped__ = loop_b
loop_b.__wrapped__ = loop_a
print(attempt(inspect.unwrap, loop_a).split(" when ")[0])
print(inspect.unwrap(Members) is Members, inspect.unwrap(1))


class TreeA:
    pass


class TreeB(TreeA):
    pass


class TreeC(TreeA):
    pass


class TreeD(TreeB, TreeC):
    pass


def tree_names(tree):
    out = []
    for item in tree:
        if isinstance(item, list):
            out.append(tree_names(item))
        else:
            out.append((item[0].__name__, [b.__name__ for b in item[1]]))
    return out


print(tree_names(inspect.getclasstree([TreeA, TreeB, TreeC, TreeD])))
print(tree_names(inspect.getclasstree([TreeA, TreeB, TreeC, TreeD], unique=True)))


# ---------------------------------------------------------------------------
section("docs and source")
raw = """Summary line.

        Indented paragraph.
            More indented.
\tTabbed line.

    """
print(repr(inspect.cleandoc(raw)))
print(repr(inspect.cleandoc("   lone")), repr(inspect.cleandoc("")), repr(inspect.cleandoc("\n\n")))
print(inspect.indentsize("        x"), inspect.indentsize("\t  x"), inspect.indentsize(""))


class Documented:
    """Class doc."""

    def method(self):
        """Method doc."""

    @property
    def prop(self):
        """Property doc."""
        return 1

    @classmethod
    def cmeth(cls):
        """Class method doc."""

    @staticmethod
    def smeth():
        """Static method doc."""


class Inherits(Documented):
    def method(self):
        pass

    @property
    def prop(self):
        return 2

    @classmethod
    def cmeth(cls):
        pass


print(repr(inspect.getdoc(Inherits)), repr(inspect.getdoc(Inherits.method)),
      repr(inspect.getdoc(Inherits().method)), repr(inspect.getdoc(Inherits.cmeth)),
      repr(inspect.getdoc(Inherits.__dict__["prop"])), repr(inspect.getdoc(Documented.smeth)))
print(repr(inspect.getdoc(plain)), repr(inspect.getdoc(1)), repr(inspect._finddoc(Inherits.method)))
print(inspect._findclass(Inherits.method) is Inherits)
here = os.path.basename(__file__)
print(os.path.basename(inspect.getfile(Documented)) == here,
      os.path.basename(inspect.getfile(plain)) == here,
      os.path.basename(inspect.getsourcefile(Inherits.method)) == here,
      os.path.basename(inspect.getabsfile(plain)) == here.lower() or os.path.basename(inspect.getabsfile(plain)) == here)
print(attempt(inspect.getfile, sys).endswith("is a built-in module"), attempt(inspect.getfile, int),
      attempt(inspect.getfile, 1))
print(inspect.getmodulename("pkg/mod.py"), inspect.getmodulename("pkg/mod.pyc"),
      inspect.getmodulename("README"), inspect.getmodulename("x.pyd"))
print(inspect.getmodule(Documented).__name__, inspect.getmodule(plain).__name__,
      inspect.getmodule(sys) is sys, inspect.getmodule(len).__name__, inspect.getmodule(1))


# A comment for
#   the decorated function.
@functools.lru_cache(maxsize=None)
@staticmethod
def decorated(a,
              b=2):
    # body comment
    return a + b
    # trailing comment


def one_liner(x): return x


multi_lambda = (lambda a,
                b: a + b)


class Outer:
    """Outer doc."""

    class Inner:
        def inner_method(self):
            return "inner"

    @staticmethod
    def factory():
        class Local:
            pass
        return Local


def show_source(obj):
    lines, start = inspect.getsourcelines(obj)
    print(start, "".join(lines).rstrip("\n").replace("\n", " | "))


show_source(decorated)
show_source(one_liner)
show_source(multi_lambda)
show_source(Outer)
show_source(Outer.Inner)
show_source(Outer.Inner.inner_method)
show_source(Outer.factory())
print(repr(inspect.getcomments(decorated)), repr(inspect.getcomments(inspect.unwrap(decorated))))
print(repr(inspect.getcomments(Outer)), repr(inspect.getcomments(plain)))
print(inspect.getsource(one_liner))
lines, lnum = inspect.findsource(Outer.Inner)
print(lnum, lines[lnum].strip())
lines, lnum = inspect.findsource(inspect.unwrap(decorated))
print(lnum, lines[lnum].strip())
print(inspect.getblock(["def f(x):\n", "    return x\n", "y = 1\n"]))
print(inspect.getblock(["@dec\n", "def g():\n", "    pass\n", "    # tail\n", "\n", "z = 2\n"]))
print(inspect.getblock(["f = lambda: (1,\n", "    2)\n", "x = 3\n"]))
print(inspect.getblock(["class K:\n", "    a = 1\n", "\n", "    def m(self):\n", "        pass\n", "b = 2\n"]))
bf = inspect.BlockFinder()
print(bf.indent, bf.islambda, bf.started, bf.passline, bf.indecorator, bf.last, bf.body_col0)
print(attempt(inspect.getsource, sys).endswith("is a built-in module"))
print(attempt(inspect.getsource, len))
print(attempt(inspect.findsource, 1))


# ---------------------------------------------------------------------------
section("annotations")


def annotated(a: int, b: "str", *args: "Members", c: "Missing" = 1, **kw: float) -> "list[int]":
    pass


class AnnotatedClass:
    x: int
    y: "str" = "a"


print(inspect.get_annotations(annotated))
print(inspect.get_annotations(annotated, eval_str=True, locals={"Missing": bytes}))
print(attempt(inspect.get_annotations, annotated, eval_str=True))
print(inspect.get_annotations(AnnotatedClass), inspect.get_annotations(AnnotatedClass, eval_str=True))
print(inspect.get_annotations(sys), inspect.get_annotations(Members))
print(attempt(inspect.get_annotations, 1))
print(inspect.get_annotations(functools.wraps(annotated)(lambda *a: None), eval_str=True,
                              locals={"Missing": bytes}))


# ---------------------------------------------------------------------------
section("signature")


def full(a, b: int = 1, /, c=2, *args: str, d, e: "x" = 3, **kwargs) -> bool:
    pass


def simple(x, y=10):
    pass


def posonly(x, /):
    pass


def kwonly(*, k):
    pass


class Callable:
    def __call__(self, q, /, r=1):
        pass


class Init:
    def __init__(self, a, *, b=2):
        pass


class New:
    def __new__(cls, n, m=0):
        return super().__new__(cls)


class Both:
    def __new__(cls, *args, **kwargs):
        return super().__new__(cls)

    def __init__(self, x):
        pass


class MetaCall(type):
    def __call__(cls, meta_arg, *rest):
        return super().__call__()


class ViaMeta(metaclass=MetaCall):
    pass


class Empty:
    pass


class Methods:
    def inst(self, a):
        pass

    @classmethod
    def cls_m(cls, b, *c):
        pass

    @staticmethod
    def static_m(d=4):
        pass

    def star(*args):
        pass

    pm = functools.partialmethod(inst, 7)


for target in [full, simple, posonly, kwonly, lam, Callable(), Init, New, Both, ViaMeta, Empty,
               Methods().inst, Methods.inst, Methods.cls_m, Methods().cls_m, Methods.static_m,
               Methods().star, Methods.pm, Methods().pm, functools.partial(full, 1, 2),
               functools.partial(full, 1, c=5), functools.partial(simple, y=3),
               functools.partial(functools.partial(simple, 1)), wrapped_outer, Members.build,
               Members().method, object]:
    print(attempt(lambda: str(inspect.signature(target))))
print(attempt(inspect.signature, 1))
print(attempt(inspect.signature, functools.partial(simple, 1, 2, 3)).split(" at 0x")[0])
print(attempt(lambda: str(inspect.signature(Methods().star))))
print(str(inspect.signature(wrapped_outer, follow_wrapped=False)))
print(str(inspect.signature(annotated, eval_str=True, locals={"Missing": bytes})))
print(str(inspect.signature(annotated, globals={"Members": int, "Missing": complex}, eval_str=True)))
sig = inspect.signature(full)
print(repr(sig), sig.return_annotation, sig.parameters["b"].annotation)
print(type(sig.parameters).__name__, list(sig.parameters), type(dict(sig.parameters)).__name__)
print(repr(sig.parameters["d"]), sig.parameters["d"].default is inspect.Parameter.empty)
print([(p.name, str(p.kind), p.kind.description) for p in sig.parameters.values()])
print(sig == inspect.signature(full), sig != inspect.signature(simple), hash(sig) == hash(inspect.signature(full)))
print(sig.replace(return_annotation=inspect.Signature.empty))
print(sig.replace(parameters=[sig.parameters["c"]]))
print(attempt(sig.replace, parameters=[sig.parameters["d"], sig.parameters["a"]]))
custom = inspect.Signature([inspect.Parameter("z", inspect.Parameter.KEYWORD_ONLY)], return_annotation=int)
print(custom, inspect.Signature(), inspect.Signature(None))
print(inspect.Signature.from_callable(simple), inspect.Signature.from_callable(wrapped_outer, follow_wrapped=False))
print(inspect.Signature([inspect.Parameter("b", 1, default=1), inspect.Parameter("a", 1)],
                        __validate_parameters__=False))


def with_text_sig():
    pass


with_text_sig.__text_signature__ = "($self, a, b=sys.maxsize, *, c=-1, d=1|2, e=(1, 2))"
print(inspect.signature(with_text_sig))
with_text_sig.__text_signature__ = "($module, value, /)"
print(inspect.signature(with_text_sig))
with_text_sig.__text_signature__ = "(a=<unrepresentable>)"
print(attempt(inspect.signature, with_text_sig).split(" builtin ")[-1])


class StrSig:
    __signature__ = "(alpha, beta=2)"

    def __call__(self):
        pass


print(inspect.signature(StrSig()))


def sig_factory():
    pass


sig_factory.__signature__ = lambda: inspect.Signature([inspect.Parameter("made", 1)])
print(inspect.signature(sig_factory))
sig_factory.__signature__ = 42
print(attempt(inspect.signature, sig_factory))
print(inspect._signature_strip_non_python_syntax("($self, a, /, b=1)"))
print(inspect._signature_strip_non_python_syntax(""))
print(inspect._signature_fromstr(inspect.Signature, plain, "(a, b=-1.5, *c, d=b'x', **e)"))
print(inspect._signature_bound_method(inspect.signature(simple)))
print(attempt(inspect._signature_bound_method, inspect.signature(kwonly)))
print(inspect._signature_is_functionlike(plain), inspect._signature_is_functionlike(Members),
      inspect._signature_is_builtin(len), inspect._signature_is_builtin(plain),
      inspect._signature_is_builtin(object))
print(inspect._signature_get_partial(inspect.signature(full), functools.partial(full, 9)))


# ---------------------------------------------------------------------------
section("parameter")
P = inspect.Parameter
p = P("value", P.POSITIONAL_OR_KEYWORD, default=None, annotation=int)
print(p, repr(p), p.name, p.default, p.annotation, p.kind)
print(P("v", P.VAR_POSITIONAL), P("kw", P.VAR_KEYWORD, annotation="Any"), P("o", 0))
print(p.replace(name="other"), p.replace(kind=P.KEYWORD_ONLY, default=P.empty),
      p.replace(annotation=P.empty))
print(p == P("value", 1, default=None, annotation=int), p == p.replace(default=1), p == 1,
      hash(p) == hash(P("value", 1, default=None, annotation=int)))
print(P(".0", P.POSITIONAL_OR_KEYWORD), P(".0", P.POSITIONAL_OR_KEYWORD).kind)
for args, kwargs in [(("x", 9), {}), (("x", "bad"), {}), ((1, 1), {}), (("1x", 1), {}),
                     (("for", 1), {}), (("for", 0), {}), (("x", 2), {"default": 1}),
                     (("x", 4), {"default": 1}), ((".0", 0), {}), ((P.empty, 1), {}),
                     (("", 1), {}), (("x",), {}), (("x", 1, 2), {})]:
    print(attempt(lambda: str(P(*args, **kwargs))))
print(pickle.loads(pickle.dumps(p)) == p, copy.copy(p) == p, copy.deepcopy(p) == p)
print(p.__reduce__()[1], sorted(p.__reduce__()[2]))
print(attempt(setattr, p, "extra", 1).split(" object")[0] if attempt(setattr, p, "extra", 1) else None)


class MyParameter(inspect.Parameter):
    __slots__ = ()

    def __str__(self):
        return "<" + super().__str__() + ">"


class MySignature(inspect.Signature):
    __slots__ = ()
    _parameter_cls = MyParameter


my = MySignature.from_callable(simple)
print(type(my).__name__, my, [type(v).__name__ for v in my.parameters.values()])
print(repr(MyParameter("q", 1)), type(MyParameter("q", 1).replace(name="r")).__name__)


# ---------------------------------------------------------------------------
section("bind")


def target(a, b=2, /, c=3, *args, d, e=5, **kwargs):
    pass


ts = inspect.signature(target)
ba = ts.bind(1, 2, 3, 4, d=6, f=7)
print(ba, ba.arguments, ba.args, ba.kwargs, ba.signature is ts)
ba.apply_defaults()
print(ba.arguments)
bp = ts.bind_partial(e=9)
print(bp, bp.args, bp.kwargs)
bp.apply_defaults()
print(bp.arguments)
print(ts.bind(1, d=0) == ts.bind(1, d=0), ts.bind(1, d=0) == ts.bind(2, d=0), ts.bind(1, d=0) == 1)
print(attempt(hash, ts.bind(1, d=0)))
for args, kwargs in [((), {}), ((1,), {}), ((1,), {"a": 1, "d": 1}), ((1,), {"c": 1, "d": 2}),
                     ((1, 2, 3), {"c": 3, "d": 1}), ((1,), {"d": 1, "zz": 2})]:
    print(attempt(ts.bind, *args, **kwargs))
print(attempt(inspect.signature(simple).bind, 1, 2, 3))
print(attempt(inspect.signature(kwonly).bind, 1))
print(attempt(inspect.signature(kwonly).bind))
print(attempt(inspect.signature(simple).bind, 1, x=2))
print(attempt(inspect.signature(simple).bind, 1, z=2))
print(attempt(inspect.signature(posonly).bind, x=1))
print(inspect.signature(posonly).bind_partial(), inspect.signature(simple).bind_partial(y=1))
bound_self = inspect.signature(lambda self, *a, **k: 0).bind(self=1, other=2)
print(bound_self.arguments)
print(ts.bind(1, d=1).__getstate__()["arguments"])
bpk = pickle.loads(pickle.dumps(ts.bind(1, d=1)))
print(type(bpk).__name__, bpk.arguments, bpk == ts.bind(1, d=1))
print(pickle.loads(pickle.dumps(ts)) == ts, copy.deepcopy(ts) == ts)
try:
    ts.bind()
except TypeError as e:
    print(type(e.__context__).__name__, e.__cause__, e.__suppress_context__)


# ---------------------------------------------------------------------------
section("argument helpers")
print(inspect.getfullargspec(full))
print(inspect.getfullargspec(Methods().inst))
print(inspect.getfullargspec(wrapped_outer))
print(inspect.getfullargspec(functools.partial(simple, 1)))
print(attempt(inspect.getfullargspec, 1))
err = None
try:
    inspect.getfullargspec(1)
except TypeError as e:
    err = e
print(type(err.__cause__).__name__, err.__suppress_context__)
print(inspect.getargs(full.__code__))
print(attempt(inspect.getargs, full).endswith("is not a code object"))
print(inspect.getcallargs(simple, 1))
print(inspect.getcallargs(target, 1, 2, 3, 4, d=5, z=6))
print(sorted(inspect.getcallargs(Methods().inst, 5)))
for args, kwargs in [((), {}), ((1, 2, 3), {}), ((1,), {"x": 2}), ((1,), {"q": 2})]:
    print(attempt(inspect.getcallargs, simple, *args, **kwargs))
print(attempt(inspect.getcallargs, kwonly))
print(attempt(inspect.getcallargs, lambda a, b, c, *, d, e: 0))
print(attempt(inspect.getcallargs, lambda a, *, d: 0, 1, 2, d=3))
print(attempt(inspect.getcallargs, lambda a, b=1: 0, 1, 2, 3))
print(attempt(inspect.getcallargs, lambda a, *b: 0))
print(attempt(inspect._missing_arguments, "f", ["a", "b", "c"], True, {}))
print(attempt(inspect._too_many, "f", ["a"], [], None, 0, 3, {}))

GLOBAL_X = 10


def closure_maker():
    hidden = 3
    seen = [1]

    def closure(arg):
        return hidden + GLOBAL_X + len(seen) + arg.attribute + not_defined + print.__name__

    return closure


cv = inspect.getclosurevars(closure_maker())
print(cv.nonlocals, cv.globals, sorted(cv.builtins), sorted(cv.unbound), type(cv).__name__)
print(inspect.getclosurevars(Methods().inst).globals)
print(attempt(inspect.getclosurevars, len))


def frame_args(a, b=2, *rest, flag, **extra):
    return inspect.getargvalues(inspect.currentframe())


av = frame_args(1, 3, 4, flag=True, other=5)
print(av.args, av.varargs, av.keywords, sorted(av.locals))
print(inspect.formatargvalues(av.args, av.varargs, av.keywords, av.locals))
print(inspect.formatargvalues(*av, formatarg=str.upper, formatvalue=lambda v: "=<%s>" % v,
                              formatvarargs=lambda n: "*" + n.upper(),
                              formatvarkw=lambda n: "**" + n.upper()))
print(inspect.formatannotation(int), inspect.formatannotation(list[int]),
      inspect.formatannotation(Members), inspect.formatannotation(Members, "__main__"),
      inspect.formatannotation("text"), inspect.formatannotation(None))
import typing
print(inspect.formatannotation(typing.List[int]), inspect.formatannotation(typing.Optional[typing.Dict[str, int]]))
rel = inspect.formatannotationrelativeto(Members)
print(rel(Members), rel(int), rel(Documented))


# ---------------------------------------------------------------------------
section("frames")


def inner_frame():
    cf = inspect.currentframe()
    info = inspect.getframeinfo(cf, context=3)
    st = inspect.stack()
    outer = inspect.getouterframes(cf)
    return (cf.f_code.co_name, info.function, info.index, len(info.code_context),
            info.code_context[info.index].strip(), [f.function for f in st[:3]],
            [f.function for f in outer[:3]], type(st[0]).__name__, type(info).__name__,
            st[0].frame is cf, inspect.getlineno(cf) == info.lineno + 3,
            info.lineno == st[0].lineno - 2, isinstance(st[0], tuple), len(st[0]))


def outer_frame():
    return inner_frame()


print(outer_frame())
print(inspect.currentframe().f_code.co_name, inspect.stack()[0].function)
print(inspect.getframeinfo(sys._getframe(), context=0).code_context,
      inspect.getframeinfo(sys._getframe(), context=0).index)


def failing():
    raise KeyError("boom")


def middle():
    failing()


try:
    middle()
except KeyError:
    tr = inspect.trace()
    print([(t.function, t.code_context[0].strip(), t.index) for t in tr])
    _, _, exc_tb = sys.exc_info()
    inner = inspect.getinnerframes(exc_tb, context=2)
    print([(f.function, len(f.code_context), f.index) for f in inner])
    info = inspect.getframeinfo(exc_tb.tb_next)
    print(info.function, info.code_context, info.index)
print(inspect.trace())
print(attempt(inspect.getframeinfo, 1))
fi = inspect.FrameInfo(None, "file", 1, "fn", None, None, positions="pos")
print(repr(fi), fi.positions, fi[1:3], fi._fields)
tbi = inspect.Traceback("file", 2, "fn", ["line\n"], 0)
print(repr(tbi), tbi.positions, tbi._fields, tbi == ("file", 2, "fn", ["line\n"], 0))
print(inspect._get_code_position(plain.__code__, -1))


# ---------------------------------------------------------------------------
section("generator state")


def stateful():
    local_value = 1
    yield inspect.getgeneratorstate(gen_obj)
    local_value += 1
    yield local_value


gen_obj = stateful()
states = [inspect.getgeneratorstate(gen_obj)]
print(inspect.getgeneratorlocals(gen_obj))
states.append(next(gen_obj))
states.append(inspect.getgeneratorstate(gen_obj))
print(sorted(inspect.getgeneratorlocals(gen_obj)) is not None)
gen_obj.close()
states.append(inspect.getgeneratorstate(gen_obj))
print(states, inspect.getgeneratorlocals(gen_obj))
print(attempt(inspect.getgeneratorlocals, 1))


async def coro_states():
    await asyncio.sleep(0)
    return inspect.getcoroutinestate(running)


running = coro_states()
print(inspect.getcoroutinestate(running), inspect.getcoroutinelocals(running))
print(asyncio.run(running), inspect.getcoroutinestate(running), inspect.getcoroutinelocals(running))


async def agen_states():
    value = 1
    yield value


ag2 = agen_states()
print(inspect.getasyncgenstate(ag2), inspect.getasyncgenlocals(ag2))


async def drive():
    first = await ag2.__anext__()
    return first, inspect.getasyncgenstate(ag2)


print(asyncio.run(drive()))


async def close_agen():
    await ag2.aclose()


asyncio.run(close_agen())
print(inspect.getasyncgenstate(ag2), inspect.getasyncgenlocals(ag2))
print(attempt(inspect.getasyncgenlocals, 1))
print("done")
