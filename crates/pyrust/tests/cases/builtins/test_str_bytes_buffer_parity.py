# str(buffer, encoding[, errors]) and bytes/bytearray.join() accept every
# buffer-protocol object (#3741), matching CPython 3.12.3.
import array


def t(label, f):
    try:
        print(label, "->", repr(f()))
    except BaseException as e:
        print(label, "-> EXC", type(e).__name__, e)


class BA(bytearray):
    pass


class BY(bytes):
    pass


class Exp:
    def __buffer__(self, flags):
        return memoryview(b"xyz")

    def __release_buffer__(self, mv):
        pass


# str(...)
t("str ba", lambda: str(bytearray(b"abc"), "utf-8"))
t("str mv", lambda: str(memoryview(b"abc"), "utf-8"))
t("str mv slice", lambda: str(memoryview(b"abcdef")[1:4], "utf-8"))
t("str mv step", lambda: str(memoryview(b"abcdef")[::2], "utf-8"))
t("str mv cast", lambda: str(memoryview(b"abcdef").cast("B", (2, 3)), "utf-8"))
t("str mv cast i", lambda: str(memoryview(b"abcdefgh").cast("i"), "utf-8"))
t("str mv ba", lambda: str(memoryview(bytearray(b"hey")), "utf-8"))
t("str arr B", lambda: str(array.array("B", b"abc"), "utf-8"))
t("str arr i", lambda: str(array.array("i", [0x44434241]), "utf-8"))
t("str BA", lambda: str(BA(b"abc"), "utf-8"))
t("str BY", lambda: str(BY(b"abc"), "utf-8"))
t("str Exp", lambda: str(Exp(), "utf-8"))
t("str int", lambda: str(5, "utf-8"))
t("str list", lambda: str([1], "utf-8"))
t("str str enc", lambda: str("a", "utf-8"))
t("str str errors", lambda: str("a", errors="strict"))
t("str bytes errors", lambda: str(b"a\xff", errors="ignore"))
t("str bytes errors strict", lambda: str(b"a\xff", errors="strict"))
t("str ba errors", lambda: str(bytearray(b"a\xff"), errors="replace"))
t("str ba 1arg", lambda: str(bytearray(b"abc")))
t("str ba latin1", lambda: str(bytearray(b"\xe9"), "latin-1"))
t("str mv ascii", lambda: str(memoryview(b"\xe9"), "ascii"))
t("str mv ascii ignore", lambda: str(memoryview(b"a\xe9"), "ascii", "ignore"))
t("str mv utf16", lambda: str(memoryview(b"\xff\xfea\x00"), "utf-16"))
t("str ba cp1252", lambda: str(bytearray(b"\x80"), "cp1252"))
t("str ba surrogateescape", lambda: str(bytearray(b"\xff"), "utf-8", "surrogateescape"))
t("str ba badenc", lambda: str(bytearray(b"a"), "nope"))
t("str ba enc int", lambda: str(bytearray(b"a"), 5))
t("str ba errors int", lambda: str(bytearray(b"a"), "utf-8", 5))
t("str ba errors bad", lambda: str(bytearray(b"a\xff"), "utf-8", "nope"))


def released():
    m = memoryview(b"abc")
    m.release()
    return str(m, "utf-8")


t("str released", released)
t("str empty mv", lambda: str(memoryview(b""), "utf-8"))
t("str none", lambda: str(None, "utf-8"))
t("str float", lambda: str(1.5, "utf-8"))
t("str kw object", lambda: str(object=bytearray(b"q"), encoding="utf-8"))
t("str kw enc", lambda: str(encoding="utf-8"))
t("str mv ro i", lambda: str(memoryview(array.array("i", [65, 66])), "utf-16"))
t("str mv ba bytes writable", lambda: str(memoryview(bytearray(b"zz")), "latin-1"))

# join
sep = b"x"
mvs = [memoryview(b"a"), memoryview(b"b")]
t("join bytes mv", lambda: b"x".join(mvs))
t("join ba mv", lambda: bytearray(b"x").join(mvs))
t("join bytes ba", lambda: b"x".join([bytearray(b"a"), bytearray(b"b")]))
t("join bytes arr", lambda: b"x".join([array.array("B", b"ab"), array.array("i", [1])]))
t("join ba arr", lambda: bytearray(b"-").join([array.array("B", b"ab"), array.array("i", [1])]))
t("join bytes slice", lambda: b"x".join([memoryview(b"abcdef")[1:3], memoryview(b"abcdef")[4:]]))
t("join bytes step", lambda: b"x".join([memoryview(b"abcdef")[::2]]))
t("join ba step", lambda: bytearray(b"x").join([memoryview(b"abcdef")[::2]]))
t("join bytes step 2", lambda: b"x".join([b"q", memoryview(b"abcdef")[::2]]))
t("join cast", lambda: b"x".join([memoryview(b"abcdefgh").cast("i")]))
t("join cast2d", lambda: b"x".join([memoryview(b"abcdef").cast("B", (2, 3))]))
t("join BA BY", lambda: b"x".join([BA(b"a"), BY(b"b")]))
t("join ba BA BY", lambda: bytearray(b"x").join([BA(b"a"), BY(b"b")]))
t("join Exp", lambda: b"x".join([Exp(), b"a"]))
t("join ba Exp", lambda: bytearray(b"x").join([Exp(), b"a"]))
t("join empty", lambda: b"x".join([]))
t("join ba empty", lambda: bytearray(b"x").join([]))
t("join gen", lambda: b"x".join(memoryview(c) for c in (b"a", b"b", b"c")))
t("join ba gen", lambda: bytearray(b"x").join(memoryview(c) for c in (b"a", b"b", b"c")))
t("join single BY same", lambda: (lambda b: type(b"x".join([b])).__name__)(BY(b"abc")))
t("join single ba type", lambda: type(b"x".join([bytearray(b"a")])).__name__)
t("join single ba ba", lambda: type(bytearray(b"x").join([b"a"])).__name__)
t("join single mv", lambda: b"x".join([memoryview(b"abc")]))
t("join str item", lambda: b"x".join([b"a", "b"]))
t("join int item", lambda: b"x".join([b"a", b"b", 3]))
t("join ba str item", lambda: bytearray(b"x").join([b"a", "b"]))
t("join ba int item", lambda: bytearray(b"x").join([b"a", b"b", 3]))
t("join ba None item", lambda: bytearray(b"x").join([None]))
t("join not iterable", lambda: b"x".join(5))
t("join ba not iterable", lambda: bytearray(b"x").join(5))
t("join str iterable", lambda: b"x".join("ab"))
t("join ba str iterable", lambda: bytearray(b"x").join("ab"))
t("join set", lambda: b"".join({b"a"}))
t("join dict", lambda: b"-".join({b"a": 1, b"b": 2}))
t("join released", lambda: (lambda m: (m.release(), b"x".join([b"a", m]))[1])(memoryview(b"abc")))
t("join ba released", lambda: (lambda m: (m.release(), bytearray(b"x").join([b"a", m]))[1])(memoryview(b"abc")))
t("join sep mv?", lambda: b"x".join(iter([memoryview(b"")] * 3)))
t("join ba self", lambda: (lambda b: b.join([b, b]))(bytearray(b"ab")))
t("join ba resize", lambda: bytearray(b"").join([bytearray(b"a")]))
t("join bytes list mutated", lambda: b"x".join(list(map(memoryview, [b"a", b"b"]))))
t("join empty sep", lambda: b"".join([memoryview(b"a"), memoryview(b"b")]))
t("join ba empty sep", lambda: bytearray().join([memoryview(b"a"), memoryview(b"b")]))
t("join ba tuple", lambda: bytearray(b"+").join((memoryview(b"a"), bytearray(b"b"), b"c")))
t("join big", lambda: len(b",".join([memoryview(b"abc")] * 1000)))

class Raiser:
    def __buffer__(self, flags):
        raise RuntimeError("boom")


class StrSub(str):
    pass


class ReleaseTracker:
    released = 0

    def __buffer__(self, flags):
        return memoryview(b"trk")

    def __release_buffer__(self, mv):
        ReleaseTracker.released += 1


t("str Raiser", lambda: str(Raiser(), "utf-8"))
t("join Raiser", lambda: b"x".join([b"a", Raiser()]))
t("join ba Raiser", lambda: bytearray(b"x").join([b"a", Raiser()]))
t("str StrSub", lambda: str(StrSub("a"), "utf-8"))
t("str tracker", lambda: str(ReleaseTracker(), "utf-8"))
t("join tracker", lambda: (b"-".join([ReleaseTracker(), ReleaseTracker()]), ReleaseTracker.released))
t("str 1arg bytes", lambda: str(b"abc"))
t("str 1arg errors only", lambda: str(b"ab\xffc", errors="replace"))
t("str kw bytes enc", lambda: str(b"abc", encoding="ascii"))
t("str memoryview of memoryview", lambda: str(memoryview(memoryview(b"abcd")[1:]), "utf-8"))
t("str bytes enc int first", lambda: str(5, 5))
t("str str enc int", lambda: str("a", 5))
t("join tuple mv", lambda: b",".join((memoryview(b"a"), memoryview(b"b"))))
t("join map mv", lambda: b",".join(map(memoryview, [b"a", b"b"])))
t("join mixed", lambda: b"|".join([b"a", bytearray(b"b"), memoryview(b"c"), array.array("B", b"d"), BY(b"e"), BA(b"f")]))
t("join ba mixed", lambda: bytearray(b"|").join([b"a", bytearray(b"b"), memoryview(b"c"), array.array("B", b"d"), BY(b"e"), BA(b"f")]))
t("join writable mv", lambda: b"-".join([memoryview(bytearray(b"ab")), memoryview(bytearray(b"cd"))]))
t("join ba of ba mv", lambda: bytearray(b"-").join([memoryview(bytearray(b"ab")), memoryview(bytearray(b"cd"))]))

import mmap

mm = mmap.mmap(-1, 4)
mm.write(b"mmap")
t("str mmap", lambda: str(mm, "utf-8"))
t("join mmap", lambda: b"-".join([mm, mm]))
t("join ba mmap", lambda: bytearray(b"-").join([mm, mm]))
mm.close()

# buffer-taking methods share the same coercion
t("bytes mv", lambda: bytes(memoryview(b"abc")))
t("bytes arr", lambda: bytes(array.array("B", b"ab")))
t("bytes Exp", lambda: bytes(Exp()))
t("bytearray mv", lambda: bytearray(memoryview(b"abc")))
t("bytearray Exp", lambda: bytearray(Exp()))
t("bytes step", lambda: bytes(memoryview(b"abcdef")[::2]))
t("find mv", lambda: b"abcabc".find(memoryview(b"ca")))
t("find ba", lambda: b"abcabc".find(bytearray(b"ca")))
t("find arr", lambda: b"abcabc".find(array.array("B", b"ca")))
t("find str", lambda: b"abc".find("a"))
t("index mv", lambda: b"abcabc".index(memoryview(b"ca")))
t("count mv", lambda: b"abcabc".count(memoryview(b"bc")))
t("startswith mv", lambda: b"abcabc".startswith(memoryview(b"ab")))
t("startswith tuple mv", lambda: b"abcabc".startswith((memoryview(b"zz"), memoryview(b"ab"))))
t("endswith mv", lambda: b"abcabc".endswith(memoryview(b"bc")))
t("endswith arr", lambda: b"abcabc".endswith(array.array("B", b"bc")))
t("replace mv", lambda: b"abcabc".replace(memoryview(b"bc"), memoryview(b"X")))
t("replace arr", lambda: b"abcabc".replace(array.array("B", b"bc"), array.array("B", b"X")))
t("split mv", lambda: b"a,b,c".split(memoryview(b",")))
t("rsplit mv", lambda: b"a,b,c".rsplit(memoryview(b","), 1))
t("strip mv", lambda: b"xxaxx".strip(memoryview(b"x")))
t("lstrip mv", lambda: b"xxaxx".lstrip(memoryview(b"x")))
t("rstrip arr", lambda: b"xxaxx".rstrip(array.array("B", b"x")))
t("translate mv", lambda: b"abc".translate(memoryview(bytes(range(256)))))
t("translate delete mv", lambda: b"abc".translate(None, memoryview(b"b")))
t("ba find mv", lambda: bytearray(b"abcabc").find(memoryview(b"ca")))
t("ba count mv", lambda: bytearray(b"abcabc").count(memoryview(b"bc")))
t("ba startswith mv", lambda: bytearray(b"abcabc").startswith(memoryview(b"ab")))
t("ba replace mv", lambda: bytearray(b"abcabc").replace(memoryview(b"bc"), memoryview(b"X")))
t("ba split mv", lambda: bytearray(b"a,b,c").split(memoryview(b",")))
t("ba partition mv", lambda: bytearray(b"a,b,c").partition(memoryview(b",")))
t("ba strip mv", lambda: bytearray(b"xxaxx").strip(memoryview(b"x")))
t("ba translate mv", lambda: bytearray(b"abc").translate(memoryview(bytes(range(256)))))
t("ba extend mv", lambda: (lambda b: (b.extend(memoryview(b"xy")), b)[1])(bytearray(b"a")))
t("ba extend arr", lambda: (lambda b: (b.extend(array.array("B", b"xy")), b)[1])(bytearray(b"a")))
t("ba extend arr i", lambda: (lambda b: (b.extend(array.array("i", [1, 2])), b)[1])(bytearray(b"a")))
t("ba + mv", lambda: bytearray(b"a") + memoryview(b"xy"))
t("bytes + mv", lambda: b"a" + memoryview(b"xy"))
t("bytes + ba", lambda: b"a" + bytearray(b"xy"))
t("bytes removeprefix mv", lambda: b"abc".removeprefix(memoryview(b"a")))
t("bytes removesuffix mv", lambda: b"abc".removesuffix(memoryview(b"c")))
t("ba removeprefix mv", lambda: bytearray(b"abc").removeprefix(memoryview(b"a")))
t("ba removesuffix mv", lambda: bytearray(b"abc").removesuffix(memoryview(b"c")))

# partition echoes the original separator object
r = b"a,b,c".partition(memoryview(b","))
t("partition mv echoes", lambda: (type(r[1]).__name__, bytes(r[1]), r[0], r[2]))
t("split kw mv", lambda: b"a,b,c".split(sep=memoryview(b",")))
t("translate kw mv", lambda: b"abc".translate(None, delete=memoryview(b"b")))
