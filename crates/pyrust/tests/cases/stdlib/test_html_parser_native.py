# CPython 3.12.3 parity tests for the native `html.parser` / `_markupbase`
# port (issue #3524).

import sys
import html
import html.parser
import _markupbase
from html.parser import HTMLParser


def attempt(label, f):
    try:
        print(label, ascii(f()))
    except Exception as e:
        print(label, type(e).__name__, ascii(str(e)))


# 1. Module surface
print("all:", html.parser.__all__, html.parser.__doc__)
print("mod_id:", sys.modules["html.parser"] is html.parser, html.parser.HTMLParser is HTMLParser)
print("parser_ns:", [k for k in vars(html.parser) if not k.startswith("__") or k == "__all__"])
print("markupbase_ns:", [k for k in vars(_markupbase) if not k.startswith("__")])
print("mro:", [c.__name__ for c in HTMLParser.__mro__], HTMLParser.__bases__[0] is _markupbase.ParserBase)
print("modules:", HTMLParser.__module__, _markupbase.ParserBase.__module__)
print("class_attrs:", HTMLParser.CDATA_CONTENT_ELEMENTS, HTMLParser._HTMLParser__starttag_text,
      repr(_markupbase.ParserBase._decl_otherchars))
print("patterns:", html.parser.interesting_normal.pattern, html.parser.endtagfind.pattern,
      html.parser.commentclose.pattern, _markupbase._markedsectionclose.pattern)
print("docs:", repr(HTMLParser.feed.__doc__), repr(HTMLParser.close.__doc__),
      repr(_markupbase.ParserBase.getpos.__doc__), HTMLParser.goahead.__doc__)
print("class_doc:", HTMLParser.__doc__.splitlines()[0])
print("isinstance:", isinstance(HTMLParser(), _markupbase.ParserBase))


class Recorder(HTMLParser):
    def __init__(self, *, convert_charrefs=True, pos=False):
        super().__init__(convert_charrefs=convert_charrefs)
        self.events = []
        self.pos = pos

    def _rec(self, *ev):
        if self.pos:
            ev = ev + (self.getpos(),)
        self.events.append(ev)

    def handle_starttag(self, tag, attrs):
        self._rec("start", tag, attrs)

    def handle_endtag(self, tag):
        self._rec("end", tag)

    def handle_data(self, data):
        self._rec("data", data)

    def handle_comment(self, data):
        self._rec("comment", data)

    def handle_decl(self, decl):
        self._rec("decl", decl)

    def handle_pi(self, data):
        self._rec("pi", data)

    def handle_entityref(self, name):
        self._rec("entityref", name)

    def handle_charref(self, name):
        self._rec("charref", name)

    def unknown_decl(self, data):
        self._rec("unknown_decl", data)


def parse(doc, chunks=None, **kw):
    p = Recorder(**kw)
    if chunks is None:
        p.feed(doc)
    else:
        last = 0
        for cut in chunks:
            p.feed(doc[last:cut])
            last = cut
        p.feed(doc[last:])
    p.close()
    return p.events


# 2. Tags and attributes
print("tags:", ascii(parse(
    "<DIV Class=Main ID='x' data-a=\"q\"><br/><BR /><img src=a.png alt=''>"
    "<input disabled CHECKED=checked value=\"a &amp; b &lt;c&gt;\" title='&#65;&#x42;&copy;'>"
    "<a href=x/>t</a><p a=b=c d==e f= g h='i'j=k></p></DIV>")))
print("attr_edges:", ascii(parse(
    "<a b='x><a b= 'x><a b=='x><a/b><a 　x=é y\x0bz><a b=\"1\"c='2'd=3 /><x></x>")))
print("startend:", ascii(parse("<span attr=\"value\" /><hr/>")))

# 3. Character references
refs = ("<p>&amp; &lt; &copy; &nbsp &#65; &#x41; &#X42; &foo; &foo &#; &#x; &#12a; &a.b "
        "&#12x; &unknown;tail &</p>&amp")
print("refs_true:", ascii(parse(refs)))
print("refs_false:", ascii(parse(refs, convert_charrefs=False)))

# 4. Script / style raw text
raw = ('<script type="text/javascript">if (a < b && c > d) { var s = "<b>&amp;</b>"; }'
       "</SCRIPT ><style>.a > .b { content: '<x>' }</style><p>after &lt;ok&gt;</p>"
       "<script></scripty></script>")
print("raw_true:", ascii(parse(raw)))
print("raw_false:", ascii(parse(raw, convert_charrefs=False)))
print("raw_unclosed:", ascii(parse("<script>never closed <b>")))

# 5. Comments, declarations, PIs, marked sections
print("markup:", ascii(parse(
    "<!-- a -- b --><!----><!-- x --  ><!doctype html><!DOCTYPE html PUBLIC \"-//W3C\">"
    "<?xml version='1.0'?><![CDATA[raw <tag> &amp;]]><![if !IE]>ie<![endif]>"
    "<!foo><!><!bogus comment></><//x></ p></a b></>")))
print("comment_edges:", ascii(parse("<!-->x<!--->y")))
attempt("bad_marked_section", lambda: parse("<![zz x]>"))

# 6. Incremental feeding
doc = ("<!DOCTYPE html><p title=\"a &amp; b\" class=x>Hello &copy; &#x41;<!-- mid\ncomment -->"
       "<script>x < y</script><br/>&amp;</p>")
whole = parse(doc)
for cc in (True, False):
    whole = parse(doc, convert_charrefs=cc)
    print("whole", cc, ascii(whole))
    for size in (1, 2, 3, 7):
        cuts = list(range(size, len(doc), size))
        print("chunks", cc, size, ascii(parse(doc, cuts, convert_charrefs=cc)))
for cut in ("<p tit", "&am", "<!-- mi", "</scr", "<br", "&#x4"):
    at = doc.index(cut) + len(cut) - 1
    print("split", ascii(cut), ascii(parse(doc, [at])))
p = Recorder()
p.feed("text &amp")
print("buffered:", ascii(p.events), ascii(p.rawdata))
p.feed("; <b")
print("buffered2:", ascii(p.events), ascii(p.rawdata))
p.close()
print("closed:", ascii(p.events), ascii(p.rawdata))

# 7. Positions and start tag text
p = Recorder(pos=True)
p.feed("<div>\n  <A  HREF='x'\n   id=y>hi</a>\n<!-- c\n-->\n</div>tail")
p.close()
print("positions:", ascii(p.events))


class StartText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.texts = []

    def handle_starttag(self, tag, attrs):
        self.texts.append((tag, self.get_starttag_text(), self.lasttag))


st = StartText()
st.feed("<a href='x'>\n<B\nclass=y >")
st.close()
print("starttag_text:", st.texts, st.get_starttag_text(), st.getpos())

# 8. reset() and reuse
rp = Recorder()
rp.feed("<p>first</p><script>")
print("before_reset:", rp.events, rp.cdata_elem, rp.getpos())
rp.reset()
rp.events = []
rp.feed("<span>second</span>")
rp.close()
print("after_reset:", rp.events, rp.cdata_elem, rp.getpos(), repr(rp.rawdata), rp.lasttag)


# 9. Subclass overrides go through self
class Overrides(Recorder):
    CDATA_CONTENT_ELEMENTS = ("script", "style", "xmp")

    def parse_starttag(self, i):
        k = super().parse_starttag(i)
        self.events.append(("parse_starttag", i, k))
        return k

    def updatepos(self, i, j):
        result = super().updatepos(i, j)
        self.events.append(("updatepos", i, j))
        return result

    def handle_startendtag(self, tag, attrs):
        self.events.append(("startend", tag))
        super().handle_startendtag(tag, attrs)

    def set_cdata_mode(self, elem):
        self.events.append(("cdata", elem, self.convert_charrefs))
        super().set_cdata_mode(elem)


ov = Overrides()
ov.feed("<xmp><b></xmp><br/>ok")
ov.close()
print("overrides:", ov.events)

shadow = Recorder()
seen = []
shadow.handle_data = lambda data: seen.append(data.upper())
shadow.feed("<p>hi</p>tail")
shadow.close()
print("instance_override:", seen, shadow.events)

saved = html.parser.unescape
html.parser.unescape = lambda s: "[" + s + "]"
print("patched_unescape:", parse("<a href='x&amp;y'>t&amp;u</a>"))
html.parser.unescape = saved

bare = HTMLParser()
bare.feed("<!DOCTYPE html><!-- c --><?pi?><p a=1>t &amp; &#65;<br/></p><script>x</script>")
bare.close()
print("bare:", bare.lasttag, bare.getpos(), repr(bare.rawdata), bare.cdata_elem)

# 10. Errors and argument binding
attempt("init_positional", lambda: HTMLParser(False))
attempt("init_keyword", lambda: HTMLParser(strict=True))
attempt("parserbase_direct", lambda: _markupbase.ParserBase())
attempt("feed_bytes", lambda: HTMLParser().feed(b"<p>"))
attempt("feed_missing", lambda: HTMLParser().feed())
attempt("handle_starttag_arity", lambda: HTMLParser().handle_starttag("a"))
q = HTMLParser()
q.rawdata = "<a>\n<b>"
attempt("parse_endtag_bad", lambda: q.parse_endtag(0))
attempt("parse_pi_bad", lambda: q.parse_pi(0))
attempt("check_whole_bad", lambda: q.check_for_whole_start_tag(2))
attempt("parse_starttag_direct", lambda: (q.parse_starttag(0), q.lasttag, q.get_starttag_text()))
attempt("updatepos_direct", lambda: (q.updatepos(0, 5), q.getpos(), q.updatepos(4, 1)))
q.rawdata = "<! x"
attempt("scan_name_bad", lambda: q._scan_name(3, 0))
print("scan_name_pos:", q.getpos())
q.rawdata = "<a>"
attempt("check_whole_overflow", lambda: q.check_for_whole_start_tag(2 ** 63))
attempt("check_whole_float", lambda: q.check_for_whole_start_tag(0.5))
attempt("scan_name_float_end", lambda: q._scan_name(3.0, 0))
attempt("updatepos_big", lambda: (q.updatepos(0, 2 ** 64), q.getpos()))


# 11. _markupbase declarations
class Decl(_markupbase.ParserBase):
    def __init__(self, data):
        self.events = []
        self.reset()
        self.rawdata = data

    def handle_decl(self, decl):
        self.events.append(("decl", decl))

    def unknown_decl(self, data):
        self.events.append(("unknown", data))

    def handle_comment(self, data):
        self.events.append(("comment", data))


for text in [
    "<!DOCTYPE html>",
    "<!DOCTYPE x [ <!ELEMENT a (b)> <!ATTLIST a id ID #REQUIRED x (p|q) 'p'> "
    "<!ENTITY % e \"v\"> <!NOTATION n SYSTEM 's'> %e; <!-- c --> ]>",
    "<!ELEMENT br EMPTY>",
    "<!>",
    "<!-- comment -->",
    "<![CDATA[x]]>",
    "<!DOCTYPE x [ <!BOGUS> ]>",
    "<!DOCTYPE x [ <?pi> ]>",
    "<!DOCTYPE",
    "<!x 'unterminated",
    "<!x $>",
]:
    d = Decl(text)
    attempt("decl " + ascii(text), lambda: (d.parse_declaration(0), d.events, d.getpos()))


# 12. Deterministic differential sweep over tricky token mixes
TOKENS = ["<", ">", "/", "=", '"', "'", " ", "\n", "\t", "&", "#", ";", "a", "x", "A", "1",
          "-", "!", "?", "[", "]", "é", "\x00", "<a", "</a>", "<script>", "</script>",
          "<!--", "-->", "<!", "<![CDATA[", "]]>", "<!DOCTYPE", "<?", "&amp;", "&#65;",
          "&#x41;", "&lt", "&#", "/>", " id=", "='w'", "==", "<![if", "<![endif]>",
          "</SCRIPT >", "&a.b", "</>", "ſ", "<!--->"]
state = 2024


def rnd(n):
    global state
    state = (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)
    return (state >> 33) % n


def sweep(doc, cc, size):
    p = Recorder(convert_charrefs=cc, pos=True)
    try:
        for k in range(0, len(doc), size):
            p.feed(doc[k:k + size])
        p.close()
        tail = "ok"
    except AssertionError as e:
        tail = "AssertionError: %s" % e
    return p.events, tail, p.getpos(), p.rawdata


for case in range(60):
    doc = "".join(TOKENS[rnd(len(TOKENS))] for _ in range(1 + rnd(16)))
    for cc in (True, False):
        for size in (len(doc) or 1, 1, 3):
            print("sweep", case, cc, size, ascii(sweep(doc, cc, size)))
