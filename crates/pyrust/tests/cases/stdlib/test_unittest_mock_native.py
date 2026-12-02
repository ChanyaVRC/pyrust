# CPython 3.12.3 parity tests for the 100% native `unittest.mock` (issue #3705).
import asyncio
import inspect
import re
import sys
import types
import unittest
import unittest.mock as mock_mod
from unittest.mock import (
    ANY,
    DEFAULT,
    AsyncMock,
    InvalidSpecError,
    MagicMock,
    Mock,
    NonCallableMagicMock,
    NonCallableMock,
    PropertyMock,
    call,
    create_autospec,
    mock_open,
    patch,
    seal,
    sentinel,
)


def scrub(text):
    """Hide object ids so reprs compare across interpreters."""
    return re.sub(r"id='\d+'", "id='ID'", str(text))


def expect(label, exc_type, fn):
    try:
        fn()
    except exc_type as exc:
        print(label, "->", type(exc).__name__ + ":", scrub(exc))
    else:
        print(label, "-> no exception")


# ---------------------------------------------------------------------------
# 1. Module surface
# ---------------------------------------------------------------------------
print("__all__:", mock_mod.__all__, type(mock_mod.__all__).__name__)
print("hasattr ThreadingMock:", hasattr(mock_mod, "ThreadingMock"))
print("FILTER_DIR:", mock_mod.FILTER_DIR)
print("InvalidSpecError:", InvalidSpecError.__mro__[1].__name__, InvalidSpecError.__doc__)
for name in ("Mock", "MagicMock", "NonCallableMock", "NonCallableMagicMock",
             "AsyncMock", "PropertyMock", "_Call", "_CallList", "_patch", "_patch_dict"):
    cls = getattr(mock_mod, name)
    print("class", name, cls.__module__, [b.__name__ for b in cls.__bases__])
print("mro MagicMock:", [c.__name__ for c in MagicMock.__mro__])
print("mro AsyncMock:", [c.__name__ for c in AsyncMock.__mro__])
print("doc NonCallableMock:", NonCallableMock.__doc__)
print("doc reset_mock:", Mock.reset_mock.__doc__)
print("doc assert_called:", repr(Mock.assert_called.__doc__))
print("doc call_list:", repr(call.call_list.__doc__))
print("magic tables:", len(mock_mod._all_magics), len(mock_mod._magics),
      sorted(mock_mod._async_magics), sorted(mock_mod._unsupported_magics))
print("deny list:", sorted(mock_mod._ATTRIB_DENY_LIST))
print("patch attrs:", patch.TEST_PREFIX, patch.object is mock_mod._patch_object,
      patch.dict is mock_mod._patch_dict, patch.multiple is mock_mod._patch_multiple,
      patch.stopall is mock_mod._patch_stopall)

# ---------------------------------------------------------------------------
# 2. sentinel, DEFAULT, ANY
# ---------------------------------------------------------------------------
print("sentinel:", sentinel.foo is sentinel.foo, sentinel.foo is not sentinel.bar,
      repr(sentinel.foo), sentinel.foo.name, repr(DEFAULT), DEFAULT is sentinel.DEFAULT)
print("sentinel reduce:", sentinel.foo.__reduce__(), sentinel.__reduce__())
other = mock_mod._Sentinel()
print("own registry:", other.x is not sentinel.x, repr(other.x))
expect("sentinel __bases__", AttributeError, lambda: sentinel.__bases__)
print("ANY:", ANY == 1, 1 == ANY, ANY != 2, ANY == object(), repr(ANY))
print("ANY in containers:", [1, ANY] == [1, "x"], {"k": ANY} == {"k": None})
expect("hash ANY", TypeError, lambda: hash(ANY))

# ---------------------------------------------------------------------------
# 3. call / _Call / _CallList
# ---------------------------------------------------------------------------
c = call(1, 2, a=3)
print("call:", repr(c), c.args, c.kwargs, len(c), tuple(c))
print("call eq:", c == call(1, 2, a=3), c != call(1, 2, a=4), c == ((1, 2), {"a": 3}),
      c == ("", (1, 2), {"a": 3}), call() == (), call.foo == ("foo",))
chained = call.foo(1).bar(2, x=3)
print("chained:", repr(chained))
print("call_list:", chained.call_list())
print("call_list type:", type(chained.call_list()).__name__)
print("call attrs:", repr(call.count), repr(call.index(1)), repr(call.foo.bar))
print("call repr variants:", repr(call), repr(call()), repr(call.x()), repr(call().y))
two = mock_mod._Call(((1,), {"k": 2}), two=True)
print("two-tuple:", len(two), repr(two), two.args, two.kwargs)
print("_Call forms:", mock_mod._Call(("name", (), {})) == ("name",),
      mock_mod._Call(("name", (1,), {})) == ("name", (1,)),
      mock_mod._Call(((), {"a": "b"})) == ({"a": "b"},))
print("call with ANY:", call(1, ANY) == call(1, "hello"), call(ANY, x=ANY) == call(5, x=6))
expect("hash call", TypeError, lambda: hash(call(1)))
cl = mock_mod._CallList([call(1), call(2), call(3)])
print("_CallList:", call(2) in cl, [call(2), call(3)] in cl, [call(3), call(2)] in cl,
      [] in cl, repr(cl))
long_list = mock_mod._CallList([call(i, "x" * 10) for i in range(8)])
print("pformat repr:")
print(repr(long_list))
print("format_call_signature:", mock_mod._format_call_signature("f", (1, "a"), {"k": [2]}))

# ---------------------------------------------------------------------------
# 4. NonCallableMock & Mock basics
# ---------------------------------------------------------------------------
ncm = NonCallableMock(name="ncm")
expect("ncm call", TypeError, lambda: ncm())
print("ncm repr:", scrub(repr(ncm)))
print("type per instance:", type(Mock()) is not type(Mock()), type(Mock()).__name__,
      type(Mock()).__mro__[1] is Mock, isinstance(Mock(), Mock))

m = Mock(return_value=42)
print("fresh:", m.called, m.call_count, m.call_args, m.call_args_list, m.mock_calls)
print("call result:", m(1, 2, k="v"), m.called, m.call_count, m.call_args,
      m.call_args_list, m.mock_calls)
print("call_args parts:", m.call_args.args, m.call_args.kwargs)
m.assert_called()
m.assert_called_once()
m.assert_called_with(1, 2, k="v")
m.assert_called_once_with(1, 2, k="v")
m.assert_any_call(1, 2, k="v")

m2 = Mock(name="m2")
m2.assert_not_called()
expect("assert_called uncalled", AssertionError, m2.assert_called)
expect("assert_called_once uncalled", AssertionError, m2.assert_called_once)
expect("assert_called_with uncalled", AssertionError, lambda: m2.assert_called_with(1))
m2(1)
m2(2, b=3)
expect("assert_not_called", AssertionError, m2.assert_not_called)
expect("assert_called_once x2", AssertionError, m2.assert_called_once)
expect("assert_called_with mismatch", AssertionError, lambda: m2.assert_called_with(1))
expect("assert_called_once_with x2", AssertionError,
       lambda: m2.assert_called_once_with(2, b=3))
expect("assert_any_call missing", AssertionError, lambda: m2.assert_any_call(99))
m2.assert_any_call(1)
m2.assert_has_calls([call(1), call(2, b=3)])
m2.assert_has_calls([call(2, b=3), call(1)], any_order=True)
expect("assert_has_calls order", AssertionError,
       lambda: m2.assert_has_calls([call(2, b=3), call(1)]))
expect("assert_has_calls any_order", AssertionError,
       lambda: m2.assert_has_calls([call(7), call(1)], any_order=True))
anon = Mock()
anon(3)
expect("anon assert_called_with", AssertionError, lambda: anon.assert_called_with(4))
expect("anon assert_has_calls any_order", AssertionError,
       lambda: anon.assert_has_calls([call(5)], any_order=True))

# side_effect variants
expect("side_effect class", ValueError, Mock(side_effect=ValueError))
expect("side_effect instance", RuntimeError, Mock(side_effect=RuntimeError("boom")))
it = Mock(side_effect=[10, 20, KeyError("k")])
print("side_effect iter:", it(), it())
expect("side_effect iter exc", KeyError, it)
expect("side_effect exhausted", StopIteration, it)
fn_mock = Mock(return_value="fallback")
fn_mock.side_effect = lambda x: DEFAULT if x == 0 else x * 10
print("side_effect callable:", fn_mock(3), fn_mock(0))
print("side_effect type:", type(Mock(side_effect=[1]).side_effect).__name__,
      Mock(side_effect=None).side_effect)
gen_mock = Mock(side_effect=iter("ab"))
print("side_effect iterator:", gen_mock(), gen_mock())

# wraps
def add(a, b):
    return a + b


class Calc:
    factor = 3

    def mul(self, x):
        return x * self.factor


w = Mock(wraps=add)
print("wraps:", w(2, 5), w.call_args, w.return_value is DEFAULT)
w.return_value = 999
print("wraps override:", w(2, 5))
wo = Mock(wraps=Calc())
print("wraps obj:", wo.mul(4), wo.mul.call_args, type(wo.factor).__name__)
expect("wraps missing attr", AttributeError, lambda: wo.missing)

# attach_mock / method_calls / mock_calls / configure_mock / reset_mock
parent = Mock(name="parent")
child = Mock(name="child", return_value=7)
parent.attach_mock(child, "do_work")
print("attach_mock:", parent.do_work(1, k=2), parent.method_calls, parent.mock_calls)
print("attached repr:", scrub(repr(child)))
nested = Mock()
nested.a.b.c(1)
nested.a(2).d(3)
print("nested mock_calls:", nested.mock_calls)
print("nested method_calls:", nested.method_calls)
print("nested child repr:", scrub(repr(nested.a.b.c)), scrub(repr(nested.a())))
cfg = Mock()
cfg.configure_mock(return_value=5, **{"sub.deep.return_value": "ok", "x": 11,
                                      "sub.side_effect": KeyError})
print("configure_mock:", cfg(), cfg.sub.deep(), cfg.x)
expect("configured side_effect", KeyError, cfg.sub)
kw_mock = Mock(**{"method.return_value": 3, "attr": "v"})
print("ctor kwargs:", kw_mock.method(), kw_mock.attr)
rm = Mock(return_value=123, side_effect=[1, 2])
rm.child(4)
print("before reset:", rm(), rm.call_count, rm.child.call_count)
rm.reset_mock()
print("after reset:", rm.call_count, rm.called, rm.return_value, rm(), rm.child.call_count,
      rm.method_calls)
rm.reset_mock(return_value=True, side_effect=True)
print("full reset:", rm.call_count, rm.side_effect, isinstance(rm.return_value, Mock))
self_ref = Mock()
self_ref.return_value = self_ref
self_ref()
self_ref.reset_mock()
print("self-ref reset ok:", self_ref.call_count)

# unsafe guard
expect("unsafe assret", AttributeError, lambda: Mock().assret_called())
expect("unsafe called_once", AttributeError, lambda: Mock().called_once)
unsafe = Mock(unsafe=True)
unsafe.assret_called()
unsafe.called_once
print("unsafe allowed:", sorted(n for n in dir(unsafe) if "called" in n or "assret" in n))
expect("magic on Mock", AttributeError, lambda: Mock().__len__)

# repr and naming
named = Mock(name="svc")
print("named reprs:", scrub(repr(named)), scrub(repr(named.method)),
      scrub(repr(named.method())), scrub(repr(named())))
print("spec repr:", scrub(repr(Mock(spec=Calc))), scrub(repr(Mock(spec_set=Calc()))))

# dir()
d = Mock()
d.alpha = 1
d.beta.gamma
del d.beta
print("dir has:", "alpha" in dir(d), "beta" in dir(d), "assert_called" in dir(d),
      "_mock_children" in dir(d))
mock_mod.FILTER_DIR = False
print("unfiltered dir has _mock_children:", "_mock_children" in dir(d))
mock_mod.FILTER_DIR = True
expect("deleted attr", AttributeError, lambda: d.beta)
d.beta = 5
print("reassigned after delete:", d.beta)
del d.alpha
expect("deleted twice", AttributeError, lambda: d.alpha)

# ---------------------------------------------------------------------------
# 5. spec / spec_set / mock_add_spec / isinstance
# ---------------------------------------------------------------------------
class Service:
    version = 1

    def fetch(self, url, timeout=5):
        return (url, timeout)

    async def afetch(self, url):
        return url

    @classmethod
    def build(cls, x):
        return cls()

    @staticmethod
    def helper(y):
        return y


sp = Mock(spec=Service)
print("spec isinstance:", isinstance(sp, Service), isinstance(sp, Mock),
      sp.__class__ is Service, type(sp) is not Service)
sp.fetch("u")
sp.fetch.assert_called_once_with("u")
print("spec async child:", type(sp.afetch).__name__, isinstance(sp.afetch, AsyncMock))
expect("spec unknown", AttributeError, lambda: sp.nonexistent)
sp.extra = 1
print("spec set extra:", sp.extra)
ss = Mock(spec_set=Service)
ss.version = 2
print("spec_set ok:", ss.version)
expect("spec_set bad", AttributeError, lambda: setattr(ss, "nope", 1))
ls = Mock(spec=["alpha", "beta"])
ls.alpha()
expect("list spec bad", AttributeError, lambda: ls.gamma)
print("list spec class:", ls.__class__ is type(ls), isinstance(ls, Mock))
inst_spec = Mock(spec=Service())
print("instance spec:", isinstance(inst_spec, Service), inst_spec._spec_class is Service)
late = Mock()
late.anything
late.mock_add_spec(["only"])
expect("mock_add_spec", AttributeError, lambda: late.anything_else)
late.mock_add_spec(Service, spec_set=True)
expect("mock_add_spec spec_set", AttributeError, lambda: setattr(late, "zzz", 1))
expect("spec a mock", InvalidSpecError, lambda: Mock(spec=Mock()))
cls_assign = Mock()
cls_assign.__class__ = dict
print("__class__ assign:", isinstance(cls_assign, dict), cls_assign._spec_class is dict)
spec_sig = Mock(spec=Service.fetch)
spec_sig(1, "u")
spec_sig.assert_called_with(1, url="u")
print("spec signature matcher ok")
expect("spec signature mismatch", AssertionError, lambda: spec_sig.assert_called_with(1, 2, 3, 4))

# ---------------------------------------------------------------------------
# 6. MagicMock defaults and configuration
# ---------------------------------------------------------------------------
mm = MagicMock()
print("defaults:", len(mm), bool(mm), int(mm), float(mm), complex(mm), list(mm),
      "x" in mm, mm.__index__(), mm == mm, mm != mm, mm == 3)
print("defaults2:", mm.__lt__(1), mm.__exit__(None, None, None),
      str(mm).startswith("<MagicMock id="), hash(mm) == object.__hash__(mm))
with mm as entered:
    print("enter returns:", isinstance(entered, MagicMock), entered is mm.__enter__.return_value)
mm.__len__.return_value = 4
mm.__iter__.return_value = iter([10, 20, 30])
mm.__getitem__.side_effect = lambda k: f"item:{k}"
mm.__contains__.side_effect = lambda k: k == "yes"
mm.__bool__.return_value = False
mm.__int__.return_value = 7
mm.__str__.return_value = "magic-str"
mm.__add__.return_value = 100
mm.__radd__.return_value = 200
mm.__lt__.return_value = True
mm.__enter__.return_value = "entered"
print("configured:", len(mm), list(mm), mm["a"], "yes" in mm, "no" in mm, bool(mm),
      int(mm), str(mm), mm + 1, 1 + mm, mm < 5)
mm["k"] = "v"
del mm["k"]
mm.__setitem__.assert_called_once_with("k", "v")
mm.__delitem__.assert_called_once_with("k")
with mm as entered:
    print("ctx:", entered)
mm.__exit__.assert_called_with(None, None, None)
print("magic mock_calls:", mm.mock_calls[-3:])
mm.__eq__.return_value = False
print("eq configured:", mm == mm)
mm.__ne__.return_value = True
print("ne configured:", mm != 3)
del mm.__len__
expect("deleted magic", TypeError, lambda: len(mm))
mm.__len__ = lambda self: 99
print("function magic:", len(mm))
mi = MagicMock()
mi.__iter__.return_value = [1, 2]
print("iter list twice:", list(mi), list(mi))
expect("unsupported magic", AttributeError, lambda: setattr(MagicMock(), "__getattr__", 1))
print("fspath:", re.sub(r"\d+$", "N", MagicMock().__fspath__()))
ncmm = NonCallableMagicMock()
ncmm.__len__.return_value = 3
print("ncmm:", len(ncmm), type(ncmm.foo).__name__)
expect("ncmm call", TypeError, lambda: ncmm())
spec_magic = MagicMock(spec=[])
expect("spec magic missing", TypeError, lambda: len(spec_magic))
spec_magic2 = MagicMock(spec=["__len__"])
print("spec magic present:", len(spec_magic2))
mm_spec = MagicMock()
mm_spec.mock_add_spec(["__iter__"])
print("mock_add_spec magics:", list(mm_spec), hasattr(mm_spec, "__len__"))
print("child types:", type(MagicMock().attr).__name__, type(MagicMock()()).__name__,
      type(NonCallableMock().attr).__name__, type(Mock().attr).__name__)


class MyMock(MagicMock):
    def _get_child_mock(self, **kw):
        return Mock(**kw)


mine = MyMock()
print("subclass child:", type(mine.attr).__name__, type(mine).__mro__[1] is MyMock)


class Recorder(Mock):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.created = True


rec = Recorder(return_value=1)
print("subclass init:", rec.created, rec(), type(rec.child).__name__)

# ---------------------------------------------------------------------------
# 7. AsyncMock
# ---------------------------------------------------------------------------
async def async_suite():
    am = AsyncMock(return_value="res")
    print("async iscoro:", inspect.iscoroutinefunction(am),
          asyncio.iscoroutinefunction(am), mock_mod.iscoroutinefunction(am))
    coro = am(1, x=2)
    print("returns coroutine:", asyncio.iscoroutine(coro), am.await_count)
    print("await 1:", await coro, am.await_count, am.await_args, am.call_count)
    am.assert_awaited()
    am.assert_awaited_once()
    am.assert_awaited_with(1, x=2)
    am.assert_awaited_once_with(1, x=2)
    am.assert_any_await(1, x=2)
    print("await 2:", await am(3), am.await_args_list)
    am.assert_has_awaits([call(1, x=2), call(3)])
    am.assert_has_awaits([call(3), call(1, x=2)], any_order=True)
    expect("assert_awaited_once", AssertionError, am.assert_awaited_once)
    expect("assert_not_awaited", AssertionError, am.assert_not_awaited)
    expect("assert_awaited_with", AssertionError, lambda: am.assert_awaited_with(9))
    expect("assert_any_await", AssertionError, lambda: am.assert_any_await(9))
    expect("assert_has_awaits", AssertionError, lambda: am.assert_has_awaits([call(9)]))
    expect("assert_has_awaits any", AssertionError,
           lambda: am.assert_has_awaits([call(9)], any_order=True))
    am.reset_mock()
    print("after reset:", am.await_count, am.await_args, am.await_args_list)
    am.assert_not_awaited()
    fresh = AsyncMock(name="fresh")
    expect("assert_awaited fresh", AssertionError, fresh.assert_awaited)
    expect("assert_awaited_with fresh", AssertionError, lambda: fresh.assert_awaited_with(1))

    try:
        await AsyncMock(side_effect=ValueError("async-boom"))()
    except ValueError as exc:
        print("async exc:", exc)
    seq = AsyncMock(side_effect=[100, 200])
    print("async iter:", await seq(), await seq())
    try:
        await seq()
    except StopAsyncIteration as exc:
        print("async exhausted:", type(exc).__name__)

    async def double(n):
        return n * 2

    print("async side_effect fn:", await AsyncMock(side_effect=double)(21))
    print("sync side_effect fn:", await AsyncMock(side_effect=lambda n: n + 1)(41))
    print("default return:", type(await AsyncMock()()).__name__)
    print("wraps async:", await AsyncMock(wraps=double)(5))
    print("DEFAULT side effect:", await AsyncMock(return_value=7, side_effect=lambda: DEFAULT)())

    acm = AsyncMock()
    acm.__aenter__.return_value = "async-ctx"
    async with acm as val:
        print("aenter:", val)
    acm.__aenter__.assert_awaited_once()
    acm.__aexit__.assert_awaited_once_with(None, None, None)
    print("child kinds:", type(acm.method).__name__, type(acm.__str__).__name__,
          type(MagicMock().__aenter__).__name__)

    ait = MagicMock()
    ait.__aiter__.return_value = [1, 2, 3]
    print("aiter:", [x async for x in ait])
    empty = MagicMock()
    print("aiter empty:", [x async for x in empty])

    spec_async = Mock(spec=Service)
    print("spec afetch awaited:", scrub(await spec_async.afetch("u")))
    spec_async.afetch.assert_awaited_once_with("u")
    print("AsyncMock code flags:", AsyncMock().__code__.co_flags,
          AsyncMock().__name__, AsyncMock().__defaults__)


asyncio.run(async_suite())

# ---------------------------------------------------------------------------
# 8. PropertyMock
# ---------------------------------------------------------------------------
class HasProp:
    @property
    def prop(self):
        return "real"


hp = HasProp()
with patch.object(HasProp, "prop", new_callable=PropertyMock) as pm:
    pm.return_value = "mocked"
    print("PropertyMock get:", hp.prop)
    hp.prop = "new"
    print("PropertyMock calls:", pm.mock_calls, type(pm.child).__name__)
print("PropertyMock restored:", hp.prop)
direct = PropertyMock(return_value=3)
type(hp).other = direct
print("PropertyMock direct:", hp.other, direct.call_count)
del type(hp).other

# ---------------------------------------------------------------------------
# 9. seal
# ---------------------------------------------------------------------------
sealed = Mock()
sealed.existing.return_value = "alive"
sealed.sub.attr = 55
sealed.other = Mock()
seal(sealed)
print("seal existing:", sealed.existing(), sealed.sub.attr, scrub(sealed.other))
expect("seal new attr", AttributeError, lambda: sealed.brand_new)
expect("seal child new attr", AttributeError, lambda: sealed.sub.other_new)
expect("seal attached new attr", AttributeError, lambda: sealed.other.thing)
expect("seal call new", AttributeError, lambda: sealed.sub())
expect("seal set new", AttributeError, lambda: setattr(sealed, "explicit", 3))
sealed.existing = "replaced"
print("seal replace existing:", sealed.existing)

# ---------------------------------------------------------------------------
# 10. mock_open
# ---------------------------------------------------------------------------
mo = mock_open(read_data="line1\nline2\nline3\n")
with mo("fake.txt") as f:
    print("read:", repr(f.read()))
with mo("fake.txt") as f:
    print("readline:", repr(f.readline()), repr(f.readline()), repr(f.readline()),
          repr(f.readline()))
with mo("fake.txt") as f:
    print("readlines:", f.readlines())
with mo("fake.txt") as f:
    print("iter:", list(f))
with mo("fake.txt") as f:
    print("next:", repr(next(f)), repr(f.readline()))
with mo("fake.txt", "w") as f:
    f.write("hello")
mo.return_value.write.assert_called_once_with("hello")
print("open calls:", mo.call_args_list)
print("open mock name:", scrub(repr(mo)), mo.return_value is mo())
mob = mock_open(read_data=b"abc\ndef\n")
with mob("fake.bin", "rb") as fb:
    print("bytes read:", fb.read())
with mob("fake.bin", "rb") as fb:
    print("bytes lines:", list(fb))
mo2 = mock_open(read_data="x\ny")
mo2.return_value.read.return_value = "override"
print("read override:", mo2().read())
mo3 = mock_open()
mo3.return_value.readline.return_value = "same"
print("readline override:", mo3().readline(), mo3().readline())
custom = MagicMock()
mo4 = mock_open(custom, read_data="data")
print("custom mock:", mo4 is custom, custom().read())
expect("spec'd handle", AttributeError, lambda: mo().not_a_file_method)
with patch("builtins.open", mock_open(read_data="patched-open")) as patched_open:
    with open("anything.txt") as fh:
        print("patched open:", fh.read())
    patched_open.assert_called_once_with("anything.txt")

# ---------------------------------------------------------------------------
# 11. patch family
# ---------------------------------------------------------------------------
target = types.ModuleType("_mock_native_target")
target.VALUE = 10
target.OTHER = 20
target.CONFIG = {"a": 1, "b": 2}


def orig_func(x):
    return x + 1


async def orig_async(x):
    return x


class OrigClass:
    attr = "orig"

    def compute(self, x, y=1):
        return x + y


target.func = orig_func
target.afunc = orig_async
target.OrigClass = OrigClass
sys.modules["_mock_native_target"] = target

try:
    with patch("_mock_native_target.VALUE", 99) as p_val:
        print("patch cm:", p_val, target.VALUE)
    print("patch restored:", target.VALUE)

    with patch("_mock_native_target.VALUE") as made:
        print("patch default:", type(made).__name__, scrub(made), target.VALUE is made)

    with patch("_mock_native_target.afunc") as made_async:
        print("patch async target:", type(made_async).__name__)

    with patch("_mock_native_target.NEW_ATTR", 5, create=True):
        print("create:", target.NEW_ATTR)
    print("create cleaned:", hasattr(target, "NEW_ATTR"))
    expect("patch missing attr", AttributeError,
           lambda: patch("_mock_native_target.MISSING").start())
    expect("patch bad target", TypeError, lambda: patch("nodots"))
    expect("patch non-str target", TypeError, lambda: patch(42))
    expect("patch.object str target", TypeError, lambda: patch.object("x", "y"))
    expect("new and new_callable", ValueError,
           lambda: patch("_mock_native_target.VALUE", 1, new_callable=Mock))
    expect("autospec typo", RuntimeError,
           lambda: patch("_mock_native_target.VALUE", autospect=True))
    expect("kwargs without creating", TypeError,
           lambda: patch("_mock_native_target.VALUE", 1, x=2).start())
    expect("spec and autospec", TypeError,
           lambda: patch("_mock_native_target.VALUE", spec=True, autospec=True).start())

    @patch("_mock_native_target.VALUE", return_value="top")
    @patch("_mock_native_target.OTHER", return_value="bottom")
    def stacked(m_other, m_value):
        return (m_other(), m_value(), target.OTHER(), target.VALUE())

    print("stacked:", stacked(), len(stacked.patchings), stacked.__name__,
          stacked.__wrapped__ is not None)
    print("stacked restored:", target.VALUE, target.OTHER)

    @patch("_mock_native_target.func", return_value=777)
    def with_args(a, m_func, b=2):
        return (a, b, target.func(1), m_func.call_args)

    print("decorator args:", with_args(1), with_args(1, b=5))

    @patch("_mock_native_target.func", return_value=777)
    async def async_patched(m_func):
        return (target.func(1), m_func.call_args)

    print("async patched iscoro:", inspect.iscoroutinefunction(async_patched))
    print("async @patch:", asyncio.run(async_patched()))
    print("async restored:", target.func(1))

    @patch("_mock_native_target.VALUE", 321)
    class PatchedSuite:
        def test_one(self):
            return target.VALUE

        def helper(self):
            return target.VALUE

        def test_two(self, *args):
            return (target.VALUE, len(args))

    ps = PatchedSuite()
    print("class @patch:", ps.test_one(), ps.helper(), ps.test_two(), target.VALUE)

    @patch("_mock_native_target.func")
    class PatchedSuite2:
        def test_a(self, m_func):
            m_func.return_value = 5
            return target.func(0)

    print("class @patch mock arg:", PatchedSuite2().test_a())

    class Patched3(unittest.TestCase):
        @patch("_mock_native_target.VALUE", 55)
        def test_value(self):
            self.assertEqual(target.VALUE, 55)

        @patch.object(target, "func")
        def test_func(self, m_func):
            target.func(3)
            m_func.assert_called_once_with(3)

    result = unittest.TestResult()
    unittest.defaultTestLoader.loadTestsFromTestCase(Patched3).run(result)
    print("TestCase patched:", result.testsRun, len(result.failures), len(result.errors))

    inst = OrigClass()
    with patch.object(inst, "compute", autospec=True, return_value=42) as m_comp:
        print("autospec instance method:", inst.compute(1, y=2))
        expect("autospec bad sig", TypeError, lambda: inst.compute(1, 2, 3))
        m_comp.assert_called_once_with(1, y=2)
    print("patch.object restored:", inst.compute(3, 4))

    with patch.object(OrigClass, "compute", autospec=True) as m_cls_comp:
        m_cls_comp.return_value = "spied"
        obj = OrigClass()
        print("autospec class method:", obj.compute(5))
        m_cls_comp.assert_called_once_with(obj, 5)
    print("class method restored:", OrigClass().compute(1))

    with patch("_mock_native_target.OrigClass", autospec=True) as m_class:
        created = target.OrigClass()
        created.compute(1)
        expect("autospec class bad attr", AttributeError, lambda: created.nope)
        print("autospec class:", m_class.called, created.compute.call_args,
              type(created).__name__)

    with patch("_mock_native_target.OrigClass", spec=True) as spec_class:
        print("spec=True class:", type(spec_class).__name__,
              type(spec_class.return_value).__name__)

    with patch("_mock_native_target.CONFIG", spec_set=True) as spec_set_cfg:
        expect("spec_set=True", AttributeError, lambda: setattr(spec_set_cfg, "zz", 1))

    with patch("_mock_native_target.func", new_callable=lambda: "custom"):
        print("new_callable:", target.func)

    d = {"x": 1, "y": 2}
    with patch.dict(d, {"y": 20, "z": 30}) as same:
        print("patch.dict:", sorted(d.items()), same is d)
    print("patch.dict restored:", sorted(d.items()))
    with patch.dict(d, {"only": 9}, clear=True):
        print("patch.dict clear:", sorted(d.items()))
    print("patch.dict clear restored:", sorted(d.items()))
    with patch.dict(d, [("pair", 1)], extra=2):
        print("patch.dict pairs+kw:", sorted(d.items()))
    with patch.dict("_mock_native_target.CONFIG", a=100, c=300):
        print("patch.dict str:", sorted(target.CONFIG.items()))
    print("patch.dict str restored:", sorted(target.CONFIG.items()))
    try:
        with patch.dict(d, {"x": 999}):
            raise RuntimeError("abort")
    except RuntimeError:
        pass
    print("patch.dict exc restored:", sorted(d.items()))

    @patch.dict(d, {"deco": True})
    def dict_deco():
        return sorted(d)

    print("patch.dict deco:", dict_deco(), sorted(d))

    @patch.dict(d, {"adeco": True})
    async def dict_async():
        return sorted(d)

    print("patch.dict async:", asyncio.run(dict_async()), sorted(d))

    @patch.dict(d, {"cls": 1})
    class DictSuite:
        def test_x(self):
            return sorted(d)

    print("patch.dict class:", DictSuite().test_x(), sorted(d))
    pd = patch.dict(d, {"started": 1})
    pd.start()
    print("patch.dict start:", sorted(d))
    pd.stop()
    print("patch.dict stop:", sorted(d), pd.stop())

    with patch.multiple("_mock_native_target", VALUE=111, OTHER=DEFAULT) as mult:
        mult["OTHER"].return_value = 222
        print("patch.multiple:", target.VALUE, target.OTHER(), sorted(mult))
    print("patch.multiple restored:", target.VALUE, target.OTHER)

    @patch.multiple("_mock_native_target", VALUE=DEFAULT, OTHER=DEFAULT)
    def mult_deco(VALUE, OTHER):
        VALUE.return_value = "V"
        OTHER.return_value = "O"
        return (target.VALUE(), target.OTHER())

    print("patch.multiple deco:", mult_deco(), target.VALUE, target.OTHER)
    expect("patch.multiple empty", ValueError, lambda: patch.multiple(target))

    p1 = patch("_mock_native_target.VALUE", 1001)
    p2 = patch.object(target, "OTHER", 2002)
    print("manual start:", p1.start(), p2.start(), target.VALUE, target.OTHER)
    p1.stop()
    print("after p1.stop:", target.VALUE, target.OTHER, p1.stop())
    patch.stopall()
    print("after stopall:", target.VALUE, target.OTHER)
    nested_p = [patch("_mock_native_target.VALUE", i) for i in range(3)]
    for p in nested_p:
        p.start()
    print("nested start:", target.VALUE)
    patch.stopall()
    print("nested stopall:", target.VALUE, len(mock_mod._patch._active_patches))

    gp = patch("_mock_native_target.VALUE", 5)
    print("get_original:", gp.get_original(), gp.copy().attribute)
    expect("spec mock in patch", InvalidSpecError,
           lambda: patch("_mock_native_target.VALUE", spec=Mock()))
finally:
    sys.modules.pop("_mock_native_target", None)

with patch("builtins.abs", return_value=42):
    print("patched builtin:", abs(-1))
print("builtin restored:", abs(-1))

# ---------------------------------------------------------------------------
# 12. create_autospec
# ---------------------------------------------------------------------------
def sample(a, b=2, *, c=3):
    "sample doc"
    return (a, b, c)


async def sample_async(x, y=1):
    return x + y


auto = create_autospec(sample, return_value="auto")
print("autospec fn:", auto(1, c=9), auto.__name__, auto.__doc__, str(inspect.signature(auto)))
auto.assert_called_once_with(1, c=9)
print("autospec fn attrs:", auto.called, auto.call_count, auto.call_args, auto.mock_calls,
      type(auto.mock).__name__)
expect("autospec missing arg", TypeError, auto)
expect("autospec extra kw", TypeError, lambda: auto(1, d=2))
expect("autospec assert mismatch", AssertionError, lambda: auto.assert_called_with(2))
auto.reset_mock()
print("autospec reset:", auto.call_count, auto.called)
auto.side_effect = lambda a, b=2, c=3: a * 100
print("autospec side_effect:", auto(2))

auto_async = create_autospec(sample_async, return_value="auto-async")
print("autospec async:", mock_mod.iscoroutinefunction(auto_async),
      asyncio.run(auto_async(5)))
auto_async.assert_awaited_once_with(5)
expect("autospec async bad", TypeError, lambda: asyncio.run(auto_async(1, 2, 3)))

auto_cls = create_autospec(Service)
inst = auto_cls()
inst.fetch("x", timeout=10)
inst.fetch.assert_called_once_with("x", timeout=10)
expect("autospec method bad", TypeError, inst.fetch)
expect("autospec missing attr", AttributeError, lambda: inst.missing)
print("autospec class kinds:", type(auto_cls).__name__, type(inst).__name__,
      type(inst.afetch).__name__, isinstance(inst, Service))
auto_cls.build(1)
auto_cls.helper(2)
expect("autospec classmethod bad", TypeError, lambda: auto_cls.build())
print("autospec mock_calls:", auto_cls.mock_calls)
auto_inst = create_autospec(Service, instance=True)
expect("autospec instance not callable", TypeError, auto_inst)
print("autospec instance:", isinstance(auto_inst, Service), type(auto_inst).__name__)
auto_set = create_autospec(Service, spec_set=True)
expect("autospec spec_set", AttributeError, lambda: setattr(auto_set, "nope", 1))
expect("autospec of mock", InvalidSpecError, lambda: create_autospec(Mock()))
expect("autospec async instance", RuntimeError,
       lambda: create_autospec(sample_async, instance=True))
expect("autospec typo", RuntimeError, lambda: create_autospec(sample, set_spec=True))
auto_list = create_autospec([1, 2])
print("autospec list:", isinstance(auto_list, list), auto_list.append(3) is not None)
none_spec = create_autospec(None)
print("autospec None:", type(none_spec).__name__)
wrapped_auto = create_autospec(Calc, wraps=Calc())
print("autospec wraps:", scrub(wrapped_auto().mul(2)))

# ---------------------------------------------------------------------------
# 13. helpers
# ---------------------------------------------------------------------------
print("helpers:", mock_mod._is_instance_mock(Mock()), mock_mod._is_instance_mock(1),
      mock_mod._is_exception(ValueError), mock_mod._is_exception(ValueError()),
      mock_mod._is_exception(1), mock_mod._is_list([1]), mock_mod._is_list((1,)),
      mock_mod._is_list("s"), mock_mod._is_magic("__len__"), mock_mod._is_magic("len"))
print("callable helper:", mock_mod._callable(len), mock_mod._callable(1),
      mock_mod._callable(Service), mock_mod._instance_callable(Service),
      mock_mod._instance_callable(Mock))
print("must_skip:", mock_mod._must_skip(Service, "fetch", True),
      mock_mod._must_skip(Service, "build", True), mock_mod._must_skip(Service(), "fetch", False))
print("try_iter:", type(mock_mod._try_iter([1])).__name__, mock_mod._try_iter(None),
      mock_mod._try_iter(ValueError) is ValueError)
gm = mock_mod._get_method("__len__", lambda self: 5)
print("_get_method:", gm.__name__, gm(None))
print("ALL unittest.mock native parity tests PASSED")
