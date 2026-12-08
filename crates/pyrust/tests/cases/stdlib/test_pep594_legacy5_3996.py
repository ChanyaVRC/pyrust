# CPython 3.12.3 differential parity tests for issue #3996 (U58b):
# Native PEP 594 legacy modules: mailcap, pipes, uu, xdrlib, and chunk.

import contextlib
import io
import os
import shlex
import struct
import sys
import tempfile
import warnings


def capture_stdout(fn):
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        res = fn()
    return res, buf.getvalue()


def capture_stderr(fn):
    buf = io.StringIO()
    with contextlib.redirect_stderr(buf):
        res = fn()
    return res, buf.getvalue()


def show_exc(label, fn):
    try:
        r = fn()
        print(label, "OK", repr(r))
    except Exception as e:
        print(label, type(e).__name__, repr(str(e)))


# ===========================================================================
# 1. Exact DeprecationWarning on import & module metadata
# ===========================================================================
print("== 1. Import warnings & metadata")
for mod_name in ("mailcap", "pipes", "uu", "xdrlib", "chunk"):
    sys.modules.pop(mod_name, None)

with warnings.catch_warnings(record=True) as recorded:
    warnings.simplefilter("always")
    import mailcap
    import pipes
    import uu
    import xdrlib
    import chunk

print(
    "import warnings:",
    [(w.category.__name__, str(w.message)) for w in recorded],
)
for mod in (mailcap, pipes, uu, xdrlib, chunk):
    print(
        mod.__name__,
        "__all__:",
        getattr(mod, "__all__", None),
        "dir:",
        sorted(a for a in dir(mod) if not a.startswith("__")),
    )


# ===========================================================================
# 2. mailcap
# ===========================================================================
print("== 2. mailcap")
print("UnsafeMailcapInput subclass Warning:", issubclass(mailcap.UnsafeMailcapInput, Warning))
print("_DEPRECATION_MSG:", repr(mailcap._DEPRECATION_MSG))

# parsefield & parseline
print("parsefield simple:", mailcap.parsefield("text/plain; cat %s", 0, 18))
print("parsefield escaped:", mailcap.parsefield(r"a\;b; c", 0, 7))
print("parseline empty:", mailcap.parseline("justonefield"))
print(
    "parseline full:",
    mailcap.parseline(r"text/plain ; less %s ; needsterminal ; test=exit 0 ; description=Hello\;World ; description=Ignored"),
)

# _readmailcapfile & readmailcapfile
sample_mailcap = """
# Comment line

text/plain; cat %s; copiousoutput
image/jpeg; \\
    display %s; \\
    description="JPEG image"
TEXT / HTML ; lynx %s ; nametemplate=%s.html
text/*; fallback %s; test=exit 0
application/x-bad; bad %s; test=exit 1
application/x-bad; good %s; test=exit 0
"""

with warnings.catch_warnings(record=True) as rw:
    warnings.simplefilter("always")
    caps_no_lineno = mailcap.readmailcapfile(io.StringIO(sample_mailcap))
print("readmailcapfile warnings:", [(w.category.__name__, str(w.message)) for w in rw])
print("readmailcapfile keys:", sorted(caps_no_lineno.keys()))
print("readmailcapfile text/html:", caps_no_lineno["text/html"])
print("readmailcapfile image/jpeg:", caps_no_lineno["image/jpeg"])

caps_with_lineno, final_lineno = mailcap._readmailcapfile(io.StringIO(sample_mailcap), 0)
print("_readmailcapfile final_lineno:", final_lineno)
print("lineno_sort_key:", mailcap.lineno_sort_key({"lineno": 5}), mailcap.lineno_sort_key({"view": "cat"}))

# lookup
print("lookup text/plain:", mailcap.lookup(caps_with_lineno, "text/plain"))
print("lookup text/plain key=copiousoutput:", mailcap.lookup(caps_with_lineno, "text/plain", "copiousoutput"))
print("lookup text/plain key=missing:", mailcap.lookup(caps_with_lineno, "text/plain", "missing"))
print("lookup text/csv (wildcard):", mailcap.lookup(caps_with_lineno, "text/csv"))

# findparam & subst
plist = ["charset=utf-8", "Boundary=abc123", "bad=a;rm -rf /"]
print(
    "findparam:",
    mailcap.findparam("CHARSET", plist),
    mailcap.findparam("boundary", plist),
    mailcap.findparam("missing", plist),
)
print(
    "subst basic:",
    mailcap.subst(r"cmd %s %t %{charset} %% \%s %x \\", "text/plain", "file.txt", plist),
)
show_exc("subst trailing %:", lambda: mailcap.subst("abc%", "text/plain", "f"))

with warnings.catch_warnings(record=True) as sw:
    warnings.simplefilter("always")
    r_unsafe_mime = mailcap.subst("view %t", "text/plain;evil", "file.txt", plist)
    r_unsafe_param = mailcap.subst("view %{bad}", "text/plain", "file.txt", plist)
print("subst unsafe results:", r_unsafe_mime, r_unsafe_param)
print("subst unsafe warnings:", [(w.category.__name__, str(w.message)) for w in sw])

# findmatch
print("findmatch text/plain:", mailcap.findmatch(caps_with_lineno, "text/plain", filename="hello.txt"))
print("findmatch kwargs:", mailcap.findmatch(caps=caps_with_lineno, MIMEtype="text/plain", key="view", filename="kw.txt", plist=["a=1"]))
print("lookup kwargs:", mailcap.lookup(caps=caps_with_lineno, MIMEtype="text/plain", key="view"))
print("subst kwargs:", mailcap.subst(field="v %s %t %{a}", MIMEtype="text/plain", filename="kw.txt", plist=["a=ok"]))
print("findmatch text/csv:", mailcap.findmatch(caps_with_lineno, "text/csv", filename="a.csv"))
print("findmatch test skip:", mailcap.findmatch(caps_with_lineno, "application/x-bad", filename="x.bin"))
print("findmatch missing:", mailcap.findmatch(caps_with_lineno, "audio/mpeg", filename="a.mp3"))

with warnings.catch_warnings(record=True) as fw:
    warnings.simplefilter("always")
    r_unsafe_fn = mailcap.findmatch(caps_with_lineno, "text/plain", filename="a;b")
print("findmatch unsafe filename:", r_unsafe_fn, [(w.category.__name__, str(w.message)) for w in fw])

# listmailcapfiles & getcaps with MAILCAPS
old_mailcaps = os.environ.get("MAILCAPS")
old_home = os.environ.get("HOME")
try:
    os.environ["MAILCAPS"] = os.pathsep.join(["/one/mc", "/two/mc"])
    print("listmailcapfiles MAILCAPS:", mailcap.listmailcapfiles())
    del os.environ["MAILCAPS"]
    os.environ["HOME"] = "/fakehome"
    print("listmailcapfiles HOME:", mailcap.listmailcapfiles())
    del os.environ["HOME"]
    print("listmailcapfiles no HOME:", mailcap.listmailcapfiles())

    with tempfile.TemporaryDirectory() as td:
        mc1 = os.path.join(td, "mc1")
        mc2 = os.path.join(td, "mc2")
        with open(mc1, "w", encoding="utf-8") as f:
            f.write("text/plain; first %s\n")
        with open(mc2, "w", encoding="utf-8") as f:
            f.write("text/plain; second %s\nimage/png; showpng %s\n")
        os.environ["MAILCAPS"] = os.pathsep.join([mc1, os.path.join(td, "missing"), mc2])
        gc = mailcap.getcaps()
        print("getcaps merged:", sorted(gc.keys()), gc["text/plain"], gc["image/png"])
        _, show_out = capture_stdout(lambda: mailcap.show(gc))
        print("show output has headers:", "Mailcap files:" in show_out, "Mailcap entries:" in show_out, "showpng %s" in show_out)
finally:
    if old_mailcaps is None:
        if "MAILCAPS" in os.environ:
            del os.environ["MAILCAPS"]
    else:
        os.environ["MAILCAPS"] = old_mailcaps
    if old_home is None:
        if "HOME" in os.environ:
            del os.environ["HOME"]
    else:
        os.environ["HOME"] = old_home


# ===========================================================================
# 3. pipes
# ===========================================================================
print("== 3. pipes")
print(
    "pipes constants:",
    pipes.FILEIN_FILEOUT,
    pipes.STDIN_FILEOUT,
    pipes.FILEIN_STDOUT,
    pipes.STDIN_STDOUT,
    pipes.SOURCE,
    pipes.SINK,
    pipes.stepkinds,
)
print("pipes.quote is shlex.quote:", pipes.quote is shlex.quote)
print("pipes.quote test:", pipes.quote("a b'c"))

t = pipes.Template()
print("empty template:", repr(t), t.steps, t.debugging)
print("empty makepipeline:", repr(t.makepipeline("in.txt", "out.txt")))

t.append("tr a-z A-Z", pipes.STDIN_STDOUT)
t.prepend("cat", pipes.STDIN_STDOUT)
print("2-step repr:", repr(t))
print("2-step makepipeline:", repr(t.makepipeline("in file.txt", "out.txt")))

t2 = t.clone()
t2.debug(True)
t2.append("wc -l", pipes.STDIN_STDOUT)
print("clone independence:", len(t.steps), len(t2.steps), t.debugging, t2.debugging)
dbg_res, dbg_out = capture_stdout(lambda: t2.makepipeline("a", "b"))
print("debug makepipeline:", repr(dbg_res), "stdout:", repr(dbg_out))

t.reset()
print("after reset:", repr(t), t.steps)

# SOURCE and SINK
ts = pipes.Template()
ts.prepend("echo hi", pipes.SOURCE)
ts.append("tee /dev/null", pipes.SINK)
print("source+sink makepipeline:", repr(ts.makepipeline("", "")))
print("direct makepipeline:", repr(pipes.makepipeline("in.dat", [("sort", "--"), ("uniq", "--")], "out.dat")))

# Error cases for append / prepend / open
te = pipes.Template()
show_exc("append non-str:", lambda: te.append(123, pipes.STDIN_STDOUT))
show_exc("append bad kind:", lambda: te.append("cat", "xx"))
show_exc("append SOURCE:", lambda: te.append("echo hi", pipes.SOURCE))
show_exc("append missing $IN:", lambda: te.append("cat $INPUT", pipes.FILEIN_STDOUT))
show_exc("append missing $OUT:", lambda: te.append("cat > $OUTPUT", pipes.STDIN_FILEOUT))
te.append("cat", pipes.SINK)
show_exc("append after SINK:", lambda: te.append("cat", pipes.STDIN_STDOUT))
show_exc("open_r ends SINK:", lambda: te.open("f", "r"))
show_exc("open bad rw:", lambda: te.open("f", "a"))

tp = pipes.Template()
show_exc("prepend non-str:", lambda: tp.prepend(123, pipes.STDIN_STDOUT))
show_exc("prepend bad kind:", lambda: tp.prepend("cat", "zz"))
show_exc("prepend SINK:", lambda: tp.prepend("cat", pipes.SINK))
show_exc("prepend missing $IN:", lambda: tp.prepend("cp $INPUT $OUT", pipes.FILEIN_FILEOUT))
show_exc("prepend missing $OUT:", lambda: tp.prepend("cp $IN $OUTPUT", pipes.FILEIN_FILEOUT))
tp.prepend("echo hi", pipes.SOURCE)
show_exc("prepend before SOURCE:", lambda: tp.prepend("cat", pipes.STDIN_STDOUT))
show_exc("open_w begins SOURCE:", lambda: tp.open("f", "w"))

# File-based pipeline with mocked tempfile.mkstemp & os.close for deterministic parity
orig_mkstemp = pipes.tempfile.mkstemp
orig_close = pipes.os.close
counter = [0]
closed_fds = []


def fake_mkstemp():
    counter[0] += 1
    return (100 + counter[0], f"/tmp/fake_{counter[0]}")


def fake_close(fd):
    closed_fds.append(fd)


pipes.tempfile.mkstemp = fake_mkstemp
pipes.os.close = fake_close
try:
    tf = pipes.Template()
    tf.append("tool1 $IN $OUT", pipes.FILEIN_FILEOUT)
    tf.append("filter2", pipes.STDIN_STDOUT)
    tf.append("tool3 > $OUT", pipes.STDIN_FILEOUT)
    print("file pipeline (in+out):", repr(tf.makepipeline("src.dat", "dst.dat")))
    print("file pipeline (stdin/stdout):", repr(tf.makepipeline("", "")))
    print("closed fds:", closed_fds)
finally:
    pipes.tempfile.mkstemp = orig_mkstemp
    pipes.os.close = orig_close

# Empty template open() reads/writes real files directly
with tempfile.TemporaryDirectory() as td:
    pfile = os.path.join(td, "direct.txt")
    et = pipes.Template()
    with et.open(pfile, "w") as f:
        f.write("hello pipes\n")
    with et.open(pfile, "r") as f:
        print("empty open roundtrip:", repr(f.read()))


# ===========================================================================
# 4. uu
# ===========================================================================
print("== 4. uu")
print("uu.Error subclass Exception:", issubclass(uu.Error, Exception))

for label, payload, backtick in [
    ("empty", b"", False),
    ("empty_bt", b"", True),
    ("short", b"Hello, world!", False),
    ("short_bt", b"Hello, world!", True),
    ("exact45", bytes(range(45)), False),
    ("all256", bytes(range(256)), False),
    ("all256_bt", bytes(range(256)), True),
]:
    enc = io.BytesIO()
    uu.encode(io.BytesIO(payload), enc, name="sample.bin", mode=0o644, backtick=backtick)
    encoded_bytes = enc.getvalue()
    dec = io.BytesIO()
    uu.decode(io.BytesIO(encoded_bytes), dec)
    assert dec.getvalue() == payload
    print(f"uu {label}:", len(encoded_bytes), encoded_bytes.splitlines()[0], encoded_bytes.splitlines()[-2:])

# Escaping \n and \r in name
enc_nl = io.BytesIO()
uu.encode(io.BytesIO(b"abc"), enc_nl, name="a\nb\rc", mode=0o755)
print("uu name escape header:", enc_nl.getvalue().splitlines()[0])

# Decode skips junk lines before valid begin
junk_prefixed = b"preamble\nbegin notoctal foo\n" + enc_nl.getvalue()
dec_junk = io.BytesIO()
uu.decode(io.BytesIO(junk_prefixed), dec_junk)
print("uu junk prefix decoded:", dec_junk.getvalue())

# Error cases
show_exc("uu no begin:", lambda: uu.decode(io.BytesIO(b"nothing here\n"), io.BytesIO()))
show_exc("uu truncated:", lambda: uu.decode(io.BytesIO(b"begin 644 f\n#8V%T\n"), io.BytesIO()))

# Broken uuencoder trailing garbage workaround (quiet=False vs quiet=True)
broken_uu = b"begin 644 f\n#8V%TXXXX\n \nend\n"
dec_b1 = io.BytesIO()
_, err1 = capture_stderr(lambda: uu.decode(io.BytesIO(broken_uu), dec_b1, quiet=False))
dec_b2 = io.BytesIO()
_, err2 = capture_stderr(lambda: uu.decode(io.BytesIO(broken_uu), dec_b2, quiet=True))
print("uu broken workaround:", dec_b1.getvalue(), "stderr1:", repr(err1), "val2:", dec_b2.getvalue(), "stderr2:", repr(err2))

# File path encode/decode + overwrite & traversal checks
with tempfile.TemporaryDirectory() as td:
    src = os.path.join(td, "input.bin")
    enc_path = os.path.join(td, "encoded.uu")
    dst = os.path.join(td, "output.bin")
    with open(src, "wb") as f:
        f.write(b"file-based uu payload\x00\xff")
    uu.encode(src, enc_path, mode=0o600)
    uu.decode(enc_path, dst)
    with open(dst, "rb") as f:
        print("uu file roundtrip:", f.read())

    # out_file=None writes into cwd, refuses overwrite and directory traversal
    old_cwd = os.getcwd()
    try:
        os.chdir(td)
        auto_uu = io.BytesIO()
        uu.encode(io.BytesIO(b"auto-out"), auto_uu, name="auto_created.bin", mode=0o644)
        uu.decode(io.BytesIO(auto_uu.getvalue()))
        with open(os.path.join(td, "auto_created.bin"), "rb") as f:
            print("uu auto out_file:", f.read())
        show_exc("uu overwrite:", lambda: uu.decode(io.BytesIO(auto_uu.getvalue())))

        trav_uu = b"begin 644 ../escape.txt\n \nend\n"
        show_exc("uu traversal ..:", lambda: uu.decode(io.BytesIO(trav_uu)))
        abs_uu = b"begin 644 /abs_escape.txt\n \nend\n"
        show_exc("uu traversal /:", lambda: uu.decode(io.BytesIO(abs_uu)))
    finally:
        os.chdir(old_cwd)


# ===========================================================================
# 5. xdrlib
# ===========================================================================
print("== 5. xdrlib")
xe = xdrlib.Error("boom")
xce = xdrlib.ConversionError("bad val")
print("Error:", repr(xe), str(xe), xe.msg, xe.args, issubclass(xdrlib.ConversionError, xdrlib.Error))
print("ConversionError:", repr(xce), str(xce), xce.msg, xce.args)

P = xdrlib.Packer
U = xdrlib.Unpacker
print(
    "Packer aliases:",
    P.get_buf is P.get_buffer,
    P.pack_enum is P.pack_int,
    P.pack_hyper is P.pack_uhyper,
    P.pack_fopaque is P.pack_fstring,
    P.pack_opaque is P.pack_string,
    P.pack_bytes is P.pack_string,
)
print(
    "Unpacker aliases:",
    U.unpack_enum is U.unpack_int,
    U.unpack_fopaque is U.unpack_fstring,
    U.unpack_opaque is U.unpack_string,
    U.unpack_bytes is U.unpack_string,
)

p = xdrlib.Packer()
p.pack_uint(0)
p.pack_uint(42)
p.pack_uint(0xFFFFFFFF)
p.pack_int(-123456)
p.pack_enum(7)
p.pack_bool(True)
p.pack_bool(False)
p.pack_uhyper(0xCAFEBABE12345678)
p.pack_hyper(-0x123456789ABCDEF)
p.pack_hyper(0x7FFFFFFFFFFFFFFF)
p.pack_hyper(-0x8000000000000000)
p.pack_float(1.5)
p.pack_double(-3.25)
p.pack_fstring(5, b"hello world")
p.pack_fopaque(3, b"x")
p.pack_string(b"variable")
p.pack_opaque(b"opq")
p.pack_bytes(b"")
p.pack_list([10, 20, 30], p.pack_int)
p.pack_farray(3, [1, 2, 3], p.pack_uint)
p.pack_array([b"aa", b"bbb"], p.pack_string)

buf = p.get_buffer()
assert buf == p.get_buf()
print("packed len:", len(buf))

u = xdrlib.Unpacker(buf)
print("unpack_uint:", u.unpack_uint(), u.unpack_uint(), u.unpack_uint())
print("unpack_int/enum:", u.unpack_int(), u.unpack_enum())
print("unpack_bool:", u.unpack_bool(), u.unpack_bool())
print("unpack_uhyper:", hex(u.unpack_uhyper()))
print("unpack_hyper:", u.unpack_hyper(), u.unpack_hyper(), u.unpack_hyper())
print("unpack_float/double:", u.unpack_float(), u.unpack_double())
print("unpack_fstring/fopaque:", u.unpack_fstring(5), u.unpack_fopaque(3))
print("unpack_string/opaque/bytes:", u.unpack_string(), u.unpack_opaque(), u.unpack_bytes())
print("unpack_list:", u.unpack_list(u.unpack_int))
print("unpack_farray:", u.unpack_farray(3, u.unpack_uint))
print("unpack_array:", u.unpack_array(u.unpack_string))
print("pos at end:", u.get_position(), u.get_buffer() == buf)
u.done()

# set_position & done() with unextracted data
u.set_position(4)
print("re-read at pos 4:", u.unpack_uint(), "new pos:", u.get_position())
show_exc("done unextracted:", u.done)

# reset
p.reset()
print("after packer reset:", p.get_buffer())
u.reset(b"\x00\x00\x00\x05")
print("after unpacker reset:", u.get_position(), u.unpack_int())

# Errors & conversion errors
p2 = xdrlib.Packer()
for label, fn in [
    ("pack_uint -1", lambda: p2.pack_uint(-1)),
    ("pack_int overflow", lambda: p2.pack_int(1 << 40)),
    ("pack_uhyper str", lambda: p2.pack_uhyper("abc")),
    ("pack_float str", lambda: p2.pack_float("abc")),
    ("pack_double str", lambda: p2.pack_double("abc")),
    ("pack_fstring neg", lambda: p2.pack_fstring(-1, b"abc")),
    ("pack_farray wrong len", lambda: p2.pack_farray(2, [1], p2.pack_int)),
]:
    try:
        fn()
    except Exception as ex:
        print(
            label,
            type(ex).__name__,
            repr(str(ex)),
            "suppress:",
            ex.__suppress_context__,
            "cause:",
            ex.__cause__,
        )

# Unpacker errors & position semantics
u_eof = xdrlib.Unpacker(b"\x00\x01")
show_exc("unpack_uint eof:", u_eof.unpack_uint)
print("pos after unpack_uint eof:", u_eof.get_position())

u_fs = xdrlib.Unpacker(b"abc")
show_exc("unpack_fstring neg:", lambda: u_fs.unpack_fstring(-1))
show_exc("unpack_fstring eof:", lambda: u_fs.unpack_fstring(4))
print("pos after unpack_fstring eof:", u_fs.get_position())

u_badlist = xdrlib.Unpacker(struct.pack(">L", 2))
show_exc("unpack_list bad tag:", lambda: u_badlist.unpack_list(u_badlist.unpack_int))


# Custom raise_conversion_error decorator
class CustomPacker(xdrlib.Packer):
    @xdrlib.raise_conversion_error
    def pack_short(self, x):
        """pack a short"""
        return struct.pack(">h", x)


cp = CustomPacker()
print(
    "decorated method:",
    CustomPacker.pack_short.__name__,
    CustomPacker.pack_short.__doc__,
    cp.pack_short(12),
)
show_exc("decorated struct.error:", lambda: cp.pack_short(999999))


@xdrlib.raise_conversion_error
def standalone_pack(self_obj, val):
    return struct.pack(">B", val)


print("standalone decorated:", standalone_pack.__name__, standalone_pack(None, 255))
show_exc("standalone decorated err:", lambda: standalone_pack(None, 256))

# Empty list/array & fstring padding lengths 0..4
p_empty = xdrlib.Packer()
p_empty.pack_list([], p_empty.pack_int)
p_empty.pack_array([], p_empty.pack_int)
p_empty.pack_farray(0, [], p_empty.pack_int)
for flen in range(5):
    p_empty.pack_fstring(flen, b"abcdef")
u_empty = xdrlib.Unpacker(p_empty.get_buffer())
print(
    "empty collections:",
    u_empty.unpack_list(u_empty.unpack_int),
    u_empty.unpack_array(u_empty.unpack_int),
    u_empty.unpack_farray(0, u_empty.unpack_int),
    [u_empty.unpack_fstring(flen) for flen in range(5)],
)
u_empty.done()


# ===========================================================================
# 6. chunk
# ===========================================================================
print("== 6. chunk")


def make_chunk(cid, data, bigendian=True, align=True, inclheader=False):
    fmt = ">L" if bigendian else "<L"
    sz = len(data) + (8 if inclheader else 0)
    pad = b"\x00" if (align and (len(data) & 1)) else b""
    return cid + struct.pack(fmt, sz) + data + pad


# Big-endian aligned multi-chunk stream
stream = io.BytesIO(
    make_chunk(b"FORM", b"ABCDE") + make_chunk(b"DATA", b"1234")
)
c1 = chunk.Chunk(stream)
print(
    "c1 attrs:",
    c1.getname(),
    c1.getsize(),
    c1.chunkname,
    c1.chunksize,
    c1.size_read,
    c1.align,
    c1.offset,
    c1.seekable,
    c1.closed,
    c1.isatty(),
    c1.file is stream,
)
print("c1 read(2):", c1.read(2), "tell:", c1.tell())
c1.seek(1)
print("c1 seek(1) read(2):", c1.read(2), "tell:", c1.tell())
c1.seek(-2, 2)
print("c1 seek(-2, 2) read():", c1.read(), "tell:", c1.tell(), "eof read:", c1.read())
c1.seek(0, 0)
c1.seek(2, 1)
print("c1 seek(2, 1) tell:", c1.tell())
show_exc("c1 seek oob neg:", lambda: c1.seek(-1))
show_exc("c1 seek oob hi:", lambda: c1.seek(6))
c1.close()
c1.close()  # idempotent
print("c1 closed:", c1.closed)
show_exc("c1 read closed:", c1.read)
show_exc("c1 tell closed:", c1.tell)
show_exc("c1 seek closed:", lambda: c1.seek(0))
show_exc("c1 isatty closed:", c1.isatty)
show_exc("c1 skip closed:", c1.skip)

c2 = chunk.Chunk(stream)
print("c2 after c1:", c2.getname(), c2.getsize(), c2.read())

# Little-endian, inclheader=True, align=False
le_stream = io.BytesIO(
    make_chunk(b"RIFF", b"123", bigendian=False, align=False, inclheader=True)
    + make_chunk(b"ZERO", b"", bigendian=False, align=False, inclheader=True)
    + make_chunk(b"NEXT", b"xy", bigendian=False, align=False, inclheader=True)
)
cle1 = chunk.Chunk(le_stream, align=False, bigendian=False, inclheader=True)
print("cle1:", cle1.getname(), cle1.getsize(), cle1.read(0))
cle1.skip()
cle_zero = chunk.Chunk(le_stream, align=False, bigendian=False, inclheader=True)
print("cle_zero:", cle_zero.getname(), cle_zero.getsize(), cle_zero.read())
cle2 = chunk.Chunk(le_stream, align=False, bigendian=False, inclheader=True)
print("cle2:", cle2.getname(), cle2.getsize(), cle2.read())

# Nested chunk inside a chunk
inner = make_chunk(b"SUB1", b"hi!")
outer = make_chunk(b"OUTR", inner)
c_out = chunk.Chunk(io.BytesIO(outer))
c_in = chunk.Chunk(c_out)
print("nested:", c_out.getname(), c_in.getname(), c_in.getsize(), c_in.read())


# Non-seekable stream
class NonSeekable:
    def __init__(self, data):
        self._buf = io.BytesIO(data)

    def read(self, n=-1):
        return self._buf.read(n)


ns_data = make_chunk(b"NS01", b"abcde") + make_chunk(b"NS02", b"zz")
ns_stream = NonSeekable(ns_data)
cns1 = chunk.Chunk(ns_stream)
print("non-seekable:", cns1.seekable, hasattr(cns1, "offset"), cns1.getname(), cns1.getsize())
show_exc("non-seekable seek:", lambda: cns1.seek(0))
cns1.skip()
cns2 = chunk.Chunk(ns_stream)
print("non-seekable next:", cns2.getname(), cns2.getsize(), cns2.read())

# EOFError cases
show_exc("chunk eof empty:", lambda: chunk.Chunk(io.BytesIO(b"")))
show_exc("chunk eof short name:", lambda: chunk.Chunk(io.BytesIO(b"AB")))
show_exc("chunk eof short size:", lambda: chunk.Chunk(io.BytesIO(b"ABCD\x00\x01")))
c_trunc = chunk.Chunk(NonSeekable(b"TRNC\x00\x00\x00\x0a123"))
show_exc("chunk skip eof:", c_trunc.skip)

# Issue #3996 reproducer
p_rep = xdrlib.Packer()
p_rep.pack_int(42)
assert xdrlib.Unpacker(p_rep.get_buffer()).unpack_int() == 42
print("issue #3996 reproducer OK")
