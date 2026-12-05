import os
import pickletools
import sys
import tarfile
import tempfile
import threading
import time
import urllib.robotparser
import xml.dom.minidom as minidom
import xml.etree.ElementTree as ET
import zipfile


def assert_raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type as exc:
        return exc
    raise AssertionError(f"expected {exc_type.__name__} from {fn}")


def check_structseq(cls, inst, fields):
    assert not hasattr(inst, "__dict__")
    assert not hasattr(cls, "__slots__")
    for field in fields:
        assert hasattr(cls, field), f"missing {cls}.{field}"
        desc = getattr(cls, field)
        assert type(desc).__name__ == "member_descriptor", (cls, field, type(desc))
        assert desc.__name__ == field
        assert desc.__qualname__ == f"{cls.__qualname__}.{field}"
        assert desc.__objclass__ is cls
        assert desc.__get__(None, cls) is desc
        assert desc.__get__(inst) == getattr(inst, field)
        assert_raises(TypeError, desc.__get__, 42)
        assert_raises(TypeError, desc.__get__, None)
        assert_raises(TypeError, desc.__get__, None, None)
        assert_raises(TypeError, desc.__set__, 42, 0)
        assert_raises(TypeError, desc.__delete__, 42)
        assert_raises(AttributeError, desc.__set__, inst, 0)
        assert_raises(AttributeError, desc.__delete__, inst)
        assert_raises(AttributeError, setattr, inst, field, 0)
        assert_raises(AttributeError, delattr, inst, field)
    assert_raises(AttributeError, setattr, inst, "__nonexistent_field__", 1)


# 1. time.struct_time
st = time.gmtime(0)
check_structseq(
    time.struct_time,
    st,
    [
        "tm_year",
        "tm_mon",
        "tm_mday",
        "tm_hour",
        "tm_min",
        "tm_sec",
        "tm_wday",
        "tm_yday",
        "tm_isdst",
        "tm_zone",
        "tm_gmtoff",
    ],
)
assert repr(time.struct_time.tm_year) == "<member 'tm_year' of 'time.struct_time' objects>"
print("struct_time ok")

# 2. os.terminal_size & os.times_result
ts = os.terminal_size((80, 24))
check_structseq(os.terminal_size, ts, ["columns", "lines"])
assert repr(os.terminal_size.columns) == "<member 'columns' of 'os.terminal_size' objects>"
assert os.terminal_size.columns.__get__(ts) == 80
assert os.terminal_size.lines.__get__(ts) == 24

tr = os.times()
check_structseq(
    os.times_result,
    tr,
    ["user", "system", "children_user", "children_system", "elapsed"],
)
assert repr(os.times_result.user).startswith("<member 'user' of '")
assert repr(os.times_result.user).endswith(".times_result' objects>")
print("os terminal_size & times_result ok")

# 3. os.stat_result & st_birthtime parity
with tempfile.TemporaryDirectory() as tmpdir:
    probe_path = os.path.join(tmpdir, "probe.txt")
    with open(probe_path, "w", encoding="utf-8") as f:
        f.write("hello")
    sr = os.stat(probe_path)

common_stat_fields = [
    "st_mode",
    "st_ino",
    "st_dev",
    "st_nlink",
    "st_uid",
    "st_gid",
    "st_size",
    "st_atime",
    "st_mtime",
    "st_ctime",
    "st_atime_ns",
    "st_mtime_ns",
    "st_ctime_ns",
]
if sys.platform == "win32":
    stat_fields = common_stat_fields + [
        "st_birthtime",
        "st_birthtime_ns",
        "st_file_attributes",
        "st_reparse_tag",
    ]
    assert os.stat_result.n_fields == 20
    assert isinstance(sr.st_birthtime, float) and sr.st_birthtime > 0
    assert isinstance(sr.st_birthtime_ns, int) and sr.st_birthtime_ns > 0
    assert isinstance(sr.st_file_attributes, int)
    assert isinstance(sr.st_reparse_tag, int)
    assert not hasattr(os.stat_result, "st_blksize")
elif sys.platform == "darwin":
    stat_fields = common_stat_fields + [
        "st_blksize",
        "st_blocks",
        "st_rdev",
        "st_flags",
        "st_gen",
        "st_birthtime",
    ]
    assert os.stat_result.n_fields == 22
    assert isinstance(sr.st_birthtime, float) and sr.st_birthtime > 0
else:
    stat_fields = common_stat_fields + ["st_blksize", "st_blocks", "st_rdev"]
    assert os.stat_result.n_fields == 19
    assert not hasattr(os.stat_result, "st_birthtime")
    assert not hasattr(sr, "st_birthtime")

check_structseq(os.stat_result, sr, stat_fields)
assert repr(os.stat_result.st_mode) == "<member 'st_mode' of 'os.stat_result' objects>"
assert os.stat_result.st_size.__get__(sr) == 5
assert_raises(TypeError, os.stat_result.st_mode.__get__, ts)
print("os.stat_result ok")

# 4. sys structseq types
check_structseq(
    type(sys.version_info),
    sys.version_info,
    ["major", "minor", "micro", "releaselevel", "serial"],
)
check_structseq(
    type(sys.flags),
    sys.flags,
    ["debug", "inspect", "interactive", "optimize", "utf8_mode", "safe_path", "int_max_str_digits"],
)
check_structseq(
    type(sys.float_info),
    sys.float_info,
    ["max", "max_exp", "max_10_exp", "min", "min_exp", "min_10_exp", "dig", "mant_dig", "epsilon", "radix", "rounds"],
)
check_structseq(
    type(sys.int_info),
    sys.int_info,
    ["bits_per_digit", "sizeof_digit", "default_max_str_digits", "str_digits_check_threshold"],
)
check_structseq(
    type(sys.hash_info),
    sys.hash_info,
    ["width", "modulus", "inf", "nan", "imag", "algorithm", "hash_bits", "seed_bits", "cutoff"],
)
check_structseq(type(sys.thread_info), sys.thread_info, ["name", "lock", "version"])
print("sys structseqs ok")

# 5. threading.ExceptHookArgs
eha = threading.ExceptHookArgs((ValueError, ValueError("boom"), None, None))
check_structseq(
    threading.ExceptHookArgs,
    eha,
    ["exc_type", "exc_value", "exc_traceback", "thread"],
)
assert threading.ExceptHookArgs.exc_type.__get__(eha) is ValueError
print("threading.ExceptHookArgs ok")

# 6. zipfile.ZipInfo
zip_slots = (
    "orig_filename",
    "filename",
    "date_time",
    "compress_type",
    "_compresslevel",
    "comment",
    "extra",
    "create_system",
    "create_version",
    "extract_version",
    "reserved",
    "flag_bits",
    "volume",
    "internal_attr",
    "external_attr",
    "header_offset",
    "CRC",
    "compress_size",
    "file_size",
    "_raw_time",
    "_end_offset",
)
assert zipfile.ZipInfo.__slots__ == zip_slots
zi = zipfile.ZipInfo("hello.txt")
assert not hasattr(zi, "__dict__")
for slot in zip_slots:
    assert hasattr(zipfile.ZipInfo, slot)
    desc = getattr(zipfile.ZipInfo, slot)
    assert type(desc).__name__ == "member_descriptor"
    assert desc.__name__ == slot
    assert desc.__qualname__ == f"ZipInfo.{slot}"
    assert desc.__objclass__ is zipfile.ZipInfo
    assert desc.__get__(None, zipfile.ZipInfo) is desc
    assert_raises(TypeError, desc.__get__, 42)
for slot in (
    "orig_filename",
    "filename",
    "date_time",
    "compress_type",
    "_compresslevel",
    "comment",
    "extra",
    "create_system",
    "create_version",
    "extract_version",
    "reserved",
    "flag_bits",
    "volume",
    "internal_attr",
    "external_attr",
    "compress_size",
    "file_size",
    "_end_offset",
):
    assert getattr(zipfile.ZipInfo, slot).__get__(zi) == getattr(zi, slot)
zipfile.ZipInfo.filename.__set__(zi, "renamed.txt")
assert zi.filename == "renamed.txt"
zipfile.ZipInfo.comment.__delete__(zi)
assert_raises(AttributeError, zipfile.ZipInfo.comment.__get__, zi)
assert_raises(AttributeError, setattr, zi, "no_such_slot", 1)
print("zipfile.ZipInfo ok")

# 7. tarfile.TarInfo
tar_slots = (
    "name",
    "mode",
    "uid",
    "gid",
    "size",
    "mtime",
    "chksum",
    "type",
    "linkname",
    "uname",
    "gname",
    "devmajor",
    "devminor",
    "offset",
    "offset_data",
    "pax_headers",
    "sparse",
    "tarfile",
    "_sparse_structs",
    "_link_target",
)
assert isinstance(tarfile.TarInfo.__slots__, dict)
assert tuple(tarfile.TarInfo.__slots__.keys()) == tar_slots
ti = tarfile.TarInfo("archive.txt")
assert not hasattr(ti, "__dict__")
for slot in tar_slots:
    assert hasattr(tarfile.TarInfo, slot)
    desc = getattr(tarfile.TarInfo, slot)
    assert type(desc).__name__ == "member_descriptor"
    assert desc.__name__ == slot
    assert desc.__qualname__ == f"TarInfo.{slot}"
    assert desc.__objclass__ is tarfile.TarInfo
    assert desc.__get__(None, tarfile.TarInfo) is desc
    assert_raises(TypeError, desc.__get__, 42)
assert tarfile.TarInfo.name.__get__(ti) == "archive.txt"
assert tarfile.TarInfo.path.__get__(ti) == "archive.txt"
assert tarfile.TarInfo.linkpath.__get__(ti) == ""
assert_raises(AttributeError, tarfile.TarInfo.tarfile.__get__, ti)
tarfile.TarInfo.name.__set__(ti, "updated.txt")
assert ti.name == "updated.txt"
assert_raises(AttributeError, setattr, ti, "no_such_slot", 1)
print("tarfile.TarInfo ok")

# 8. xml.etree.ElementTree.Element
elem = ET.Element("item", {"k": "v"})
elem.text = "body"
elem.tail = "after"
assert not hasattr(elem, "__dict__")
for field in ("tag", "attrib", "text", "tail"):
    assert hasattr(ET.Element, field)
    desc = getattr(ET.Element, field)
    assert type(desc).__name__ == "getset_descriptor"
    assert repr(desc) == f"<attribute '{field}' of 'xml.etree.ElementTree.Element' objects>"
    assert desc.__name__ == field
    assert desc.__qualname__ == f"Element.{field}"
    assert desc.__objclass__ is ET.Element
    assert desc.__get__(None, ET.Element) is desc
    assert desc.__get__(elem) == getattr(elem, field)
    assert_raises(TypeError, desc.__get__, 42)
    assert_raises(TypeError, desc.__get__, None)
    assert_raises(AttributeError, desc.__delete__, elem)
ET.Element.tag.__set__(elem, "renamed")
assert elem.tag == "renamed"
ET.Element.attrib.__set__(elem, {"x": "1"})
assert elem.attrib == {"x": "1"}
assert_raises(TypeError, ET.Element.attrib.__set__, elem, [1, 2])
assert_raises(AttributeError, setattr, elem, "extra", 1)

uninit_elem = ET.Element.__new__(ET.Element)
assert uninit_elem.tag is None
assert uninit_elem.attrib == {}
assert uninit_elem.text is None
assert uninit_elem.tail is None


class SubElementCls(ET.Element):
    pass


sub_el = SubElementCls("sub")
sub_el.extra = 99
assert ET.Element.tag.__get__(sub_el) == "sub"
assert sub_el.extra == 99
assert hasattr(sub_el, "__dict__")
print("xml.etree.ElementTree.Element ok")

# 9. xml.dom.minidom node classes
doc = minidom.parseString('<root a="1">hi<?pi data?></root>')
el = doc.documentElement
attr_node = el.getAttributeNode("a")
txt = el.firstChild
pi = el.lastChild

minidom_checks = [
    (minidom.Document, doc, ("_elem_info", "doctype", "_id_search_stack", "childNodes", "_id_cache")),
    (minidom.Element, el, ("ownerDocument", "parentNode", "tagName", "nodeName", "prefix", "namespaceURI", "childNodes", "_attrs", "_attrsNS", "nextSibling", "previousSibling")),
    (minidom.Attr, attr_node, ("_name", "_value", "namespaceURI", "_prefix", "childNodes", "_localName", "ownerDocument", "ownerElement")),
    (minidom.CharacterData, txt, ("_data", "ownerDocument", "parentNode", "previousSibling", "nextSibling")),
    (minidom.ProcessingInstruction, pi, ("target", "data")),
]
for cls, inst, slots in minidom_checks:
    assert hasattr(inst, "__dict__")
    for slot in slots:
        assert hasattr(cls, slot), (cls, slot)
        desc = getattr(cls, slot)
        assert type(desc).__name__ == "member_descriptor", (cls, slot, type(desc))
        assert desc.__objclass__ is cls
        assert desc.__get__(inst) == getattr(inst, slot)
        assert_raises(TypeError, desc.__get__, 42)
assert hasattr(minidom.Element, "_localName") and type(minidom.Element._localName).__name__ == "member_descriptor"
assert minidom.Element.attributes.__get__(el) is not None
assert minidom.Document.documentElement.__get__(doc) is el
assert minidom.CharacterData.data.__get__(txt) == "hi"
assert minidom.CharacterData.length.__get__(txt) == 2
assert minidom.Node.firstChild.__get__(el) is txt
assert minidom.Node.lastChild.__get__(el) is pi
assert minidom.Text.wholeText.__get__(txt) == "hi"
assert hasattr(minidom.Text, "isWhitespaceInElementContent")
print("xml.dom.minidom ok")

# 10. pickletools descriptors
op = pickletools.opcodes[0]
assert not hasattr(op, "__dict__")
for slot in ("name", "code", "arg", "stack_before", "stack_after", "proto", "doc"):
    desc = getattr(pickletools.OpcodeInfo, slot)
    assert type(desc).__name__ == "member_descriptor"
    assert desc.__objclass__ is pickletools.OpcodeInfo
    assert desc.__get__(op) == getattr(op, slot)
    assert_raises(TypeError, desc.__get__, 42)

arg_desc = op.arg
assert not hasattr(arg_desc, "__dict__")
for slot in ("name", "n", "reader", "doc"):
    desc = getattr(pickletools.ArgumentDescriptor, slot)
    assert type(desc).__name__ == "member_descriptor"
    assert desc.__objclass__ is pickletools.ArgumentDescriptor
    assert desc.__get__(arg_desc) == getattr(arg_desc, slot)
    assert_raises(TypeError, desc.__get__, 42)

so = op.stack_after[0]
assert not hasattr(so, "__dict__")
for slot in ("name", "obtype", "doc"):
    desc = getattr(pickletools.StackObject, slot)
    assert type(desc).__name__ == "member_descriptor"
    assert desc.__objclass__ is pickletools.StackObject
    assert desc.__get__(so) == getattr(so, slot)
    assert_raises(TypeError, desc.__get__, 42)
print("pickletools ok")

# 11. urllib.robotparser.RequestRate
rr = urllib.robotparser.RequestRate(1, 10)
assert urllib.robotparser.RequestRate._fields == ("requests", "seconds")
assert urllib.robotparser.RequestRate.__slots__ == ()
assert hasattr(urllib.robotparser.RequestRate, "requests")
assert hasattr(urllib.robotparser.RequestRate, "seconds")
assert urllib.robotparser.RequestRate.requests.__get__(rr) == 1
assert urllib.robotparser.RequestRate.seconds.__get__(rr) == 10
assert_raises(TypeError, urllib.robotparser.RequestRate.requests.__get__, 42)
assert rr._asdict() == {"requests": 1, "seconds": 10}
print("urllib.robotparser.RequestRate ok")
