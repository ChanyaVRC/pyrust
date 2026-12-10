"""Differential CPython 3.12.3 parity tests for ChanyaVRC/pyrust#4054 (N15a):
remaining stdlib public API, class attribute, and dunder parity gaps.
"""

import asyncio
import asyncio.base_subprocess
import asyncio.subprocess
import concurrent.futures._base
import concurrent.futures.process
import ctypes
import _ctypes
import _frozen_importlib_external
import hashlib
import _hashlib
import _imp
import importlib.abc
import importlib.machinery
import importlib.metadata
import importlib.resources.abc
import importlib.resources.readers
import importlib.resources.simple
import io
import _json
import json.encoder
import logging
import logging.handlers
import marshal
import mmap
import multiprocessing.context
import multiprocessing.heap
import multiprocessing.managers
import os
import re
import socket
import _ssl
import ssl
import stat
import sys
import tarfile
import _tokenize
import wave
import wsgiref.headers
import xml.dom.expatbuilder
import xml.dom.minidom
import xml.dom.pulldom
import xml.dom.xmlbuilder
import xml.etree.ElementTree as ET


# ── 1. _ssl / ssl ────────────────────────────────────────────────────────────
assert hasattr(_ssl, "Certificate")
assert hasattr(_ssl.Certificate, "public_bytes")
assert hasattr(_ssl.Certificate, "get_info")
try:
    _ssl.Certificate()
    assert False, "expected TypeError"
except TypeError:
    pass
try:
    class _SubCert(_ssl.Certificate):
        pass
    assert False, "expected TypeError"
except TypeError:
    pass

assert _ssl.HOSTFLAG_ALWAYS_CHECK_SUBJECT == 1
assert _ssl.HOSTFLAG_NO_WILDCARDS == 2
assert _ssl.HOSTFLAG_NO_PARTIAL_WILDCARDS == 4
assert _ssl.HOSTFLAG_MULTI_LABEL_WILDCARDS == 8
assert _ssl.HOSTFLAG_SINGLE_LABEL_SUBDOMAINS == 16
assert _ssl.HOSTFLAG_NEVER_CHECK_SUBJECT == 32

assert ssl.SOCK_STREAM == socket.SOCK_STREAM
assert ssl.SOL_SOCKET == socket.SOL_SOCKET
assert ssl.SO_TYPE == socket.SO_TYPE
assert "OP_ENABLE_MIDDLEBOX_COMPAT" in dir(ssl.Options)
assert ssl.Options.OP_ENABLE_MIDDLEBOX_COMPAT == 0x100000
assert ssl.Options.OP_ENABLE_MIDDLEBOX_COMPAT.name == "OP_ENABLE_MIDDLEBOX_COMPAT"
print("ssl_ok:", ssl.Options.OP_ENABLE_MIDDLEBOX_COMPAT.name, _ssl.HOSTFLAG_NEVER_CHECK_SUBJECT)


# ── 2. _hashlib.scrypt ───────────────────────────────────────────────────────
dk1 = _hashlib.scrypt(b"password", salt=b"salt", n=16384, r=8, p=1, dklen=16)
dk2 = hashlib.scrypt(b"password", salt=b"salt", n=16384, r=8, p=1, dklen=16)
assert dk1 == dk2
assert dk1.hex() == "745731af4484f323968969eda289aeee"
print("hashlib_scrypt_ok:", dk1.hex())


# ── 3. _json.make_encoder & json.encoder regex constants ─────────────────────
assert json.encoder.c_make_encoder is _json.make_encoder
enc = _json.make_encoder(
    {}, None, json.encoder.encode_basestring_ascii, None,
    ": ", ", ", False, False, True,
)
assert enc({"a": [1, True, None, "hi"]}, 0) == ('{"a": [1, true, null, "hi"]}',)
assert enc.key_separator == ": "
assert enc.item_separator == ", "
assert enc.sort_keys is False
assert enc.skipkeys is False
assert not hasattr(enc, "allow_nan")

enc_strict = _json.make_encoder(
    None, lambda x: f"<{x}>", json.encoder.encode_basestring, None,
    ":", ",", True, True, False,
)
assert enc_strict({"b": 1, "a": "caf\u00e9"}, 0) == ('{"a":"caf\u00e9","b":1}',)
try:
    enc_strict(float("nan"), 0)
    assert False, "expected ValueError"
except ValueError:
    pass

assert isinstance(json.encoder.ESCAPE, re.Pattern)
assert isinstance(json.encoder.ESCAPE_ASCII, re.Pattern)
assert isinstance(json.encoder.HAS_UTF8, re.Pattern)
assert json.encoder.ESCAPE.search('a"b') is not None
assert json.encoder.ESCAPE.search("abc") is None
assert json.encoder.ESCAPE_ASCII.search("\u00e9") is not None
assert json.encoder.HAS_UTF8.search(b"\x80") is not None
assert json.encoder.HAS_UTF8.search(b"ascii") is None
print("json_encoder_ok:", enc({"k": 2}, 0))


# ── 4. _tokenize.TokenizerIter ───────────────────────────────────────────────
it_extra = _tokenize.TokenizerIter(io.StringIO("x = 1 # c\n").readline, extra_tokens=True)
assert iter(it_extra) is it_extra
toks_extra = list(it_extra)
assert toks_extra[0][:2] == (1, "x")
assert toks_extra[1][:2] == (55, "=")
assert toks_extra[2][:2] == (2, "1")
assert toks_extra[3][:2] == (64, "# c")
assert toks_extra[-1][0] == 0

it_plain = _tokenize.TokenizerIter(io.StringIO("x = 1 + 2\n").readline, extra_tokens=False)
toks_plain = list(it_plain)
assert toks_plain[0][:2] == (1, "x")
assert toks_plain[1][:2] == (22, "=")
assert toks_plain[3][:2] == (14, "+")
assert toks_plain[-1][0] == 0

it_bytes = _tokenize.TokenizerIter(io.BytesIO(b"y = 3\n").readline, extra_tokens=True, encoding="utf-8")
toks_bytes = list(it_bytes)
assert toks_bytes[0][:2] == (1, "y")
print("tokenize_ok:", len(toks_extra), len(toks_plain), len(toks_bytes))


# ── 5. _imp.find_frozen / get_frozen_object / init_frozen ────────────────────
assert _imp.find_frozen("__nonexistent_frozen_4054__") is None
assert _imp.find_frozen("__nonexistent_frozen_4054__", withdata=True) is None
assert _imp.init_frozen("__nonexistent_frozen_4054__") is None
try:
    _imp.get_frozen_object("__nonexistent_frozen_4054__")
    assert False, "expected ImportError"
except ImportError as exc:
    assert exc.name == "__nonexistent_frozen_4054__"
co = compile("v = 42", "<frozen_4054>", "exec")
co2 = _imp.get_frozen_object("__any_4054__", marshal.dumps(co))
assert co2.co_filename == "<frozen_4054>"
print("imp_frozen_ok:", co2.co_filename)


# ── 6. _frozen_importlib_external / logging.handlers / wsgiref / loggers ─────
assert _frozen_importlib_external.path_sep == os.sep
if sys.platform == "win32":
    assert _frozen_importlib_external.path_separators == "\\/"
else:
    assert _frozen_importlib_external.path_separators == "/"

assert logging.handlers.ST_DEV == stat.ST_DEV
assert logging.handlers.ST_INO == stat.ST_INO
assert logging.handlers.ST_MTIME == stat.ST_MTIME

assert isinstance(wsgiref.headers.tspecials, re.Pattern)
assert wsgiref.headers.tspecials.search("a=b") is not None
assert wsgiref.headers.tspecials.search("token") is None

assert isinstance(asyncio.base_subprocess.logger, logging.Logger)
assert asyncio.base_subprocess.logger.name == "asyncio"

assert isinstance(concurrent.futures._base.LOGGER, logging.Logger)
assert concurrent.futures._base.LOGGER.name == "concurrent.futures"
assert concurrent.futures.process.EXTRA_QUEUED_CALLS == 1
print("misc_module_apis_ok:", logging.handlers.ST_DEV, concurrent.futures.process.EXTRA_QUEUED_CALLS)


# ── 7. xml.dom.minidom Node context manager & class attrs ────────────────────
minidom_node_classes = [
    xml.dom.minidom.Node,
    xml.dom.minidom.Attr,
    xml.dom.minidom.CDATASection,
    xml.dom.minidom.CharacterData,
    xml.dom.minidom.Comment,
    xml.dom.minidom.Document,
    xml.dom.minidom.DocumentFragment,
    xml.dom.minidom.DocumentType,
    xml.dom.minidom.Element,
    xml.dom.minidom.Entity,
    xml.dom.minidom.Notation,
    xml.dom.minidom.ProcessingInstruction,
    xml.dom.minidom.Text,
]
for cls in minidom_node_classes:
    assert hasattr(cls, "__enter__"), f"{cls.__name__} missing __enter__"
    assert hasattr(cls, "__exit__"), f"{cls.__name__} missing __exit__"

doc = xml.dom.minidom.parseString("<root><child>hi</child></root>")
with doc.documentElement as root_el:
    assert root_el.tagName == "root"
    assert len(root_el.childNodes) == 1
assert root_el.parentNode is None

assert isinstance(xml.dom.minidom.Document.implementation, xml.dom.minidom.DOMImplementation)
assert isinstance(xml.dom.minidom.Element.schemaType, xml.dom.minidom.TypeInfo)
assert hasattr(xml.dom.minidom.TypeInfo, "name")
assert hasattr(xml.dom.minidom.TypeInfo, "namespace")
assert hasattr(xml.dom.minidom.DocumentType, "name")
assert hasattr(xml.dom.minidom.ReadOnlySequentialNamedNodeMap, "__getitem__")
assert hasattr(xml.dom.minidom.ReadOnlySequentialNamedNodeMap, "setNamedItemNS")
assert hasattr(xml.dom.minidom.ReadOnlySequentialNamedNodeMap, "removeNamedItemNS")

doc2 = xml.dom.minidom.Document()
el2 = doc2.createElement("p")
t1 = doc2.createTextNode("a")
t2 = doc2.createTextNode("b")
t3 = doc2.createCDATASection("c")
el2.appendChild(t1)
el2.appendChild(t2)
el2.appendChild(t3)
res_t = t2.replaceWholeText("XYZ")
assert res_t is t2
assert t2.data == "XYZ"
assert len(el2.childNodes) == 1
assert t2.replaceWholeText("") is None
assert len(el2.childNodes) == 0
print("minidom_ok:", len(minidom_node_classes))


# ── 8. xml.dom.pulldom / expatbuilder / xmlbuilder ───────────────────────────
assert hasattr(xml.dom.pulldom.PullDOM, "buildDocument")
assert hasattr(xml.dom.pulldom.PullDOM, "document")
assert hasattr(xml.dom.pulldom.SAX2DOM, "buildDocument")
assert hasattr(xml.dom.pulldom.SAX2DOM, "document")

assert hasattr(xml.dom.expatbuilder.ElementInfo, "tagName")
assert hasattr(xml.dom.expatbuilder.FilterVisibilityController, "filter")
assert hasattr(xml.dom.expatbuilder.InternalSubsetExtractor, "subset")
assert hasattr(xml.dom.expatbuilder.InternalSubsetExtractor, "getSubset")
assert hasattr(xml.dom.expatbuilder.Namespaces, "end_element_handler")
assert hasattr(xml.dom.expatbuilder.Rejecter, "start_element_handler")
assert hasattr(xml.dom.expatbuilder.Rejecter, "end_element_handler")
assert hasattr(xml.dom.expatbuilder.Skipper, "start_element_handler")
assert hasattr(xml.dom.expatbuilder.Skipper, "end_element_handler")

for attr in ("entityResolver", "errorHandler", "filter"):
    assert hasattr(xml.dom.xmlbuilder.DOMBuilder, attr)
for attr in ("baseURI", "byteStream", "characterStream", "encoding", "publicId", "stringData", "systemId"):
    assert hasattr(xml.dom.xmlbuilder.DOMInputSource, attr)
print("xml_dom_helpers_ok")


# ── 9. xml.etree.ElementTree.XMLParser ───────────────────────────────────────
for attr in ("entity", "target", "version"):
    assert hasattr(ET.XMLParser, attr)
xp = ET.XMLParser()
assert isinstance(xp.entity, dict)
assert isinstance(xp.target, ET.TreeBuilder)
assert isinstance(xp.version, str) and len(xp.version) > 0
print("et_xmlparser_ok:", type(xp.target).__name__)


# ── 10. tarfile.ExFileObject ─────────────────────────────────────────────────
for attr in ("mode", "name", "raw"):
    assert hasattr(tarfile.ExFileObject, attr)
tbuf = io.BytesIO()
with tarfile.open(fileobj=tbuf, mode="w") as tf:
    ti = tarfile.TarInfo("sample.txt")
    payload = b"hello tar"
    ti.size = len(payload)
    tf.addfile(ti, io.BytesIO(payload))
tbuf.seek(0)
with tarfile.open(fileobj=tbuf, mode="r") as tf:
    ex = tf.extractfile("sample.txt")
    assert ex.name == "sample.txt"
    assert ex.raw.name == "sample.txt"
    assert not hasattr(ex, "mode")
    assert ex.read() == b"hello tar"
print("tarfile_exfile_ok:", ex.name)


# ── 11. wave.Wave_read.initfp / Wave_write.initfp ────────────────────────────
assert hasattr(wave.Wave_read, "initfp")
assert hasattr(wave.Wave_write, "initfp")
wbuf = io.BytesIO()
ww = wave.Wave_write.__new__(wave.Wave_write)
ww._i_opened_the_file = None
ww.initfp(wbuf)
ww.setnchannels(1)
ww.setsampwidth(2)
ww.setframerate(8000)
ww.writeframes(b"\x01\x02\x03\x04")
ww.close()
wbuf.seek(0)
wr = wave.Wave_read.__new__(wave.Wave_read)
wr._i_opened_the_file = None
wr.initfp(wbuf)
assert wr.getnchannels() == 1
assert wr.getsampwidth() == 2
assert wr.getframerate() == 8000
assert wr.readframes(2) == b"\x01\x02\x03\x04"
wr.close()
print("wave_initfp_ok")


# ── 12. importlib.* ──────────────────────────────────────────────────────────
assert hasattr(importlib.abc.FileLoader, "get_resource_reader")
sfl = importlib.machinery.SourceFileLoader("demo_mod", "demo_mod.py")
rr = importlib.abc.FileLoader.get_resource_reader(sfl, "demo_mod")
assert rr is not None

import warnings

ep = importlib.metadata.EntryPoint("ep_name", "pkg.mod:obj", "console_scripts")
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    assert ep[0] == "ep_name"
    assert ep[1] == "pkg.mod:obj"
    assert ep[2] == "console_scripts"
    ep_slice = ep[:2]
    assert ep_slice == ("ep_name", "pkg.mod:obj")
assert any(issubclass(w.category, DeprecationWarning) for w in caught)

for cls in (
    importlib.resources.abc.Traversable,
    importlib.resources.readers.MultiplexedPath,
    importlib.resources.simple.ResourceContainer,
    importlib.resources.simple.ResourceHandle,
    importlib.metadata.PackageMetadata,
):
    assert hasattr(cls, "__class_getitem__"), f"{cls.__name__} missing __class_getitem__"
    try:
        cls[int]
        assert False, f"expected TypeError for {cls.__name__}[int]"
    except TypeError:
        pass
print("importlib_ok:", ep_slice)


# ── 13. multiprocessing.* ────────────────────────────────────────────────────
assert hasattr(multiprocessing.heap.Heap, "malloc")
assert hasattr(multiprocessing.heap.Heap, "free")
h = multiprocessing.heap.Heap()
blk = h.malloc(32)
assert isinstance(blk, tuple) and len(blk) == 3
assert blk[2] - blk[1] >= 32
h.free(blk)
try:
    h.malloc(-1)
    assert False, "expected ValueError"
except ValueError:
    pass

for ctx_cls in (
    multiprocessing.context.BaseContext,
    multiprocessing.context.DefaultContext,
    multiprocessing.context.SpawnContext,
):
    assert hasattr(ctx_cls, "reducer")

assert hasattr(multiprocessing.managers.State, "value")
st = multiprocessing.managers.State()
st.value = multiprocessing.managers.State.INITIAL
assert st.value == 0

proxy_classes = [
    multiprocessing.managers.AcquirerProxy,
    multiprocessing.managers.ArrayProxy,
    multiprocessing.managers.BarrierProxy,
    multiprocessing.managers.BaseListProxy,
    multiprocessing.managers.BasePoolProxy,
    multiprocessing.managers.BaseProxy,
    multiprocessing.managers.ConditionProxy,
    multiprocessing.managers.DictProxy,
    multiprocessing.managers.EventProxy,
    multiprocessing.managers.IteratorProxy,
    multiprocessing.managers.ListProxy,
    multiprocessing.managers.NamespaceProxy,
    multiprocessing.managers.PoolProxy,
    multiprocessing.managers.ValueProxy,
]
for pcls in proxy_classes:
    assert hasattr(pcls, "__deepcopy__"), f"{pcls.__name__} missing __deepcopy__"
print("multiprocessing_ok:", len(proxy_classes))


# ── 14. asyncio.subprocess.SubprocessStreamProtocol ──────────────────────────
assert hasattr(asyncio.subprocess.SubprocessStreamProtocol, "data_received")
assert hasattr(asyncio.subprocess.SubprocessStreamProtocol, "eof_received")
print("asyncio_subproc_proto_ok")


# ── 15. mmap.mmap.__delitem__ / __release_buffer__ ───────────────────────────
assert hasattr(mmap.mmap, "__delitem__")
assert hasattr(mmap.mmap, "__release_buffer__")
mm = mmap.mmap(-1, 16)
try:
    del mm[0]
    assert False, "expected TypeError"
except TypeError:
    pass
try:
    del mm[0:4]
    assert False, "expected TypeError"
except TypeError:
    pass
mv = memoryview(mm)
assert mm.__release_buffer__(mv) is None
try:
    mm.__release_buffer__(123)
    assert False, "expected TypeError"
except TypeError:
    pass
mm.close()
print("mmap_ok")


# ── 16. _ctypes.Array.__delitem__ & _Pointer.__delitem__ ─────────────────────
assert hasattr(_ctypes.Array, "__delitem__")
assert hasattr(_ctypes._Pointer, "__delitem__")
arr = (ctypes.c_int * 3)(10, 20, 30)
try:
    del arr[0]
    assert False, "expected TypeError"
except TypeError:
    pass
ptr = ctypes.pointer(ctypes.c_int(99))
try:
    del ptr[0]
    assert False, "expected TypeError"
except TypeError:
    pass
print("ctypes_delitem_ok")


# ── 17. Windows-only checks ──────────────────────────────────────────────────
if sys.platform == "win32":
    import ctypes.wintypes
    import winreg

    for pname in ("PBOOL", "PDWORD", "PHANDLE", "PINT", "PLONG", "PWORD", "LPBYTE", "LPDWORD"):
        assert hasattr(getattr(ctypes.wintypes, pname), "__delitem__")

    assert ctypes.DllCanUnloadNow() == 0
    assert ctypes.DllGetClassObject(0, 0, 0) == -2147221231

    assert hasattr(winreg.HKEYType, "__float__")
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software") as rk:
        try:
            float(rk)
            assert False, "expected TypeError"
        except TypeError:
            pass

    assert hasattr(sys, "_enablelegacywindowsfsencoding")
    assert sys._enablelegacywindowsfsencoding() is None
    assert sys.getfilesystemencoding() == "mbcs"
    assert sys.getfilesystemencodeerrors() == "replace"
    print("windows_only_ok")
else:
    assert not hasattr(sys, "_enablelegacywindowsfsencoding")
    assert not hasattr(ctypes, "DllCanUnloadNow")
    assert not hasattr(ctypes, "DllGetClassObject")
    print("posix_only_ok")

print("ALL_4054_PARITY_OK")
