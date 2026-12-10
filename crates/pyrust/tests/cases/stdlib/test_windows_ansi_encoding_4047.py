# Differential parity test for #4047 (N9): Windows ANSI code page default
# text/stdio encoding when utf8_mode == 0, plus cross-platform UTF-8 mode,
# encoding="locale", PYTHONUTF8, -X utf8, PYTHONIOENCODING, and
# PYTHONLEGACYWINDOWSSTDIO behavior.

import os
import subprocess
import sys
import tempfile

STRIP_ENV = (
    "PYTHONUTF8",
    "PYTHONIOENCODING",
    "PYTHONLEGACYWINDOWSSTDIO",
)

PROBE = r"""
import bz2, gzip, io, locale, lzma, os, pathlib, sys, tempfile

with tempfile.TemporaryDirectory() as d:
    p = os.path.join(d, "f.txt")
    with open(p, "w") as f:
        w_enc = f.encoding
        f.write("hello")
    with open(p, "r") as f:
        r_enc = f.encoding
        r_txt = f.read()
    with open(p, "r", encoding="locale") as f:
        loc_enc = f.encoding
    pp = pathlib.Path(d) / "p.txt"
    pp.write_text("world")
    p_txt = pp.read_text()
    tw_def = io.TextIOWrapper(io.BytesIO()).encoding
    tw_loc = io.TextIOWrapper(io.BytesIO(), encoding="locale").encoding
    with bz2.open(os.path.join(d, "a.bz2"), "wt") as f:
        bz2_def = f.encoding
    with bz2.open(os.path.join(d, "b.bz2"), "wt", encoding="locale") as f:
        bz2_loc = f.encoding
    with gzip.open(os.path.join(d, "a.gz"), "wt") as f:
        gz_def = f.encoding
    with gzip.open(os.path.join(d, "b.gz"), "wt", encoding="locale") as f:
        gz_loc = f.encoding
    with lzma.open(os.path.join(d, "a.xz"), "wt") as f:
        xz_def = f.encoding
    with lzma.open(os.path.join(d, "b.xz"), "wt", encoding="locale") as f:
        xz_loc = f.encoding

    print("utf8_mode:", sys.flags.utf8_mode)
    print("locale:", locale.getencoding(), locale.getpreferredencoding(False), locale.getpreferredencoding(True))
    print("text_encoding:", io.text_encoding(None), io.text_encoding("locale"), io.text_encoding("utf-8"))
    print("open:", w_enc, r_enc, loc_enc, r_txt, p_txt)
    print("tw:", tw_def, tw_loc)
    print("arch:", bz2_def, bz2_loc, gz_def, gz_loc, xz_def, xz_loc)
    print("stdio:", sys.stdin.encoding, sys.stdout.encoding, sys.stderr.encoding)
    print("stdio_err:", sys.stdin.errors, sys.stdout.errors, sys.stderr.errors)
    sys.stdout.reconfigure(encoding="locale")
    print("reconf_locale:", sys.stdout.encoding)
"""


def run_child(args, extra_env=None, input_bytes=None):
    env = {k: v for k, v in os.environ.items() if k.upper() not in STRIP_ENV}
    env["BROWSER"] = ""
    if extra_env:
        env.update(extra_env)
    return subprocess.run(
        [sys.executable, *args],
        env=env,
        input=input_bytes,
        capture_output=True,
    )


cases = [
    ("default", ["-c", PROBE], {}),
    ("-X utf8", ["-X", "utf8", "-c", PROBE], {}),
    ("-X utf8=1", ["-X", "utf8=1", "-c", PROBE], {}),
    ("-X utf8=0", ["-X", "utf8=0", "-c", PROBE], {}),
    ("PYTHONUTF8=1", ["-c", PROBE], {"PYTHONUTF8": "1"}),
    ("PYTHONUTF8=0", ["-c", PROBE], {"PYTHONUTF8": "0"}),
    ("PYTHONUTF8=1 -X utf8=0", ["-X", "utf8=0", "-c", PROBE], {"PYTHONUTF8": "1"}),
    ("PYTHONUTF8=0 -X utf8=1", ["-X", "utf8=1", "-c", PROBE], {"PYTHONUTF8": "0"}),
    ("PYTHONUTF8=1 -E", ["-E", "-c", PROBE], {"PYTHONUTF8": "1"}),
    ("PYTHONUTF8=1 -I", ["-I", "-c", PROBE], {"PYTHONUTF8": "1"}),
    ("PYTHONIOENCODING=latin-1:replace", ["-c", PROBE], {"PYTHONIOENCODING": "latin-1:replace"}),
    ("PYTHONIOENCODING=:ignore", ["-c", PROBE], {"PYTHONIOENCODING": ":ignore"}),
    ("PYTHONIOENCODING=:ignore -X utf8", ["-X", "utf8", "-c", PROBE], {"PYTHONIOENCODING": ":ignore"}),
    ("PYTHONLEGACYWINDOWSSTDIO=1", ["-c", PROBE], {"PYTHONLEGACYWINDOWSSTDIO": "1"}),
]

for label, args, extra_env in cases:
    res = run_child(args, extra_env=extra_env)
    print(f"=== {label} (rc={res.returncode}) ===")
    print(res.stdout.decode("ascii", errors="replace").replace("\r\n", "\n").rstrip("\n"))
    if res.stderr:
        print("STDERR:", res.stderr.decode("ascii", errors="replace").replace("\r\n", "\n").rstrip("\n"))

# Verify Windows ANSI code page matches _winapi.GetACP() and non-ASCII roundtrips
# through open(), pathlib, piped stdio, and error handlers.
ROUNDTRIP_PROBE = r"""
import codecs, locale, os, pathlib, sys, tempfile

enc = locale.getencoding()
if sys.platform == "win32":
    import _winapi
    acp = _winapi.GetACP()
    print("win_acp_match:", enc == f"cp{acp}")
    # Even after setlocale(LC_CTYPE, 'C'), Windows locale.getencoding() is still cp{acp}.
    old = locale.setlocale(locale.LC_CTYPE)
    try:
        locale.setlocale(locale.LC_CTYPE, "C")
        print("win_after_C:", locale.getencoding() == f"cp{acp}")
    finally:
        locale.setlocale(locale.LC_CTYPE, old)

# Pick a representative non-ASCII character encodable in the active locale encoding.
sample = None
for cand in ("\u3042", "\u00e9", "\u00a3", "A"):
    try:
        cand.encode(enc)
        sample = cand
        break
    except UnicodeEncodeError:
        pass

expected_raw = sample.encode(enc)
with tempfile.TemporaryDirectory() as d:
    p = os.path.join(d, "rt.txt")
    with open(p, "w") as f:
        f.write(sample)
    raw = open(p, "rb").read()
    with open(p, "r") as f:
        back = f.read()
    print("file_rt:", raw == expected_raw, back == sample)

    pp = pathlib.Path(d) / "p_rt.txt"
    pp.write_text(sample)
    print("pathlib_rt:", pp.read_bytes() == expected_raw, pp.read_text() == sample)

    # Error handlers when encoding an unrepresentable character in non-UTF-8 code pages.
    if codecs.lookup(enc).name != "utf-8":
        unencodable = "\U0001f600"
        for err in ("strict", "replace", "ignore", "backslashreplace", "xmlcharrefreplace"):
            ep = os.path.join(d, f"err_{err}.txt")
            try:
                with open(ep, "w", errors=err) as f:
                    f.write("a" + sample + unencodable + "b")
                eraw = open(ep, "rb").read()
                with open(ep, "r") as f:
                    eback = f.read()
                print("err", err, eraw == ("a" + sample + unencodable + "b").encode(enc, err), ascii(eback))
            except UnicodeEncodeError as e:
                print("err", err, "UnicodeEncodeError", e.encoding)
"""

res_rt = run_child(["-c", ROUNDTRIP_PROBE])
print(f"=== roundtrip (rc={res_rt.returncode}) ===")
print(res_rt.stdout.decode("ascii", errors="replace").replace("\r\n", "\n").rstrip("\n"))
if res_rt.stderr:
    print("STDERR:", res_rt.stderr.decode("ascii", errors="replace").replace("\r\n", "\n").rstrip("\n"))

# Verify piped stdin/stdout raw byte encoding in default mode vs -X utf8.
enc_probe = run_child(["-c", "import locale; print(locale.getencoding())"])
loc_enc = enc_probe.stdout.decode("ascii").strip()
sample = "A"
for cand in ("\u3042", "\u00e9", "\u00a3", "A"):
    try:
        cand.encode(loc_enc)
        sample = cand
        break
    except UnicodeEncodeError:
        pass

pipe_default = run_child(
    ["-c", "import sys; s = sys.stdin.read(); sys.stdout.write(s + '!')"],
    input_bytes=sample.encode(loc_enc),
)
print("pipe_default:", pipe_default.returncode, pipe_default.stdout == (sample + "!").encode(loc_enc))

pipe_utf8 = run_child(
    ["-X", "utf8", "-c", "import sys; s = sys.stdin.read(); sys.stdout.write(s + '!')"],
    input_bytes="\u3042\U0001f600".encode("utf-8"),
)
print("pipe_utf8:", pipe_utf8.returncode, pipe_utf8.stdout == "\u3042\U0001f600!".encode("utf-8"))
