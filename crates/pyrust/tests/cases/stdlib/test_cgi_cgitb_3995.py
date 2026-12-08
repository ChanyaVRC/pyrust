"""CPython 3.12.3 differential parity tests for PEP 594 legacy modules cgi and cgitb (#3995)."""

import contextlib
import io
import os
import sys
import tempfile
import warnings

# ===========================================================================
# 1. Exact DeprecationWarning on import + issue #3995 reproducer
# ===========================================================================
print("== 1. import DeprecationWarning")
for mod_name in ("cgi", "cgitb"):
    sys.modules.pop(mod_name, None)

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import cgi
    import cgitb

print(
    "import warnings:",
    [(x.category.__name__, str(x.message)) for x in w],
)
assert len(w) == 2
assert w[0].category is DeprecationWarning
assert str(w[0].message) == "'cgi' is deprecated and slated for removal in Python 3.13"
assert w[1].category is DeprecationWarning
assert str(w[1].message) == "'cgitb' is deprecated and slated for removal in Python 3.13"

# Exact issue #3995 reproducer
assert cgi.parse_header("text/plain; charset=utf-8") == (
    "text/plain",
    {"charset": "utf-8"},
)
print("reproducer OK")

# ===========================================================================
# 2. Module exports & metadata
# ===========================================================================
print("== 2. module exports")
print("cgi.__version__:", cgi.__version__)
print("cgi.__all__:", cgi.__all__)
expected_cgi_names = {
    "FieldStorage",
    "MiniFieldStorage",
    "parse",
    "parse_multipart",
    "parse_header",
    "_parseparam",
    "valid_boundary",
    "test",
    "print_exception",
    "print_environ",
    "print_form",
    "print_directory",
    "print_arguments",
    "print_environ_usage",
    "initlog",
    "dolog",
    "nolog",
    "closelog",
    "logfile",
    "logfp",
    "log",
    "maxlen",
}
print("cgi exports present:", expected_cgi_names.issubset(set(dir(cgi))))

expected_cgitb_names = {
    "Hook",
    "__UNDEF__",
    "enable",
    "grey",
    "handler",
    "html",
    "html_escape",
    "lookup",
    "reset",
    "scanvars",
    "small",
    "strong",
    "text",
}
print("cgitb exports present:", expected_cgitb_names.issubset(set(dir(cgitb))))
print("cgitb.__all__:", getattr(cgitb, "__all__", None))

# ===========================================================================
# 3. cgi.parse_header, _parseparam, valid_boundary
# ===========================================================================
print("== 3. parse_header & valid_boundary")
print("ph1:", cgi.parse_header("text/html; charset=UTF-8"))
print(
    "ph2:",
    cgi.parse_header('form-data; NAME="upload"; filename="a\\\\\\"b;c.txt"'),
)
print(
    "ph3:",
    cgi.parse_header('multipart/form-data; boundary="---abc"; bareflag; x = 42'),
)
print("ph4:", cgi.parse_header("application/json"))
print("_parseparam:", list(cgi._parseparam(';a=1;b="x;y";c=3')))

print(
    "valid_boundary:",
    bool(cgi.valid_boundary(b"abc-123_XYZ")),
    bool(cgi.valid_boundary("abc-123_XYZ")),
    bool(cgi.valid_boundary(b"")),
    bool(cgi.valid_boundary("")),
    bool(cgi.valid_boundary(b"trailing ")),
    bool(cgi.valid_boundary(b"a" * 201)),
    bool(cgi.valid_boundary(b"a" * 202)),
    cgi.valid_boundary(b"bad\x01"),
    cgi.valid_boundary(b"ok").group(0),
)

# ===========================================================================
# 4. cgi.MiniFieldStorage
# ===========================================================================
print("== 4. MiniFieldStorage")
mfs = cgi.MiniFieldStorage("user", "alice")
print("mfs repr:", repr(mfs))
print(
    "mfs attrs:",
    mfs.name,
    mfs.value,
    mfs.filename,
    mfs.list,
    mfs.type,
    mfs.file,
    mfs.type_options,
    mfs.disposition,
    mfs.disposition_options,
    mfs.headers,
)

# ===========================================================================
# 5. cgi.FieldStorage — GET, POST urlencoded, POST multipart, file uploads
# ===========================================================================
print("== 5. FieldStorage")

# 5a. GET query string
fs_get = cgi.FieldStorage(
    environ={"REQUEST_METHOD": "GET", "QUERY_STRING": "a=1&b=two&b=three&empty="}
)
print("GET keys:", sorted(fs_get.keys()))
print("GET len/bool:", len(fs_get), bool(fs_get))
print("GET contains:", "a" in fs_get, "empty" in fs_get, "missing" in fs_get)
print("GET getvalue:", fs_get.getvalue("a"), fs_get.getvalue("b"), fs_get.getvalue("x", "def"))
print("GET getfirst:", fs_get.getfirst("b"), fs_get.getfirst("x", "def"))
print("GET getlist:", fs_get.getlist("a"), fs_get.getlist("b"), fs_get.getlist("x"))
print("GET item:", repr(fs_get["a"]), [repr(x) for x in fs_get["b"]])
print("GET iter:", sorted(list(fs_get)))
try:
    _ = fs_get["nope"]
except KeyError:
    print("GET KeyError OK")

# keep_blank_values, separator, strict_parsing, max_num_fields
fs_blank = cgi.FieldStorage(
    environ={"REQUEST_METHOD": "GET", "QUERY_STRING": "k1=;k2=val"},
    keep_blank_values=True,
    separator=";",
)
print("GET blank+sep:", fs_blank.getvalue("k1"), fs_blank.getvalue("k2"))

try:
    cgi.FieldStorage(
        environ={"REQUEST_METHOD": "GET", "QUERY_STRING": "a=1&b=2&c=3"},
        max_num_fields=2,
    )
except ValueError:
    print("max_num_fields ValueError OK")

fs_empty = cgi.FieldStorage(environ={"REQUEST_METHOD": "GET", "QUERY_STRING": ""})
print("GET empty:", len(fs_empty), bool(fs_empty), fs_empty.keys())

# 5b. POST application/x-www-form-urlencoded + qs_on_post + maxlen
post_body = b"name=Alice+Smith&tag=py&tag=rust"
fs_post = cgi.FieldStorage(
    fp=io.BytesIO(post_body),
    environ={
        "REQUEST_METHOD": "POST",
        "CONTENT_TYPE": "application/x-www-form-urlencoded",
        "CONTENT_LENGTH": str(len(post_body)),
        "QUERY_STRING": "extra=yes",
    },
)
print(
    "POST urlencoded:",
    fs_post.getvalue("name"),
    fs_post.getlist("tag"),
    fs_post.getvalue("extra"),
)

old_maxlen = cgi.maxlen
try:
    cgi.maxlen = 5
    try:
        cgi.FieldStorage(
            fp=io.BytesIO(post_body),
            environ={
                "REQUEST_METHOD": "POST",
                "CONTENT_TYPE": "application/x-www-form-urlencoded",
                "CONTENT_LENGTH": str(len(post_body)),
            },
        )
    except ValueError as exc:
        print("POST maxlen error:", str(exc))
finally:
    cgi.maxlen = old_maxlen

# 5c. POST multipart/form-data with text fields, repeated fields, and file uploads
boundary = "----PyRustBoundary99"
large_payload = b"0123456789abcdef" * 80  # 1280 bytes (> 1000 threshold -> make_file)
mp_body = (
    f"--{boundary}\r\n"
    'Content-Disposition: form-data; name="title"\r\n'
    "\r\n"
    "Hello World\r\n"
    f"--{boundary}\r\n"
    'Content-Disposition: form-data; name="tag"\r\n'
    "\r\n"
    "one\r\n"
    f"--{boundary}\r\n"
    'Content-Disposition: form-data; name="tag"\r\n'
    "\r\n"
    "two\r\n"
    f"--{boundary}\r\n"
    'Content-Disposition: form-data; name="upload"; filename="sample.bin"\r\n'
    "Content-Type: application/octet-stream\r\n"
    "\r\n"
).encode("utf-8") + large_payload + f"\r\n--{boundary}--\r\n".encode("utf-8")

fs_mp = cgi.FieldStorage(
    fp=io.BytesIO(mp_body),
    environ={
        "REQUEST_METHOD": "POST",
        "CONTENT_TYPE": f"multipart/form-data; boundary={boundary}",
        "CONTENT_LENGTH": str(len(mp_body)),
    },
)
print("MP keys:", sorted(fs_mp.keys()))
print("MP title:", fs_mp.getvalue("title"), fs_mp["title"].disposition, fs_mp["title"].type)
print("MP tags:", fs_mp.getlist("tag"), fs_mp.getfirst("tag"))
up = fs_mp["upload"]
print(
    "MP upload:",
    up.name,
    up.filename,
    up.type,
    up.disposition,
    len(up.value),
    up.value == large_payload,
)
# Reading value twice must rewind file cleanly
print("MP upload reread:", up.value == large_payload)
# Non-indexable leaf FieldStorage errors & context manager
for op_name, fn in [
    ("getitem", lambda: up["x"]),
    ("contains", lambda: "x" in up),
    ("keys", lambda: up.keys()),
    ("bool", lambda: bool(up)),
]:
    try:
        fn()
    except TypeError as exc:
        print(f"leaf {op_name} TypeError:", str(exc))

with up as fh:
    assert fh is up
print("leaf closed after with:", up.file.closed)

# Subclass overriding make_file()
make_file_calls = []


class CustomFieldStorage(cgi.FieldStorage):
    def make_file(self):
        make_file_calls.append(self._binary_file)
        return io.BytesIO() if self._binary_file else io.StringIO()


fs_custom = CustomFieldStorage(
    fp=io.BytesIO(mp_body),
    environ={
        "REQUEST_METHOD": "POST",
        "CONTENT_TYPE": f"multipart/form-data; boundary={boundary}",
        "CONTENT_LENGTH": str(len(mp_body)),
    },
)
print("custom make_file:", make_file_calls, fs_custom["upload"].value == large_payload)

# Error validation on FieldStorage constructor
for label, kwargs in [
    ("bad headers", {"headers": [1, 2], "environ": {"REQUEST_METHOD": "POST"}}),
    ("bad fp", {"fp": 123, "environ": {"REQUEST_METHOD": "POST"}}),
    ("bad outerboundary", {"outerboundary": "not-bytes", "environ": {"REQUEST_METHOD": "GET"}}),
]:
    try:
        cgi.FieldStorage(**kwargs)
    except TypeError:
        print(f"FS {label}: TypeError OK")

try:
    cgi.FieldStorage(
        fp=io.BytesIO(b""),
        environ={
            "REQUEST_METHOD": "POST",
            "CONTENT_TYPE": 'multipart/form-data; boundary="bad "',
        },
    )
except ValueError:
    print("FS bad boundary: ValueError OK")

# ===========================================================================
# 6. cgi.parse and cgi.parse_multipart
# ===========================================================================
print("== 6. parse & parse_multipart")
env_get = {"REQUEST_METHOD": "GET", "QUERY_STRING": "x=1&x=2&y=hello+world"}
print("parse GET:", cgi.parse(environ=env_get))

body_u = b"k=v1&k=v2"
env_post = {
    "REQUEST_METHOD": "POST",
    "CONTENT_TYPE": "application/x-www-form-urlencoded",
    "CONTENT_LENGTH": str(len(body_u)),
}
print("parse POST:", cgi.parse(fp=io.BytesIO(body_u), environ=env_post))

pm_body = (
    b"--xyz\r\n"
    b'Content-Disposition: form-data; name="a"\r\n\r\n'
    b"alpha\r\n"
    b"--xyz\r\n"
    b'Content-Disposition: form-data; name="a"\r\n\r\n'
    b"beta\r\n"
    b"--xyz--\r\n"
)
pm_res = cgi.parse_multipart(io.BytesIO(pm_body), {"boundary": b"xyz"})
print("parse_multipart:", pm_res)

try:
    cgi.parse_multipart(io.BytesIO(pm_body), {"boundary": "xyz"})
except AttributeError:
    print("parse_multipart str boundary: AttributeError OK")

# ===========================================================================
# 7. cgi print_* helpers & logging
# ===========================================================================
print("== 7. print_* & logging")
buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    cgi.print_environ({"B_KEY": "a<b", "A_KEY": "1&2"})
print("print_environ:", buf.getvalue())

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    cgi.print_form(fs_get)
form_out = buf.getvalue()
print(
    "print_form checks:",
    "<H3>Form Contents:</H3>" in form_out,
    "<DT>a:" in form_out,
    "MiniFieldStorage" in form_out,
)

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    cgi.print_directory()
    cgi.print_arguments()
    cgi.print_environ_usage()
misc_out = buf.getvalue()
print(
    "print_misc checks:",
    "<H3>Current Working Directory:</H3>" in misc_out,
    "<H3>Command Line Arguments:</H3>" in misc_out,
    "<LI>REQUEST_METHOD" in misc_out,
    "<LI>HTTP_USER_AGENT" in misc_out,
)

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    try:
        raise RuntimeError("boom <tag>")
    except RuntimeError:
        cgi.print_exception()
exc_out = buf.getvalue()
print(
    "print_exception checks:",
    "<H3>Traceback (most recent call last):</H3>" in exc_out,
    "RuntimeError: boom &lt;tag&gt;" in exc_out,
)

# cgi.test() smoke test (restore sys.stderr, cgi.maxlen, os.environ)
prev_stderr = sys.stderr
prev_maxlen = cgi.maxlen
prev_rm = os.environ.get("REQUEST_METHOD")
prev_qs = os.environ.get("QUERY_STRING")
buf = io.StringIO()
try:
    os.environ["REQUEST_METHOD"] = "GET"
    os.environ["QUERY_STRING"] = "hello=world"
    with contextlib.redirect_stdout(buf):
        cgi.test({"SAMPLE_ENV": "val<1>"})
finally:
    sys.stderr = prev_stderr
    cgi.maxlen = prev_maxlen
    if prev_rm is None:
        if "REQUEST_METHOD" in os.environ:
            del os.environ["REQUEST_METHOD"]
    else:
        os.environ["REQUEST_METHOD"] = prev_rm
    if prev_qs is None:
        if "QUERY_STRING" in os.environ:
            del os.environ["QUERY_STRING"]
    else:
        os.environ["QUERY_STRING"] = prev_qs
test_out = buf.getvalue()
print(
    "cgi.test checks:",
    test_out.startswith("Content-type: text/html\n\n"),
    "<H3>Form Contents:</H3>" in test_out,
    "<DT> SAMPLE_ENV <DD> val&lt;1&gt;" in test_out,
    "<H1>Second try with a small maxlen...</H1>" in test_out,
)

# Logging lifecycle
log_buf = io.StringIO()
cgi.closelog()
cgi.logfp = log_buf
with warnings.catch_warnings(record=True) as lw:
    warnings.simplefilter("always")
    cgi.log("hello %s %d", "cgi", 42)
cgi.log("second %s", "line")
print("log warning:", len(lw), lw[0].category.__name__, str(lw[0].message))
print("log contents:", repr(log_buf.getvalue()))
cgi.closelog()
print("after closelog:", cgi.logfile, cgi.logfp, cgi.log is cgi.initlog)

# ===========================================================================
# 8. cgitb utilities: reset, small, strong, grey, lookup, scanvars
# ===========================================================================
print("== 8. cgitb utilities")
print("small:", repr(cgitb.small("hi")), repr(cgitb.small("")))
print("strong:", repr(cgitb.strong("hi")), repr(cgitb.strong("")))
print("grey:", repr(cgitb.grey("hi")), repr(cgitb.grey("")))
print("reset:", repr(cgitb.reset()))
print("__UNDEF__:", repr(cgitb.__UNDEF__), type(cgitb.__UNDEF__).__name__)
print("handler:", callable(cgitb.handler), cgitb.handler.__name__)

GLOBAL_SENTINEL = "from_global"


class _Obj:
    attr = 99


def probe_lookup_and_scanvars():
    local_var = _Obj()
    frame = sys._getframe()
    loc = locals()
    print("lookup local:", cgitb.lookup("local_var", frame, loc)[0])
    print("lookup global:", cgitb.lookup("GLOBAL_SENTINEL", frame, loc))
    print("lookup builtin:", cgitb.lookup("len", frame, loc)[0])
    w_u, v_u = cgitb.lookup("no_such_name_xyz", frame, loc)
    print("lookup undef:", w_u, v_u is cgitb.__UNDEF__)

    lines = iter(["x = local_var.attr + GLOBAL_SENTINEL + missing_var\n"])
    scanned = cgitb.scanvars(lambda: next(lines, ""), frame, loc)
    summary = [
        (name, where, "<UNDEF>" if val is cgitb.__UNDEF__ else type(val).__name__)
        for name, where, val in scanned
    ]
    print("scanvars:", summary)


probe_lookup_and_scanvars()

# ===========================================================================
# 9. cgitb.text, cgitb.html, Hook, enable (with real source file + logdir)
# ===========================================================================
print("== 9. cgitb text/html/Hook/enable")


def inner_boom(alpha, beta="hi"):
    gamma = alpha + 1
    raise ValueError(f"bad {gamma} {beta}")


def outer_boom(n):
    return inner_boom(n)


try:
    outer_boom(41)
except ValueError:
    ei = sys.exc_info()
    txt = cgitb.text(ei, context=3)
    htm = cgitb.html(ei, context=3)

print(
    "text checks:",
    txt.startswith("ValueError\nPython "),
    "A problem occurred in a Python script." in txt,
    "in inner_boom(" in txt,
    "gamma = 42" in txt,
    "ValueError: bad 42 hi" in txt,
    "Here is\nthe original traceback:" in txt,
    "args = ('bad 42 hi',)" in txt,
)
print(
    "html checks:",
    '<body bgcolor="#f0f0f8">' in htm,
    "<strong>ValueError</strong>" in htm,
    "in <strong>inner_boom</strong>(" in htm,
    'bgcolor="#ffccee"' in htm,
    "<strong>gamma</strong>&nbsp;= 42" in htm,
    "<!-- The above is a description of an error" in htm,
    "ValueError: bad 42 hi" in htm,
    "args&nbsp;=\n('bad 42 hi',)" in htm,
)

# Hook with text format, html format, display=0, and logdir
with tempfile.TemporaryDirectory() as tmpdir:
    out_txt = io.StringIO()
    h_txt = cgitb.Hook(display=1, logdir=tmpdir, context=3, file=out_txt, format="text")
    h_txt(*ei)
    txt_written = out_txt.getvalue()
    txt_files = [f for f in os.listdir(tmpdir) if f.endswith(".txt")]
    print(
        "Hook text:",
        "ValueError: bad 42 hi" in txt_written,
        "contains the description of this error." in txt_written,
        len(txt_files),
    )

    out_html = io.StringIO()
    h_html = cgitb.Hook(display=0, logdir=tmpdir, context=3, file=out_html, format="html")
    h_html.handle(ei)
    html_written = out_html.getvalue()
    html_files = [f for f in os.listdir(tmpdir) if f.endswith(".html")]
    print(
        "Hook html display=0:",
        html_written.startswith("<!--: spam"),
        "<p>A problem occurred in a Python script.\n" in html_written,
        "contains the description of this error.</p>\n" in html_written,
        len(html_files),
    )
    with open(os.path.join(tmpdir, html_files[0]), encoding="utf-8") as saved_fp:
        saved_html = saved_fp.read()
    print("Hook saved html:", "<strong>ValueError</strong>" in saved_html)

# cgitb.enable() installs Hook on sys.excepthook
prev_hook = sys.excepthook
try:
    cgitb.enable(display=0, logdir=None, context=3, format="text")
    print(
        "enable installed:",
        isinstance(sys.excepthook, cgitb.Hook),
        sys.excepthook.display,
        sys.excepthook.logdir,
        sys.excepthook.context,
        sys.excepthook.format,
    )
finally:
    sys.excepthook = prev_hook

print("ALL CGI/CGITB PARITY CHECKS PASSED")
