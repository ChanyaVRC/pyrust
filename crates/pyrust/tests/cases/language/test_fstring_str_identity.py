# FORMAT_VALUE(str) identity, BUILD_STRING fragments and small BUILD_TUPLE
# (issue #3822).  All output is ASCII only (Windows CI uses cp1252).

# Runtime-built strings (inline <=5 bytes, heap >5 bytes, non-ASCII).
short = "ab" + str(len("xyz"))
long = "hello world " + str(len("abcdef"))
uni_short = chr(0xE9) + "a"
uni_long = chr(0x3042) * 4 + "tail"

for name, s in (("short", short), ("long", long), ("uni_short", uni_short), ("uni_long", uni_long)):
    out = f"{s}"
    print(name, out is s, out == s, ascii(out))

# Conversions and format specs still go through str()/repr()/format().
print(f"{long!s}" == long, f"{long!r}" == repr(long), ascii(f"{uni_long!r}"))
print(f"{long!s}" is long)
print(repr(f"{long:>20}"), repr(f"{short:<6}|"))

# BUILD_STRING with several fragments, mixed widths/ASCII-ness.
n = 7
print(f"{short}-{long}-{n}")
print(ascii(f"{uni_short}|{long}|{uni_long}"))
print(f"[{short}]", f"{short}{short}", f"{n}{n}")
joined = f"{long}{long}"
print(len(joined), joined.isascii(), joined == long + long)
mixed = f"{uni_long}{long}"
print(len(mixed), mixed.isascii(), ascii(mixed[:5]), mixed.upper().isascii())
big = "z" * 70000
res = f"{big}{big}!"
print(len(res), res.isascii(), res[-3:], res.count("z"))

# A str subclass keeps its own __format__ / __str__.
class S(str):
    def __format__(self, spec):
        return "fmt<" + str.__format__(self, spec) + ">"

class T(str):
    def __str__(self):
        return "T-str"

sub = S("payload")
print(f"{sub}", f"{sub!s}" == "payload", f"{sub:>9}")
print(f"{T('raw')}", f"{T('raw')!s}")
res = f"{sub}"
print(type(res).__name__, res is sub)

# Tuples: 0 / 1 / 2 / 3 / 4 elements, distinct identities, same value.
a, b, c, d = n, short, long, uni_short
e1 = ()
e2 = tuple()
t0 = ()
print(e1 is e2, t0 is e1, len(t0))
t1 = (a,)
t2 = (a, b)
t2b = (a, b)
t3 = (a, b, c)
t4 = (a, b, c, d)
print(t1, t2, len(t3), len(t4), t2 == t2b)
print(t2 is t2b, id(t2) != id(t2b), t2[0] is a, t2[1] is b)
print(t3[2] is c, t4[3] is d)
ids = {id(x) for x in (t1, t2, t2b, t3, t4)}
print(len(ids))

def mk(p, q):
    return (p, q)

x1 = mk(1, "k")
x2 = mk(1, "k")
print(x1 == x2, x1 is x2, id(x1) != id(x2))

# Unset local: the register read still raises NameError.
def unbound():
    if False:
        late = 1
    try:
        return (late, 2)
    except NameError as e:
        return type(e).__name__

print(unbound())

def unbound_f():
    if False:
        piece = "p"
    try:
        return f"{short}{piece}"
    except NameError as e:
        return type(e).__name__

print(unbound_f())
