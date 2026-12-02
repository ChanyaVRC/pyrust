"""Comprehensive CPython 3.12.3 parity suite for native xml.etree.ElementTree (#3669)."""

import contextlib
import copy
import io
import os
import pathlib
import pickle
import tempfile
import warnings

import xml.etree.ElementPath as EP
import xml.etree.ElementTree as ET


def check_err(label, fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
    except Exception as exc:  # noqa: BLE001
        print(label, "ERR:", type(exc).__name__)
        return
    print(label, "UNEXPECTED:", res)


# ── 1. Module metadata, __all__, identities, docstrings ──────────────────────
print("all_sorted:", sorted(ET.__all__))
print("all_exact:", ET.__all__)
print("all_present:", all(hasattr(ET, n) for n in ET.__all__))
print("version:", ET.VERSION)
print("aliases:", ET.fromstring is ET.XML, ET.PI is ET.ProcessingInstruction, ET.ElementPath is EP)
print("doc_nonempty:", bool(ET.__doc__), bool(ET.ElementTree.__doc__), bool(ET.QName.__doc__), bool(ET.C14NWriterTarget.__doc__))
print("func_docs:", all(bool(getattr(ET, name).__doc__) for name in (
    "Comment", "ProcessingInstruction", "register_namespace",
)))
print("reg_ns_map:", hasattr(ET.register_namespace, "_namespace_map"), ET.register_namespace._namespace_map is ET._namespace_map)
print("parseerror_sub:", issubclass(ET.ParseError, SyntaxError))
print("comment_type:", type(ET.Comment).__name__, ET.Comment.__name__)
print("pi_type:", type(ET.ProcessingInstruction).__name__, ET.ProcessingInstruction.__name__)

# ── 2. Element construction, attributes, sequence ops, copy, pickle ──────────
root = ET.Element("root", {"k1": "v1", "k2": "v2"}, k3="v3")
print("el_init:", root.tag, root.attrib, root.text, root.tail, len(root))
print("el_keys_items:", type(root.keys()).__name__, root.keys(), type(root.items()).__name__, root.items())
print("el_get_set:", root.get("k1"), root.get("missing"), root.get("missing", "dflt"))
root.set("k4", "v4")
print("el_after_set:", root.get("k4"))
check_err("el_bad_attrib", ET.Element, "bad", 123)
check_err("subel_bad_parent", ET.SubElement, "not-el", "c")

kids = [ET.SubElement(root, f"c{i}", n=str(i)) for i in range(5)]
print("kids_len:", len(root), [c.tag for c in root])
print("kids_index:", root[0].tag, root[-1].tag, [c.tag for c in root[1:4]], [c.tag for c in root[::2]])

# Slice & int __setitem__ and __delitem__
root[2] = ET.Element("mid")
print("setitem_int:", [c.tag for c in root])
root[1:3] = [ET.Element("s1"), ET.Element("s2"), ET.Element("s3")]
print("setitem_slice:", [c.tag for c in root])
root[0:4:2] = [ET.Element("e0"), ET.Element("e2")]
print("setitem_ext_slice:", [c.tag for c in root])
check_err("setitem_ext_mismatch", lambda: root.__setitem__(slice(0, 4, 2), [ET.Element("only1")]))
check_err("setitem_bad_val", lambda: root.__setitem__(0, "bad"))

del root[1]
del root[0:2]
print("delitem:", [c.tag for c in root])
del root[::2]
print("delitem_ext:", [c.tag for c in root])

# insert, append, extend, remove, clear, makeelement
r2 = ET.Element("r2")
a, b, c = ET.Element("a"), ET.Element("b"), ET.Element("c")
r2.append(b)
r2.insert(0, a)
r2.insert(99, c)
r2.insert(-100, ET.Element("first"))
r2.extend([ET.Element("d"), ET.Element("e")])
r2.extend(r2)
print("ops_tags:", [x.tag for x in r2])
r2.remove(b)
print("after_remove:", [x.tag for x in r2])
check_err("remove_missing", r2.remove, ET.Element("nope"))

mk = r2.makeelement("mk", {"x": "1"})
print("makeelement:", type(mk) is ET.Element, mk.tag, mk.attrib)
mk.text = "hi"
mk.tail = "bye"
ET.SubElement(mk, "sub")
mk.clear()
print("clear:", mk.tag, mk.attrib, len(mk), mk.text, mk.tail)

# Shallow/deep copy & pickle (including Comment & PI)
orig = ET.Element("p", {"a": "1"})
orig.text = "t"
orig.tail = "tl"
ch = ET.SubElement(orig, "ch", {"b": "2"})
ch.text = "inner"
orig.append(ET.Comment("note"))
orig.append(ET.PI("proc", "arg=1"))
sh = copy.copy(orig)
dp = copy.deepcopy(orig)
print("copy_ok:", sh is not orig, sh.attrib is orig.attrib, sh[0] is orig[0], dp[0] is not orig[0], dp.attrib is not orig.attrib)
pk = pickle.loads(pickle.dumps(orig))
print("pickle_ok:", ET.tostring(pk, encoding="unicode") == ET.tostring(orig, encoding="unicode"), ET.tostring(pk, encoding="unicode"))

# __bool__ warning
with warnings.catch_warnings(record=True) as wlist:
    warnings.simplefilter("always")
    b0 = bool(ET.Element("empty"))
    b1 = bool(orig)
    print("bool_warn:", b0, b1, len(wlist), all(issubclass(w.category, DeprecationWarning) for w in wlist))

# iselement, Comment, PI, QName
class DuckElem:
    tag = "duck"

print("iselement:", ET.iselement(orig), ET.iselement(DuckElem()), ET.iselement(42), ET.iselement(None))
cm0 = ET.Comment()
cm1 = ET.Comment("hello")
pi0 = ET.PI("target")
pi1 = ET.ProcessingInstruction("target", "val")
print("cm_pi:", cm0.text, cm1.text, pi0.text, pi1.text, ET.tostring(cm1, encoding="unicode"), ET.tostring(pi0, encoding="unicode"), ET.tostring(pi1, encoding="unicode"))

qn1 = ET.QName("urn:ex", "a")
qn2 = ET.QName("{urn:ex}a")
qn3 = ET.QName("urn:ex", "b")
print("qname:", str(qn1), repr(qn1), hash(qn1) == hash(qn2), qn1 == qn2, qn1 == "{urn:ex}a", qn1 < qn3, qn3 > qn1, qn1 <= qn2, qn3 >= qn1, qn1 == 99)
check_err("qname_lt_int", lambda: qn1 < 99)

# iter and itertext
t_doc = ET.fromstring("<r>t0<a>t1<b>t2</b>t3</a>t4<c/>t5</r>")
t_doc.tail = "OUT"
print("iter_all:", [e.tag for e in t_doc.iter()])
print("iter_star:", [e.tag for e in t_doc.iter("*")])
print("iter_b:", [e.tag for e in t_doc.iter("b")])
print("itertext:", list(t_doc.itertext()))

# ── 3. Parsing: entities, CDATA, comments/PIs, namespaces, custom entity ─────
xml_sample = (
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<!DOCTYPE root [<!ENTITY ent "EXPANDED">]>\n'
    '<root xmlns="urn:def" xmlns:p="urn:p" a="&amp;&lt;&gt;&quot;&apos;" b="&#65;&#x41;">'
    '&ent;<![CDATA[<raw>&amp;]]><!--c1--><?pi1 d1?><p:child p:k="v">txt</p:child>'
    '</root>'
)
parsed = ET.fromstring(xml_sample)
print("parsed_tag:", parsed.tag, parsed.attrib, repr(parsed.text))
print("parsed_child:", parsed[0].tag, parsed[0].attrib, parsed[0].text)

# TreeBuilder with insert_comments & insert_pis + custom factories
tb = ET.TreeBuilder(insert_comments=True, insert_pis=True)
p = ET.XMLParser(target=tb)
p.feed(xml_sample)
parsed_ci = p.close()
print("parsed_ci:", [e.tag if isinstance(e.tag, str) else e.tag.__name__ for e in parsed_ci])
print("parsed_ci_ser:", ET.tostring(parsed_ci, encoding="unicode"))

# Custom entity dict on XMLParser (with DOCTYPE for CPython Expat parity)
p_ent = ET.XMLParser()
p_ent.entity["greeting"] = "Hello!"
p_ent.feed('<!DOCTYPE r SYSTEM "x"><r>&greeting;</r>')
print("custom_entity:", p_ent.close().text)

# XML, fromstringlist, XMLID
print("xml_fn:", ET.XML("<x>1</x>").text)
print("fsl:", ET.tostring(ET.fromstringlist(["<r>", "<a/>", "<b>2</b>", "</r>"]), encoding="unicode"))
id_el, id_dict = ET.XMLID('<r id="r"><a id="a"><b id="b"/></a><c/></r>')
print("xmlid:", id_el.tag, sorted(id_dict.keys()), id_dict["a"].tag)

# parse from StringIO, BytesIO, and file path
print("parse_sio:", ET.parse(io.StringIO("<r><x>sio</x></r>")).findtext("x"))
print("parse_bio:", ET.parse(io.BytesIO(b"<r><x>bio</x></r>")).findtext("x"))
et_from_file = ET.ElementTree(file=io.StringIO("<r><x>init</x></r>"))
print("et_file_init:", et_from_file.getroot().tag, et_from_file.findtext("x"))

# Malformed XML -> ParseError with code & position
for label, bad in [
    ("empty", ""),
    ("mismatch", "<a>\n<b></a>"),
    ("unclosed", "<a><b>"),
    ("dup_attr", '<a k="1" k="2"/>'),
    ("unbound_ns", "<u:a/>"),
    ("bad_entity", "<a>&missing;</a>"),
    ("bad_charref", "<a>&#0;</a>"),
    ("bad_comment", "<a><!-- x -- y --></a>"),
    ("junk_after", "<a/>extra"),
    ("cdata_end", "<a>]]></a>"),
]:
    try:
        ET.fromstring(bad)
        print("FAIL:", label)
    except ET.ParseError as exc:
        print("parseerr:", label, isinstance(exc.code, int), isinstance(exc.position, tuple), len(exc.position) == 2, exc.position[0] >= 1)

# ── 4. Incremental parsing: XMLParser, XMLPullParser, iterparse ──────────────
trace = []

class RecordingTarget:
    def start(self, tag, attrib):
        trace.append(("start", tag, sorted(attrib.items())))

    def end(self, tag):
        trace.append(("end", tag))

    def data(self, text):
        trace.append(("data", text))

    def comment(self, text):
        trace.append(("comment", text))

    def pi(self, target, data):
        trace.append(("pi", target, data))

    def close(self):
        return "RESULT"

rec_p = ET.XMLParser(target=RecordingTarget())
rec_p.feed('<r a="1">hi')
rec_p.flush()
rec_p.feed('<!--cm--><?t v?><x/></r>')
print("rec_target:", rec_p.close(), trace)

# XMLPullParser all 6 event types + deferred ParseError + feed after close
pp = ET.XMLPullParser(("start", "end", "start-ns", "end-ns", "comment", "pi"))
pp.feed('<r xmlns="urn:d" xmlns:p="urn:p"><!--c--><?pi d?><p:x>')
ev_a = [(ev, el.tag if ET.iselement(el) and isinstance(el.tag, str) else (el.tag.__name__ if ET.iselement(el) else el)) for ev, el in pp.read_events()]
pp.feed('hi</p:x></r>')
pp.close()
ev_b = [(ev, el.tag if ET.iselement(el) and isinstance(el.tag, str) else (el.tag.__name__ if ET.iselement(el) else el)) for ev, el in pp.read_events()]
print("pull_a:", ev_a)
print("pull_b:", ev_b)
check_err("pull_feed_closed", pp.feed, "<a/>")
check_err("pull_flush_closed", pp.flush)

pp_err = ET.XMLPullParser(("start", "end"))
pp_err.feed("<r><a/></r>JUNK")
seen_before_err = []
try:
    for ev, el in pp_err.read_events():
        seen_before_err.append((ev, el.tag))
except ET.ParseError as exc:
    print("pull_deferred_err:", seen_before_err, isinstance(exc.position, tuple))

# iterparse with .root
it = ET.iterparse(io.StringIO("<r><a/><b/></r>"), events=("start", "end"))
print("iterparse_root_before:", it.root)
it_evs = [(ev, el.tag) for ev, el in it]
print("iterparse_evs:", it_evs, it.root.tag)
check_err("iterparse_bad_ev", ET.iterparse, io.StringIO("<r/>"), events=("nope",))

# ── 5. XPath queries via ElementPath ─────────────────────────────────────────
xroot = ET.fromstring(
    '<doc xmlns="urn:d" xmlns:a="urn:a">'
    '<item id="1"><name>One</name></item>'
    '<a:item id="2"><name>Two</name></a:item>'
    '<item id="3"><name>Three</name></item>'
    '</doc>'
)
ns = {"": "urn:d", "p": "urn:a"}
print("xp_find:", xroot.find("item", ns).get("id"))
print("xp_findall:", [e.get("id") for e in xroot.findall("item", ns)])
print("xp_findtext:", xroot.findtext("p:item/name", namespaces=ns), xroot.findtext("missing", "D", ns))
print("xp_iterfind:", [e.get("id") for e in xroot.iterfind(".//item", ns)])
print("xp_wild:", [e.get("id") for e in xroot.findall("{*}item")])

xtree = ET.ElementTree(xroot)
with warnings.catch_warnings(record=True) as fw:
    warnings.simplefilter("always")
    found_slash = xtree.find("/item", ns)
    print("tree_slash:", found_slash.get("id"), len(fw), issubclass(fw[0].category, FutureWarning))

# ── 6. Serialization, register_namespace, indent, canonicalize ───────────────
s_el = ET.Element("s", {"a": "1&2<3>4\"5\t\n\r"})
s_el.text = "caf\u00e9 & < >"
print("ser_unicode:", repr(ET.tostring(s_el, encoding="unicode")))
print("ser_utf8:", ET.tostring(s_el, encoding="utf-8"))
print("ser_ascii:", ET.tostring(s_el, encoding="us-ascii"))
print("ser_latin1:", ET.tostring(s_el, encoding="iso-8859-1"))
print("ser_decl_t:", ET.tostring(ET.Element("e"), encoding="utf-8", xml_declaration=True))
print("ser_decl_f:", ET.tostring(ET.Element("e"), encoding="iso-8859-1", xml_declaration=False))
print("ser_short_t:", ET.tostring(ET.Element("e"), encoding="unicode", short_empty_elements=True))
print("ser_short_f:", ET.tostring(ET.Element("e"), encoding="unicode", short_empty_elements=False))
print("ser_html:", ET.tostring(ET.fromstring("<div><br/><p>a&lt;b</p><script>x&lt;y</script><style>a&gt;b</style><img src='x'/></div>"), encoding="unicode", method="html"))
print("ser_text:", repr(ET.tostring(ET.fromstring("<a>1<b>2</b>3</a>"), encoding="unicode", method="text")))
print("tostringlist_u:", "".join(ET.tostringlist(s_el, encoding="unicode")) == ET.tostring(s_el, encoding="unicode"))
print("tostringlist_b:", b"".join(ET.tostringlist(s_el, encoding="utf-8")) == ET.tostring(s_el, encoding="utf-8"))

ET.register_namespace("custom", "http://example.com/custom")
ns_ser_el = ET.Element("{http://example.com/custom}root")
ET.SubElement(ns_ser_el, "{http://example.com/custom}child")
print("reg_ns:", ET.tostring(ns_ser_el, encoding="unicode"))
print("default_ns:", ET.tostring(ns_ser_el, encoding="unicode", default_namespace="http://example.com/custom"))
check_err("reg_ns_reserved", ET.register_namespace, "ns0", "http://bad.example")
check_err("default_ns_plain", ET.tostring, ET.Element("plain"), encoding="unicode", default_namespace="http://example.com")

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    ET.dump(ET.fromstring("<a><b/></a>"))
print("dump:", repr(buf.getvalue()))

ind = ET.fromstring("<a><b><c/></b><d>t</d></a>")
ET.indent(ind, space="  ", level=0)
print("indent:", repr(ET.tostring(ind, encoding="unicode")))
check_err("indent_neg", ET.indent, ind, level=-1)

# Canonical XML 2.0 (including qname_aware_tags/attrs & xml:space)
c14n_xml = '<r xmlns="urn:a" xmlns:b="urn:b" z="1" a="2"><!--cm--><?pi x?><b:c xml:space="preserve">  keep  </b:c><d>  trim  </d></r>'
print("c14n_def:", ET.canonicalize(c14n_xml))
print("c14n_cm:", ET.canonicalize(c14n_xml, with_comments=True))
print("c14n_strip:", ET.canonicalize(c14n_xml, strip_text=True))
print("c14n_rewrite:", ET.canonicalize(c14n_xml, rewrite_prefixes=True))
print("c14n_excl:", ET.canonicalize(c14n_xml, exclude_attrs={"z"}, exclude_tags={"{urn:a}d"}))
c14n_qn = '<r xmlns:a="urn:a" xmlns:b="urn:b" t="a:foo"><x>b:bar</x></r>'
print("c14n_qn:", ET.canonicalize(c14n_qn, rewrite_prefixes=True, qname_aware_tags={"x"}, qname_aware_attrs={"t"}))
check_err("c14n_no_input", ET.canonicalize)

# File I/O round-trip (str & pathlib.Path)
with tempfile.TemporaryDirectory() as td:
    p1 = os.path.join(td, "a.xml")
    p2 = pathlib.Path(td) / "b.xml"
    t = ET.ElementTree(ET.fromstring("<doc><v>héllo</v></doc>"))
    t.write(p1, encoding="utf-8", xml_declaration=True)
    t.write(p2, encoding="unicode")
    print("file_rt:", ET.parse(p1).findtext("v"), ET.parse(p2).findtext("v"))
    print("c14n_file:", ET.canonicalize(from_file=p2))
    print("iterparse_file:", [(ev, el.tag) for ev, el in ET.iterparse(p1)])

# write_c14n legacy stub
check_err("write_c14n", ET.ElementTree(ET.Element("a")).write_c14n, io.BytesIO())
