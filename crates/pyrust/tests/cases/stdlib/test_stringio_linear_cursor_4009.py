# Issue #4009: `io.StringIO` keeps its text in per-instance native state with
# a memoised (codepoint, byte) cursor, so sequential reads cost O(line) and
# appends at EOF are amortised O(len). None of that may be observable:
#   1. a seeded differential fuzz (>= 5,000 ops over ASCII / BMP / astral /
#      lone-surrogate text in all five `newline` modes) must match CPython
#      on every return value, `tell()`, `newlines`, and `getvalue()`;
#   2. overseek NUL padding and `seek()` argument errors;
#   3. `readline(limit)` cut inside multi-byte / astral / surrogate runs, and
#      `truncate()` shrinking and past EOF;
#   4. closed-stream and uninitialized-object errors;
#   5. `__getstate__` / `__setstate__`, `copy`, `deepcopy`, and `pickle`
#      mid-stream, with copies fully independent of the original;
#   6. Python subclasses;
#   7. stdlib consumers writing into a StringIO;
#   8. 100k-line iteration and 100k appends (a quadratic cursor would blow
#      the fixture time limit).

import contextlib
import copy
import csv
import hashlib
import io
import itertools
import json
import pickle
import traceback
from email.generator import Generator
from email.message import EmailMessage

MODES = (None, "", "\n", "\r", "\r\n")


def attempt(fn):
    try:
        return repr(fn())
    except Exception as exc:
        return f"{type(exc).__name__}: {exc}"


# ── 1. Seeded differential fuzz ──────────────────────────────────────────────


class Lcg:
    """Deterministic generator independent of `random`'s implementation."""

    def __init__(self, seed):
        self.state = seed & 0xFFFFFFFFFFFFFFFF

    def below(self, n):
        self.state = (self.state * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return (self.state >> 33) % n


PIECES = (
    "a",
    "bc",
    "xyz",
    " ",
    "\n",
    "\r",
    "\r\n",
    "\n\r",
    "\x00",
    "\xe9",
    "€",
    "\U0001F600",
    "\ud800",
    "\udc00",
    "😀",
    "line\n",
    "€x\r",
)


def random_text(rng):
    return "".join(PIECES[rng.below(len(PIECES))] for _ in range(rng.below(5)))


def fuzz(mode, seed, steps):
    rng = Lcg(seed)
    sio = io.StringIO(random_text(rng), newline=mode)
    digest = hashlib.sha256()
    for step in range(steps):
        op = rng.below(16)
        if op <= 3:
            text = random_text(rng)
            label = f"write({text!r})"
            result = attempt(lambda: sio.write(text))
        elif op == 4:
            target = rng.below(len(sio.getvalue()) + 4)
            label = f"seek({target})"
            result = attempt(lambda: sio.seek(target))
        elif op == 5:
            whence = 1 + rng.below(2)
            label = f"seek(0, {whence})"
            result = attempt(lambda: sio.seek(0, whence))
        elif op == 6:
            size = (None, -1, 0, 1, 2, 3, 5, 8)[rng.below(8)]
            label = f"read({size})"
            result = attempt(lambda: sio.read(size))
        elif op == 7:
            label = "read()"
            result = attempt(sio.read)
        elif op <= 9:
            limit = (None, -1, 0, 1, 2, 3, 4, 7, 50)[rng.below(9)]
            label = f"readline({limit})"
            result = attempt(lambda: sio.readline(limit))
        elif op == 10:
            hint = (-1, 0, 1, 3, 10)[rng.below(5)]
            label = f"readlines({hint})"
            result = attempt(lambda: sio.readlines(hint))
        elif op == 11:
            size = (None, rng.below(len(sio.getvalue()) + 4))[rng.below(2)]
            label = f"truncate({size})"
            result = attempt(lambda: sio.truncate(size))
        elif op == 12:
            label = "next"
            result = attempt(lambda: next(sio))
        elif op == 13:
            label = "iter2"
            result = attempt(lambda: list(itertools.islice(sio, 2)))
        elif op == 14:
            label = "getvalue"
            result = attempt(sio.getvalue)
        else:
            # Re-create now and then so buffers stay short and memos go cold.
            if len(sio.getvalue()) > 120 or rng.below(4) == 0:
                initial = random_text(rng)
                label = f"StringIO({initial!r})"
                sio = io.StringIO(initial, newline=mode)
                result = "new"
            else:
                label = "tell"
                result = attempt(sio.tell)
        record = f"{label}|{result}|{sio.tell()}|{sio.newlines!r}|{sio.getvalue()!r}\n"
        digest.update(record.encode("utf-8", "backslashreplace"))
        if step % 300 == 299:
            print("fuzz", repr(mode), seed, step + 1, sio.tell(), len(sio.getvalue()), digest.hexdigest()[:16])
    return steps


total_ops = 0
for index, mode in enumerate(MODES):
    total_ops += fuzz(mode, 4009 + 7919 * index, 1200)
print("fuzz ops", total_ops)

# Lone surrogates written separately stay two codepoints.
pair = io.StringIO()
pair.write("\ud83d")
pair.write("\ude00")
pair.seek(0)
print("pair", len(pair.getvalue()), repr(pair.read(1)), repr(pair.read()), pair.tell())

# ── 2. Overseek NUL padding and seek() argument errors ──────────────────────

s = io.StringIO("ab")
print("overseek", s.seek(5), s.write("\U0001F600x"), repr(s.getvalue()), s.tell())
print("empty overseek write", s.seek(20), s.write(""), s.tell(), repr(s.getvalue()))
print("overseek read", repr(s.read()), repr(s.readline()), s.readlines(), s.tell())
print("overseek next", attempt(lambda: next(s)), s.tell())
s.seek(1)
print("overwrite past EOF", s.write("€" * 9), repr(s.getvalue()), s.tell())
s = io.StringIO("\ud800abc")
print("surrogate overseek", s.seek(7), s.write("\udc00"), repr(s.getvalue()))
for mode in MODES:
    s = io.StringIO("xy", newline=mode)
    s.seek(4)
    s.write("a\r\nb\n")
    print("overseek translate", repr(mode), repr(s.getvalue()), s.tell(), repr(s.newlines))
s = io.StringIO("abc€")
for whence in (0, 1, 2, 3, -1, 2**31 - 1):
    for offset in (-1, 0, 2):
        print("seek", offset, whence, attempt(lambda: s.seek(offset, whence)), s.tell())
print("seek huge", attempt(lambda: s.seek(2**62)), s.tell(), attempt(lambda: s.read()), s.tell())
print("seek bigint", attempt(lambda: s.seek(2**70)))
print("seek whence bigint", attempt(lambda: s.seek(0, 2**40)))

# ── 3. readline(limit) inside multi-byte runs; truncate ──────────────────────

TEXT = "a\xe9€\U0001F600𐀀b\nc\U0001F600\r\nd\ud800\re€"
for mode in MODES:
    for limit in range(0, 10):
        s = io.StringIO(TEXT, newline=mode)
        lines = []
        for _ in range(40):
            line = s.readline(limit)
            if not line:
                break
            lines.append(line)
        print("readline", repr(mode), limit, lines, s.tell())
    s = io.StringIO(TEXT, newline=mode)
    print("iterate", repr(mode), list(s), s.tell(), repr(s.newlines))
    s.seek(3)
    print("readlines", repr(mode), s.readlines(2), s.tell(), s.readlines(), s.tell())
    s.seek(5)
    print("read", repr(mode), repr(s.read(3)), s.tell(), repr(s.read(100)), s.tell())

s = io.StringIO(TEXT)
print("truncate shrink", s.truncate(5), repr(s.getvalue()), s.tell())
print("truncate past EOF", s.truncate(100), repr(s.getvalue()), s.tell())
s.seek(3)
print("truncate at pos", s.truncate(), repr(s.getvalue()), s.tell())
s.seek(9)
print("truncate overseek", s.truncate(), repr(s.getvalue()), s.tell())
print("write after", s.write("\ud800"), repr(s.getvalue()), s.tell())
s = io.StringIO("€" * 10)
s.read(6)
s.truncate(2)
print("truncate behind cursor", s.tell(), repr(s.read()), repr(s.getvalue()), s.write("z"), repr(s.getvalue()))
s.seek(0)
s.truncate(0)
print("truncate to empty", repr(s.getvalue()), s.write("\U0001F600\n"), list(io.StringIO(s.getvalue())))

# ── 4. Closed-stream and uninitialized errors ────────────────────────────────

closed = io.StringIO("x\ny")
closed.close()
for name in (
    "read",
    "readline",
    "readlines",
    "getvalue",
    "tell",
    "seekable",
    "readable",
    "writable",
    "isatty",
    "__next__",
    "truncate",
    "__getstate__",
    "__iter__",
    "__enter__",
    "flush",
    "close",
):
    print("closed", name, attempt(getattr(closed, name)))
print("closed write", attempt(lambda: closed.write("x")))
print("closed writelines", attempt(lambda: closed.writelines(["x"])))
print("closed seek", attempt(lambda: closed.seek(0)))
print("closed newlines", attempt(lambda: closed.newlines))
print("closed line_buffering", attempt(lambda: closed.line_buffering))
print("closed iterate", attempt(lambda: list(closed)))
print("closed flag", closed.closed)

uninit = io.StringIO.__new__(io.StringIO)
for name in ("read", "readline", "readlines", "getvalue", "__next__", "truncate", "__getstate__"):
    print("uninit", name, attempt(getattr(uninit, name)))
print("uninit write", attempt(lambda: uninit.write("x")))
print("uninit write empty", attempt(lambda: uninit.write("")))
print("uninit seek", attempt(lambda: uninit.seek(0)))
print("uninit newlines", attempt(lambda: uninit.newlines))
print("uninit line_buffering", attempt(lambda: uninit.line_buffering))
print("uninit iterate", attempt(lambda: list(uninit)))
uninit.__init__("late\ninit")
print("uninit then init", uninit.readline(), uninit.tell(), repr(uninit.getvalue()))

# ── 5. Pickling and copying mid-stream ──────────────────────────────────────

for mode in MODES:
    s = io.StringIO("ab\r\ncd\ref\n\U0001F600\ud800", newline=mode)
    s.readline()
    s.extra = [1, 2]
    state = s.__getstate__()
    print("getstate", repr(mode), state)
    fresh = io.StringIO.__new__(io.StringIO)
    fresh.__setstate__(state)
    print("setstate", repr(mode), fresh.tell(), repr(fresh.getvalue()), repr(fresh.newlines), fresh.extra, list(fresh))
    for proto in range(2, pickle.HIGHEST_PROTOCOL + 1):
        clone = pickle.loads(pickle.dumps(s, proto))
        print("pickle", repr(mode), proto, clone.tell(), repr(clone.read()), clone.extra, repr(clone.newlines))
    shallow = copy.copy(s)
    deep = copy.deepcopy(s)
    # Each copy owns its buffer and cursor: mutate all three independently.
    s.write("ORIG")
    shallow.write("SHALLOW")
    deep.seek(0)
    deep.truncate(1)
    print("copies", repr(mode), repr(s.getvalue()), repr(shallow.getvalue()), repr(deep.getvalue()))
    print("copy dicts", shallow.extra is s.extra, deep.extra is s.extra, deep.extra == s.extra)

s = io.StringIO("x")
for state in (
    ("v", "\n", 0),
    ("v", "\n", -1, None),
    ("v", "\n", 2**70, None),
    ("v", "\n", "1", None),
    ("v", "bad", 0, None),
    (b"v", "\n", 0, None),
    ("v", "\n", 0, []),
    ("v\r\nw", None, 9, {"k": 1}),
):
    print("setstate arg", attempt(lambda: s.__setstate__(state)), attempt(s.tell), attempt(s.getvalue))
print("setstate newlines", repr(s.newlines), s.k, attempt(lambda: s.read()))
print("pickle proto0", attempt(lambda: pickle.dumps(io.StringIO("x"), 0)))

# ── 6. Python subclasses ─────────────────────────────────────────────────────


class Tagged(io.StringIO):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.tag = "t"


class Counting(io.StringIO):
    def write(self, text):
        self.calls = getattr(self, "calls", 0) + 1
        return super().write(text)


t = Tagged("one\ntwo\r\nthree", newline="")
print("subclass iterate", list(t), t.tell(), repr(t.newlines), vars(t))
t.seek(0)
print("subclass next", next(t), t.readline(2), t.readlines(), t.tell())
print("subclass copy", list(copy.copy(t)), copy.deepcopy(t).tag, pickle.loads(pickle.dumps(t)).getvalue())
t2 = copy.deepcopy(t)
t2.seek(0)
t2.write("ONE")
print("subclass copy independent", repr(t.getvalue()), repr(t2.getvalue()))
c = Counting()
print("x", 1, "€", file=c, sep="|", end="\n\n")
c.write("a\nb")
print("subclass write", c.calls, repr(c.getvalue()), list(io.StringIO(c.getvalue())))
print("subclass opaque", hasattr(t, "_buf"), "_buf" in dir(t), hasattr(t, "__pyrust_native_state__"))
print("opaque", vars(io.StringIO("x")), hasattr(io.StringIO("x"), "_buf"), "_pos" in dir(io.StringIO()))

# ── 7. Stdlib consumers ──────────────────────────────────────────────────────

out = io.StringIO()
print("hello", "\U0001F600", 3, file=out)
print("x", "y", sep="\r\n", end="", file=out)
print("print", repr(out.getvalue()), out.tell())

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    print("redirected €")
    for i in range(3):
        print(i)
print("redirect", repr(buf.getvalue()))

rows = io.StringIO(newline="")
writer = csv.writer(rows)
writer.writerow(["a", "b\nc", "\U0001F600"])
writer.writerows([[1, 2], ["x,y", 'q"z']])
print("csv", repr(rows.getvalue()))
rows.seek(0)
print("csv read", list(csv.reader(rows)))

tb = io.StringIO()
try:
    raise ValueError("boom €")
except ValueError:
    traceback.print_exc(file=tb)
lines = tb.getvalue().splitlines()
print("traceback", lines[0], lines[-1], tb.getvalue().endswith("\n"))

msg = EmailMessage()
msg["Subject"] = "Linear €"
msg["To"] = "a@example.com"
msg.set_content("body line 1\nbody line 2\n")
gen_out = io.StringIO()
Generator(gen_out).flatten(msg)
print("email", repr(gen_out.getvalue()))

js = io.StringIO()
json.dump({"k": ["\U0001F600", 1]}, js, ensure_ascii=False)
js.seek(0)
print("json", repr(js.getvalue()), json.load(js))

# ── 8. Scale: 100k lines and 100k appends stay linear ───────────────────────

big = io.StringIO()
for i in range(100_000):
    big.write("line %d €\n" % i)
print("appends", big.tell(), len(big.getvalue()))
big.seek(0)
count = 0
chars = 0
for line in big:
    count += 1
    chars += len(line)
print("iterated", count, chars, big.tell())
big.seek(0)
n = 0
while big.readline():
    n += 1
print("readline loop", n, big.tell())
ascii_big = io.StringIO("x\n" * 100_000)
print("ascii iterate", sum(1 for _ in ascii_big), ascii_big.tell())
