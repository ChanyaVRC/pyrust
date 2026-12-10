"""Generate the compressed CPython 3.12.3 stdlib `__doc__` table (issue #3989).

Run with the CI-pinned CPython 3.12.3 (any other version may differ):

    python tools/generate_stdlib_docstrings.py crates/pyrust/src/stdlib_doc/docstrings.bin

Design
------
* Discovers every built-in stdlib module declared in PyRust's
  `crates/pyrust/src/builtin_modules/mod.rs`, `asyncio_submodules.rs`,
  `encodings_codecs.rs`, and `internal_shims.rs`.
* Excludes `builtins` (already covered by U20 `pyrust_builtins::builtin_doc`),
  internal CLI/data-only shims, and GUI/browser/side-effect modules
  (`tkinter`, `_tkinter`, `turtle`, `turtledemo`, `idlelib`, `antigravity`,
  `this`, `webbrowser`, `wsgiref.simple_server`, `pydoc`) from runtime import.
* Sets `BROWSER=""` so nothing can ever spawn a browser.
* For excluded pure-Python modules (`webbrowser`, `wsgiref.simple_server`,
  `pydoc`, `antigravity`, `this`) and platform-specific pure-Python modules
  that cannot be imported on the generator's host OS (e.g. `curses`, `tty`,
  `pty`, `asyncio.unix_events` on Windows), extracts docstrings statically via
  `ast.parse` on CPython 3.12.3's `Lib/` source tree with zero side effects.
* Sorts keys lexicographically by UTF-8 bytes and packs them into the
  two-level chunked `PRDOC2` layout (issue #4010): an uncompressed header and
  chunk index `(first_key, comp_off, comp_len, raw_len)`, followed by
  independently raw-DEFLATEd chunks (RFC 1951, `wbits=-15`, level 9 — no
  mtime/OS header so regeneration is byte-for-byte reproducible).  Chunks are
  cut at the shallowest key-prefix boundary (module/package edge) inside a
  16-32 KiB raw window and deduplicate identical docstrings per chunk, so the
  runtime only inflates the one chunk containing a looked-up key.

Maintenance modes (all deterministic, no CPython introspection needed):

    python tools/generate_stdlib_docstrings.py --digest  <blob.bin>
    python tools/generate_stdlib_docstrings.py --repack  <old.bin> <new.bin>
    python tools/generate_stdlib_docstrings.py --verify  <a.bin> <b.bin>

`--digest` prints the entry count and SHA-256 of the sorted `(key, doc)`
stream (`u32le len | key | u32le len | doc` per entry) of either a legacy
monolithic `PRDOC1` blob or a chunked `PRDOC2` blob; `--repack` re-emits any
blob as `PRDOC2` without regenerating from CPython; `--verify` proves two blobs
hold exactly the same mapping.
"""

import ast
import importlib
import os
import pathlib
import re
import struct
import sys
import types
import zlib

# Never allow anything to spawn a browser during generation.
os.environ["BROWSER"] = ""

assert sys.version_info[:3] == (3, 12, 3), f"Expected CPython 3.12.3, got {sys.version}"

MAGIC_V1 = b"PRDOC1\0\0"  # legacy monolithic blob (#3989)
MAGIC = b"PRDOC2\0\0"  # two-level chunked blob (#4010)

# Raw (pre-DEFLATE) chunk size window.  A chunk is closed once it would exceed
# CHUNK_MAX_RAW; the cut lands on the shallowest key-prefix boundary found at
# or beyond CHUNK_MIN_RAW so chunks follow module/package edges when possible.
CHUNK_MIN_RAW = 16 * 1024
CHUNK_MAX_RAW = 32 * 1024

# Modules that must NEVER be imported at runtime during generation (GUI,
# browser, stdout side-effects, or non-stdlib / already-covered modules).
NO_IMPORT_MODULES = frozenset(
    {
        "builtins",
        "tkinter",
        "_tkinter",
        "turtle",
        "turtledemo",
        "idlelib",
        "antigravity",
        "this",
        "webbrowser",
        "wsgiref.simple_server",
        "pydoc",
        "pydoc_data",
        "pydoc_data.topics",
        "_pyrust_cli",
        "ensurepip.__main__",
        "asyncio.__main__",
    }
)

# Subset of NO_IMPORT_MODULES that are pure-Python stdlib modules whose
# docstrings can be extracted safely via `ast.parse` without importing them.
AST_SAFE_MODULES = frozenset(
    {
        "antigravity",
        "pydoc",
        "this",
        "webbrowser",
        "wsgiref.simple_server",
    }
)

# Keys whose CPython 3.12.3 docstring varies between Windows and POSIX and is
# already provided with `#[cfg(unix)]` / `#[cfg(windows)]` in per-module
# `native_callable_doc` providers.  Omitting them keeps the generated blob
# 100% OS-independent and lets the platform-conditional native table answer.
OS_SPECIFIC_KEYS = frozenset(
    {
        "locale.getpreferredencoding",
        "shutil.disk_usage",
        "subprocess.Popen.kill",
        "subprocess.Popen.terminate",
        "urllib.request.getproxies",
        "urllib.request.proxy_bypass",
    }
)

MODULE_DUNDER_SKIP = frozenset(
    {
        "__builtins__",
        "__cached__",
        "__doc__",
        "__file__",
        "__loader__",
        "__name__",
        "__package__",
        "__path__",
        "__spec__",
    }
)

CALLABLE_OR_DESC_TYPES = (
    types.FunctionType,
    types.BuiltinFunctionType,
    types.MethodDescriptorType,
    types.WrapperDescriptorType,
    types.ClassMethodDescriptorType,
    types.GetSetDescriptorType,
    types.MemberDescriptorType,
    property,
    classmethod,
    staticmethod,
)


def is_public_or_dunder(name: str) -> bool:
    return (not name.startswith("_")) or (name.startswith("__") and name.endswith("__"))


def discover_pyrust_modules(repo_root: pathlib.Path) -> list[str]:
    bm_dir = repo_root / "crates" / "pyrust" / "src" / "builtin_modules"
    mod_rs = (bm_dir / "mod.rs").read_text(encoding="utf-8")
    match = re.search(r"pyrust_builtin_modules!\s*\{(.*?)\n\}", mod_rs, re.S)
    if not match:
        raise RuntimeError("Could not find `pyrust_builtin_modules! { ... }` in mod.rs")

    modules: set[str] = set()
    for raw_line in match.group(1).splitlines():
        line = raw_line.split("//", 1)[0].strip()
        if not line or line.startswith("#["):
            continue
        m_lit = re.match(r'(?:@flat\s+)?"([^"]+)"\s+as\s+\w+', line)
        if m_lit:
            modules.add(m_lit.group(1))
            continue
        m_id = re.match(r"(?:@flat\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*,?", line)
        if m_id:
            modules.add(m_id.group(1))

    async_rs = (bm_dir / "asyncio_submodules.rs").read_text(encoding="utf-8")
    modules.update(re.findall(r'"(asyncio\.[A-Za-z0-9_.]+)"', async_rs))

    enc_rs = (bm_dir / "encodings_codecs.rs").read_text(encoding="utf-8")
    modules.update(re.findall(r'"(encodings\.[A-Za-z0-9_]+)"', enc_rs))

    shim_rs = (bm_dir / "internal_shims.rs").read_text(encoding="utf-8")
    shim_match = re.search(r"register_shim_dispatch!\s*\((.*?)\);", shim_rs, re.S)
    if not shim_match:
        raise RuntimeError("Could not find `register_shim_dispatch!(...)` in internal_shims.rs")
    for raw_line in shim_match.group(1).splitlines():
        line = raw_line.split("//", 1)[0].strip().rstrip(",")
        if line and re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", line):
            modules.add(line)

    return sorted(modules)


def ast_extract_module(
    stdlib_dir: pathlib.Path,
    mod_name: str,
    entries: dict[str, str],
) -> bool:
    rel = mod_name.replace(".", "/")
    path = stdlib_dir / (rel + ".py")
    if not path.exists():
        path = stdlib_dir / rel / "__init__.py"
    if not path.exists():
        return False

    source = path.read_text(encoding="utf-8", errors="replace")
    tree = ast.parse(source, filename=str(path))
    mdoc = ast.get_docstring(tree, clean=False)
    if isinstance(mdoc, str):
        entries[mod_name] = mdoc

    def visit_class(cls_node: ast.ClassDef, prefix: str) -> None:
        cdoc = ast.get_docstring(cls_node, clean=False)
        if isinstance(cdoc, str):
            entries[prefix] = cdoc
        for child in cls_node.body:
            if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                if is_public_or_dunder(child.name):
                    fdoc = ast.get_docstring(child, clean=False)
                    if isinstance(fdoc, str):
                        entries[f"{prefix}.{child.name}"] = fdoc
            elif isinstance(child, ast.ClassDef):
                if is_public_or_dunder(child.name):
                    visit_class(child, f"{prefix}.{child.name}")

    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if is_public_or_dunder(node.name):
                fdoc = ast.get_docstring(node, clean=False)
                if isinstance(fdoc, str):
                    entries[f"{mod_name}.{node.name}"] = fdoc
        elif isinstance(node, ast.ClassDef):
            if is_public_or_dunder(node.name):
                visit_class(node, f"{mod_name}.{node.name}")

    return True


def record_class(
    entries: dict[str, str],
    mod_name: str,
    attr_prefix: str,
    cls: type,
    *,
    depth: int = 0,
) -> None:
    if depth > 2 or cls.__module__ == "builtins":
        return

    own_doc = cls.__dict__.get("__doc__")
    if not isinstance(own_doc, str):
        own_doc = None

    canon_prefix = None
    cls_mod = getattr(cls, "__module__", None)
    cls_qual = getattr(cls, "__qualname__", None)
    if (
        isinstance(cls_mod, str)
        and isinstance(cls_qual, str)
        and cls_mod != "builtins"
        and "<locals>" not in cls_qual
        # Pure-Python reference modules (e.g. `_pydecimal`, which spoofs
        # `__name__ = 'decimal'`) must never overwrite the C-accelerated
        # public module's class entries in the table.
        and not mod_name.startswith("_py")
    ):
        candidate = f"{cls_mod}.{cls_qual}"
        if candidate != f"{mod_name}.{attr_prefix}":
            canon_prefix = candidate

    if own_doc is not None:
        entries[f"{mod_name}.{attr_prefix}"] = own_doc
        if canon_prefix is not None:
            entries.setdefault(canon_prefix, own_doc)

    seen_members: set[str] = set()
    for base in cls.__mro__:
        if base is object:
            break
        for member_name, raw in vars(base).items():
            if member_name in seen_members:
                continue
            if not is_public_or_dunder(member_name) or member_name == "__doc__":
                continue
            seen_members.add(member_name)
            if base is cls and isinstance(raw, type):
                record_class(
                    entries,
                    mod_name,
                    f"{attr_prefix}.{member_name}",
                    raw,
                    depth=depth + 1,
                )
                continue

            if isinstance(raw, (classmethod, staticmethod)):
                member_doc = getattr(raw.__func__, "__doc__", None)
            elif isinstance(raw, property):
                member_doc = raw.__doc__
            elif isinstance(raw, CALLABLE_OR_DESC_TYPES):
                member_doc = getattr(raw, "__doc__", None)
            else:
                continue

            if isinstance(member_doc, str):
                entries[f"{mod_name}.{attr_prefix}.{member_name}"] = member_doc
                if canon_prefix is not None:
                    entries.setdefault(f"{canon_prefix}.{member_name}", member_doc)
                if (
                    isinstance(cls_qual, str)
                    and cls_qual != attr_prefix
                    and "<locals>" not in cls_qual
                ):
                    entries.setdefault(f"{mod_name}.{cls_qual}.{member_name}", member_doc)
                if isinstance(raw, types.FunctionType) and not mod_name.startswith("_py"):
                    raw_mod = getattr(raw, "__module__", None)
                    raw_qual = getattr(raw, "__qualname__", None)
                    if (
                        isinstance(raw_mod, str)
                        and isinstance(raw_qual, str)
                        and raw_mod != "builtins"
                        and "<locals>" not in raw_qual
                    ):
                        entries.setdefault(f"{raw_mod}.{raw_qual}", member_doc)
                elif isinstance(raw, types.BuiltinFunctionType):
                    raw_self = getattr(raw, "__self__", None)
                    if raw_self is not None and not isinstance(raw_self, types.ModuleType):
                        self_cls = type(raw_self)
                        self_mod = getattr(self_cls, "__module__", None)
                        self_qual = getattr(self_cls, "__qualname__", None)
                        if (
                            isinstance(self_mod, str)
                            and isinstance(self_qual, str)
                            and self_mod != "builtins"
                            and "<locals>" not in self_qual
                        ):
                            entries.setdefault(
                                f"{self_mod}.{self_qual}.{member_name}", member_doc
                            )
                base_mod = getattr(base, "__module__", None)
                base_qual = getattr(base, "__qualname__", None)
                if (
                    base is not cls
                    and not mod_name.startswith("_py")
                    and isinstance(base_mod, str)
                    and isinstance(base_qual, str)
                    and base_mod != "builtins"
                    and "<locals>" not in base_qual
                ):
                    entries.setdefault(f"{base_mod}.{base_qual}.{member_name}", member_doc)
                    if base_mod.startswith(f"{mod_name}."):
                        entries.setdefault(f"{mod_name}.{base_qual}.{member_name}", member_doc)


def collect_docstrings(repo_root: pathlib.Path) -> dict[str, str]:
    stdlib_dir = pathlib.Path(sys._stdlib_dir)
    modules = discover_pyrust_modules(repo_root)
    entries: dict[str, str] = {}

    for mod_name in modules:
        if mod_name in ("builtins", "_pyrust_cli", "pydoc_data", "pydoc_data.topics"):
            continue
        if mod_name in NO_IMPORT_MODULES:
            if mod_name in AST_SAFE_MODULES:
                ast_extract_module(stdlib_dir, mod_name, entries)
            continue

        try:
            mod = importlib.import_module(mod_name)
        except Exception:
            ast_extract_module(stdlib_dir, mod_name, entries)
            continue

        mdoc = getattr(mod, "__doc__", None)
        if isinstance(mdoc, str):
            entries[mod_name] = mdoc

        for attr_name, val in vars(mod).items():
            if not is_public_or_dunder(attr_name) or attr_name in MODULE_DUNDER_SKIP:
                continue
            # `typing.io` and `typing.re` emit DeprecationWarning on attribute access.
            if mod_name == "typing" and attr_name in ("io", "re"):
                continue
            if isinstance(val, types.ModuleType):
                continue

            if isinstance(val, type):
                record_class(entries, mod_name, attr_name, val)
            elif isinstance(
                val,
                (types.FunctionType, types.BuiltinFunctionType, types.MethodType),
            ):
                fdoc = getattr(val, "__doc__", None)
                if isinstance(fdoc, str):
                    entries[f"{mod_name}.{attr_name}"] = fdoc
            elif (
                isinstance(val, tuple)
                and type(val) is not tuple
                and getattr(type(val), "__module__", None) == mod_name
            ):
                # Capture structseq classes exposed via singleton instances
                # (e.g. `sys.version_info`, `sys.flags`, `sys.float_info`, ...).
                record_class(entries, mod_name, type(val).__name__, type(val))
            else:
                # Capture special-form / special-alias objects carrying their
                # own per-instance docstring (whether via `__dict__` or
                # `__slots__`, e.g. `typing.Optional`, `typing.Union`,
                # `typing.ClassVar`, `typing.Final`, `typing.Literal`,
                # `typing.Callable`, `typing.List`, `typing.Dict`, ...).
                val_cls = type(val)
                if getattr(val_cls, "__module__", None) == mod_name:
                    own_doc = getattr(val, "__doc__", None)
                    if isinstance(own_doc, str):
                        cls_doc = getattr(val_cls, "__doc__", None)
                        val_dict = getattr(val, "__dict__", None)
                        has_own = (isinstance(val_dict, dict) and "__doc__" in val_dict) or (
                            own_doc != cls_doc
                        )
                        if has_own:
                            entries[f"{mod_name}.{attr_name}"] = own_doc
                        elif (
                            isinstance(cls_doc, str)
                            and val_cls.__name__.startswith("_")
                            and "<locals>" not in getattr(val_cls, "__qualname__", "")
                        ):
                            # Capture private enum/helper classes exposed via
                            # public module members (e.g. `ssl._SSLMethod` via
                            # `ssl.PROTOCOL_TLS`).
                            entries.setdefault(f"{mod_name}.{val_cls.__name__}", cls_doc)

    for key in OS_SPECIFIC_KEYS:
        entries.pop(key, None)

    return entries


def _chunk_prefix_depth(prev_key: bytes, key: bytes) -> int:
    """Number of leading dotted components shared by two adjacent sorted keys
    (lower means a shallower, i.e. more module-like, boundary)."""
    depth = 0
    for a, b in zip(prev_key.split(b"."), key.split(b".")):
        if a != b:
            break
        depth += 1
    return depth


def _split_chunks(rows: list[tuple[bytes, bytes]]) -> list[list[tuple[bytes, bytes]]]:
    """Cut sorted `(key, doc)` rows into chunks of <= CHUNK_MAX_RAW bytes."""
    chunks: list[list[tuple[bytes, bytes]]] = []
    cur: list[tuple[bytes, bytes]] = []
    sizes: list[int] = []  # cumulative undeduped raw size after each row of `cur`

    def cost(row: tuple[bytes, bytes]) -> int:
        return len(row[0]) + len(row[1]) + 8

    for row in rows:
        total = (sizes[-1] if sizes else 0) + cost(row)
        if cur and total > CHUNK_MAX_RAW:
            # Candidate cut positions k (cur[:k] | cur[k:]) with enough raw
            # bytes in the head; choose the shallowest prefix boundary, latest
            # on ties.  Fall back to cutting right here.
            best = len(cur)
            best_depth = None
            for k in range(1, len(cur)):
                if sizes[k - 1] < CHUNK_MIN_RAW:
                    continue
                depth = _chunk_prefix_depth(cur[k - 1][0], cur[k][0])
                if best_depth is None or depth <= best_depth:
                    best, best_depth = k, depth
            chunks.append(cur[:best])
            cur = cur[best:]
            base = sizes[best - 1] if best else 0
            sizes = [x - base for x in sizes[best:]]
        cur.append(row)
        sizes.append((sizes[-1] if sizes else 0) + cost(row))
    if cur:
        chunks.append(cur)
    return chunks


def _pack_chunk(rows: list[tuple[bytes, bytes]]) -> bytes:
    """Raw (uncompressed) chunk payload: per-chunk dedupe, sorted keys."""
    doc_to_idx: dict[bytes, int] = {}
    unique_docs: list[bytes] = []
    entry_rows: list[tuple[bytes, int]] = []
    for kb, db in rows:
        idx = doc_to_idx.get(db)
        if idx is None:
            idx = len(unique_docs)
            doc_to_idx[db] = idx
            unique_docs.append(db)
        if len(kb) > 0xFFFF:
            raise ValueError(f"Key exceeds u16 length: {kb!r}")
        entry_rows.append((kb, idx))
    if len(unique_docs) > 0xFFFF:
        raise ValueError(f"Unique docstring count in chunk exceeds u16: {len(unique_docs)}")

    docs_blob = b"".join(unique_docs)
    keys_blob = b"".join(kb for kb, _ in entry_rows)
    buf = bytearray()
    buf.extend(
        struct.pack("<IIII", len(unique_docs), len(docs_blob), len(entry_rows), len(keys_blob))
    )
    for db in unique_docs:
        buf.extend(struct.pack("<I", len(db)))
    for kb, idx in entry_rows:
        buf.extend(struct.pack("<HH", len(kb), idx))
    buf.extend(docs_blob)
    buf.extend(keys_blob)
    return bytes(buf)


def pack_blob(entries: dict[str, str]) -> bytes:
    """Pack `(key, doc)` pairs into the chunked `PRDOC2` layout.

    Layout (little endian):
      magic[8] | u32 chunk_count | u32 entry_count | u32 index_len
      index: chunk_count x (u32 comp_off, u32 comp_len, u32 raw_len,
                            u16 first_key_len, first_key bytes)
      data:  concatenated independent raw-DEFLATE chunks; `comp_off` is
             relative to the first byte after the index.
    """
    rows = sorted(
        ((k.encode("utf-8"), v.encode("utf-8")) for k, v in entries.items()),
        key=lambda r: r[0],
    )
    chunks = _split_chunks(rows)

    index = bytearray()
    data = bytearray()
    for chunk_rows in chunks:
        raw = _pack_chunk(chunk_rows)
        compressor = zlib.compressobj(level=9, method=zlib.DEFLATED, wbits=-15)
        comp = compressor.compress(raw) + compressor.flush()
        first_key = chunk_rows[0][0]
        index.extend(struct.pack("<IIIH", len(data), len(comp), len(raw), len(first_key)))
        index.extend(first_key)
        data.extend(comp)

    header = MAGIC + struct.pack("<III", len(chunks), len(rows), len(index))
    return bytes(header) + bytes(index) + bytes(data)


def _unpack_chunk_rows(raw: bytes) -> list[tuple[bytes, bytes]]:
    num_docs, docs_len, num_entries, keys_len = struct.unpack_from("<IIII", raw, 0)
    cursor = 16
    doc_lens = struct.unpack_from(f"<{num_docs}I", raw, cursor)
    cursor += 4 * num_docs
    ent = struct.unpack_from("<" + "HH" * num_entries, raw, cursor)
    cursor += 4 * num_entries
    docs_blob = raw[cursor : cursor + docs_len]
    keys_blob = raw[cursor + docs_len : cursor + docs_len + keys_len]
    assert cursor + docs_len + keys_len == len(raw), "trailing/missing chunk bytes"
    docs: list[bytes] = []
    off = 0
    for n in doc_lens:
        docs.append(docs_blob[off : off + n])
        off += n
    assert off == docs_len
    rows = []
    koff = 0
    for i in range(num_entries):
        klen, didx = ent[2 * i], ent[2 * i + 1]
        rows.append((keys_blob[koff : koff + klen], docs[didx]))
        koff += klen
    assert koff == keys_len
    return rows


def unpack_blob(blob: bytes) -> list[tuple[bytes, bytes]]:
    """Decode a `PRDOC1` or `PRDOC2` blob into sorted `(key, doc)` byte rows."""
    if blob[:8] != MAGIC:
        # Legacy `PRDOC1` blobs are one raw-DEFLATE stream whose payload starts
        # with the magic (the magic itself is compressed).
        raw = zlib.decompress(blob, -15)
        if raw[:8] != MAGIC_V1:
            raise ValueError(f"unknown docstrings blob magic {blob[:8]!r}")
        return _unpack_chunk_rows(raw[8:])
    chunk_count, entry_count, index_len = struct.unpack_from("<III", blob, 8)
    cursor = 20
    index_end = cursor + index_len
    base = index_end
    rows: list[tuple[bytes, bytes]] = []
    prev_end = 0
    for _ in range(chunk_count):
        comp_off, comp_len, raw_len, fk_len = struct.unpack_from("<IIIH", blob, cursor)
        cursor += 14
        first_key = blob[cursor : cursor + fk_len]
        cursor += fk_len
        assert comp_off == prev_end, "chunks must be contiguous"
        prev_end = comp_off + comp_len
        raw = zlib.decompress(blob[base + comp_off : base + prev_end], -15)
        assert len(raw) == raw_len
        chunk_rows = _unpack_chunk_rows(raw)
        assert chunk_rows[0][0] == first_key, "first_key mismatch"
        rows.extend(chunk_rows)
    assert cursor == index_end and base + prev_end == len(blob)
    assert len(rows) == entry_count
    return rows


def digest_rows(rows: list[tuple[bytes, bytes]]) -> str:
    import hashlib

    h = hashlib.sha256()
    for kb, db in rows:
        h.update(struct.pack("<I", len(kb)))
        h.update(kb)
        h.update(struct.pack("<I", len(db)))
        h.update(db)
    return h.hexdigest()


def check_sorted(rows: list[tuple[bytes, bytes]]) -> None:
    for a, b in zip(rows, rows[1:]):
        if not a[0] < b[0]:
            raise AssertionError(f"keys not strictly sorted: {a[0]!r} !< {b[0]!r}")


def load_rows(path: str) -> list[tuple[bytes, bytes]]:
    rows = unpack_blob(pathlib.Path(path).read_bytes())
    check_sorted(rows)
    return rows


def report(path: str, rows: list[tuple[bytes, bytes]]) -> None:
    size = pathlib.Path(path).stat().st_size
    unique = len({d for _, d in rows})
    print(
        f"{path}: {size:,} bytes, {len(rows):,} entries, {unique:,} unique docs, "
        f"sha256={digest_rows(rows)}"
    )


def main() -> None:
    args = sys.argv[1:]
    if len(args) == 2 and args[0] == "--digest":
        report(args[1], load_rows(args[1]))
        return
    if len(args) == 3 and args[0] == "--repack":
        rows = load_rows(args[1])
        out = pack_blob({k.decode("utf-8"): v.decode("utf-8") for k, v in rows})
        pathlib.Path(args[2]).write_bytes(out)
        report(args[2], load_rows(args[2]))
        return
    if len(args) == 3 and args[0] == "--verify":
        a, b = load_rows(args[1]), load_rows(args[2])
        if a != b:
            sys.exit("MISMATCH: blobs hold different (key, doc) mappings")
        report(args[1], a)
        report(args[2], b)
        print("OK: identical (key, doc) mappings")
        return
    if len(args) != 1 or args[0].startswith("--"):
        sys.exit(
            f"usage: {sys.argv[0]} <output.bin> | --digest <blob> | "
            "--repack <old> <new> | --verify <a> <b>"
        )
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    output = pathlib.Path(args[0])
    output.parent.mkdir(parents=True, exist_ok=True)

    entries = collect_docstrings(repo_root)
    compressed = pack_blob(entries)
    output.write_bytes(compressed)
    report(str(output), load_rows(str(output)))


if __name__ == "__main__":
    main()
