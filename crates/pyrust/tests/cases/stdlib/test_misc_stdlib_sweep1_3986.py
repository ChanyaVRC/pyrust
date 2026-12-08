"""CPython 3.12.3 differential parity tests for issue #3986 (U55a):
getpass, site, io, shelve, pydoc, imaplib, mailbox, hmac, json.scanner.
"""

import builtins
import contextlib
import getpass
import hmac
import imaplib
import io
import _io
import json
import json.scanner
import mailbox
import os
import pickle
import pydoc
import re
import shelve
import site
import sys
import tempfile
import urllib.request
import warnings
import webbrowser


# ===========================================================================
# 1. getpass: win_getpass, unix_getpass, fallback_getpass, platform binding
# ===========================================================================
print("=== 1. getpass ===")
print("all:", getpass.__all__)
print(
    "has fns:",
    callable(getpass.getpass),
    callable(getpass.win_getpass),
    callable(getpass.unix_getpass),
    callable(getpass.fallback_getpass),
)
if sys.platform == "win32":
    print("platform binding:", getpass.getpass is getpass.win_getpass)
else:
    print("platform binding:", getpass.getpass is getpass.unix_getpass)

orig_stdin = sys.stdin
try:
    sys.stdin = io.StringIO("alpha123\n")
    buf = io.StringIO()
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        pw = getpass.fallback_getpass("FB: ", stream=buf)
    print(
        "fallback:",
        repr(pw),
        repr(buf.getvalue()),
        [w.category.__name__ for w in caught],
    )

    sys.stdin = io.StringIO("beta456\n")
    buf2 = io.StringIO()
    with warnings.catch_warnings(record=True) as caught2:
        warnings.simplefilter("always")
        pw2 = getpass.win_getpass("WIN: ", stream=buf2)
    print(
        "win_getpass redirected:",
        repr(pw2),
        repr(buf2.getvalue()),
        [w.category.__name__ for w in caught2],
    )

    sys.stdin = io.StringIO("")
    buf3 = io.StringIO()
    with warnings.catch_warnings(record=True):
        warnings.simplefilter("always")
        try:
            getpass.fallback_getpass("EOF: ", stream=buf3)
            print("fallback eof: NO-ERR")
        except EOFError:
            print("fallback eof: EOFError")

    if sys.platform != "win32":
        sys.stdin = io.StringIO("gamma789\n")
        buf4 = io.StringIO()
        with warnings.catch_warnings(record=True) as caught4:
            warnings.simplefilter("always")
            pw4 = getpass.unix_getpass("UNIX: ", stream=buf4)
        print(
            "unix_getpass redirected:",
            repr(pw4),
            repr(buf4.getvalue()),
            [w.category.__name__ for w in caught4],
        )
finally:
    sys.stdin = orig_stdin


# ===========================================================================
# 2. site: enablerlcompleter parity
# ===========================================================================
print("=== 2. site ===")
print("has enablerlcompleter:", hasattr(site, "enablerlcompleter"), callable(site.enablerlcompleter))
print("has register_readline attr:", hasattr(site, "register_readline"))
_sentinel = object()
old_hook = getattr(sys, "__interactivehook__", _sentinel)
try:
    ret = site.enablerlcompleter()
    hook = getattr(sys, "__interactivehook__", None)
    print("enablerlcompleter ret/hook:", ret, callable(hook), getattr(hook, "__name__", None))
    try:
        site.enablerlcompleter(1)
        print("arity: NO-ERR")
    except TypeError:
        print("arity: TypeError")
finally:
    if old_hook is _sentinel:
        if hasattr(sys, "__interactivehook__"):
            delattr(sys, "__interactivehook__")
    else:
        sys.__interactivehook__ = old_hook


# ===========================================================================
# 3. io: BlockingIOError export & __all__
# ===========================================================================
print("=== 3. io ===")
print("io.BlockingIOError is builtin:", io.BlockingIOError is BlockingIOError)
print("_io.BlockingIOError is builtin:", _io.BlockingIOError is BlockingIOError)
print("in io.__all__:", "BlockingIOError" in io.__all__)
try:
    raise io.BlockingIOError(11, "would block", 7)
except BlockingIOError as e:
    print("caught BlockingIOError:", e.errno, e.strerror, e.characters_written)


# ===========================================================================
# 4. shelve: DEFAULT_PROTOCOL
# ===========================================================================
print("=== 4. shelve ===")
print(
    "DEFAULT_PROTOCOL:",
    shelve.DEFAULT_PROTOCOL,
    type(shelve.DEFAULT_PROTOCOL).__name__,
    shelve.DEFAULT_PROTOCOL == pickle.DEFAULT_PROTOCOL,
    "DEFAULT_PROTOCOL" in shelve.__all__,
)
s_mem = shelve.Shelf({})
print("Shelf default _protocol:", s_mem._protocol == shelve.DEFAULT_PROTOCOL)
s_mem["k"] = [1, 2, 3]
print("Shelf roundtrip:", s_mem["k"])
s_mem.close()

with tempfile.TemporaryDirectory() as td:
    db_path = os.path.join(td, "test_shelf")
    with shelve.open(db_path) as db:
        print("open default _protocol:", db._protocol == shelve.DEFAULT_PROTOCOL)
        db["answer"] = 42
    with shelve.open(db_path) as db:
        print("open persisted:", db["answer"])


# ===========================================================================
# 5. pydoc: browse (strictly mocked webbrowser, never launches real browser!)
# ===========================================================================
print("=== 5. pydoc ===")
print("has browse:", hasattr(pydoc, "browse"), callable(pydoc.browse))
try:
    pydoc.browse(0, False)
    print("browse kwonly: NO-ERR")
except TypeError:
    print("browse kwonly: TypeError")

idx_html = pydoc._url_handler("index")
kw_html = pydoc._url_handler("keywords")
top_html = pydoc._url_handler("topics")
math_html = pydoc._url_handler("math")
print(
    "url_handler pages:",
    "<html" in idx_html and "Index of Modules" in idx_html,
    "Keywords" in kw_html,
    "Topics" in top_html,
    "math" in math_html,
)
try:
    pydoc._url_handler("index", "application/octet-stream")
    print("url_handler bad ct: NO-ERR")
except TypeError:
    print("url_handler bad ct: TypeError")

# Test pydoc.browse with strictly mocked webbrowser.open and builtins.input.
orig_wb_open = webbrowser.open
orig_input = builtins.input
orig_browser_env = os.environ.get("BROWSER")
opened_urls = []
fetched_ok = []


def normalize_url_text(text):
    return re.sub(r"http://127\.0\.0\.1:\d+/", "http://127.0.0.1:<PORT>/", text)


try:
    os.environ["BROWSER"] = ""
    webbrowser.open = lambda url, *a, **kw: (opened_urls.append(url), True)[1]

    # Case A: open_browser=False, fetch live index page during input, then '?', 'b', 'q'
    cmds_a = iter(["?", "b", "q"])
    stdout_a = io.StringIO()

    def fake_input_a(prompt=""):
        if not fetched_ok:
            m = re.search(r"http://127\.0\.0\.1:\d+/", stdout_a.getvalue())
            assert m is not None, "expected server URL in stdout"
            with urllib.request.urlopen(m.group(0) + "index.html", timeout=5) as resp:
                body = resp.read().decode("utf-8")
                fetched_ok.append(resp.status == 200 and "Index of Modules" in body)
        return next(cmds_a)

    builtins.input = fake_input_a
    with contextlib.redirect_stdout(stdout_a):
        pydoc.browse(0, open_browser=False, hostname="127.0.0.1")

    print("browse A fetched:", fetched_ok)
    print("browse A opened count:", len(opened_urls), [normalize_url_text(u) for u in opened_urls])
    print("browse A stdout:\n" + normalize_url_text(stdout_a.getvalue()).rstrip("\n"))

    # Case B: open_browser=True (mocked!), EOFError exits cleanly and stops server
    opened_urls.clear()
    stdout_b = io.StringIO()

    def fake_input_eof(prompt=""):
        raise EOFError()

    builtins.input = fake_input_eof
    with contextlib.redirect_stdout(stdout_b):
        pydoc.browse(0, open_browser=True, hostname="127.0.0.1")

    print("browse B opened count:", len(opened_urls), [normalize_url_text(u) for u in opened_urls])
    print("browse B stdout:\n" + normalize_url_text(stdout_b.getvalue()).rstrip("\n"))
finally:
    webbrowser.open = orig_wb_open
    builtins.input = orig_input
    if orig_browser_env is None:
        if "BROWSER" in os.environ:
            del os.environ["BROWSER"]
    else:
        os.environ["BROWSER"] = orig_browser_env


# ===========================================================================
# 6. imaplib: DEFAULT_BUFFER_SIZE & IMAP4.print_log
# ===========================================================================
print("=== 6. imaplib ===")
print(
    "DEFAULT_BUFFER_SIZE:",
    imaplib.DEFAULT_BUFFER_SIZE,
    imaplib.DEFAULT_BUFFER_SIZE == io.DEFAULT_BUFFER_SIZE,
)
print("has print_log:", hasattr(imaplib.IMAP4, "print_log"), callable(imaplib.IMAP4.print_log))

conn = imaplib.IMAP4.__new__(imaplib.IMAP4)
conn._cmd_log_len = 3
conn._cmd_log_idx = 0
conn._cmd_log = {}
# Populate ring buffer with wraparound using fixed deterministic timestamps
conn._cmd_log[0] = ("> b'A001 NOOP'", 1700000001.25)
conn._cmd_log[1] = ("< b'A001 OK'", 1700000002.50)
conn._cmd_log[2] = ("> b'A002 LOGOUT'", 1700000003.75)
conn._cmd_log_idx = 1  # oldest entry is index 1, then 2, then 0

err_buf = io.StringIO()
with contextlib.redirect_stderr(err_buf):
    conn.print_log()

log_lines = err_buf.getvalue().strip().splitlines()
# Strip timezone-dependent MM:SS.cc prefix while verifying format & exact ordering
cleaned_log = [re.sub(r"^\s*\d\d:\d\d\.\d\d ", "", ln) for ln in log_lines]
print("print_log count:", len(log_lines))
print("print_log lines:", cleaned_log)

# Also verify _log advances _cmd_log_idx and wraps cleanly
conn2 = imaplib.IMAP4.__new__(imaplib.IMAP4)
conn2._cmd_log_len = 2
conn2._cmd_log_idx = 0
conn2._cmd_log = {}
conn2._log("first")
conn2._log("second")
conn2._log("third")
print("log ring:", conn2._cmd_log_idx, len(conn2._cmd_log), conn2._cmd_log[0][0], conn2._cmd_log[1][0])


# ===========================================================================
# 7. mailbox: Maildir.next
# ===========================================================================
print("=== 7. mailbox ===")
print("has Maildir.next:", hasattr(mailbox.Maildir, "next"), callable(mailbox.Maildir.next))

with tempfile.TemporaryDirectory() as td:
    mdir_path = os.path.join(td, "md")
    md = mailbox.Maildir(mdir_path, create=True)
    keys = []
    for i in range(3):
        m = mailbox.MaildirMessage()
        m["Subject"] = f"Msg {i}"
        m.set_payload(f"body {i}\n")
        keys.append(md.add(m))

    seen = []
    while True:
        item = md.next()
        if item is None:
            break
        seen.append(item["Subject"])
    print("next all:", sorted(seen), md.next() is None)

    # Fresh Maildir instance: delete a remaining key mid-iteration -> skipped cleanly
    md2 = mailbox.Maildir(mdir_path, create=False)
    first_msg = md2.next()
    assert first_msg is not None
    first_subj = first_msg["Subject"]
    # Remove one of the other keys before calling next() again
    for k in list(md2.keys()):
        if md2[k]["Subject"] != first_subj:
            del md2[k]
            break
    rest = []
    while True:
        item = md2.next()
        if item is None:
            break
        rest.append(item["Subject"])
    print("next after delete count:", len(rest), first_subj not in rest)
    md.close()
    md2.close()


# ===========================================================================
# 8. hmac: HMAC.block_size, HMAC.digest_size, HMAC.name class descriptors
# ===========================================================================
print("=== 8. hmac ===")
print(
    "has class attrs:",
    hasattr(hmac.HMAC, "block_size"),
    hasattr(hmac.HMAC, "digest_size"),
    hasattr(hmac.HMAC, "name"),
)
print(
    "descriptor types:",
    type(hmac.HMAC.block_size).__name__,
    type(hmac.HMAC.digest_size).__name__,
    isinstance(hmac.HMAC.name, property),
)
print("descriptor reprs:", repr(hmac.HMAC.block_size), repr(hmac.HMAC.digest_size))
print("slots:", hmac.HMAC.__slots__)
h = hmac.new(b"secret", b"message", "sha256")
print(
    "descriptor get:",
    hmac.HMAC.block_size.__get__(h),
    hmac.HMAC.digest_size.__get__(h),
    hmac.HMAC.block_size.__get__(None, hmac.HMAC) is hmac.HMAC.block_size,
    hmac.HMAC.digest_size.__get__(None, hmac.HMAC) is hmac.HMAC.digest_size,
)
hc = h.copy()
print("copy digest_size:", hc.digest_size)
try:
    _ = hc.block_size
    print("copy block_size: NO-ERR")
except AttributeError:
    print("copy block_size: AttributeError")


# ===========================================================================
# 9. json.scanner: NUMBER_RE, make_scanner, py_make_scanner, c_make_scanner
# ===========================================================================
print("=== 9. json.scanner ===")
print("__all__:", json.scanner.__all__)
print("dir:", sorted(x for x in dir(json.scanner) if not x.startswith("__")))
print("make_scanner is c_make_scanner:", json.scanner.make_scanner is json.scanner.c_make_scanner)
print("NUMBER_RE pattern:", repr(json.scanner.NUMBER_RE.pattern))
print(
    "NUMBER_RE flags:",
    json.scanner.NUMBER_RE.flags,
    json.scanner.NUMBER_RE.flags == (re.VERBOSE | re.MULTILINE | re.DOTALL | re.UNICODE),
)
print("NUMBER_RE match:", json.scanner.NUMBER_RE.match("-42.5e-3").groups())

dec = json.JSONDecoder()
sc = json.scanner.make_scanner(dec)
print(
    "scanner attrs:",
    sc.strict,
    sc.object_hook,
    sc.object_pairs_hook,
    sc.parse_float is float,
    sc.parse_int is int,
    callable(sc.parse_constant),
)
try:
    sc.strict = False
    print("scanner readonly: NO-ERR")
except AttributeError:
    print("scanner readonly: AttributeError")

py_sc = json.scanner.py_make_scanner(dec)
for label, fn in (("c", sc), ("py", py_sc)):
    print(label, "vals:", fn('[1, -2.5, "ok", true, false, null, {"x": 3}]', 0))
    try:
        fn("}", 0)
        print(label, "stop: NO-ERR")
    except StopIteration as e:
        print(label, "stop:", e.value)

print("ALL_OK")
