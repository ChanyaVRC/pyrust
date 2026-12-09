"""CPython 3.12.3 differential parity tests for PEP 594 modules imghdr and sndhdr (#3997)."""

import contextlib
import io
import math
import os
import pathlib
import struct
import sys
import tempfile
import warnings
import wave

# ── 1. Exact DeprecationWarning on import ─────────────────────────────────────
for _name in ("imghdr", "sndhdr"):
    sys.modules.pop(_name, None)

with warnings.catch_warnings(record=True) as import_warnings:
    warnings.simplefilter("always")
    import imghdr
    import sndhdr

print(
    "import warnings:",
    [(w.category.__name__, str(w.message)) for w in import_warnings],
)
assert len(import_warnings) == 2
assert import_warnings[0].category is DeprecationWarning
assert str(import_warnings[0].message) == (
    "'imghdr' is deprecated and slated for removal in Python 3.13"
)
assert import_warnings[1].category is DeprecationWarning
assert str(import_warnings[1].message) == (
    "'sndhdr' is deprecated and slated for removal in Python 3.13"
)

# ── 2. Module API surface, __all__, __doc__, and tests lists ─────────────────
print("imghdr.__all__:", imghdr.__all__)
print(
    "imghdr public:",
    sorted(n for n in dir(imghdr) if not n.startswith("__")),
)
print("imghdr.tests:", [fn.__name__ for fn in imghdr.tests])
print("imghdr.__doc__:", repr(imghdr.__doc__))
print("imghdr.what.__doc__:", repr(imghdr.what.__doc__))
print("imghdr.test_exr.__doc__:", repr(imghdr.test_exr.__doc__))

print("sndhdr.__all__:", sndhdr.__all__)
print(
    "sndhdr public:",
    sorted(n for n in dir(sndhdr) if not n.startswith("__")),
)
print("sndhdr.tests:", [fn.__name__ for fn in sndhdr.tests])
print("sndhdr.__doc__:", repr(sndhdr.__doc__))
print("sndhdr.what.__doc__:", repr(sndhdr.what.__doc__))
print("sndhdr.whathdr.__doc__:", repr(sndhdr.whathdr.__doc__))
print("sndhdr.get_long_be.__doc__:", repr(sndhdr.get_long_be.__doc__))

assert imghdr.PathLike is os.PathLike
assert sndhdr.SndHeaders._fields == (
    "filetype",
    "framerate",
    "nchannels",
    "nframes",
    "sampwidth",
)
assert sndhdr.SndHeaders.__module__ == "sndhdr"
print("SndHeaders.__doc__:", repr(sndhdr.SndHeaders.__doc__))
for field in sndhdr.SndHeaders._fields:
    print(f"SndHeaders.{field}.__doc__:", repr(getattr(sndhdr.SndHeaders, field).__doc__))

# ── 3. imghdr: all 13 built-in detectors via h override ──────────────────────
image_samples = [
    ("jpeg_jfif", b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00" + b"\x00" * 16),
    ("jpeg_exif", b"\xff\xd8\xff\xe1\x00\x10Exif\x00\x00MM\x00*" + b"\x00" * 16),
    ("jpeg_raw", b"\xff\xd8\xff\xdb\x00\x43\x00" + b"\x00" * 24),
    ("png", b"\x89PNG\r\n\x1a\n" + b"\x00" * 24),
    ("gif87", b"GIF87a\x01\x00\x01\x00" + b"\x00" * 16),
    ("gif89", b"GIF89a\x01\x00\x01\x00" + b"\x00" * 16),
    ("tiff_mm", b"MM\x00*\x00\x00\x00\x08"),
    ("tiff_ii", b"II*\x00\x08\x00\x00\x00"),
    ("rgb", b"\x01\xda\x01\x01\x00\x03" + b"\x00" * 16),
    ("pbm_p1", b"P1 2 2\n0 1\n1 0\n"),
    ("pbm_p4", b"P4\n8 1\n\xff"),
    ("pgm_p2", b"P2\t2 2\n255\n0 255\n"),
    ("pgm_p5", b"P5\r2 2\n255\n\x00\xff"),
    ("ppm_p3", b"P3 1 1\n255\n255 0 0\n"),
    ("ppm_p6", b"P6\n1 1\n255\n\xff\x00\x00"),
    ("rast", b"\x59\xa6\x6a\x95" + b"\x00" * 28),
    ("xbm", b"#define icon_width 16\n"),
    ("bmp", b"BM\x36\x00\x00\x00" + b"\x00" * 24),
    ("webp", b"RIFF\x24\x00\x00\x00WEBPVP8 "),
    ("exr", b"\x76\x2f\x31\x01\x02\x00\x00\x00"),
    ("unknown", b"not an image at all"),
    ("empty", b""),
    ("short_pbm", b"P1"),
    ("bad_pbm_sep", b"P1x 2 2"),
    ("bad_webp", b"RIFF\x24\x00\x00\x00WAVEfmt "),
    ("bad_gif", b"GIF90a\x00\x00"),
]

for label, payload in image_samples:
    got_bytes = imghdr.what(None, payload)
    got_ba = imghdr.what(None, h=bytearray(payload))
    assert got_bytes == got_ba, (label, got_bytes, got_ba)
    print(f"imghdr.what({label}): {got_bytes!r}")

# Direct detector calls
assert imghdr.test_jpeg(b"\xff\xd8\xff\xdb", None) == "jpeg"
assert imghdr.test_jpeg(b"nope", None) is None
assert imghdr.test_png(b"\x89PNG\r\n\x1a\n", None) == "png"
assert imghdr.test_gif(b"GIF89a", None) == "gif"
assert imghdr.test_tiff(b"II", None) == "tiff"
assert imghdr.test_rgb(b"\x01\xda", None) == "rgb"
assert imghdr.test_pbm(b"P4 ", None) == "pbm"
assert imghdr.test_pgm(b"P5\n", None) == "pgm"
assert imghdr.test_ppm(b"P6\t", None) == "ppm"
assert imghdr.test_rast(b"\x59\xa6\x6a\x95", None) == "rast"
assert imghdr.test_xbm(b"#define a 1", None) == "xbm"
assert imghdr.test_bmp(b"BM", None) == "bmp"
assert imghdr.test_webp(b"RIFF1234WEBP", None) == "webp"
assert imghdr.test_exr(b"\x76\x2f\x31\x01", None) == "exr"


# ── 4. imghdr.what with str, PathLike, file objects, BytesIO, custom tests ───
class CustomPath:
    def __init__(self, path):
        self._path = path

    def __fspath__(self):
        return self._path


with tempfile.TemporaryDirectory() as tmpdir:
    png_path = os.path.join(tmpdir, "sample.png")
    with open(png_path, "wb") as fp:
        fp.write(b"\x89PNG\r\n\x1a\n" + b"\x00" * 24)

    print("imghdr str:", imghdr.what(png_path))
    print("imghdr Path:", imghdr.what(pathlib.Path(png_path)))
    print("imghdr CustomPath:", imghdr.what(CustomPath(png_path)))

    # bytes path with h=None raises AttributeError (CPython 3.12.3 parity)
    try:
        imghdr.what(png_path.encode())
    except AttributeError as exc:
        print("imghdr bytes path:", type(exc).__name__)

    # Open binary file preserves offset
    with open(png_path, "rb") as fp:
        fp.seek(0)
        res = imghdr.what(fp)
        print("imghdr file obj:", res, fp.tell())

    # BytesIO with non-zero offset preserves offset
    bio = io.BytesIO(b"PREFIX" + b"\x89PNG\r\n\x1a\n" + b"\x00" * 24)
    bio.seek(6)
    print("imghdr BytesIO offset:", imghdr.what(bio), bio.tell())

    # Missing file raises OSError/FileNotFoundError
    try:
        imghdr.what(os.path.join(tmpdir, "missing.png"))
    except FileNotFoundError as exc:
        print("imghdr missing:", type(exc).__name__)

    # Custom test hook
    def test_custom_magic(h, f):
        if h.startswith(b"MYIMG!"):
            return "myimg"
        return None

    imghdr.tests.append(test_custom_magic)
    try:
        print("imghdr custom hook:", imghdr.what(None, b"MYIMG!payload"))
    finally:
        imghdr.tests.pop()
    print("imghdr custom removed:", imghdr.what(None, b"MYIMG!payload"))

    # testall output check
    sub = os.path.join(tmpdir, "sub")
    os.mkdir(sub)
    sub_bmp = os.path.join(sub, "tiny.bmp")
    with open(sub_bmp, "wb") as fp:
        fp.write(b"BM" + b"\x00" * 16)
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        imghdr.testall([png_path, os.path.join(tmpdir, "nope.bin"), sub], 0, 0)
    out = buf.getvalue().replace(tmpdir, "<TMP>").replace("\\", "/")
    print("imghdr.testall:\n" + out.rstrip())

# ── 5. sndhdr byte helpers ────────────────────────────────────────────────────
print("get_long_be:", hex(sndhdr.get_long_be(b"\x81\x02\x03\x04")))
print("get_long_le:", hex(sndhdr.get_long_le(b"\x04\x03\x02\x81")))
print("get_short_be:", hex(sndhdr.get_short_be(b"\x81\x02")))
print("get_short_le:", hex(sndhdr.get_short_le(b"\x02\x81")))
print("get_short_be list:", sndhdr.get_short_be([1, 2]))
print("get_long_le bytearray:", hex(sndhdr.get_long_le(bytearray(b"\x01\x02\x03\x04"))))

for fn, short_b in [
    (sndhdr.get_long_be, b"\x01\x02\x03"),
    (sndhdr.get_long_le, b"\x01\x02\x03"),
    (sndhdr.get_short_be, b"\x01"),
    (sndhdr.get_short_le, b"\x01"),
]:
    try:
        fn(short_b)
        assert False, f"expected IndexError from {fn.__name__}"
    except IndexError:
        pass
print("sndhdr short IndexError checks: OK")


# ── 6. sndhdr: all 8 built-in detectors + SndHeaders + what/whathdr ──────────
def encode_ieee80(x):
    """Encode positive float x as 10-byte IEEE 754 extended float (matching aifc._write_float)."""
    if x == 0:
        return b"\x00" * 10
    fmant, expon = math.frexp(x)
    expon += 16382
    fmant = math.ldexp(fmant, 32)
    hi = int(math.floor(fmant))
    lo = int(math.floor(math.ldexp(fmant - hi, 32)))
    return struct.pack(">HII", expon, hi, lo)


def make_aiff(form_type=b"AIFF", nchannels=2, nframes=100, bits=16, rate=44100, comptype=None, include_ssnd=True):
    comm_body = struct.pack(">hIh", nchannels, nframes, bits) + encode_ieee80(rate)
    if form_type == b"AIFC":
        ct = comptype or b"NONE"
        cname = b"not compressed"
        pstr = bytes([len(cname)]) + cname + (b"\x00" if len(cname) % 2 == 0 else b"")
        comm_body += ct + pstr
    comm_chunk = b"COMM" + struct.pack(">I", len(comm_body)) + comm_body
    if len(comm_body) % 2 == 1:
        comm_chunk += b"\x00"
    ssnd_chunk = b""
    if include_ssnd:
        ssnd_body = struct.pack(">II", 0, 0) + b"\x00" * 16
        ssnd_chunk = b"SSND" + struct.pack(">I", len(ssnd_body)) + ssnd_body
    body = form_type + comm_chunk + ssnd_chunk
    return b"FORM" + struct.pack(">I", len(body)) + body


with tempfile.TemporaryDirectory() as tmpdir:
    def check_file(name, data):
        p = os.path.join(tmpdir, name)
        with open(p, "wb") as fp:
            fp.write(data)
        r_what = sndhdr.what(p)
        r_hdr = sndhdr.whathdr(p)
        assert r_what == r_hdr
        if r_what is not None:
            assert isinstance(r_what, sndhdr.SndHeaders)
            assert isinstance(r_what, tuple)
            types = [type(x).__name__ for x in r_what]
        else:
            types = None
        print(f"sndhdr({name}): {r_what!r} types={types}")
        return p, r_what

    # 1) WAV (built with stdlib wave)
    wav_buf = io.BytesIO()
    with wave.open(wav_buf, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(44100)
        w.writeframes(b"\x00" * (2 * 2 * 250))
    wav_path, wav_res = check_file("ok.wav", wav_buf.getvalue())
    assert wav_res == sndhdr.SndHeaders("wav", 44100, 2, 250, 16)
    assert wav_res._asdict() == {
        "filetype": "wav",
        "framerate": 44100,
        "nchannels": 2,
        "nframes": 250,
        "sampwidth": 16,
    }
    # Bad WAV returns None
    check_file("bad.wav", b"RIFF\x10\x00\x00\x00WAVEfmt \x00\x00")

    # 2) AIFF and AIFC
    check_file("ok.aiff", make_aiff(b"AIFF", 2, 120, 16, 48000))
    check_file("ok_none.aifc", make_aiff(b"AIFC", 1, 64, 8, 22050, comptype=b"NONE"))
    check_file("ok_ulaw.aifc", make_aiff(b"AIFC", 1, 80, 8, 8000, comptype=b"ulaw"))
    check_file("bad_comp.aifc", make_aiff(b"AIFC", 1, 80, 8, 8000, comptype=b"XXXX"))
    check_file("no_ssnd.aiff", make_aiff(b"AIFF", 1, 80, 16, 44100, include_ssnd=False))

    # 3) AU (BE and LE, encodings 1/2/3/99, zero channels)
    check_file("be_ulaw.au", b".snd" + struct.pack(">IIIII", 24, 800, 1, 8000, 1))
    check_file("be_pcm8.au", b".snd" + struct.pack(">IIIII", 24, 1000, 2, 11025, 2))
    check_file("be_pcm16.au", b".snd" + struct.pack(">IIIII", 24, 1600, 3, 44100, 2))
    check_file("le_dns.au", b"dns." + struct.pack("<IIIII", 24, 400, 99, 16000, 1))
    check_file("le_0ds.au", b"\x00ds." + struct.pack("<IIIII", 24, 400, 2, 16000, 0))

    # 4) HCOM (divisor != 0 and divisor == 0)
    hcom1 = bytearray(160)
    hcom1[65:69] = b"FSSD"
    hcom1[128:132] = b"HCOM"
    hcom1[144:148] = struct.pack(">I", 2)
    check_file("ok.hcom", bytes(hcom1))
    hcom0 = bytearray(hcom1)
    hcom0[144:148] = struct.pack(">I", 0)
    check_file("zero.hcom", bytes(hcom0))

    # 5) VOC (block type 1 with rate, block type 0)
    voc1 = bytearray(32)
    voc1[0:20] = b"Creative Voice File\x1a"
    voc1[20:22] = struct.pack("<H", 26)
    voc1[26] = 1
    voc1[30] = 256 - 125  # 1000000 / 125 = 8000
    check_file("ok.voc", bytes(voc1))
    voc2 = bytearray(voc1)
    voc2[26] = 0
    check_file("norate.voc", bytes(voc2))

    # 6) 8SVX
    check_file("ok.8svx", b"FORM\x00\x00\x00\x208SVX" + b"\x00" * 16)

    # 7) SNDT
    sndt = bytearray(32)
    sndt[0:5] = b"SOUND"
    sndt[8:12] = struct.pack("<I", 512)
    sndt[20:22] = struct.pack("<H", 11025)
    check_file("ok.sndt", bytes(sndt))

    # 8) SNDR (valid range 4000..=25000 and out-of-range)
    check_file("ok.sndr", b"\x00\x00" + struct.pack("<H", 8000) + b"\x00" * 16)
    check_file("low.sndr", b"\x00\x00" + struct.pack("<H", 3999) + b"\x00" * 16)
    check_file("high.sndr", b"\x00\x00" + struct.pack("<H", 25001) + b"\x00" * 16)

    # Unknown and empty
    check_file("unknown.bin", b"not a sound header")
    check_file("empty.bin", b"")

    # PathLike and bytes paths work for sndhdr.what / whathdr
    print("sndhdr Path:", sndhdr.what(pathlib.Path(wav_path)))
    print("sndhdr CustomPath:", sndhdr.what(CustomPath(wav_path)))
    print("sndhdr bytes path:", sndhdr.what(wav_path.encode()))

    # Missing file raises OSError / FileNotFoundError
    try:
        sndhdr.what(os.path.join(tmpdir, "missing.wav"))
    except FileNotFoundError as exc:
        print("sndhdr missing:", type(exc).__name__)

    # Custom sndhdr.tests hook
    def test_custom_snd(h, f):
        if h.startswith(b"MYSND!"):
            return ("mysnd", 24000, 1, 10, 16)
        return None

    sndhdr.tests.append(test_custom_snd)
    try:
        check_file("custom.mysnd", b"MYSND!1234")
    finally:
        sndhdr.tests.pop()
    check_file("custom_after.mysnd", b"MYSND!1234")

    # sndhdr.testall output check
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        sndhdr.testall([wav_path, os.path.join(tmpdir, "nope.wav")], 0, 0)
    out = buf.getvalue().replace(tmpdir, "<TMP>").replace("\\", "/")
    print("sndhdr.testall:\n" + out.rstrip())

print("ALL IMGHDR & SNDHDR PARITY CHECKS PASSED")
