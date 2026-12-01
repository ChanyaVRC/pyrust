"""Comprehensive CPython 3.12.3 parity tests for native Rust `tarfile` (issue #3649)."""

import contextlib
import io
import os
import pathlib
import shutil
import tarfile
import tempfile
import warnings


def catch(fn, *args, **kwargs):
    try:
        return ("OK", fn(*args, **kwargs))
    except Exception as exc:
        return (type(exc).__name__, isinstance(exc, tarfile.TarError))


# ===========================================================================
# 1. Constants, __all__, docstrings, and full exception hierarchy
# ===========================================================================
print("=== 1. metadata & hierarchy ===")
print(
    "constants:",
    tarfile.BLOCKSIZE,
    tarfile.RECORDSIZE,
    tarfile.NUL,
    tarfile.POSIX_MAGIC,
    tarfile.GNU_MAGIC,
    tarfile.USTAR_FORMAT,
    tarfile.GNU_FORMAT,
    tarfile.PAX_FORMAT,
    tarfile.DEFAULT_FORMAT == tarfile.PAX_FORMAT,
    isinstance(tarfile.ENCODING, str) and len(tarfile.ENCODING) > 0,
)
print(
    "types:",
    tarfile.REGTYPE,
    tarfile.AREGTYPE,
    tarfile.LNKTYPE,
    tarfile.SYMTYPE,
    tarfile.CHRTYPE,
    tarfile.BLKTYPE,
    tarfile.DIRTYPE,
    tarfile.FIFOTYPE,
    tarfile.CONTTYPE,
    tarfile.GNUTYPE_LONGNAME,
    tarfile.GNUTYPE_LONGLINK,
    tarfile.GNUTYPE_SPARSE,
    tarfile.XHDTYPE,
    tarfile.XGLTYPE,
    tarfile.SOLARIS_XHDTYPE,
)

expected_all = [
    "TarFile",
    "TarInfo",
    "is_tarfile",
    "TarError",
    "ReadError",
    "CompressionError",
    "StreamError",
    "ExtractError",
    "HeaderError",
    "ENCODING",
    "USTAR_FORMAT",
    "GNU_FORMAT",
    "PAX_FORMAT",
    "DEFAULT_FORMAT",
    "open",
    "fully_trusted_filter",
    "data_filter",
    "tar_filter",
    "FilterError",
    "AbsoluteLinkError",
    "OutsideDestinationError",
    "SpecialFileError",
    "AbsolutePathError",
    "LinkOutsideDestinationError",
]
print("__all__ exact:", tarfile.__all__ == expected_all)
print("open alias:", tarfile.open == tarfile.TarFile.open)
print(
    "docs present:",
    bool(tarfile.__doc__),
    bool(tarfile.TarFile.__doc__),
    bool(tarfile.TarInfo.__doc__),
    bool(tarfile.TarError.__doc__),
    bool(tarfile.TarFile.open.__doc__),
    bool(tarfile.is_tarfile.__doc__),
)

# Full 17-class exception hierarchy
exc_checks = [
    (tarfile.TarError, Exception),
    (tarfile.ExtractError, tarfile.TarError),
    (tarfile.ReadError, tarfile.TarError),
    (tarfile.CompressionError, tarfile.TarError),
    (tarfile.StreamError, tarfile.TarError),
    (tarfile.HeaderError, tarfile.TarError),
    (tarfile.EmptyHeaderError, tarfile.HeaderError),
    (tarfile.TruncatedHeaderError, tarfile.HeaderError),
    (tarfile.EOFHeaderError, tarfile.HeaderError),
    (tarfile.InvalidHeaderError, tarfile.HeaderError),
    (tarfile.SubsequentHeaderError, tarfile.HeaderError),
    (tarfile.FilterError, tarfile.TarError),
    (tarfile.AbsolutePathError, tarfile.FilterError),
    (tarfile.OutsideDestinationError, tarfile.FilterError),
    (tarfile.SpecialFileError, tarfile.FilterError),
    (tarfile.AbsoluteLinkError, tarfile.FilterError),
    (tarfile.LinkOutsideDestinationError, tarfile.FilterError),
]
print(
    "hierarchy ok:",
    all(issubclass(sub, base) and sub.__module__ == "tarfile" for sub, base in exc_checks),
)


# ===========================================================================
# 2. Low-level helpers (stn, nts, nti, itn, calc_chksums) & TarInfo
# ===========================================================================
print("=== 2. TarInfo & headers ===")
print("stn:", tarfile.stn("abc", 6, "ascii", "strict"))
print("nts:", tarfile.nts(b"hello\x00world", "utf-8", "strict"))
print("itn/nti oct:", tarfile.nti(tarfile.itn(0o755, 8, tarfile.USTAR_FORMAT)) == 0o755)
big_num = 1 << 40
gnu_field = tarfile.itn(big_num, 12, tarfile.GNU_FORMAT)
print("itn/nti gnu big:", gnu_field[0] == 0x80, tarfile.nti(gnu_field) == big_num)
neg_field = tarfile.itn(-42, 8, tarfile.GNU_FORMAT)
print("itn/nti gnu neg:", neg_field[0] == 0xFF, tarfile.nti(neg_field) == -42)
print("itn ustar overflow:", catch(tarfile.itn, big_num, 12, tarfile.USTAR_FORMAT))

ti = tarfile.TarInfo("dir/file.txt")
ti.size = 123
ti.mode = 0o100755
ti.mtime = 1700000000
ti.uid = 1000
ti.gid = 1000
ti.uname = "alice"
ti.gname = "staff"
ti.pax_headers = {"custom.key": "val1"}
print("path alias:", ti.path == "dir/file.txt", ti.linkpath == "")
ti.path = "dir/renamed.txt"
ti.linkpath = "target.txt"
print("path/linkpath setter:", ti.name == "dir/renamed.txt", ti.linkname == "target.txt")
ti.linkname = ""

info_dict = ti.get_info()
print(
    "get_info:",
    info_dict["name"],
    oct(info_dict["mode"]),
    info_dict["size"],
    info_dict["uname"],
    info_dict["gname"],
)
print("repr prefix:", repr(ti).startswith("<TarInfo 'dir/renamed.txt' at 0x"))

# TarInfo.replace() deep vs shallow and setting fields to None
ti_deep = ti.replace(name="copy.txt", uid=None, mode=0o600, deep=True)
ti_deep.pax_headers["custom.key"] = "mutated"
print(
    "replace deep:",
    ti_deep.name == "copy.txt",
    ti_deep.uid is None,
    ti_deep.mode == 0o600,
    ti.pax_headers["custom.key"] == "val1",
    ti.name == "dir/renamed.txt",
)
ti_shallow = ti.replace(mtime=42, deep=False)
ti_shallow.pax_headers["shared"] = "yes"
print("replace shallow:", ti_shallow.mtime == 42, ti.pax_headers.get("shared") == "yes")

# Predicates for all types
for label, tconst, pred in [
    ("reg", tarfile.REGTYPE, "isreg"),
    ("areg", tarfile.AREGTYPE, "isfile"),
    ("dir", tarfile.DIRTYPE, "isdir"),
    ("sym", tarfile.SYMTYPE, "issym"),
    ("lnk", tarfile.LNKTYPE, "islnk"),
    ("chr", tarfile.CHRTYPE, "ischr"),
    ("blk", tarfile.BLKTYPE, "isblk"),
    ("fifo", tarfile.FIFOTYPE, "isfifo"),
]:
    m = tarfile.TarInfo(label)
    m.type = tconst
    print(f"pred {label}:", getattr(m, pred)(), m.isdev(), m.issparse())

# tobuf / frombuf round-trip + error cases
raw_hdr = ti.tobuf(tarfile.USTAR_FORMAT)
print("ustar tobuf len:", len(raw_hdr))
parsed = tarfile.TarInfo.frombuf(raw_hdr, "utf-8", "surrogateescape")
print("frombuf roundtrip:", parsed.name, oct(parsed.mode), parsed.size, parsed.uname, parsed.gname)
print("frombuf empty:", catch(tarfile.TarInfo.frombuf, b"", "utf-8", "strict"))
print("frombuf trunc:", catch(tarfile.TarInfo.frombuf, b"short", "utf-8", "strict"))
print("frombuf eof:", catch(tarfile.TarInfo.frombuf, b"\x00" * 512, "utf-8", "strict"))
bad_hdr = bytearray(raw_hdr)
bad_hdr[0] ^= 0xFF
print("frombuf bad chksum:", catch(tarfile.TarInfo.frombuf, bytes(bad_hdr), "utf-8", "strict"))


# ===========================================================================
# 3. Formats: USTAR (prefix split), GNU (longname/longlink), PAX (unicode/float/global)
# ===========================================================================
print("=== 3. USTAR / GNU / PAX formats ===")
# USTAR prefix split (>100 chars total, <=155 prefix + <=100 name)
ustar_split_name = ("sub_" + "p" * 60) + "/" + ("file_" + "q" * 50 + ".txt")
ubuf = io.BytesIO()
with tarfile.open(fileobj=ubuf, mode="w:", format=tarfile.USTAR_FORMAT) as tf:
    u = tarfile.TarInfo(ustar_split_name)
    u.size = 5
    tf.addfile(u, io.BytesIO(b"ustar"))
ubuf.seek(0)
with tarfile.open(fileobj=ubuf, mode="r:") as tf:
    print("ustar split ok:", tf.getnames() == [ustar_split_name], tf.extractfile(ustar_split_name).read())

# USTAR name too long (no valid split)
too_long = "x" * 120
print("ustar too long:", catch(tarfile.TarInfo(too_long).tobuf, tarfile.USTAR_FORMAT))

# GNU longname + longlink
gnu_long_name = "gnu_dir/" + "n" * 130 + ".txt"
gnu_long_link = "gnu_dir/" + "l" * 130 + ".txt"
gbuf = io.BytesIO()
with tarfile.open(fileobj=gbuf, mode="w:", format=tarfile.GNU_FORMAT) as tf:
    g1 = tarfile.TarInfo(gnu_long_name)
    g1.size = 7
    tf.addfile(g1, io.BytesIO(b"gnu-txt"))
    g2 = tarfile.TarInfo("gnu_sym")
    g2.type = tarfile.SYMTYPE
    g2.linkname = gnu_long_link
    tf.addfile(g2)
gbuf.seek(0)
with tarfile.open(fileobj=gbuf, mode="r:") as tf:
    m1 = tf.getmember(gnu_long_name)
    m2 = tf.getmember("gnu_sym")
    print(
        "gnu long ok:",
        m1.name == gnu_long_name,
        tf.extractfile(m1).read() == b"gnu-txt",
        m2.issym(),
        m2.linkname == gnu_long_link,
    )

# PAX global headers + per-member custom pax_headers + float mtime + unicode
pbuf = io.BytesIO()
with tarfile.open(
    fileobj=pbuf,
    mode="w:",
    format=tarfile.PAX_FORMAT,
    pax_headers={"global.tag": "v1"},
) as tf:
    p1 = tarfile.TarInfo("uni/\u00e9t\u00e9_" + "k" * 105 + ".txt")
    p1.size = 6
    p1.mtime = 1700000123.5
    p1.uname = "\u592a\u90ce"
    p1.pax_headers = {"member.note": "hello"}
    tf.addfile(p1, io.BytesIO(b"pax123"))
pbuf.seek(0)
with tarfile.open(fileobj=pbuf, mode="r:") as tf:
    m = tf.getmembers()[0]
    print(
        "pax full ok:",
        m.name.startswith("uni/\u00e9t\u00e9_"),
        m.mtime == 1700000123.5,
        m.uname == "\u592a\u90ce",
        m.pax_headers.get("global.tag") == "v1",
        m.pax_headers.get("member.note") == "hello",
        tf.extractfile(m).read() == b"pax123",
    )


# ===========================================================================
# 4. Streaming modes ('w|', 'r|', 'w|gz', 'r|gz', 'w|bz2', 'r|bz2', 'w|xz', 'r|xz', 'r|*')
# ===========================================================================
print("=== 4. streaming modes ===")
for wmode, rmode in [
    ("w|", "r|"),
    ("w|gz", "r|gz"),
    ("w|gz", "r|*"),
    ("w|bz2", "r|bz2"),
    ("w|bz2", "r|*"),
    ("w|xz", "r|xz"),
    ("w|xz", "r|*"),
]:
    sbuf = io.BytesIO()
    with tarfile.open(fileobj=sbuf, mode=wmode) as tf:
        for idx in range(2):
            data = f"stream-{wmode}-{idx}\nline2\n".encode("utf-8")
            sti = tarfile.TarInfo(f"s/item_{idx}.txt")
            sti.size = len(data)
            tf.addfile(sti, io.BytesIO(data))
    sbuf.seek(0)
    got = []
    with tarfile.open(fileobj=sbuf, mode=rmode) as tf:
        for m in tf:
            got.append((m.name, tf.extractfile(m).read()))
    expected_got = [
        (f"s/item_{idx}.txt", f"stream-{wmode}-{idx}\nline2\n".encode("utf-8"))
        for idx in range(2)
    ]
    print(f"stream {wmode}->{rmode}:", got == expected_got)


# ===========================================================================
# 5. ExFileObject (partial reads, readline, readlines, readinto, seek, tell, iter, links)
# ===========================================================================
print("=== 5. ExFileObject ===")
ebuf = io.BytesIO()
with tarfile.open(fileobj=ebuf, mode="w:") as tf:
    content = b"line one\nline two\nline three"
    eti = tarfile.TarInfo("doc/notes.txt")
    eti.size = len(content)
    tf.addfile(eti, io.BytesIO(content))

    hlink = tarfile.TarInfo("doc/hard.txt")
    hlink.type = tarfile.LNKTYPE
    hlink.linkname = "doc/notes.txt"
    tf.addfile(hlink)

    slink = tarfile.TarInfo("doc/sym.txt")
    slink.type = tarfile.SYMTYPE
    slink.linkname = "notes.txt"
    tf.addfile(slink)

ebuf.seek(0)
with tarfile.open(fileobj=ebuf, mode="r:") as tf:
    with tf.extractfile("doc/notes.txt") as ef:
        print("exfile props:", ef.readable(), ef.writable(), ef.seekable(), ef.closed)
        print("exfile read(4):", ef.read(4), "tell:", ef.tell())
        print("exfile readline:", ef.readline())
        ba = bytearray(5)
        n = ef.readinto(ba)
        print("exfile readinto:", n, bytes(ba))
        print("exfile seek SET 0:", ef.seek(0), "readlines:", ef.readlines())
        print("exfile seek END -5:", ef.seek(-5, io.SEEK_END), ef.read())
        ef.seek(0)
        print("exfile iter:", list(ef))
    print("exfile closed after with:", ef.closed)
    print("exfile hardlink:", tf.extractfile("doc/hard.txt").read() == content)
    print("exfile symlink:", tf.extractfile("doc/sym.txt").read() == content)


# ===========================================================================
# 6. TarFile iteration, next(), list(), exclusive create ('x'), append ('a'), __exit__
# ===========================================================================
print("=== 6. iteration, list, modes x/a ===")
ibuf = io.BytesIO()
with tarfile.open(fileobj=ibuf, mode="w:") as tf:
    for nm in ("a.txt", "b.txt", "c.txt"):
        m = tarfile.TarInfo(nm)
        m.size = 3
        m.mtime = 0
        tf.addfile(m, io.BytesIO(b"123"))
ibuf.seek(0)
with tarfile.open(fileobj=ibuf, mode="r:") as tf:
    first = tf.next()
    second = tf.next()
    all_from_iter = [m.name for m in tf]
    print("next + iter:", first.name, second.name, all_from_iter)

    # list(verbose=False)
    cap = io.StringIO()
    with contextlib.redirect_stdout(cap):
        tf.list(verbose=False)
    print("list non-verbose:", [line.strip() for line in cap.getvalue().splitlines()])

# is_tarfile preserves fileobj cursor position
ibuf.seek(0)
print("is_tarfile BytesIO:", tarfile.is_tarfile(ibuf), "pos:", ibuf.tell())

# Exclusive create ('x:', 'x:gz', 'x:bz2', 'x:xz') & append on nonexistent file
with tempfile.TemporaryDirectory(prefix="pyrust_tar_native_") as tmpdir:
    for ext, xmode in [("tar", "x:"), ("tar.gz", "x:gz"), ("tar.bz2", "x:bz2"), ("tar.xz", "x:xz")]:
        p = pathlib.Path(tmpdir) / f"excl.{ext}"
        with tarfile.open(p, xmode) as tf:
            m = tarfile.TarInfo("only.txt")
            m.size = 2
            tf.addfile(m, io.BytesIO(b"ok"))
        print(f"x mode {xmode} create:", tarfile.is_tarfile(p))
        print(f"x mode {xmode} exists err:", catch(tarfile.open, p, xmode))

    # Append on nonexistent file creates it
    app_path = os.path.join(tmpdir, "new_append.tar")
    with tarfile.open(app_path, "a") as tf:
        m = tarfile.TarInfo("first.txt")
        m.size = 5
        tf.addfile(m, io.BytesIO(b"first"))
    with tarfile.open(app_path, "a") as tf:
        m = tarfile.TarInfo("second.txt")
        m.size = 6
        tf.addfile(m, io.BytesIO(b"second"))
    with tarfile.open(app_path, "r") as tf:
        print(
            "append create+extend:",
            tf.getnames(),
            tf.extractfile("first.txt").read(),
            tf.extractfile("second.txt").read(),
        )

    # add() with recursive=False and gettarinfo(fileobj=...)
    src_dir = os.path.join(tmpdir, "src_dir")
    os.makedirs(src_dir)
    f1 = os.path.join(src_dir, "child.txt")
    with open(f1, "wb") as fh:
        fh.write(b"child-data")
    nr_tar = os.path.join(tmpdir, "nonrec.tar")
    with tarfile.open(nr_tar, "w") as tf:
        tf.add(src_dir, arcname="rootdir", recursive=False)
        with open(f1, "rb") as fh:
            gti = tf.gettarinfo(fileobj=fh, arcname="from_fileobj.txt")
            tf.addfile(gti, fh)
    with tarfile.open(nr_tar, "r") as tf:
        print("nonrec + gettarinfo:", tf.getnames(), tf.extractfile("from_fileobj.txt").read())

    # Exception inside `with` closes owned file and marks TarFile closed
    abort_path = os.path.join(tmpdir, "abort.tar")
    try:
        with tarfile.open(abort_path, "w") as tf:
            raise RuntimeError("boom")
    except RuntimeError:
        pass
    print("closed after exc:", tf.closed, catch(tf.getnames))

    # shutil round-trip for all tar formats
    sh_src = os.path.join(tmpdir, "sh_src")
    os.makedirs(os.path.join(sh_src, "pkg"))
    with open(os.path.join(sh_src, "pkg", "msg.txt"), "wb") as fh:
        fh.write(b"shutil+tarfile native")
    for fmt in ("tar", "gztar", "bztar", "xztar"):
        arc = shutil.make_archive(os.path.join(tmpdir, f"sh_{fmt}"), fmt, root_dir=sh_src, base_dir="pkg")
        out = os.path.join(tmpdir, f"sh_out_{fmt}")
        shutil.unpack_archive(arc, out, filter="data")
        with open(os.path.join(out, "pkg", "msg.txt"), "rb") as fh:
            print(f"shutil {fmt}:", fh.read() == b"shutil+tarfile native")


# ===========================================================================
# 7. PEP 706 Extraction Filters
# ===========================================================================
print("=== 7. PEP 706 filters ===")
with tempfile.TemporaryDirectory(prefix="pyrust_tar_pep706_") as tmpdir:
    # Leading '/' is stripped by tar_filter and data_filter
    slash_ti = tarfile.TarInfo("/etc/passwd")
    slash_ti.mode = 0o4777
    slash_ti.uid = 500
    slash_ti.uname = "root"
    df_res = tarfile.data_filter(slash_ti, tmpdir)
    tf_res = tarfile.tar_filter(slash_ti, tmpdir)
    ft_res = tarfile.fully_trusted_filter(slash_ti, tmpdir)
    print(
        "data_filter strip/perms:",
        df_res.name,
        oct(df_res.mode),
        df_res.uid,
        df_res.uname,
    )
    print("tar_filter strip/perms:", tf_res.name, oct(tf_res.mode), tf_res.uid, tf_res.uname)
    print("fully_trusted unchanged:", ft_res is slash_ti)

    # Directory mode cleared by data_filter
    dir_ti = tarfile.TarInfo("mydir")
    dir_ti.type = tarfile.DIRTYPE
    dir_ti.mode = 0o777
    print("data_filter dir mode:", tarfile.data_filter(dir_ti, tmpdir).mode)

    # Reject ../escape with OutsideDestinationError
    esc_ti = tarfile.TarInfo("../escape.txt")
    print("outside dest:", catch(tarfile.data_filter, esc_ti, tmpdir))

    # Reject absolute link with AbsoluteLinkError
    abs_sym = tarfile.TarInfo("bad_sym")
    abs_sym.type = tarfile.SYMTYPE
    abs_sym.linkname = "/etc/passwd"
    print("abs link:", catch(tarfile.data_filter, abs_sym, tmpdir))

    # Reject escaping relative link with LinkOutsideDestinationError
    esc_sym = tarfile.TarInfo("esc_sym")
    esc_sym.type = tarfile.SYMTYPE
    esc_sym.linkname = "../../outside"
    print("link outside:", catch(tarfile.data_filter, esc_sym, tmpdir))

    # Reject special file under data_filter, allow under tar_filter
    fifo_ti = tarfile.TarInfo("myfifo")
    fifo_ti.type = tarfile.FIFOTYPE
    print("special data:", catch(tarfile.data_filter, fifo_ti, tmpdir))
    print("special tar:", tarfile.tar_filter(fifo_ti, tmpdir).name)

    # AbsolutePathError attributes & message
    ape = tarfile.AbsolutePathError(slash_ti)
    print("AbsolutePathError:", ape.tarinfo is slash_ti, str(ape))

    # Custom callable filter & TarFile.extraction_filter attribute
    fbuf = io.BytesIO()
    with tarfile.open(fileobj=fbuf, mode="w:") as tf:
        for nm, body in [("keep.txt", b"kept"), ("skip.txt", b"skipped")]:
            m = tarfile.TarInfo(nm)
            m.size = len(body)
            tf.addfile(m, io.BytesIO(body))
    fbuf.seek(0)
    out_custom = os.path.join(tmpdir, "out_custom")
    os.makedirs(out_custom)
    with tarfile.open(fileobj=fbuf, mode="r:") as tf:
        def my_filter(member, dest):
            if member.name == "skip.txt":
                return None
            return member.replace(name="renamed_" + member.name)

        tf.extraction_filter = my_filter
        tf.extractall(out_custom)
    print(
        "custom extraction_filter:",
        sorted(os.listdir(out_custom)),
    )

    # String extraction_filter attribute raises TypeError
    fbuf.seek(0)
    with tarfile.open(fileobj=fbuf, mode="r:") as tf:
        tf.extraction_filter = "data"
        print("str extraction_filter err:", catch(tf.extractall, out_custom))

    # Default filter=None emits DeprecationWarning when captured
    fbuf.seek(0)
    out_warn = os.path.join(tmpdir, "out_warn")
    os.makedirs(out_warn)
    with tarfile.open(fileobj=fbuf, mode="r:") as tf:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            tf.extract("keep.txt", out_warn)
        print("default filter warn:", len(caught) == 1, caught[0].category is DeprecationWarning)

print("ALL NATIVE TARFILE TESTS PASSED")
