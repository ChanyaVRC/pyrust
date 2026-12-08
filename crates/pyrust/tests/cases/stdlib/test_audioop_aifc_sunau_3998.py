# CPython 3.12.3 differential parity tests for issue #3998 (U58d):
# Native PEP 594 legacy audio modules `audioop`, `aifc`, and `sunau`.

import hashlib
import io
import math
import os
import struct
import sys
import tempfile
import warnings


def show_exc(label, fn):
    try:
        r = fn()
        print(label, "OK", repr(r))
    except Exception as e:
        print(label, type(e).__name__, str(e))


# ===========================================================================
# 1. Exact DeprecationWarning on import for all 3 modules
# ===========================================================================
print("== 1. DeprecationWarning on import")
for modname in ("audioop", "aifc", "sunau"):
    sys.modules.pop(modname, None)

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import audioop
    import aifc
    import sunau

print("import warnings:", [(item.category.__name__, str(item.message)) for item in w])


# ===========================================================================
# 2. audioop surface & all 26 functions
# ===========================================================================
print("== 2. audioop")
print("audioop.error:", issubclass(audioop.error, Exception))
print("audioop dir:", sorted(x for x in dir(audioop) if not x.startswith("__")))

# 2a. Empty inputs
for fn_name in ("max", "minmax", "avg", "rms", "avgpp", "maxpp", "cross"):
    print("empty", fn_name, getattr(audioop, fn_name)(b"", 2))
print("empty findfactor nan:", math.isnan(audioop.findfactor(b"", b"")))
ff_i, ff_f = audioop.findfit(b"", b"")
print("empty findfit:", ff_i, math.isnan(ff_f))
print("empty findmax:", audioop.findmax(b"", 0))
print("empty ratecv:", audioop.ratecv(b"", 2, 1, 8000, 16000, None))
print("empty lin2adpcm:", audioop.lin2adpcm(b"", 2, None))
print("empty adpcm2lin:", audioop.adpcm2lin(b"", 2, None))

# 2b. Width 1, 2, 3, 4 samples (including INT_MIN)
w1 = bytes([0x00, 0x01, 0x7F, 0x80, 0xFF, 0x10])
w2 = struct.pack("<6h", 0, 1, 32767, -32768, -1, 1000)
w3 = b"\x00\x00\x00\x01\x00\x00\xff\xff\x7f\x00\x00\x80\xff\xff\xff\x00\x10\x00"
w4 = struct.pack("<6i", 0, 1, 2147483647, -2147483648, -1, 100000)

for w, buf in ((1, w1), (2, w2), (3, w3), (4, w4)):
    samples = [audioop.getsample(buf, w, i) for i in range(6)]
    print(
        f"w={w}:",
        samples,
        "max=", audioop.max(buf, w),
        "minmax=", audioop.minmax(buf, w),
        "avg=", audioop.avg(buf, w),
        "rms=", audioop.rms(buf, w),
        "avgpp=", audioop.avgpp(buf, w),
        "maxpp=", audioop.maxpp(buf, w),
        "cross=", audioop.cross(buf, w),
    )
    print(f"w={w} reverse:", audioop.reverse(buf, w).hex())
    print(f"w={w} byteswap:", audioop.byteswap(buf, w).hex())
    print(f"w={w} bias+1:", audioop.bias(buf, w, 1).hex(), "bias-1:", audioop.bias(buf, w, -1).hex())
    print(f"w={w} add:", audioop.add(buf, buf, w).hex())
    print(f"w={w} mul 0.5:", audioop.mul(buf, w, 0.5).hex(), "mul 2.0:", audioop.mul(buf, w, 2.0).hex())
    print(f"w={w} tomono:", audioop.tomono(buf, w, 0.5, 0.5).hex())
    print(f"w={w} tostereo:", audioop.tostereo(buf[: 2 * w], w, 0.5, 1.5).hex())

# 2c. Rounding, plateaus, negative avg, cross, mul edge floats
print("avg neg:", audioop.avg(struct.pack("<2h", -1, -2), 2), audioop.avg(struct.pack("<2h", 1, 2), 2))
for seq in (
    [0, 1, -1, 0, -1, 1],
    [0, 100, 50, 150, 0],
    [0, 10, 10, 5, 20],
    [0, 0, 10, 0],
    [0, 0, 10, 0, 10],
    [10, 5, 5, 10, 5],
):
    b = struct.pack(f"<{len(seq)}h", *seq)
    print("seq", seq, "cross=", audioop.cross(b, 2), "avgpp=", audioop.avgpp(b, 2), "maxpp=", audioop.maxpp(b, 2))

for f in (0.7, -0.5, float("inf"), float("-inf"), float("nan")):
    print("mul", f, audioop.mul(struct.pack("<4h", 1, -1, 2, -2), 2, f).hex())

# 2d. lin2lin across all 16 width pairs
for width1 in (1, 2, 3, 4):
    raw = bytes(range(1, 1 + 3 * width1))
    for width2 in (1, 2, 3, 4):
        print(f"lin2lin {width1}->{width2}:", audioop.lin2lin(raw, width1, width2).hex())

# 2e. Exhaustive u-law and A-law verification (all 256 decode + all 65536 encode!)
all_u8 = bytes(range(256))
all_i16 = struct.pack("<65536h", *range(-32768, 32768))
print("ulaw2lin_256_sha256:", hashlib.sha256(audioop.ulaw2lin(all_u8, 2)).hexdigest())
print("alaw2lin_256_sha256:", hashlib.sha256(audioop.alaw2lin(all_u8, 2)).hexdigest())
print("lin2ulaw_65536_sha256:", hashlib.sha256(audioop.lin2ulaw(all_i16, 2)).hexdigest())
print("lin2alaw_65536_sha256:", hashlib.sha256(audioop.lin2alaw(all_i16, 2)).hexdigest())
for w in (1, 2, 3, 4):
    u = audioop.ulaw2lin(bytes([0, 63, 127, 128, 191, 255]), w)
    a = audioop.alaw2lin(bytes([0, 63, 127, 128, 191, 255]), w)
    print(f"ulaw w={w}:", u.hex(), audioop.lin2ulaw(u, w).hex())
    print(f"alaw w={w}:", a.hex(), audioop.lin2alaw(a, w).hex())

# 2f. ADPCM across widths + all 16 nibbles + streaming state
all_nibbles = bytes([((i << 4) | ((i + 1) & 0xF)) for i in range(0, 16, 2)])
dec_all, st_all = audioop.adpcm2lin(all_nibbles, 2, None)
enc_all, st_all2 = audioop.lin2adpcm(dec_all, 2, None)
print("adpcm all nibbles:", dec_all.hex(), st_all, enc_all.hex(), st_all2)
for w in (1, 2, 3, 4):
    raw = audioop.lin2lin(struct.pack("<6h", 0, 1000, -2000, 15000, -16000, 500), 2, w)
    e_full, st_full = audioop.lin2adpcm(raw, w, None)
    e1, st1 = audioop.lin2adpcm(raw[: 2 * w], w, None)
    e2, st2 = audioop.lin2adpcm(raw[2 * w :], w, st1)
    d_full, dst = audioop.adpcm2lin(e_full, w, None)
    print(f"adpcm w={w}:", e_full.hex(), e1 + e2 == e_full, st2 == st_full, d_full.hex(), dst)

# 2g. findfactor, findfit, findmax
ref = struct.pack("<4h", 100, 200, -100, -200)
frag = struct.pack("<4h", 250, 500, -250, -500)
big = struct.pack("<8h", 10, 20, 250, 500, -250, -500, 30, 40)
print("findfactor:", audioop.findfactor(frag, ref))
print("findfit:", audioop.findfit(big, ref))
print("findmax:", audioop.findmax(big, 4), audioop.findmax(big, 2))

# 2h. ratecv (up/down/stereo/weights/negative/chunked/widths 1..4)
pcm = struct.pack("<8h", 1000, 2000, 3000, -1000, -2000, -3000, 0, 1500)
for inr, outr, wa, wb in ((8000, 16000, 1, 0), (16000, 8000, 1, 0), (8000, 12000, 3, 1)):
    r_full, st_full = audioop.ratecv(pcm, 2, 1, inr, outr, None, wa, wb)
    r_a, st_a = audioop.ratecv(pcm[:8], 2, 1, inr, outr, None, wa, wb)
    r_b, st_b = audioop.ratecv(pcm[8:], 2, 1, inr, outr, st_a, wa, wb)
    print(f"ratecv {inr}->{outr} w={wa},{wb}:", r_full.hex(), st_full, r_a + r_b == r_full, st_b == st_full)
r_st, st_st = audioop.ratecv(pcm, 2, 2, 8000, 12000, None, 2, 1)
print("ratecv stereo:", r_st.hex(), st_st)
for w in (1, 3, 4):
    raw_w = audioop.lin2lin(pcm[:8], 2, w)
    rw, stw = audioop.ratecv(raw_w, w, 1, 8000, 12000, None, 3, 1)
    print(f"ratecv w={w}:", rw.hex(), stw)

# 2i. audioop error cases
show_exc("err_width_0", lambda: audioop.max(b"", 0))
show_exc("err_width_5", lambda: audioop.max(b"", 5))
show_exc("err_frames", lambda: audioop.max(b"abc", 2))
show_exc("err_add_len", lambda: audioop.add(b"ab", b"abcd", 2))
show_exc("err_getsample_oob", lambda: audioop.getsample(b"abcd", 2, 2))
show_exc("err_getsample_neg", lambda: audioop.getsample(b"abcd", 2, -1))
show_exc("err_tomono", lambda: audioop.tomono(b"ab", 2, 0.5, 0.5))
show_exc("err_findfactor_odd", lambda: audioop.findfactor(b"abc", b"def"))
show_exc("err_findfactor_len", lambda: audioop.findfactor(b"ab", b"abcd"))
show_exc("err_findfit_short", lambda: audioop.findfit(b"ab", b"abcd"))
show_exc("err_findmax_long", lambda: audioop.findmax(b"abcd", 5))
show_exc("err_adpcm_type", lambda: audioop.lin2adpcm(b"abcd", 2, "bad"))
show_exc("err_adpcm_len", lambda: audioop.lin2adpcm(b"abcd", 2, (0,)))
show_exc("err_adpcm_val", lambda: audioop.lin2adpcm(b"abcd", 2, (40000, 0)))
show_exc("err_adpcm_idx", lambda: audioop.lin2adpcm(b"abcd", 2, (0, 89)))
show_exc("err_ratecv_ch", lambda: audioop.ratecv(b"", 2, 0, 8000, 8000, None))
show_exc("err_ratecv_rate", lambda: audioop.ratecv(b"", 2, 1, 0, 8000, None))
show_exc("err_ratecv_weight", lambda: audioop.ratecv(b"", 2, 1, 8000, 8000, None, 0, 0))
show_exc("err_ratecv_state", lambda: audioop.ratecv(b"", 2, 1, 8000, 8000, (0,)))


# ===========================================================================
# 3. aifc (AIFF / AIFF-C, 80-bit IEEE float, compression types, markers)
# ===========================================================================
print("== 3. aifc")
print("aifc.__all__:", aifc.__all__)
print("aifc.Error:", issubclass(aifc.Error, Exception))
print("aifc._AIFC_version:", aifc._AIFC_version)

# 3a. 80-bit IEEE 754 float helper roundtrips
for rate in (0.0, 8000.0, 11025.0, 22050.0, 44100.0, 48000.0, 96000.0, -44100.0, 1234.5):
    b = io.BytesIO()
    aifc._write_float(b, rate)
    raw_f = b.getvalue()
    b.seek(0)
    back = aifc._read_float(b)
    print(f"ieee80 {rate}:", raw_f.hex(), back)

# 3b. AIFF & AIFF-C file roundtrips, markers, seek/rewind/setpos
with tempfile.TemporaryDirectory() as tmpdir:
    p_aiff = os.path.join(tmpdir, "test.aiff")
    frames_be = struct.pack(">8h", 0, 100, -100, 200, -200, 300, -300, 400)
    with aifc.open(p_aiff, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(44100)
        w.setmark(1, 0, b"intro")
        w.setmark(2, 2, b"middle")
        w.setmark(2, 3, b"mid_updated")
        print("aifc write getparams:", w.getparams(), "markers:", w.getmarkers(), "mark2:", w.getmark(2))
        w.writeframesraw(frames_be[:8])
        print("aifc write tell after raw:", w.tell())
        w.writeframes(frames_be[8:])
        print("aifc write tell after writeframes:", w.tell(), "nframes:", w.getnframes())

    with open(p_aiff, "rb") as raw_f:
        raw_aiff = raw_f.read()
    print("aiff bytes:", len(raw_aiff), raw_aiff.hex())

    with aifc.open(p_aiff, "rb") as r:
        p = r.getparams()
        print("aiff params:", p, (p.nchannels, p.sampwidth, p.framerate, p.nframes, p.comptype, p.compname))
        print("aiff markers:", r.getmarkers(), r.getmark(1), r.getmark(2))
        show_exc("aiff missing mark", lambda: r.getmark(99))
        print("aiff read 2:", r.readframes(2).hex(), "tell:", r.tell())
        print("aiff read 0:", r.readframes(0).hex(), "tell:", r.tell())
        r.setpos(1)
        print("aiff setpos(1) read 2:", r.readframes(2).hex(), "tell:", r.tell())
        r.rewind()
        print("aiff rewind read all:", r.readframes(10).hex(), "tell:", r.tell())

    # All compression types in AIFF-C
    pcm_le = struct.pack("<8h", 0, 500, 1000, 1500, -500, -1000, -1500, 0)
    for ct in (b"NONE", b"ULAW", b"ulaw", b"ALAW", b"alaw", b"G722", b"sowt", b"SOWT"):
        p_c = os.path.join(tmpdir, f"c_{ct.decode()}.aifc")
        with aifc.open(p_c, "wb") as w:
            w.setparams((1, 2, 8000, 0, ct, ct + b" desc"))
            w.writeframes(pcm_le)
        with open(p_c, "rb") as raw_f:
            raw_c = raw_f.read()
        with aifc.open(p_c, "rb") as r:
            got = r.readframes(8)
            print(f"aifc {ct}: len={len(raw_c)} params={r.getparams()} data={got.hex()}")

    # Mode inferred from open file object
    with open(p_aiff, "rb") as raw_f:
        with aifc.open(raw_f) as r:
            print("aifc mode infer:", r.getnframes(), r.getframerate())

# aifc error cases
show_exc("aifc bad mode", lambda: aifc.open(io.BytesIO(), "x"))
show_exc("aifc bad FORM", lambda: aifc.open(io.BytesIO(b"RIFF\x00\x00\x00\x04WAVE"), "rb"))
with aifc.open(io.BytesIO(), "wb") as _aw:
    _aw.setnchannels(1)
    _aw.setsampwidth(2)
    _aw.setframerate(8000)
    show_exc("aifc bad comptype", lambda: _aw.setcomptype(b"NOPE", b"bad"))
    show_exc("aifc bad mark id", lambda: _aw.setmark(0, 0, b"x"))
    show_exc("aifc bad mark name", lambda: _aw.setmark(1, 0, "str"))


# ===========================================================================
# 4. sunau (AU headers, PCM 8/16/24/32 + ULAW, BytesIO & disk)
# ===========================================================================
print("== 4. sunau")
print("sunau.Error:", issubclass(sunau.Error, Exception))
print(
    "sunau constants:",
    hex(sunau.AUDIO_FILE_MAGIC),
    sunau.AUDIO_FILE_ENCODING_MULAW_8,
    sunau.AUDIO_FILE_ENCODING_LINEAR_8,
    sunau.AUDIO_FILE_ENCODING_LINEAR_16,
    sunau.AUDIO_FILE_ENCODING_LINEAR_24,
    sunau.AUDIO_FILE_ENCODING_LINEAR_32,
    sunau.AUDIO_FILE_ENCODING_FLOAT,
    sunau.AUDIO_FILE_ENCODING_DOUBLE,
    sunau.AUDIO_FILE_ENCODING_ADPCM_G721,
    sunau.AUDIO_FILE_ENCODING_ADPCM_G722,
    sunau.AUDIO_FILE_ENCODING_ADPCM_G723_3,
    sunau.AUDIO_FILE_ENCODING_ADPCM_G723_5,
    sunau.AUDIO_FILE_ENCODING_ALAW_8,
    hex(sunau.AUDIO_UNKNOWN_SIZE),
)

# 4a. Linear PCM widths 1, 2, 3, 4 via BytesIO (verify BytesIO stays open!)
for sw, nch, payload in (
    (1, 1, b"\x00\x01\x7f\x80"),
    (2, 2, b"\x00\x01\x00\x02\xff\xfe\xff\xfd"),
    (3, 1, b"\x01\x02\x03\x04\x05\x06"),
    (4, 1, b"\x00\x00\x00\x01\xff\xff\xff\xff"),
):
    buf = io.BytesIO()
    with sunau.open(buf, "wb") as w:
        w.setnchannels(nch)
        w.setsampwidth(sw)
        w.setframerate(16000)
        w.setcomptype("NONE", "not compressed")
        w.writeframesraw(payload[: sw * nch])
        w.writeframes(payload[sw * nch :])
    print(f"sunau NONE sw={sw} ch={nch} closed={buf.closed} bytes={buf.getvalue().hex()}")
    buf.seek(0)
    with sunau.open(buf, "rb") as r:
        p = r.getparams()
        print(f"sunau read NONE sw={sw}:", p, (p.nchannels, p.sampwidth, p.framerate, p.nframes, p.comptype, p.compname))
        print("  markers:", r.getmarkers())
        show_exc("  getmark", lambda: r.getmark(1))
        f1 = r.readframes(1)
        t1 = r.tell()
        r.setpos(0)
        f_all = r.readframes(100)
        r.rewind()
        f_rew = r.readframes(1)
        print("  frames:", f1.hex(), t1, f_all.hex(), f_rew.hex())
    print(f"  bytesio still open after read close: {not buf.closed}")

# 4b. ULAW (default comptype in Au_write!) via BytesIO and disk
buf_u = io.BytesIO()
pcm_u = struct.pack("<6h", 0, 500, 2000, -500, -2000, 10000)
with sunau.open(buf_u, "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(8000)
    print("sunau default comptype:", w.getcomptype(), w.getcompname())
    w.writeframes(pcm_u)
raw_u = buf_u.getvalue()
print("sunau ULAW bytes:", len(raw_u), raw_u.hex())
buf_u.seek(0)
with sunau.open(buf_u, "rb") as r:
    print("sunau read ULAW:", r.getparams(), r.readframes(6).hex(), "tell:", r.tell())

with tempfile.TemporaryDirectory() as tmpdir:
    p_au = os.path.join(tmpdir, "sample.au")
    with sunau.open(p_au, "wb") as w:
        w.setparams((2, 2, 22050, 2, "NONE", "not compressed"))
        w.writeframes(b"\x01\x02\x03\x04\x05\x06\x07\x08")
    with sunau.open(p_au, "rb") as r:
        print("sunau disk:", r.getparams(), r.readframes(2).hex())
    with open(p_au, "rb") as raw_f:
        with sunau.open(raw_f) as r:
            print("sunau mode infer:", r.getnframes(), r.readframes(sunau.AUDIO_UNKNOWN_SIZE).hex())

# 4c. sunau error cases
show_exc("sunau bad mode", lambda: sunau.open(io.BytesIO(), "x"))
show_exc("sunau bad magic", lambda: sunau.open(io.BytesIO(b"XXXX" + b"\x00" * 24), "rb"))
show_exc("sunau small hdr", lambda: sunau.open(io.BytesIO(struct.pack(">6L", sunau.AUDIO_FILE_MAGIC, 16, 0, 3, 8000, 1)), "rb"))
with sunau.open(io.BytesIO(), "wb") as _sw:
    _sw.setnchannels(1)
    _sw.setsampwidth(2)
    _sw.setframerate(8000)
    show_exc("sunau bad ch", lambda: _sw.setnchannels(3))
    show_exc("sunau bad sw", lambda: _sw.setsampwidth(5))
    show_exc("sunau bad ct", lambda: _sw.setcomptype("ALAW", "alaw"))
print("ALL_OK")
