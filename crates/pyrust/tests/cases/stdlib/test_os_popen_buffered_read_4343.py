"""os.popen().read(n) / readline(size) return characters and keep the rest buffered (#4343)."""

import locale
import os
import tempfile

# CPython decodes the pipe with the locale encoding, PyRust always as UTF-8.
UTF8 = locale.getencoding().lower().replace("-", "") == "utf8"

tmp = tempfile.mkdtemp()
path = os.path.join(tmp, "data.bin")
show = ("type " if os.name == "nt" else "cat ") + path


def popen_of(data):
    with open(path, "wb") as f:
        f.write(data)
    return os.popen(show)


try:
    print("-- characters, not bytes")
    with popen_of(b"abxy\r\nline2\r\nlast") as p:
        print([p.read(1) for _ in range(3)])
        print(repr(p.read(2)))
        print(repr(p.readline(3)), repr(p.readline()))
        print(repr(p.read(100)), repr(p.read(1)))
    if UTF8:
        print("-- multi-byte characters are never split")
        with popen_of("é\u3042xy\r\nline2".encode()) as p:
            print([p.read(1) for _ in range(3)], repr(p.read(2)), repr(p.readline(3)))
    print("-- the rest of a line stays buffered")
    with popen_of(b"abcdefg\nhi\njk\n") as p:
        print(repr(p.readline(3)), repr(p.readline(3)), repr(p.readline(3)), repr(p.readline(0)))
        print(repr(p.read(1)), list(p))
    print("-- read(1) then the other readers")
    with popen_of(b"a\nb\nc\n") as p:
        print(repr(p.read(1)), p.readlines())
    with popen_of(b"a\nb\nc\n") as p:
        print(repr(p.read(2)), next(iter(p)), repr(p.read()))
    print("-- chunk boundaries")
    for char in ("e", "é") if UTF8 else ("e",):
        text = (char * 5000 + "\r\n") * 3
        with popen_of(text.encode()) as p:
            parts = [p.read(7777), p.read(7777)]
            parts.append(p.read())
            print([len(part) for part in parts], "".join(parts) == text.replace("\r\n", "\n"))
        with popen_of(("a" * 8191 + char + "b" * 8190 + "\r\n").encode()) as p:
            print(len(p.readline()), len(p.read()))
    print("-- one line spanning many chunks")
    for char in ("e", "é") if UTF8 else ("e",):
        line = char * 200000
        with popen_of((line + "\r\n" + line + "\r").encode()) as p:
            print(len(p.readline(100000)), len(p.readline()), len(p.readline()), repr(p.readline()))
        with popen_of((line + "\r\n" + line + "\r").encode()) as p:
            print(len(p.read(150000)), len(p.read(150000)), len(p.read(150000)), len(p.read()))
        with popen_of((line + "\r\n" + line + "\r").encode()) as p:
            print([len(x) for x in p.readlines()])
    print("-- carriage returns")
    with popen_of(b"x\r") as p:
        print(repr(p.read(1)), repr(p.read()))
    with popen_of(b"x\ry\r\nz\r") as p:
        print(repr(p.readline()), repr(p.readline()), repr(p.readline()), repr(p.readline()))
    with popen_of(b"") as p:
        print(repr(p.read(1)), repr(p.readline(1)), p.readlines())
finally:
    os.remove(path)
    os.rmdir(tmp)
