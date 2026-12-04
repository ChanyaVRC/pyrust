"""Generate the CJK multibyte codec tables (issue #3789) from CPython 3.12.3.

Run with the CI-pinned CPython 3.12.3 (any other version may differ):

    python tools/gen_cjk_tables.py crates/pyrust-builtins/src/cjk/data

For every codec this probes the *real* CPython codec and writes one `<codec>.bin`:

    u8   lead_lo, lead_hi, trail_lo, trail_hi     range of the 2-byte table
    u8   has_ext3                                  euc_jp: 0x8F three-byte table follows
    u16  single[256]                               first byte: code point, 0xFFFE illegal, 0xFFFD lead
    u16  dec2[(lead_hi-lead_lo+1) * (trail_hi-trail_lo+1)]   0xFFFE = illegal
    u16  ext3[94*94]                               (only if has_ext3)
    u32  n_over; (u16 cp, u32 code)[n_over]        encoder overrides; code 0 = not encodable
    (gb18030 only) u32 n_ranges; (u32 first, u32 last, u32 base)[n_ranges]  4-byte BMP ranges

The default encoder is "the inverse of the decoder, lowest byte sequence wins";
the overrides make it exact, so the encoder matches CPython for every code point.
"""

import codecs
import struct
import sys
from pathlib import Path

assert sys.version_info[:3] == (3, 12, 3), sys.version

CODECS = [
    "shift_jis", "cp932", "euc_jp", "gbk", "gb2312", "gb18030",
    "big5", "cp950", "euc_kr", "cp949",
]

ILLEGAL = 0xFFFE
LEAD = 0xFFFD


CHOSEONG = [0xa1, 0xa2, 0xa4, 0xa7, 0xa8, 0xa9, 0xb1, 0xb2, 0xb3, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9,
            0xba, 0xbb, 0xbc, 0xbd, 0xbe]
JUNGSEONG = list(range(0xbf, 0xd4))
JONGSEONG = [0xd4, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae,
             0xaf, 0xb0, 0xb1, 0xb2, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xba, 0xbb, 0xbc, 0xbd, 0xbe]


def euc_kr_compose(cp):
    c = cp - 0xAC00
    return bytes([0xA4, 0xD4, 0xA4, CHOSEONG[c // 588], 0xA4, JUNGSEONG[(c // 28) % 21],
                  0xA4, JONGSEONG[c % 28]])


def try_decode(codec, data):
    try:
        s = data.decode(codec)
    except UnicodeDecodeError as e:
        return ("err", e.reason, e.start, e.end)
    return ("ok", s)


def build(codec):
    # --- single byte classification ------------------------------------------------
    single = []
    for b in range(256):
        r = try_decode(codec, bytes([b]))
        if r[0] == "ok":
            assert len(r[1]) == 1 and ord(r[1]) < 0xFFFD, (codec, b, r)
            single.append(ord(r[1]))
        elif r[1] == "incomplete multibyte sequence":
            single.append(LEAD)
        else:
            assert r == ("err", "illegal multibyte sequence", 0, 1), (codec, b, r)
            single.append(ILLEGAL)

    # --- two byte table ------------------------------------------------------------
    leads = [b for b in range(256) if single[b] == LEAD]
    trails = set()
    cells = {}
    for l in leads:
        for t in range(256):
            if codec == "gb18030" and 0x30 <= t <= 0x39:
                continue  # 4-byte sequences, handled algorithmically
            if codec == "euc_jp" and l == 0x8F:
                continue  # three-byte
            r = try_decode(codec, bytes([l, t]))
            if r[0] == "ok":
                assert len(r[1]) == 1 and ord(r[1]) < 0xFFFD, (codec, l, t, r)
                if codec == "euc_kr" and l == 0xA4 and t == 0xD4:
                    raise AssertionError("jamo filler decoded")
                cells[(l, t)] = ord(r[1])
                trails.add(t)
            else:
                if codec == "euc_kr" and (l, t) == (0xA4, 0xD4):
                    assert r[1] == "incomplete multibyte sequence", r
                    continue
                assert r == ("err", "illegal multibyte sequence", 0, 1), (codec, l, t, r)
    lead_lo, lead_hi = min(leads), max(leads)
    trail_lo, trail_hi = min(trails), max(trails)
    width = trail_hi - trail_lo + 1
    dec2 = []
    for l in range(lead_lo, lead_hi + 1):
        for t in range(trail_lo, trail_hi + 1):
            dec2.append(cells.get((l, t), ILLEGAL))

    # --- euc_jp three byte (JIS X 0212) --------------------------------------------
    ext3 = None
    if codec == "euc_jp":
        ext3 = []
        for a in range(0xA1, 0xFF):
            for b in range(0xA1, 0xFF):
                r = try_decode(codec, bytes([0x8F, a, b]))
                if r[0] == "ok":
                    assert len(r[1]) == 1
                    ext3.append(ord(r[1]))
                else:
                    assert r == ("err", "illegal multibyte sequence", 0, 1), r
                    ext3.append(ILLEGAL)

    # --- gb18030 4-byte BMP ranges -------------------------------------------------
    ranges = None
    gb4 = {}
    if codec == "gb18030":
        for lseq in range(39420):
            b1 = 0x81 + lseq // 12600
            b2 = 0x30 + lseq // 1260 % 10
            b3 = 0x81 + lseq // 10 % 126
            b4 = 0x30 + lseq % 10
            r = try_decode(codec, bytes([b1, b2, b3, b4]))
            if r[0] == "ok":
                assert len(r[1]) == 1
                gb4[lseq] = ord(r[1])
        ranges = []  # (first_cp, last_cp, base_lseq)
        for lseq in sorted(gb4):
            cp = gb4[lseq]
            if ranges and ranges[-1][1] + 1 == cp and ranges[-1][2] + (cp - ranges[-1][0]) == lseq:
                ranges[-1][1] = cp
            else:
                ranges.append([cp, cp, lseq])
        # the Rust decoder maps every lseq < 39420 through the ranges
        assert len(gb4) == 39420 and ranges[0][2] == 0
        assert all(b[2] == a[2] + a[1] - a[0] + 1 for a, b in zip(ranges, ranges[1:]))

    # --- default (inverse) encoder ---------------------------------------------------
    inverse = {}

    def put(cp, code):
        if cp not in inverse or code < inverse[cp]:
            inverse[cp] = code

    for b in range(0x80, 256):
        if single[b] < 0xFFFD:
            put(single[b], b)
    for (l, t), cp in cells.items():
        put(cp, (l << 8) | t)
    if ext3 is not None:
        i = 0
        for a in range(0xA1, 0xFF):
            for b in range(0xA1, 0xFF):
                if ext3[i] != ILLEGAL:
                    put(ext3[i], (0x8F << 16) | (a << 8) | b)
                i += 1
    if gb4:
        for first, last, base in ranges:
            for cp in range(first, last + 1):
                lseq = base + cp - first
                put(cp, (0x81 + lseq // 12600) << 24 | (0x30 + lseq // 1260 % 10) << 16
                    | (0x81 + lseq // 10 % 126) << 8 | (0x30 + lseq % 10))

    # --- real encoder, diffed against the default --------------------------------------
    overrides = []
    for cp in range(0x80, 0x10000):
        if 0xD800 <= cp <= 0xDFFF:
            real_b = None
            try:
                chr(cp).encode(codec)
                raise AssertionError("surrogate encodes")
            except UnicodeEncodeError:
                pass
            real = 0
        else:
            try:
                real_b = chr(cp).encode(codec)
            except UnicodeEncodeError:
                real_b = None
            if real_b is None:
                real = 0
            else:
                if codec == "euc_kr" and len(real_b) == 8:
                    # jamo make-up sequence; produced algorithmically by the codec
                    real = -1
                else:
                    assert 1 <= len(real_b) <= 4, (codec, cp, real_b)
                    real = int.from_bytes(real_b, "big")
        want = inverse.get(cp, 0)
        if codec == "euc_kr" and real == -1:
            # algorithmic; the inverse has no entry for these
            assert cp not in inverse, (cp,)
            # the codec composes it from jamo; the Rust side does the same
            assert 0xAC00 <= cp <= 0xD7A3
            assert chr(cp).encode(codec) == euc_kr_compose(cp), hex(cp)
            continue
        if real != want:
            overrides.append((cp, real))
    # supplementary planes: only gb18030 encodes them (algorithmically)
    for cp in (0x10000, 0x10FFFF, 0x1F600, 0x20000):
        try:
            b = chr(cp).encode(codec)
        except UnicodeEncodeError:
            assert codec != "gb18030", cp
        else:
            assert codec == "gb18030", (codec, cp)
            tc = cp - 0x10000
            exp = bytes([0x90 + tc // 12600, 0x30 + tc // 1260 % 10, 0x81 + tc // 10 % 126, 0x30 + tc % 10])
            assert b == exp, (b, exp)
    for cp in range(0x80):
        assert chr(cp).encode(codec) == bytes([cp]), (codec, cp)

    out = bytearray()
    out += bytes([lead_lo, lead_hi, trail_lo, trail_hi, 1 if ext3 is not None else 0])
    out += struct.pack("<256H", *single)
    out += struct.pack("<%dH" % len(dec2), *dec2)
    if ext3 is not None:
        out += struct.pack("<%dH" % len(ext3), *ext3)
    out += struct.pack("<I", len(overrides))
    for cp, code in overrides:
        out += struct.pack("<HI", cp, code)
    if ranges is not None:
        out += struct.pack("<I", len(ranges))
        for first, last, base in ranges:
            out += struct.pack("<III", first, last, base)
    return bytes(out), len(cells), len(overrides), len(ranges or [])


def main():
    dest = Path(sys.argv[1])
    dest.mkdir(parents=True, exist_ok=True)
    for codec in CODECS:
        data, ncells, nover, nranges = build(codec)
        (dest / f"{codec}.bin").write_bytes(data)
        print(f"{codec}: {len(data)} bytes, {ncells} cells, {nover} overrides, {nranges} ranges")
    # aliases and canonical names
    import encodings.aliases as A

    lines = []
    for codec in CODECS:
        canon = codecs.lookup(codec).name
        aliases = sorted(a for a, t in A.aliases.items() if t == codec)
        print(codec, "->", canon, aliases)
        lines.append((codec, canon, aliases))
    # The alias lists above are copied into `Spec.aliases` in `cjk.rs`.


main()
