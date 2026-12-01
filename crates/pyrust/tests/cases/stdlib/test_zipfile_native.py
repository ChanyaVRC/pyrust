# Comprehensive CPython 3.12.3 parity fixture for native Rust `zipfile` (issue #3650).

import io
import os
import pathlib
import shutil
import struct
import tempfile
import zipfile
import zlib


def expect_exc(fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
        return ("OK", res)
    except Exception as e:
        return (type(e).__name__, isinstance(e, zipfile.BadZipFile))


# ===========================================================================
# 1. Constants, __all__, exceptions, and docstrings
# ===========================================================================
print("=== 1. metadata & constants ===")
print("all:", zipfile.__all__)
print(
    "constants:",
    zipfile.ZIP_STORED,
    zipfile.ZIP_DEFLATED,
    zipfile.ZIP_BZIP2,
    zipfile.ZIP_LZMA,
    zipfile.ZIP64_LIMIT,
    zipfile.ZIP_FILECOUNT_LIMIT,
    zipfile.ZIP_MAX_COMMENT,
    zipfile.DEFAULT_VERSION,
    zipfile.ZIP64_VERSION,
    zipfile.BZIP2_VERSION,
    zipfile.LZMA_VERSION,
    zipfile.MAX_EXTRACT_VERSION,
)
print(
    "exceptions:",
    zipfile.BadZipfile is zipfile.BadZipFile,
    zipfile.error is zipfile.BadZipFile,
    issubclass(zipfile.BadZipFile, Exception),
    issubclass(zipfile.LargeZipFile, Exception),
    zipfile.BadZipFile.__module__,
    zipfile.LargeZipFile.__module__,
)
print(
    "docs present:",
    isinstance(zipfile.__doc__, str) and "ZIP" in zipfile.__doc__,
    isinstance(zipfile.ZipFile.__doc__, str) and "ZipFile" in zipfile.ZipFile.__doc__,
    isinstance(zipfile.ZipInfo.__doc__, str) and "ZIP" in zipfile.ZipInfo.__doc__,
    isinstance(zipfile.LargeZipFile.__doc__, str) and "ZIP64" in zipfile.LargeZipFile.__doc__,
    isinstance(zipfile.is_zipfile.__doc__, str) and "ZIP" in zipfile.is_zipfile.__doc__,
)


# ===========================================================================
# 2. ZipInfo attributes, FileHeader, pre-1980 validation, repr, UTF-8 flags
# ===========================================================================
print("=== 2. ZipInfo ===")
zi_default = zipfile.ZipInfo()
print(
    "default:",
    zi_default.filename,
    zi_default.orig_filename,
    zi_default.date_time,
    zi_default.compress_type,
    zi_default.comment,
    zi_default.extra,
    zi_default.create_version,
    zi_default.extract_version,
    zi_default.flag_bits,
    zi_default.is_dir(),
)
print("pre-1980:", expect_exc(zipfile.ZipInfo, "ancient.txt", (1979, 12, 31, 23, 59, 58)))
zi_null = zipfile.ZipInfo("safe.txt\x00evil.exe", (2024, 6, 15, 10, 20, 30))
print("null-sanitized:", zi_null.filename, zi_null.orig_filename == "safe.txt\x00evil.exe")
zi_utf8 = zipfile.ZipInfo("cafe_\u00e9_\u65e5\u672c\u8a9e.txt", (2025, 3, 4, 5, 6, 8))
zi_utf8.compress_type = zipfile.ZIP_DEFLATED
zi_utf8.CRC = 0
zi_utf8.file_size = 100
zi_utf8.compress_size = 50
hdr = zi_utf8.FileHeader()
print("FileHeader magic & utf8 flag:", hdr[:4] == b"PK\x03\x04", (struct.unpack("<H", hdr[6:8])[0] & 0x800) != 0)
print("ZipInfo repr:", repr(zi_utf8))
zi_dir = zipfile.ZipInfo("folder/", (2025, 1, 1, 0, 0, 0))
print("ZipInfo dir:", zi_dir.is_dir(), repr(zi_dir))


# ===========================================================================
# 3. Compression round-trips (STORED, DEFLATED, BZIP2, LZMA) & compresslevel
# ===========================================================================
print("=== 3. compression round-trips ===")
payload = (b"PyRust native zipfile compression parity check! " * 80) + b"\x00\xff\x01\xfe"
buf = io.BytesIO()
with zipfile.ZipFile(buf, "w") as zf:
    zf.comment = b"archive-level comment"
    zf.writestr("stored.bin", payload, compress_type=zipfile.ZIP_STORED)
    zf.writestr("deflate_1.bin", payload, compress_type=zipfile.ZIP_DEFLATED, compresslevel=1)
    zf.writestr("deflate_9.bin", payload, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    zf.writestr("bzip2_5.bin", payload, compress_type=zipfile.ZIP_BZIP2, compresslevel=5)
    zf.writestr("lzma.bin", payload, compress_type=zipfile.ZIP_LZMA)
    zf.writestr("utf8_\u30c6\u30b9\u30c8.txt", "hello \u30c6\u30b9\u30c8")
    zf.mkdir("created_dir")
    zi_custom_dir = zipfile.ZipInfo("explicit_dir/", (2025, 2, 3, 4, 5, 6))
    zi_custom_dir.CRC = 0
    zf.mkdir(zi_custom_dir)
    print("mkdir non-dir err:", expect_exc(zf.mkdir, zipfile.ZipInfo("not_a_dir.txt")))
    with zf.open("stream_w.txt", "w") as wf:
        print("wf flags:", wf.readable(), wf.writable(), wf.seekable(), wf.closed)
        wf.write(b"first line\n")
        wf.writelines([b"second line\n", b"third line\n"])
        wf.flush()
    print("wf closed after exit:", wf.closed)

buf.seek(0)
print("is_zipfile BytesIO:", zipfile.is_zipfile(buf))
with zipfile.ZipFile(buf, "r") as zf:
    print("namelist:", zf.namelist())
    print("comment:", zf.comment)
    print("testzip:", zf.testzip())
    for name in ("stored.bin", "deflate_1.bin", "deflate_9.bin", "bzip2_5.bin", "lzma.bin"):
        info = zf.getinfo(name)
        ok = zf.read(name) == payload
        print("member:", name, ok, info.compress_type, info.file_size == len(payload))
    print("utf8 flag & data:", (zf.getinfo("utf8_\u30c6\u30b9\u30c8.txt").flag_bits & 0x800) != 0, zf.read("utf8_\u30c6\u30b9\u30c8.txt").decode("utf-8"))
    print("mkdir dirs:", zf.getinfo("created_dir/").is_dir(), zf.getinfo("explicit_dir/").is_dir())
    print("missing getinfo:", expect_exc(zf.getinfo, "nope.txt"))

    # Streaming read: readline, readlines, seek, tell, iteration, read1, peek
    with zf.open("stream_w.txt", "r") as rf:
        print("rf flags:", rf.readable(), rf.writable(), rf.seekable(), rf.closed, rf.name)
        pk = rf.peek(5)
        print("peek starts with:", pk.startswith(b"first"))
        l1 = rf.readline()
        pos1 = rf.tell()
        l2 = rf.readline(6)
        rest = rf.readline()
        print("readline:", l1, pos1, l2, rest)
        rf.seek(0, io.SEEK_SET)
        print("iter lines:", list(rf))
        rf.seek(-11, io.SEEK_END)
        print("seek end:", rf.read())
        rf.seek(0)
        rf.seek(6, io.SEEK_CUR)
        print("seek cur:", rf.read(4))
    print("rf closed:", rf.closed)

    # printdir output formatting
    sio = io.StringIO()
    zf.printdir(file=sio)
    lines = sio.getvalue().splitlines()
    print("printdir header:", lines[0])
    print("printdir count:", len(lines) == 1 + len(zf.filelist))

print("closed repr:", repr(zf))
print("unsupported compression:", expect_exc(zipfile.ZipFile, io.BytesIO(), "w", 99))
print("bad mode:", expect_exc(zipfile.ZipFile, io.BytesIO(), "q"))
print("bad comment type:", expect_exc(lambda: setattr(zipfile.ZipFile(io.BytesIO(), "w"), "comment", "str")))


# ===========================================================================
# 4. Modes 'w', 'x', 'a', 'r' on disk, write(), from_file(), extract(), extractall()
# ===========================================================================
print("=== 4. disk modes & extraction ===")
with tempfile.TemporaryDirectory(prefix="pyrust_zip_native_") as tmpdir:
    src = os.path.join(tmpdir, "src")
    os.makedirs(os.path.join(src, "nested"))
    f1 = os.path.join(src, "alpha.txt")
    f2 = os.path.join(src, "nested", "beta.bin")
    with open(f1, "wb") as fh:
        fh.write(b"alpha content\n")
    with open(f2, "wb") as fh:
        fh.write(bytes(range(128)) * 10)

    # ZipInfo.from_file
    zi_f1 = zipfile.ZipInfo.from_file(pathlib.Path(f1), "custom/alpha.txt")
    zi_dir_fs = zipfile.ZipInfo.from_file(src, "src_dir")
    print("from_file:", zi_f1.filename, zi_f1.file_size, zi_f1.is_dir(), zi_dir_fs.filename, zi_dir_fs.is_dir())

    # Exclusive create 'x'
    xpath = os.path.join(tmpdir, "exclusive.zip")
    with zipfile.ZipFile(xpath, "x", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.write(f1, "alpha.txt")
        zf.write(f2, "nested/beta.bin")
    print("x duplicate:", expect_exc(zipfile.ZipFile, xpath, "x"))

    # Append 'a' on disk
    with zipfile.ZipFile(xpath, "a", compression=zipfile.ZIP_BZIP2) as zf:
        zf.writestr("gamma.txt", b"gamma appended")

    print(
        "is_zipfile disk:",
        zipfile.is_zipfile(xpath),
        zipfile.is_zipfile(pathlib.Path(xpath)),
        zipfile.is_zipfile(f1),
        zipfile.is_zipfile(os.path.join(tmpdir, "does_not_exist.zip")),
    )

    out_dir = os.path.join(tmpdir, "extracted")
    with zipfile.ZipFile(xpath, "r") as zf:
        print("disk namelist:", zf.namelist())
        print("disk testzip:", zf.testzip())
        zf.extractall(out_dir)
        single_out = zf.extract("gamma.txt", os.path.join(tmpdir, "single"))
        print("single extract ok:", os.path.isfile(single_out))

    with open(os.path.join(out_dir, "alpha.txt"), "rb") as fh:
        print("ext alpha:", fh.read())
    with open(os.path.join(out_dir, "nested", "beta.bin"), "rb") as fh:
        print("ext beta ok:", fh.read() == bytes(range(128)) * 10)
    with open(os.path.join(out_dir, "gamma.txt"), "rb") as fh:
        print("ext gamma:", fh.read())

    # PyZipFile.writepy
    py_dir = os.path.join(tmpdir, "mypkg")
    os.makedirs(py_dir)
    with open(os.path.join(py_dir, "__init__.py"), "w", encoding="utf-8") as fh:
        fh.write("X = 42\n")
    with open(os.path.join(py_dir, "mod.py"), "w", encoding="utf-8") as fh:
        fh.write("def f():\n    return 7\n")
    pyz_path = os.path.join(tmpdir, "pkg.zip")
    with zipfile.PyZipFile(pyz_path, "w") as pzf:
        pzf.writepy(py_dir)
    with zipfile.ZipFile(pyz_path, "r") as zf:
        names = sorted(zf.namelist())
        print("PyZipFile entries:", len(names), all(n.startswith("mypkg/") for n in names))

    # shutil make_archive / unpack_archive zip round-trip
    arch_base = os.path.join(tmpdir, "shutil_out")
    arch_file = shutil.make_archive(arch_base, "zip", root_dir=tmpdir, base_dir="src")
    unpack_dir = os.path.join(tmpdir, "shutil_unpacked")
    shutil.unpack_archive(arch_file, unpack_dir)
    with open(os.path.join(unpack_dir, "src", "alpha.txt"), "rb") as fh:
        print("shutil roundtrip:", fh.read())


# ===========================================================================
# 5. Traditional PKWARE decryption (pwd, setpassword, bad pwd, missing pwd)
# ===========================================================================
print("=== 5. PKWARE decryption ===")


def _pkware_encrypt(pwd_bytes, plaintext, crc):
    # Pure-Python PKWARE traditional encryption (mirror of _ZipDecrypter)
    crctable = []
    for i in range(256):
        c = i
        for _ in range(8):
            c = ((c >> 1) ^ 0xEDB88320) if (c & 1) else (c >> 1)
        crctable.append(c)

    k0, k1, k2 = 305419896, 591751049, 878082192

    def update(ch):
        nonlocal k0, k1, k2
        k0 = (k0 >> 8) ^ crctable[(k0 ^ ch) & 0xFF]
        k1 = ((k1 + (k0 & 0xFF)) * 134775813 + 1) & 0xFFFFFFFF
        k2 = (k2 >> 8) ^ crctable[(k2 ^ (k1 >> 24)) & 0xFF]

    for b in pwd_bytes:
        update(b)

    check_byte = (crc >> 24) & 0xFF
    header = bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, check_byte])
    out = bytearray()
    for ch in header + plaintext:
        t = k2 | 2
        cipher = ch ^ (((t * (t ^ 1)) >> 8) & 0xFF)
        update(ch)
        out.append(cipher)
    return bytes(out)


secret_plain = b"top secret zip payload 12345"
secret_crc = zlib.crc32(secret_plain) & 0xFFFFFFFF
secret_cipher = _pkware_encrypt(b"hunter2", secret_plain, secret_crc)
fname_b = b"secret.txt"
lh = struct.pack(
    "<4s2B4HL2L2H",
    b"PK\x03\x04",
    20,
    0,
    1,  # flag_bits: encrypted
    0,  # ZIP_STORED
    0,
    (2025 - 1980) << 9 | (1 << 5) | 1,
    secret_crc,
    len(secret_cipher),
    len(secret_plain),
    len(fname_b),
    0,
)
cd_offset = len(lh) + len(fname_b) + len(secret_cipher)
cd = struct.pack(
    "<4s4B4HL2L5H2L",
    b"PK\x01\x02",
    20,
    3,
    20,
    0,
    1,
    0,
    0,
    (2025 - 1980) << 9 | (1 << 5) | 1,
    secret_crc,
    len(secret_cipher),
    len(secret_plain),
    len(fname_b),
    0,
    0,
    0,
    0,
    0,
    0,
)
eocd = struct.pack(
    "<4s4H2LH",
    b"PK\x05\x06",
    0,
    0,
    1,
    1,
    len(cd) + len(fname_b),
    cd_offset,
    0,
)
enc_zip = lh + fname_b + secret_cipher + cd + fname_b + eocd

with zipfile.ZipFile(io.BytesIO(enc_zip), "r") as zf:
    print("enc no pwd:", expect_exc(zf.read, "secret.txt"))
    print("enc bad pwd:", expect_exc(zf.read, "secret.txt", pwd=b"wrong"))
    print("enc good pwd:", zf.read("secret.txt", pwd=b"hunter2"))
    zf.setpassword(b"hunter2")
    print("enc setpassword:", zf.read("secret.txt"))
    with zf.open("secret.txt") as ef:
        print("enc seek:", ef.read(10), ef.seek(0), ef.read())


# ===========================================================================
# 6. zipfile.Path traversal, properties, open, read_bytes, read_text, glob
# ===========================================================================
print("=== 6. zipfile.Path ===")
pbuf = io.BytesIO()
with zipfile.ZipFile(pbuf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    zf.writestr("readme.txt", "root readme")
    zf.writestr("pkg/mod.py", "print('hi')\n")
    zf.writestr("pkg/sub/archive.tar.gz", b"\x01\x02\x03")
pbuf.seek(0)

pzf = zipfile.ZipFile(pbuf, "r")
pzf.filename = "virtual/demo.zip"
root = zipfile.Path(pzf)
print("root:", repr(root), "name:", root.name, "is_dir:", root.is_dir(), "is_file:", root.is_file(), "exists:", root.exists(), "is_symlink:", root.is_symlink())
print("root iterdir:", [p.at for p in root.iterdir()])

pkg = root / "pkg"
print("pkg:", repr(pkg), "name:", pkg.name, "is_dir:", pkg.is_dir(), "exists:", pkg.exists(), "parent:", repr(pkg.parent))
print("pkg iterdir:", [p.at for p in pkg.iterdir()])

mod = pkg.joinpath("mod.py")
print("mod:", repr(mod), "name:", mod.name, "stem:", mod.stem, "suffix:", mod.suffix, "suffixes:", mod.suffixes, "is_file:", mod.is_file())
print("mod read_bytes:", mod.read_bytes())
print("mod read_text:", mod.read_text(encoding="utf-8"))
with mod.open("r", encoding="utf-8") as tf:
    print("mod open text:", tf.readline())
with mod.open("rb") as bf:
    print("mod open bin:", bf.read(5))

tar_gz = root / "pkg" / "sub" / "archive.tar.gz"
print("tar_gz:", tar_gz.name, tar_gz.stem, tar_gz.suffix, tar_gz.suffixes, tar_gz.read_bytes())
print("eq & hash:", (root / "pkg" / "mod.py") == mod, hash(root / "pkg" / "mod.py") == hash(mod), mod == "not-a-path")
print("glob:", [p.at for p in root.glob("pkg/*.py")])
print("rglob:", [p.at for p in root.rglob("*.gz")])
print("missing:", (root / "missing.txt").exists(), expect_exc((root / "missing.txt").read_bytes))
pzf.close()

print("ALL_OK")
