# Deterministic fixed-stride Unicode property and str method parity sweep (#4281).
import hashlib
import unicodedata as ud

STRIDE = 251

BOUNDARY_CPS = (
    0x0000, 0x0009, 0x000A, 0x000D, 0x001C, 0x001F, 0x0020, 0x0028, 0x0029,
    0x0030, 0x0041, 0x005F, 0x0061, 0x007E, 0x007F, 0x0080, 0x0085, 0x00A0,
    0x00AA, 0x00B2, 0x00B3, 0x00B5, 0x00B9, 0x00BC, 0x00BD, 0x00BE, 0x00DF,
    0x00E9, 0x00FF, 0x0100, 0x0130, 0x0131, 0x017F, 0x019B, 0x01C4, 0x01C5,
    0x01C6, 0x01C7, 0x01C8, 0x01C9, 0x01CA, 0x01CB, 0x01CC, 0x01F1, 0x01F2,
    0x01F3, 0x0264, 0x0295, 0x02B0, 0x0300, 0x0301, 0x0308, 0x0327, 0x0345,
    0x034F, 0x0390, 0x03A3, 0x03B0, 0x03C2, 0x03C3, 0x03F4, 0x05D0, 0x0627,
    0x0660, 0x088F, 0x093C, 0x0966, 0x0F71, 0x10A0, 0x10D0, 0x1100, 0x1112,
    0x1161, 0x1175, 0x11A8, 0x11C2, 0x1369, 0x13A0, 0x13F5, 0x13F8, 0x1680,
    0x1C89, 0x1C8A, 0x1C90, 0x1CBA, 0x1E9E, 0x1F80, 0x1F88, 0x1FFC, 0x2000,
    0x200A, 0x200B, 0x200C, 0x200D, 0x200E, 0x200F, 0x2028, 0x2029, 0x202A,
    0x202E, 0x202F, 0x205F, 0x2066, 0x2069, 0x2070, 0x2080, 0x20D0, 0x2126,
    0x212B, 0x2150, 0x2153, 0x2160, 0x216C, 0x2170, 0x2188, 0x2460, 0x24D0, 0x24EA,
    0x2FFC, 0x2FFF, 0x3000, 0x3007, 0x31EF, 0x3400, 0x4DBF, 0x4E00, 0x5104, 0x9FFF, 0xA7DD, 0xAB70, 0xABBF,
    0xAC00, 0xAC01, 0xAE00, 0xD55C, 0xD7A3, 0xD7FF, 0xE000, 0xF8FF, 0xF900,
    0xFA0E, 0xFA29, 0xFA6D, 0xFB00, 0xFB01, 0xFB02, 0xFB03, 0xFB04, 0xFB05,
    0xFB06, 0xFDCF, 0xFDD0, 0xFDEF, 0xFDF0, 0xFE00, 0xFE0F, 0xFE20, 0xFEFF,
    0xFF21, 0xFF71, 0xFFFD, 0xFFFE, 0xFFFF, 0x10000, 0x10400, 0x10428,
    0x104B0, 0x104D8, 0x10A40, 0x10D40, 0x10D70, 0x10E60, 0x1D7CE, 0x1E6C0,
    0x1E900, 0x1E922, 0x1F100, 0x1F600, 0x1FFFE, 0x1FFFF, 0x20000, 0x2A6DF,
    0x2EBF0, 0x2EE5D, 0x2F800, 0x2FFFF, 0x30000, 0x3134F, 0x323B0, 0x3FFFF,
    0xE0000, 0xE0001, 0xE007F, 0xE0100, 0xE01EF, 0xF0000, 0xFFFFE, 0xFFFFF,
    0x100000, 0x10FFFD, 0x10FFFE, 0x10FFFF,
)

cp_set = {cp for cp in range(0, 0x110000, STRIDE) if not (0xD800 <= cp <= 0xDFFF)}
cp_set.update(BOUNDARY_CPS)
CPS = sorted(cp_set)
CHARS = [chr(cp) for cp in CPS]


def digest_lines(parts):
    return hashlib.sha256("\n".join(parts).encode("utf-8")).hexdigest()[:16]


# Section 1: unicodedata core scalar properties
print("meta:", ud.unidata_version, len(CPS))
print("ud_cat:", digest_lines(f"{cp:x}:{ud.category(c)}" for cp, c in zip(CPS, CHARS)))
print("ud_bidi:", digest_lines(f"{cp:x}:{ud.bidirectional(c)}" for cp, c in zip(CPS, CHARS)))
print("ud_comb:", digest_lines(f"{cp:x}:{ud.combining(c)}" for cp, c in zip(CPS, CHARS)))
print("ud_eaw:", digest_lines(f"{cp:x}:{ud.east_asian_width(c)}" for cp, c in zip(CPS, CHARS)))
print("ud_mir:", digest_lines(f"{cp:x}:{ud.mirrored(c)}" for cp, c in zip(CPS, CHARS)))
print("ud_dec:", digest_lines(f"{cp:x}:{ud.decomposition(c)}" for cp, c in zip(CPS, CHARS)))

# Section 2: unicodedata numeric properties (with default sentinel)
print(
    "ud_num:",
    digest_lines(
        f"{cp:x}:{ud.decimal(c, -1)}|{ud.digit(c, -1)}|{ud.numeric(c, -1)}"
        for cp, c in zip(CPS, CHARS)
    ),
)

# Section 3: unicodedata.normalize (single-char sweep + multi-codepoint sequences)
for form in ("NFC", "NFD", "NFKC", "NFKD"):
    print(f"norm_{form}:", digest_lines(f"{cp:x}:{ud.normalize(form, c)}" for cp, c in zip(CPS, CHARS)))

NORM_SEQUENCES = (
    "e\u0301", "\u00e9", "a\u0323\u0302", "a\u0302\u0323", "o\u0308\u0323\u0301",
    "\u1e0b\u0323", "\u0064\u0323\u0307", "\u212b", "\u2126", "\ufb01\ufb04",
    "\u1100\u1161", "\u1100\u1161\u11a8", "\uac00\u11a8", "\uac01", "\ud55c\uae00",
    "\u1112\u1161\u11ab\u1100\u1173\u11af", "\u0390", "\u03b0", "\u1f88", "\u0f71\u0f72",
    "A\u030a\u0327\u0301", "\u00c5\u0327\u0301", "\u0928\u093c\u093f", "\uf900\ufa0e",
)
for form in ("NFC", "NFD", "NFKC", "NFKD"):
    vals = [f"{i}:{ud.normalize(form, s)}:{int(ud.is_normalized(form, s))}" for i, s in enumerate(NORM_SEQUENCES)]
    print(f"norm_seq_{form}:", digest_lines(vals))

# Section 4: str single-char case transform digests
for name, fn in (
    ("upper", str.upper),
    ("lower", str.lower),
    ("casefold", str.casefold),
    ("title", str.title),
    ("swapcase", str.swapcase),
    ("capitalize", str.capitalize),
):
    print(f"str_{name}:", digest_lines(f"{cp:x}:{fn(c)}" for cp, c in zip(CPS, CHARS)))

# Section 5: str multi-char context-sensitive case edges
CONTEXT_CASES = (
    "\u03a3", "\u03a3\u03a3", "A\u03a3", "A\u03a3 ", "A\u03a3B", "A\u03a3.", "A\u03a3\u0301",
    "A\u03a3\u0301B", "\u039f\u0394\u039f\u03a3", "\u039f\u0394\u039f\u03a3!", "'\u03a3'",
    "\u0130stanbul", "i\u0307stanbul", "I\u0307", "\u0131I", "stra\u00dfe", "STRA\u1e9eE",
    "\ufb01re\ufb04y", "\ufb00\ufb01\ufb02\ufb03\ufb04\ufb05\ufb06",
    "\u01c4\u01c5\u01c6", "\u01c6enix", "\u01c5abc", "\u01c5ABC", "\u01f3a \u01f2b \u01f1c",
    "\u10d0\u10d1\u1c90\u1c91", "\u13a0\uab70\u13f5\u13f8", "\U00010400\U00010428", "\U0001e900\U0001e922",
    "123\u03a3", "a'b\u03a3", "foo-bar_\u01c6", "\u00b5\u03c2\u00df\u1e9e\u2126",
    "\u4e00a", "\u02b0a", "\u216ba", "\u24d0a", "a\u216b", "1\u02b0\u03a3", "A\u02b0\u03a3", "a\u0301\u03a3",
)
ctx_rows = []
for i, s in enumerate(CONTEXT_CASES):
    ctx_rows.append(
        f"{i}:{s.upper()}|{s.lower()}|{s.casefold()}|{s.title()}|{s.swapcase()}|{s.capitalize()}"
        f"|{int(s.islower())}{int(s.isupper())}{int(s.istitle())}"
    )
print("str_ctx:", digest_lines(ctx_rows))

# Section 6: str classification method digests
CLASS_METHODS = (
    ("isidentifier", str.isidentifier),
    ("isprintable", str.isprintable),
    ("isalnum", str.isalnum),
    ("isalpha", str.isalpha),
    ("isascii", str.isascii),
    ("isdecimal", str.isdecimal),
    ("isdigit", str.isdigit),
    ("isnumeric", str.isnumeric),
    ("islower", str.islower),
    ("isupper", str.isupper),
    ("istitle", str.istitle),
    ("isspace", str.isspace),
)
for name, fn in CLASS_METHODS:
    bits = "".join("1" if fn(c) else "0" for c in CHARS)
    print(f"cls_{name}:", bits.count("1"), hashlib.sha256(bits.encode("ascii")).hexdigest()[:16])

# Multi-char identifier continuation & mixed-case edge checks
ID_CASES = ("a\u0301", "\u0301a", "a\u00b2", "_\u0660", "x\u200d", "\U0002ebf0", "a\U0002ebf0", "\u1c89")
print("id_multi:", [s.isidentifier() for s in ID_CASES])
