# CPython 3.12.3 parity for the native `mimetypes` module (issue #3513).
#
# Instances are built with explicit `filenames=()` wherever the result must not
# depend on the host (`/etc/mime.types`, the Windows registry); the module-level
# database is created with `init(files=[])` and only compared as a whole, since
# both interpreters read the same host sources.

import io
import os
import pathlib
import sys
import tempfile

import mimetypes
from mimetypes import MimeTypes


def show(label, *values):
    print(label, *values)


def errtype(label, fn):
    # Host-dependent messages (OS wording, errno, temp paths): the type only.
    try:
        result = fn()
    except Exception as e:
        print(label, type(e).__name__)
    else:
        print(label, "no error", repr(result))


def err(label, fn):
    try:
        result = fn()
    except Exception as e:
        print(label, type(e).__name__, e)
    else:
        print(label, "no error", repr(result))


# 1. Module surface ------------------------------------------------------------
show("all:", mimetypes.__all__)
for name in mimetypes.__all__:
    show("has:", name, hasattr(mimetypes, name))
show("name:", mimetypes.__name__, MimeTypes.__module__, mimetypes.guess_type.__module__)
show("doc:", mimetypes.__doc__.splitlines()[0], MimeTypes.__doc__.splitlines()[0])
show("inited-before:", mimetypes.inited, mimetypes._db)
show("knownfiles:", mimetypes.knownfiles)
show(
    "defaults-alias:",
    mimetypes.types_map is mimetypes._types_map_default,
    mimetypes.common_types is mimetypes._common_types_default,
    mimetypes.encodings_map is mimetypes._encodings_map_default,
    mimetypes.suffix_map is mimetypes._suffix_map_default,
)
show("table-sizes:", len(mimetypes.types_map), len(mimetypes.common_types),
     len(mimetypes.encodings_map), len(mimetypes.suffix_map))
show("guess_type-doc:", mimetypes.guess_type.__doc__.splitlines()[0])
show("add_type-doc:", MimeTypes.add_type.__doc__.splitlines()[0])

# 2. Default tables (before any init) ------------------------------------------
show("suffix_map:", list(mimetypes.suffix_map.items()))
show("encodings_map:", list(mimetypes.encodings_map.items()))
show("common_types:", list(mimetypes.common_types.items()))
for ext, ctype in mimetypes.types_map.items():
    print("types_map", ext, ctype)

# 3. MimeTypes() instance ------------------------------------------------------
db = MimeTypes()
show("inited-after-ctor:", mimetypes.inited)
show("instance-attrs:", sorted(vars(db)))
show("types_map-shape:", type(db.types_map).__name__, len(db.types_map),
     [len(m) for m in db.types_map])
show("types_map_inv-shape:", type(db.types_map_inv).__name__, len(db.types_map_inv),
     [len(m) for m in db.types_map_inv])
show("copies:", db.suffix_map is not mimetypes._suffix_map_default,
     db.suffix_map == mimetypes._suffix_map_default,
     db.encodings_map == mimetypes._encodings_map_default)
show("strict-map:", db.types_map[True] == mimetypes._types_map_default)
show("loose-map:", db.types_map[False] == mimetypes._common_types_default)
show("inv-html:", db.types_map_inv[True]["text/html"])
show("inv-jpeg:", db.types_map_inv[True]["image/jpeg"], db.types_map_inv[False]["image/jpg"])

# 4. guess_type ------------------------------------------------------------------
names = [
    "index.html", "INDEX.HTML", "page.htm", "data.json", "style.css", "app.js", "mod.mjs",
    "logo.png", "photo.JPG", "photo.jpeg", "icon.svg", "vector.svgz", "script.py",
    "archive.tar", "archive.tar.gz", "archive.tgz", "archive.TGZ", "archive.taz",
    "archive.tz", "archive.tar.bz2", "archive.tbz2", "archive.tar.xz", "archive.txz",
    "old.txt.Z", "old.txt.z", "file.txt.br", "file.html.gz", "weird.xyz123", "no_extension",
    ".hidden", "..hidden", ".hidden.html", "dir.d/file", "dir.d/file.html", "a/b/c.png",
    "trailing.", "x.pic", "x.rtf", "x.webp", "x.xul", "x.midi", "x.jpg",
    "", "/", ".", "..", "a.b.c.png", "caf\u00e9.html", "\u00c9.HTML", "photo.JPG.gz",
]
for strict in (True, False):
    for name in names:
        show("guess_type:", strict, repr(name), db.guess_type(name, strict))
        show("guess_type-kw:", repr(name), db.guess_type(name, strict=strict))

urls = [
    "http://example.com/a/b.png?q=1",
    "https://example.com/assets/app.js?v=123#top",
    "http://example.com/files/archive.tar.gz",
    "http://example.com/dir/",
    "http://example.com",
    "file:///tmp/photo.PNG",
    "ftp://host/path/readme.txt",
    "x:/not-a-url.html",
    "C:\\dir\\file.txt",
    "C:file.txt",
    "c:/dir/file.html",
    "\\\\server\\share\\file.css",
    "data:text/html,hi",
    "data:,plain",
    "data:image/png;base64,abc",
    "data:text/plain;charset=utf-8,hi",
    "data:charset=utf-8,hello",
    "data:application/json;x=y,{}",
    "data:malformed_no_comma",
    "data:",
    "data:;base64,AAAA",
    "data:text/html;a=b;c=d,x",
    "DATA:text/html,hi",
    "mailto:someone@example.com",
]
for strict in (True, False):
    for url in urls:
        show("url:", strict, repr(url), db.guess_type(url, strict))

show("pathlib:", db.guess_type(pathlib.Path("dir/report.pdf")))
show("pathlib-pure:", db.guess_type(pathlib.PurePosixPath("dir/archive.tar.gz")))
show("pathlib-win:", db.guess_type(pathlib.PureWindowsPath("C:/dir/image.PNG")))


class FsPath:
    def __fspath__(self):
        return "from_fspath.json"


show("fspath:", db.guess_type(FsPath()))
show("bytes:", db.guess_type(b"photo.png"))
show("bytes-strict:", db.guess_type(b"photo.png", False))
err("int:", lambda: db.guess_type(5))
err("none:", lambda: db.guess_type(None))
err("missing:", lambda: db.guess_type())
err("extra:", lambda: db.guess_type("a", True, 1))
err("bad-kw:", lambda: db.guess_type("a", bogus=1))
show("strict-values:", db.guess_type("x.webp", 0), db.guess_type("x.webp", 1),
     db.guess_type("x.webp", None), db.guess_type("x.webp", ""))

# 5. Mutation: add_type, guess_*extension ------------------------------------------
show("ext-html:", db.guess_extension("text/html"), db.guess_all_extensions("text/html"))
show("ext-upper:", db.guess_extension("TEXT/HTML"), db.guess_all_extensions("Text/Html"))
show("ext-jpeg:", db.guess_extension("image/jpeg"), db.guess_all_extensions("image/jpeg"))
show("ext-jpg-strict:", db.guess_extension("image/jpg"), db.guess_all_extensions("image/jpg"))
show("ext-jpg-loose:", db.guess_extension("image/jpg", False),
     db.guess_all_extensions("image/jpg", strict=False))
show("ext-webp:", db.guess_extension("image/webp"), db.guess_extension("image/webp", strict=False))
show("ext-mpeg:", db.guess_all_extensions("video/mpeg"))
show("ext-ps:", db.guess_all_extensions("application/postscript"))
show("ext-octet:", db.guess_all_extensions("application/octet-stream"))
show("ext-unknown:", db.guess_extension("application/x-no-such"),
     db.guess_all_extensions("application/x-no-such"))
show("ext-loose-only-merge:", db.guess_all_extensions("audio/midi", False),
     db.guess_all_extensions("audio/midi"))
err("ext-none:", lambda: db.guess_extension(None))
err("ext-bytes:", lambda: db.guess_all_extensions(b"text/html"))

all_before = db.guess_all_extensions("text/html")
all_before.append(".mutated")
show("ext-fresh-list:", db.guess_all_extensions("text/html"))

show("add:", db.add_type("application/x-demo", ".demo"))
show("add-again:", db.add_type("application/x-demo", ".demo"))
db.add_type("application/x-demo", ".demo2")
db.add_type("application/x-demo", ".demo", strict=True)
db.add_type("application/x-demo-loose", ".dl", False)
db.add_type("application/x-demo-loose", ".dl2", strict=False)
db.add_type("application/x-demo-loose", ".dl2", strict=False)
show("add-guess:", db.guess_type("a.demo"), db.guess_type("a.DEMO2"), db.guess_type("a.dl"),
     db.guess_type("a.dl", False), db.guess_type("a.dl2", strict=False))
show("add-ext:", db.guess_all_extensions("application/x-demo"),
     db.guess_all_extensions("application/x-demo-loose"),
     db.guess_all_extensions("application/x-demo-loose", False),
     db.guess_extension("application/x-demo-loose", False))
db.add_type("text/x-replaced", ".html")
show("replace:", db.guess_type("index.html"), db.types_map_inv[True]["text/html"],
     db.types_map_inv[True]["text/x-replaced"])
show("types_map_inv-keys:", "application/x-demo" in db.types_map_inv[True],
     "application/x-demo" in db.types_map_inv[False])
db.add_type("Upper/Type", ".up")
show("upper-type:", db.guess_type("a.up"), db.guess_extension("Upper/Type"),
     db.guess_all_extensions("upper/type"))
err("add-missing:", lambda: db.add_type("a/b"))
err("add-unhashable:", lambda: db.add_type([], ".zz"))
err("add-strict-bad:", lambda: db.add_type("a/b", ".zz", 2))
show("add-strict-bool-like:", db.add_type("a/b", ".zz", True), db.types_map[1][".zz"])

# 6. Suffix / encoding tables per instance -------------------------------------------
other = MimeTypes()
other.suffix_map[".foo"] = ".tar.gz"
other.encodings_map[".enc"] = "x-enc"
show("custom-suffix:", other.guess_type("a.foo"), other.guess_type("a.html.enc"),
     other.guess_type("a.foo.enc"))
show("isolated:", db.guess_type("a.foo"), MimeTypes().guess_type("a.foo"))
other.suffix_map[".a"] = ".b"
other.suffix_map[".b"] = ".html"
show("suffix-chain:", other.guess_type("x.a"))
other.suffix_map = {".q": ".png"}
other.encodings_map = {}
show("replaced-maps:", other.guess_type("x.q"), other.guess_type("x.tgz"), other.guess_type("x.gz"))
other.types_map = ({}, {".only": "text/only"})
show("replaced-types:", other.guess_type("x.only"), other.guess_type("x.html"),
     other.guess_type("x.only", False))


class Sub(MimeTypes):
    def add_type(self, type, ext, strict=True):
        print("Sub.add_type", type, ext, strict)
        super().add_type(type, ext, strict)

    def readfp(self, fp, strict=True):
        print("Sub.readfp", strict)
        return super().readfp(fp, strict)


sub = Sub(strict=False)
show("sub-types:", sub.guess_type("a.png"), sub.guess_extension("text/html"))
show("sub-types-ctor-calls:", len(sub.types_map[True]), len(sub.types_map[False]))
sub.readfp(io.StringIO("text/x-sub sub\n"), True)
show("sub-guess:", sub.guess_type("a.sub"))

# 7. read / readfp -----------------------------------------------------------------------
mime_text = """\
# comment line
text/x-alpha alpha a1
application/x-beta\tbeta   # trailing comment
   text/x-gamma    gamma#glued
text/x-nosuffix
#text/x-hidden hidden

text/x-delta d1 d2 # d3
application/x-multi m1 m2 m3 # comment m4
   \t
text/x-last last"""
fp = io.StringIO(mime_text)
rdb = MimeTypes()
show("readfp:", rdb.readfp(fp))
for name in ("a.alpha", "a.a1", "a.beta", "a.gamma", "a.nosuffix", "a.hidden", "a.d1", "a.d2",
             "a.d3", "a.m3", "a.m4", "a.last", "a.#", "a.gamma#glued"):
    show("readfp-guess:", name, rdb.guess_type(name))
show("readfp-inv:", rdb.types_map_inv[True].get("application/x-multi"),
     rdb.types_map_inv[True].get("text/x-delta"))
fp = io.StringIO("text/x-loose loose\n")
rdb.readfp(fp, False)
show("readfp-loose:", rdb.guess_type("a.loose"), rdb.guess_type("a.loose", False))
rdb.readfp(io.StringIO("text/x-loose2 loose2\n"), strict=False)
show("readfp-loose-kw:", rdb.guess_type("a.loose2", strict=False))
rdb.readfp(io.StringIO(""))
rdb.readfp(io.StringIO("\n\n   \n# only comment\n"))
show("readfp-empty-ok:", len(rdb.types_map[True]))
err("readfp-bytes:", lambda: rdb.readfp(io.BytesIO(b"text/x-b bb\n")))
err("readfp-none:", lambda: rdb.readfp(None))

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "my.types")
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(mime_text + "\ntext/x-uni caf\u00e9\n")
    fdb = MimeTypes()
    show("read:", fdb.read(path))
    show("read-guess:", fdb.guess_type("a.alpha"), fdb.guess_type("a.d2"), fdb.guess_type("a.caf\u00e9"),
         fdb.guess_type("a.caf\u00c9"))
    fdb2 = MimeTypes([path], False)
    show("ctor-filenames-loose:", fdb2.guess_type("a.alpha"), fdb2.guess_type("a.alpha", False),
         fdb2.guess_type("a.m2", strict=False))
    fdb3 = MimeTypes(filenames=(path,))
    show("ctor-filenames-strict:", fdb3.guess_type("a.alpha"))
    fdb4 = MimeTypes(filenames=iter([path, path]), strict=True)
    show("ctor-filenames-iter:", fdb4.guess_type("a.beta"))
    fdb5 = MimeTypes(filenames=[pathlib.Path(path)])
    show("ctor-filenames-path:", fdb5.guess_type("a.beta"))
    fdb6 = MimeTypes(filenames=[])
    show("ctor-filenames-empty:", fdb6.guess_type("a.alpha"))
    show("read_mime_types:", sorted(mimetypes.read_mime_types(path).items()))
    show("read_mime_types-path:", len(mimetypes.read_mime_types(pathlib.Path(path))))
    errtype("read-missing:", lambda: MimeTypes().read(os.path.join(tmp, "missing.types")))
    errtype("ctor-missing:", lambda: MimeTypes([os.path.join(tmp, "missing.types")]))
    errtype("read-dir:", lambda: MimeTypes().read(tmp))
    show("read_mime_types-missing:", mimetypes.read_mime_types(os.path.join(tmp, "nope.types")))
    show("read_mime_types-dir:", mimetypes.read_mime_types(tmp))
    errtype("read_mime_types-none:", lambda: mimetypes.read_mime_types(None))
    err("read_mime_types-missing-arg:", lambda: mimetypes.read_mime_types())
    empty = os.path.join(tmp, "empty.types")
    open(empty, "w", encoding="utf-8").close()
    show("read_mime_types-empty:", mimetypes.read_mime_types(empty))
    bad = os.path.join(tmp, "bad.types")
    with open(bad, "wb") as handle:
        handle.write(b"text/x-bad bad\n\xff\xfe\n")
    errtype("read-bad-utf8:", lambda: MimeTypes().read(bad))
    errtype("read_mime_types-bad-utf8:", lambda: mimetypes.read_mime_types(bad))

# 8. read_windows_registry -------------------------------------------------------------------
rw = MimeTypes()
show("registry:", rw.read_windows_registry())
rw2 = MimeTypes()
show("registry-loose:", rw2.read_windows_registry(strict=False), rw2.read_windows_registry(False))
show("registry-attrs:", mimetypes._winreg is None or mimetypes._winreg.__name__)
show("registry-accel-attr:", hasattr(mimetypes, "_mimetypes_read_windows_registry"))
show("registry-cls:", callable(MimeTypes._read_windows_registry))
if sys.platform != "win32":
    show("registry-noop:", rw.types_map[True] == MimeTypes().types_map[True])

# 9. Module-level state: init, inited, _db and the live globals ---------------------------------------
show("init:", mimetypes.init(files=[]))
show("inited:", mimetypes.inited, type(mimetypes._db).__name__)
show("globals-rebound:",
     mimetypes.types_map is mimetypes._db.types_map[True],
     mimetypes.common_types is mimetypes._db.types_map[False],
     mimetypes.encodings_map is mimetypes._db.encodings_map,
     mimetypes.suffix_map is mimetypes._db.suffix_map)
show("globals-not-defaults:", mimetypes.types_map is not mimetypes._types_map_default,
     mimetypes.suffix_map is not mimetypes._suffix_map_default)
show("post-init-suffix:", list(mimetypes.suffix_map.items()))
show("post-init-encodings:", list(mimetypes.encodings_map.items()))
show("post-init-common:", list(mimetypes.common_types.items()))
for ext, ctype in mimetypes.types_map.items():
    print("post-init-types_map", ext, ctype)
show("post-init-inv-sizes:", [len(m) for m in mimetypes._db.types_map_inv])

fresh = MimeTypes()
show("ctor-after-init-unaffected:", fresh.types_map[True] == mimetypes._types_map_default)

show("mod-guess:", mimetypes.guess_type("a.html"), mimetypes.guess_type("a.tar.gz"),
     mimetypes.guess_type("x.xyz123"), mimetypes.guess_type("a.webp"),
     mimetypes.guess_type("a.webp", strict=False))
show("mod-guess-path:", mimetypes.guess_type(pathlib.Path("a/b.json")))
show("mod-guess-data:", mimetypes.guess_type("data:text/html,hi"), mimetypes.guess_type("data:,x"))
show("mod-ext:", mimetypes.guess_extension("text/html"), mimetypes.guess_extension("TEXT/PLAIN"),
     mimetypes.guess_extension("application/x-no-such"))
show("mod-all-ext:", mimetypes.guess_all_extensions("image/jpeg"),
     mimetypes.guess_all_extensions("image/jpg"), mimetypes.guess_all_extensions("image/jpg", False))
show("mod-add:", mimetypes.add_type("application/x-mod", ".modx"))
show("mod-add-guess:", mimetypes.guess_type("a.modx"), mimetypes.guess_extension("application/x-mod"),
     mimetypes.types_map[".modx"], ".modx" in mimetypes.common_types)
mimetypes.add_type("application/x-mod-loose", ".modl", strict=False)
show("mod-add-loose:", mimetypes.guess_type("a.modl"), mimetypes.guess_type("a.modl", False),
     mimetypes.common_types[".modl"])
show("mod-add-shared:", mimetypes._db.types_map[True] is mimetypes.types_map)
err("mod-guess-int:", lambda: mimetypes.guess_type(5))
err("mod-add-missing:", lambda: mimetypes.add_type("a/b"))
err("mod-guess-missing:", lambda: mimetypes.guess_type())
err("mod-init-many:", lambda: mimetypes.init([], 1))
err("mod-init-badfiles:", lambda: mimetypes.init(5))

# init(files=...) reading an extra mime.types file into a fresh db -----------------------------
with tempfile.TemporaryDirectory() as tmp:
    extra = os.path.join(tmp, "extra.types")
    with open(extra, "w", encoding="utf-8") as handle:
        handle.write("text/x-extra extra\napplication/x-extra2 e2 e3\n")
    show("init-files:", mimetypes.init([extra]))
    show("init-files-guess:", mimetypes.guess_type("a.extra"), mimetypes.guess_type("a.e3"),
         mimetypes.guess_extension("application/x-extra2"))
    # `files` given and a database exists: it is reused, read in place.
    old_db = mimetypes._db
    show("init-again-files:", mimetypes.init([extra]))
    show("init-reuses-db:", mimetypes._db is not old_db)
    show("init-missing-file:", mimetypes.init([os.path.join(tmp, "none.types")]))
    show("init-tuple:", mimetypes.init((extra,)))
    show("init-generator:", mimetypes.init(f for f in [extra]))
    show("init-str-files:", mimetypes.init(files=[pathlib.Path(extra)]))
    show("init-extra-persists:", mimetypes.guess_type("a.extra"))

# `init()` with files=[] rebuilds the default database (no extra file) ------------------------------
mimetypes.init(files=[])
show("init-reset:", mimetypes.guess_type("a.extra"), mimetypes.guess_type("a.modx"),
     mimetypes.guess_type("a.html"))

# `init()` with no arguments rebuilds the host-default database; compared as a whole.
mimetypes.init()
show("init-default-inited:", mimetypes.inited, mimetypes.guess_type("a.py")[1])
mimetypes.init(files=[])
show("init-files-resets-extra:", mimetypes.guess_type("a.extra"))

# `_db` is created lazily by the module-level functions ----------------------------------------------------
mimetypes._db = None
mimetypes.inited = False
show("lazy-guess:", mimetypes.guess_type("a.html"), mimetypes.inited, mimetypes._db is not None)
mimetypes._db = None
show("lazy-ext:", mimetypes.guess_extension("text/html"), mimetypes._db is not None)
mimetypes._db = None
mimetypes.add_type("application/x-lazy", ".lazy")
show("lazy-add:", mimetypes.guess_type("a.lazy"))
mimetypes._db = None
show("lazy-all:", mimetypes.guess_all_extensions("text/html"), mimetypes._db is not None)

# `MimeTypes()` runs `init()` only while `inited` is false ---------------------------------------------------
calls = []
real_init = mimetypes.init
mimetypes.init = lambda files=None: (calls.append(files), real_init(files))[1]
mimetypes.inited = True
MimeTypes()
show("no-init-when-inited:", calls)
mimetypes.inited = False
MimeTypes()
show("init-when-not-inited:", calls, mimetypes.inited)
mimetypes.init = real_init

# Patched module globals are honoured by new instances ---------------------------------------------------------
saved = {name: getattr(mimetypes, name) for name in
         ("_types_map_default", "_common_types_default", "_suffix_map_default", "_encodings_map_default")}
mimetypes._types_map_default = {".zzz": "text/zzz"}
mimetypes._common_types_default = {".yyy": "text/yyy"}
mimetypes._suffix_map_default = {".sfx": ".zzz"}
mimetypes._encodings_map_default = {".enc": "x-enc"}
patched = MimeTypes()
show("patched:", patched.guess_type("a.sfx.enc"), patched.guess_type("a.yyy"),
     patched.guess_type("a.yyy", False), patched.guess_type("a.html"))
for name, value in saved.items():
    setattr(mimetypes, name, value)

# `_default_mime_types()` restores the pristine defaults -------------------------------------------------------------
mimetypes._default_mime_types()
show("default-mime-types:", len(mimetypes.types_map), len(mimetypes._types_map_default),
     mimetypes.types_map is mimetypes._types_map_default)
show("pristine-ctor:", MimeTypes().types_map[True] == mimetypes._types_map_default)

# `from mimetypes import ...` names and subclass pickling-free reuse ---------------------------------------------------
from mimetypes import guess_type, guess_extension, guess_all_extensions, add_type, init

show("from-import:", guess_type("a.json"), guess_extension("application/json"),
     guess_all_extensions("text/csv"), callable(add_type), callable(init))
show("repr-class:", MimeTypes.__name__, MimeTypes.__qualname__, MimeTypes.__mro__[1].__name__)
show("methods:", [n for n in ("add_type", "guess_type", "guess_all_extensions", "guess_extension",
                              "read", "readfp", "read_windows_registry") if callable(getattr(MimeTypes, n))])
