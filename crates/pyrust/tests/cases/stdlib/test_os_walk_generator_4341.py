"""os.walk is a lazy generator with CPython's signature, pruning, onerror and followlinks (#4341)."""

import inspect
import os
import pathlib
import shlex
import shutil
import sys
import tempfile

print(inspect.signature(os.walk))

root = tempfile.mkdtemp()
try:
    for rel in ("a/x.txt", "a/deep/d.txt", "b/y.txt", "c/.keep", "f.txt"):
        path = os.path.join(root, *rel.split("/"))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        open(path, "w").close()
    os.remove(os.path.join(root, "c", ".keep"))

    def rel(path):
        path = os.fsdecode(path)
        return os.path.relpath(path, os.fsdecode(root)).replace(os.sep, "/")

    def show(walker, sort_dirs=True):
        for top, dirs, files in walker:
            if sort_dirs:
                dirs.sort()
            print(rel(top), list(map(os.fsdecode, dirs)), sorted(map(os.fsdecode, files)))

    print("-- topdown")
    show(os.walk(root))
    print("-- positional and keyword arguments")
    show(os.walk(root, True, None, False))
    show(os.walk(top=root, topdown=True, onerror=None, followlinks=False))
    print("-- pruned in place")

    def pruned():
        for top, dirs, files in os.walk(root):
            dirs[:] = sorted(d for d in dirs if d != "a")
            yield top, dirs, files

    show(pruned(), sort_dirs=False)
    print("-- reordered in place")
    for top, dirs, files in os.walk(root):
        dirs.sort(reverse=True)
        print(rel(top))
    print("-- bottom-up")
    seen = []
    listing = []
    for top, dirs, files in os.walk(root, topdown=False):
        seen.append(rel(top))
        listing.append((rel(top), sorted(dirs), sorted(files)))
    print(sorted(listing))
    print(seen[-1], sorted(seen), all(
        seen.index(d) < seen.index(os.path.dirname(d) or ".") for d in seen if d != "."
    ))
    print("-- lazy")
    walker = os.walk(root)
    print(type(walker).__name__, iter(walker) is walker)
    first = next(walker)
    print(rel(first[0]), isinstance(first, tuple))
    shutil.rmtree(os.path.join(root, "b"))
    remaining = sorted(rel(top) for top, _, _ in walker)
    print("b" in remaining, sorted(remaining))
    print("-- bytes and PathLike")
    top, dirs, files = next(os.walk(os.fsencode(root)))
    print(type(top).__name__, {type(name).__name__ for name in dirs + files})
    top, dirs, files = next(os.walk(pathlib.Path(root)))
    print(type(top).__name__, rel(top))
    print("-- onerror")
    missing = os.path.join(root, "missing")
    print(list(os.walk(missing)))
    errors = []
    print(list(os.walk(missing, onerror=errors.append)), [
        (type(e).__name__, os.path.basename(e.filename)) for e in errors
    ])
    byte_errors = []
    list(os.walk(os.fsencode(missing), onerror=byte_errors.append))
    print([(type(e).__name__, os.path.basename(e.filename)) for e in byte_errors])
    if sys.platform == "linux":
        # Raw non-UTF-8 names exist only on Linux (APFS and NTFS reject them),
        # and PyRust's file APIs take UTF-8 paths, so the shell creates them.
        os.system(
            f"d={shlex.quote(root)}/caf$(printf '\\351'); mkdir -p \"$d/sub\" "
            "&& touch \"$d/sub/f$(printf '\\377').txt\""
        )
        base = os.fsencode(root)
        for top, dirs, files in os.walk(os.path.join(base, b"caf\xe9")):
            print(top[len(base) :], dirs, files)
        print(sorted(top[len(base) :] for top, _, _ in os.walk(base, topdown=False)))
        os.system(f"rm -rf {shlex.quote(root)}/caf*")
    os.mkdir(os.path.join(root, "late"))
    seen_errors = []
    for top, dirs, files in os.walk(root, onerror=lambda e: seen_errors.append(rel(e.filename))):
        if "late" in dirs:
            os.rmdir(os.path.join(root, "late"))
    print(seen_errors)
    print("-- symlinks")
    try:
        os.symlink(os.path.join(root, "a"), os.path.join(root, "link"), target_is_directory=True)
    except (OSError, NotImplementedError):
        print("symlinks unavailable")
    else:
        for follow in (False, True):
            print(follow, sorted(rel(top) for top, _, _ in os.walk(root, followlinks=follow)))
            print(follow, sorted(
                rel(top) for top, _, _ in os.walk(root, topdown=False, followlinks=follow)
            ))
            print(follow, [d for top, dirs, _ in os.walk(root, followlinks=follow) if top == root for d in sorted(dirs)])
finally:
    shutil.rmtree(root, ignore_errors=True)
