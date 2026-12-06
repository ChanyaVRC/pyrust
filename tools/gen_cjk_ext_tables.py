"""Generate the JIS X 0213 and HKSCS tables of the CJK codecs added by issue #3912.

Run with the CI-pinned CPython 3.12.3 and a CPython 3.12.3 source tree (only the
`Modules/cjkcodecs/mappings_*.h` headers are read):

    python tools/gen_cjk_ext_tables.py <cpython-src> crates/pyrust-builtins/src/cjk/data

`iso2022_jp_2004`, `iso2022_jp_3`, `shift_jis_2004`, `shift_jisx0213`,
`euc_jis_2004`, `euc_jisx0213` and `big5hkscs` are ports of `_codecs_jp.c`,
`_codecs_iso2022.c` and `_codecs_hk.c`, which look characters up in CPython's
own mapping tables.  The tables those codecs share with the older codecs (JIS X
0208, JIS X 0212, `jisxcommon`, KS X 1001, the KS X 1001 part of `cp949`,
GB 2312, the GB 2312 part of `gbcommon`, Big5) are *not* duplicated: the Rust
side reads them out of the probed `euc_jp` / `cp949` / `euc_kr` / `gb2312` /
`big5` tables (`tools/gen_cjk_tables.py`), and this script proves that every
such adapter returns exactly what the C table holds by probing the real codecs.

The maps that only the new codecs use are written as sorted `(key, value)`
lists, one `<name>.bin` per family:

    jisx0213.bin
        map 1_bmp_dec   (c1 << 8 | c2) -> code point        jisx0213_1_bmp_decmap
        map 2_bmp_dec   (c1 << 8 | c2) -> code point        jisx0213_2_bmp_decmap
        map 1_emp_dec   (c1 << 8 | c2) -> code point & 0xFFFF  jisx0213_1_emp_decmap
        map 2_emp_dec   (c1 << 8 | c2) -> code point & 0xFFFF  jisx0213_2_emp_decmap
        map bmp_enc     code point -> code (0x8000: plane 2, 0xFFFE: MULTIC)
        map emp_enc     code point & 0xFFFF -> code          jisx0213_emp_encmap
        u32 n; (u16 key, u32 value)[n]                       jisx0213_pair_decmap
        u32 n; (u32 uniseq, u16 code)[n]                     jisx0213_pair_encmap (C order)
    big5hkscs.bin
        map dec_bmp     (c1 << 8 | c2) -> code point        big5hkscs_decmap, phint bit clear
        map dec_emp     (c1 << 8 | c2) -> code point & 0xFFFF  big5hkscs_decmap, phint bit set
        map bmp_enc     code point -> code (0xFFFE: MULTIC)  big5hkscs_bmp_encmap
        map nonbmp_enc  code point & 0xFFFF -> code          big5hkscs_nonbmp_encmap

where `map` is `u32 n; (u16 key, u16 value)[n]`, keys ascending, little-endian.
"""

import re
import struct
import sys
from pathlib import Path

assert sys.version_info[:3] == (3, 12, 3), sys.version

UNIINV = 0xFFFE
NOCHAR = 0xFFFF
MULTIC = 0xFFFE


def parse_header(path):
    """The data arrays, index tables and phint bitmaps of one mappings header."""
    src = Path(path).read_text(encoding="latin-1")
    src = re.sub(r"/\*.*?\*/", "", src, flags=re.S)
    arrays = {}
    for m in re.finditer(r"static const (?:\w+) (__\w+)\[(\d+)\] = \{(.*?)\};", src, re.S):
        name, n, body = m.groups()
        vals = []
        for tok in re.sub(r"\s+", "", body).split(","):
            if tok:
                vals.append({"U": UNIINV, "N": NOCHAR, "M": MULTIC, "D": 0xFFFD}.get(tok)
                            or int(tok, 0))
        assert len(vals) == int(n), (name, len(vals), n)
        arrays[name] = vals
    index = {}
    for m in re.finditer(r"static const struct \w+ (\w+)\[256\] = \{(.*?)\};", src, re.S):
        name, body = m.groups()
        ents = re.findall(r"\{(?:0|(__\w+)\+(\d+)),(\d+),(\d+)\}", re.sub(r"\s+", "", body))
        assert len(ents) == 256, (name, len(ents))
        index[name] = [(arr, int(off), int(lo), int(hi)) if arr else None
                       for arr, off, lo, hi in ents]
    phints = {}
    for m in re.finditer(r"static const unsigned char (\w+)\[\] = \{(.*?)\};", src, re.S):
        name, body = m.groups()
        phints[name] = [int(t) for t in re.sub(r"\s+", "", body).split(",") if t]
    return arrays, index, phints


def table(hdr, name, invalid):
    """`{key: value}` of the C map `name` (`TRYMAP_DEC` / `TRYMAP_ENC` semantics)."""
    arrays, index = hdr[0], hdr[1]
    out = {}
    for hi, ent in enumerate(index[name]):
        if ent is None:
            continue
        arr, off, lo, top = ent
        for v in range(lo, top + 1):
            x = arrays[arr][off + v - lo]
            if x != invalid:
                out[(hi << 8) | v] = x
    return out


def try_decode(codec, data):
    try:
        return data.decode(codec)
    except UnicodeDecodeError:
        return None


def try_encode(codec, cp):
    try:
        return chr(cp).encode(codec)
    except UnicodeEncodeError:
        return None


def check(cond, *what):
    if not cond:
        raise AssertionError(what)


# ── Adapter proofs ───────────────────────────────────────────────────────────


def check_dec94(name, cmap, codec, prefix=b"", skip=()):
    """`cmap` (7-bit rows/cells) == `codec` decoding `prefix + (c1|0x80, c2|0x80)`."""
    check(all(0x21 <= k >> 8 <= 0x7E and 0x21 <= k & 0xFF <= 0x7E for k in cmap), name)
    n = 0
    for c1 in range(0x21, 0x7F):
        for c2 in range(0x21, 0x7F):
            if (c1, c2) in skip:
                continue
            got = try_decode(codec, prefix + bytes((c1 | 0x80, c2 | 0x80)))
            want = cmap.get(c1 << 8 | c2)
            check((None if got is None else ord(got)) == want, name, hex(c1), hex(c2), got, want)
            n += want is not None
    print(f"  {name}: {n} cells == {codec}")


def check_jp(hdr):
    d0208 = table(hdr, "jisx0208_decmap", UNIINV)
    d0212 = table(hdr, "jisx0212_decmap", UNIINV)
    common = table(hdr, "jisxcommon_encmap", NOCHAR)
    # euc_jp decodes `a1 c0` as U+FF3C; everything else is the plain table.
    check_dec94("jisx0208", d0208, "euc_jp", skip={(0x21, 0x40)})
    check(d0208[0x2140] == 0x5C and "＼" == b"\xa1\xc0".decode("euc_jp"))
    check_dec94("jisx0212", d0212, "euc_jp", prefix=b"\x8f")
    # jisxcommon below 0x80 is only reachable through shift_jis_2004 (the Rust
    # side hard-codes these two); above it, euc_jp prints the code verbatim
    # except for its U+FF3C fallback.
    check({k: v for k, v in common.items() if k < 0x80} == {0x5C: 0x2140, 0x7E: 0xA237})
    check(0xFF3C not in common and 0xFF5E not in common)
    n = 0
    for cp in range(0x80, 0x10000):
        if 0xD800 <= cp < 0xE000 or cp == 0xFF3C:
            continue
        b = try_encode("euc_jp", cp)
        if b is not None and len(b) == 2 and b[0] >= 0xA1:
            got = (b[0] & 0x7F) << 8 | (b[1] & 0x7F)
        elif b is not None and len(b) == 3:
            check(b[0] == 0x8F)
            got = 0x8000 | (b[1] & 0x7F) << 8 | (b[2] & 0x7F)
        else:
            got = None
        check(got == common.get(cp), "jisxcommon", hex(cp), b, common.get(cp))
        n += got is not None
    print(f"  jisxcommon: {n} code points == euc_jp")


def check_kr(hdr):
    ksx = table(hdr, "ksx1001_decmap", UNIINV)
    cp949 = table(hdr, "cp949_encmap", NOCHAR)
    # cp949 tries KS X 1001 before its extension, and the extension has no cell
    # with both bytes >= 0xA1 (euc_kr would read `a4 d4` as a jamo sequence).
    check_dec94("ksx1001", ksx, "cp949")
    check(all(0xAC00 <= k <= 0xD7A3 for k, v in cp949.items() if v & 0x8000))
    check(not any(k < 0x80 for k in cp949))
    n = 0
    for cp in range(0x80, 0x10000):
        if 0xD800 <= cp < 0xE000:
            continue
        b = try_encode("euc_kr", cp)
        got = (b[0] & 0x7F) << 8 | (b[1] & 0x7F) if b is not None and len(b) == 2 else None
        want = cp949.get(cp)
        want = None if want is None or want & 0x8000 else want
        check(got == want, "cp949", hex(cp), b, want)
        n += got is not None
    print(f"  cp949 (KS X 1001 part): {n} code points == euc_kr")


def check_cn(hdr):
    gb = table(hdr, "gb2312_decmap", UNIINV)
    common = table(hdr, "gbcommon_encmap", NOCHAR)
    check_dec94("gb2312", gb, "gb2312")
    check(not any(k < 0x80 for k in common))
    n = 0
    for cp in range(0x80, 0x10000):
        if 0xD800 <= cp < 0xE000:
            continue
        b = try_encode("gb2312", cp)
        got = (b[0] & 0x7F) << 8 | (b[1] & 0x7F) if b is not None else None
        want = common.get(cp)
        want = None if want is None or want & 0x8000 else want
        check(got == want, "gbcommon", hex(cp), b, want)
        n += got is not None
    print(f"  gbcommon (GB 2312 part): {n} code points == gb2312")


def check_tw(hdr):
    dec = table(hdr, "big5_decmap", UNIINV)
    enc = table(hdr, "big5_encmap", NOCHAR)
    check(not any(k < 0x80 for k in enc))
    n = 0
    for c1 in range(0x80, 0x100):
        for c2 in range(0x100):
            got = try_decode("big5", bytes((c1, c2)))
            want = dec.get(c1 << 8 | c2)
            got = None if got is None or len(got) != 1 else ord(got)
            check(got == want, "big5 dec", hex(c1), hex(c2), got, want)
            n += want is not None
    m = 0
    for cp in range(0x80, 0x10000):
        if 0xD800 <= cp < 0xE000:
            continue
        b = try_encode("big5", cp)
        got = int.from_bytes(b, "big") if b is not None else None
        check(got == enc.get(cp), "big5 enc", hex(cp), b)
        m += got is not None
    print(f"  big5: {n} cells, {m} code points == big5")


# ── Output ───────────────────────────────────────────────────────────────────


def pack_map(m):
    out = bytearray(struct.pack("<I", len(m)))
    for k in sorted(m):
        check(0 <= k <= 0xFFFF and 0 <= m[k] <= 0xFFFF, hex(k), hex(m[k]))
        out += struct.pack("<HH", k, m[k])
    return out


def build_jisx0213(jp, pair_src):
    maps = [
        table(jp, "jisx0213_1_bmp_decmap", UNIINV),
        table(jp, "jisx0213_2_bmp_decmap", UNIINV),
        table(jp, "jisx0213_1_emp_decmap", UNIINV),
        table(jp, "jisx0213_2_emp_decmap", UNIINV),
        table(jp, "jisx0213_bmp_encmap", NOCHAR),
        table(jp, "jisx0213_emp_encmap", NOCHAR),
    ]
    out = bytearray()
    for m in maps:
        out += pack_map(m)
    # jisx0213_pair.h: the decode map is a `widedbcs_index`, the encode map a
    # plain array searched by `find_pairencmap`'s binary search (order matters).
    pair_dec = table(pair_src, "jisx0213_pair_decmap", UNIINV)
    out += struct.pack("<I", len(pair_dec))
    for k in sorted(pair_dec):
        out += struct.pack("<HI", k, pair_dec[k])
    src = Path(pair_src[3]).read_text(encoding="latin-1")
    body = re.search(r"jisx0213_pair_encmap\[JISX0213_ENCPAIRS\] = \{(.*?)\};", src, re.S)[1]
    pairs = [(int(a, 16), int(b, 16))
             for a, b in re.findall(r"\{(0x[0-9a-f]+),(0x[0-9a-f]+)\}", re.sub(r"\s+", "", body))]
    check(len(pairs) == int(re.search(r"#define JISX0213_ENCPAIRS (\d+)", src)[1]))
    out += struct.pack("<I", len(pairs))
    for uniseq, code in pairs:
        out += struct.pack("<IH", uniseq, code)
    print(f"  jisx0213: {[len(m) for m in maps]} + {len(pair_dec)} pair cells, {len(pairs)} pairs")
    return bytes(out)


def build_big5hkscs(hk):
    dec = table(hk, "big5hkscs_decmap", UNIINV)
    phints = hk[2]

    def bh2s(c1, c2):
        return (c1 - 0x87) * (0xFE - 0x40 + 1) + (c2 - 0x40)

    dec_bmp, dec_emp = {}, {}
    for key, cp in dec.items():
        c1, c2 = key >> 8, key & 0xFF
        s = bh2s(c1, c2)
        if bh2s(0x87, 0x40) <= s <= bh2s(0xA0, 0xFE):
            hint, s = phints["big5hkscs_phint_0"], s - bh2s(0x87, 0x40)
        elif bh2s(0xC6, 0xA1) <= s <= bh2s(0xC8, 0xFE):
            hint, s = phints["big5hkscs_phint_12130"], s - bh2s(0xC6, 0xA1)
        elif bh2s(0xF9, 0xD6) <= s <= bh2s(0xFE, 0xFE):
            hint, s = phints["big5hkscs_phint_21924"], s - bh2s(0xF9, 0xD6)
        else:
            raise AssertionError(("cell outside every phint range", hex(key)))
        (dec_emp if hint[s >> 3] & (1 << (s & 7)) else dec_bmp)[key] = cp
    bmp_enc = table(hk, "big5hkscs_bmp_encmap", NOCHAR)
    nonbmp_enc = table(hk, "big5hkscs_nonbmp_encmap", NOCHAR)
    check([k for k, v in bmp_enc.items() if v == MULTIC] == [0xCA, 0xEA])
    check(not any(k < 0x80 for k in bmp_enc))
    out = pack_map(dec_bmp) + pack_map(dec_emp) + pack_map(bmp_enc) + pack_map(nonbmp_enc)
    print(f"  big5hkscs: {len(dec_bmp)} + {len(dec_emp)} cells, "
          f"{len(bmp_enc)} + {len(nonbmp_enc)} code points")
    return bytes(out)


def main():
    src = Path(sys.argv[1]) / "Modules" / "cjkcodecs"
    dest = Path(sys.argv[2])
    hdrs = {n: parse_header(src / f"mappings_{n}.h") for n in ("jp", "kr", "cn", "tw", "hk")}
    pair = parse_header(src / "mappings_jisx0213_pair.h") + (src / "mappings_jisx0213_pair.h",)
    print("adapters over the existing tables:")
    check_jp(hdrs["jp"])
    check_kr(hdrs["kr"])
    check_cn(hdrs["cn"])
    check_tw(hdrs["tw"])
    print("new tables:")
    (dest / "jisx0213.bin").write_bytes(build_jisx0213(hdrs["jp"], pair))
    (dest / "big5hkscs.bin").write_bytes(build_big5hkscs(hdrs["hk"]))


main()
