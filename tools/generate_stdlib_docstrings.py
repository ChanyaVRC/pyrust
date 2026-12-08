"""Generate the compressed CPython 3.12.3 stdlib `__doc__` table (issue #3989).

Run with the CI-pinned CPython 3.12.3 (any other version may differ):

    python tools/generate_stdlib_docstrings.py crates/pyrust/src/stdlib_doc/docstrings.bin

Design
------
* Discovers every built-in stdlib module declared in PyRust's
  `crates/pyrust/src/builtin_modules/mod.rs` and `asyncio_submodules.rs`.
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
* Deduplicates identical docstrings, sorts keys lexicographically by UTF-8
  bytes, packs into the compact `PRDOC1` binary layout, and compresses with
  deterministic raw DEFLATE (RFC 1951, `wbits=-15`, level 9 — no mtime/OS
  header so regeneration is byte-for-byte reproducible).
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

MAGIC = b"PRDOC1\0\0"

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
                base_mod = getattr(base, "__module__", None)
                base_qual = getattr(base, "__qualname__", None)
                if (
                    base is not cls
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

    for key in OS_SPECIFIC_KEYS:
        entries.pop(key, None)

    return entries


def pack_blob(entries: dict[str, str]) -> bytes:
    """Pack sorted `(key, doc)` pairs into deterministic raw-DEFLATE `PRDOC1`."""
    sorted_keys = sorted(entries.keys(), key=lambda s: s.encode("utf-8"))

    # Deduplicate docstrings in first-seen sorted-key order so docstrings from
    # the same module remain adjacent for better DEFLATE compression.
    doc_to_idx: dict[str, int] = {}
    unique_docs: list[bytes] = []
    entry_rows: list[tuple[bytes, int]] = []

    for key in sorted_keys:
        doc = entries[key]
        idx = doc_to_idx.get(doc)
        if idx is None:
            idx = len(unique_docs)
            doc_to_idx[doc] = idx
            unique_docs.append(doc.encode("utf-8"))
        kb = key.encode("utf-8")
        if len(kb) > 0xFFFF:
            raise ValueError(f"Key exceeds u16 length: {key!r}")
        entry_rows.append((kb, idx))

    if len(unique_docs) > 0xFFFF:
        raise ValueError(f"Unique docstring count exceeds u16: {len(unique_docs)}")

    docs_blob = b"".join(unique_docs)
    keys_blob = b"".join(kb for kb, _ in entry_rows)

    buf = bytearray()
    buf.extend(MAGIC)
    buf.extend(
        struct.pack(
            "<IIII",
            len(unique_docs),
            len(docs_blob),
            len(entry_rows),
            len(keys_blob),
        )
    )
    for db in unique_docs:
        buf.extend(struct.pack("<I", len(db)))
    for kb, idx in entry_rows:
        buf.extend(struct.pack("<HH", len(kb), idx))
    buf.extend(docs_blob)
    buf.extend(keys_blob)

    compressor = zlib.compressobj(level=9, method=zlib.DEFLATED, wbits=-15)
    return compressor.compress(bytes(buf)) + compressor.flush()


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(f"usage: {sys.argv[0]} <output.bin>")
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    output = pathlib.Path(sys.argv[1])
    output.parent.mkdir(parents=True, exist_ok=True)

    entries = collect_docstrings(repo_root)
    compressed = pack_blob(entries)
    output.write_bytes(compressed)

    unique_count = len(set(entries.values()))
    print(
        f"Wrote {output} ({len(compressed):,} bytes compressed, "
        f"{len(entries):,} entries, {unique_count:,} unique docstrings)"
    )


if __name__ == "__main__":
    main()
