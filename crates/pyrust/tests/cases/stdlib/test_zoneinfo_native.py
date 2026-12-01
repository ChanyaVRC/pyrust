"""Comprehensive CPython 3.12.3 parity suite for native Rust `zoneinfo` (#3628)."""

import datetime
import io
import os
import pickle
import struct
import tempfile
import warnings
import zoneinfo
from zoneinfo import (
    InvalidTZPathWarning,
    TZPATH,
    ZoneInfo,
    ZoneInfoNotFoundError,
    available_timezones,
    reset_tzpath,
)


class SubZone(ZoneInfo):
    pass


class SubDateTime(datetime.datetime):
    pass


def build_tzif_v1(transitions, ttinfos, abbrevs):
    timecnt = len(transitions)
    typecnt = len(ttinfos)
    charcnt = len(abbrevs)
    hdr = b"TZif\x00" + b"\x00" * 15 + struct.pack(
        ">6I", typecnt, typecnt, 0, timecnt, typecnt, charcnt
    )
    body = b""
    if timecnt:
        body += struct.pack(f">{timecnt}i", *(t for t, _ in transitions))
        body += bytes(idx for _, idx in transitions)
    for utoff, isdst, abbrind in ttinfos:
        body += struct.pack(">iBB", utoff, isdst, abbrind)
    body += abbrevs + b"\x00" * (typecnt * 2)
    return hdr + body


def build_tzif_v2(transitions, ttinfos, abbrevs, posix_tz=b"", version=b"2"):
    timecnt = len(transitions)
    typecnt = len(ttinfos)
    charcnt = len(abbrevs)

    hdr1 = b"TZif" + version + b"\x00" * 15 + struct.pack(
        ">6I", typecnt, typecnt, 0, 0, typecnt, charcnt
    )
    body1 = b"".join(struct.pack(">iBB", u, d, a) for u, d, a in ttinfos)
    body1 += abbrevs + b"\x00" * (typecnt * 2)

    hdr2 = b"TZif" + version + b"\x00" * 15 + struct.pack(
        ">6I", typecnt, typecnt, 0, timecnt, typecnt, charcnt
    )
    body2 = b""
    if timecnt:
        body2 += struct.pack(f">{timecnt}q", *(t for t, _ in transitions))
        body2 += bytes(idx for _, idx in transitions)
    body2 += b"".join(struct.pack(">iBB", u, d, a) for u, d, a in ttinfos)
    body2 += abbrevs + b"\x00" * (typecnt * 2)
    footer = b"\n" + posix_tz + b"\n"
    return hdr1 + body1 + hdr2 + body2 + footer


# ---------------------------------------------------------------------------
# 1. Module exports, PEP 562 __getattr__ / __dir__, TZPATH dynamic lookup
# ---------------------------------------------------------------------------
print("all_exact:", zoneinfo.__all__)
print("tzpath_in_dict:", "TZPATH" in zoneinfo.__dict__)
print("tzpath_in_dir:", "TZPATH" in dir(zoneinfo))
print("tzpath_in_dunder_dir:", "TZPATH" in zoneinfo.__dir__())
print("imported_tzpath_is_tuple:", isinstance(TZPATH, tuple))

try:
    getattr(zoneinfo, "NO_SUCH_ZONEINFO_ATTR")
except AttributeError:
    print("missing_mod_attr -> AttributeError")

# ---------------------------------------------------------------------------
# 2. Fixed-offset TZif & None queries (including datetime.time integration)
# ---------------------------------------------------------------------------
fixed_utc_blob = build_tzif_v2([], [(0, 0, 0)], b"UTC\x00", posix_tz=b"UTC0")
fixed_ist_blob = build_tzif_v2([], [(19800, 0, 0)], b"+0530\x00", posix_tz=b"<+0530>-5:30")
tz_utc = ZoneInfo.from_file(io.BytesIO(fixed_utc_blob), key="Native/UTC")
tz_ist = ZoneInfo.from_file(io.BytesIO(fixed_ist_blob), key="Native/IST")

print("fixed_utc_none:", tz_utc.utcoffset(None), tz_utc.dst(None), tz_utc.tzname(None))
print("fixed_ist_none:", tz_ist.utcoffset(None), tz_ist.dst(None), tz_ist.tzname(None))
t_ist = datetime.time(9, 30, tzinfo=tz_ist)
print("time_ist:", t_ist.utcoffset(), t_ist.dst(), t_ist.tzname())

# ---------------------------------------------------------------------------
# 3. Shared abbreviation table (subset indexing into NUL-terminated buffer)
# ---------------------------------------------------------------------------
# "LMT\0AHST\0HDT\0": index 0->"LMT", index 4->"AHST", index 5->"HST", index 9->"HDT"
shared_abbr_v1 = build_tzif_v1(
    [(1000000000, 1), (1020000000, 2)],
    [(-36000, 0, 4), (-36000, 0, 5), (-32400, 1, 9)],
    b"LMT\x00AHST\x00HDT\x00",
)


class ReadOnlyStream:
    def __init__(self, data):
        self._data = data
        self._pos = 0

    def read(self, n=-1):
        if n is None or n < 0:
            out = self._data[self._pos :]
            self._pos = len(self._data)
            return out
        out = self._data[self._pos : self._pos + n]
        self._pos += len(out)
        return out


tz_shared = ZoneInfo.from_file(ReadOnlyStream(shared_abbr_v1), key="Native/SharedAbbr")
print(
    "shared_abbr:",
    datetime.datetime(2000, 1, 1, tzinfo=tz_shared).tzname(),
    datetime.datetime(2001, 10, 1, tzinfo=tz_shared).tzname(),
    datetime.datetime(2002, 6, 1, tzinfo=tz_shared).tzname(),
    datetime.datetime(2002, 6, 1, tzinfo=tz_shared).dst(),
)

# ---------------------------------------------------------------------------
# 4. Negative DST (Europe/Dublin: IST-1GMT0,M10.5.0,M3.5.0/1) & far-future 2050
# ---------------------------------------------------------------------------
dublin_blob = build_tzif_v2(
    [],
    [(3600, 0, 0)],
    b"IST\x00",
    posix_tz=b"IST-1GMT0,M10.5.0,M3.5.0/1",
    version=b"3",
)
tz_dub = ZoneInfo.from_file(io.BytesIO(dublin_blob), key="Native/Dublin")
for label, dt in [
    ("2050_jan", datetime.datetime(2050, 1, 15, 12, 0, tzinfo=tz_dub)),
    ("2050_mar_gap_f0", datetime.datetime(2050, 3, 27, 1, 30, tzinfo=tz_dub, fold=0)),
    ("2050_mar_gap_f1", datetime.datetime(2050, 3, 27, 1, 30, tzinfo=tz_dub, fold=1)),
    ("2050_jul", datetime.datetime(2050, 7, 15, 12, 0, tzinfo=tz_dub)),
    ("2050_oct_ambig_f0", datetime.datetime(2050, 10, 30, 1, 30, tzinfo=tz_dub, fold=0)),
    ("2050_oct_ambig_f1", datetime.datetime(2050, 10, 30, 1, 30, tzinfo=tz_dub, fold=1)),
]:
    print("dublin", label, dt.utcoffset(), dt.dst(), dt.tzname(), dt.isoformat())

for h in (0, 1, 2):
    u = datetime.datetime(2050, 10, 30, h, 30, tzinfo=datetime.timezone.utc)
    loc = u.astimezone(tz_dub)
    print("dublin_fromutc", h, loc.isoformat(), loc.fold, loc.tzname())

# ---------------------------------------------------------------------------
# 5. Far-future 2050 & 2099 POSIX TZ (NY + Sydney + negative transition hour)
# ---------------------------------------------------------------------------
ny_blob = build_tzif_v2(
    [(1583650800, 1), (1604210400, 0)],
    [(-18000, 0, 0), (-14400, 1, 4)],
    b"EST\x00EDT\x00",
    posix_tz=b"EST5EDT,M3.2.0,M11.1.0",
    version=b"2",
)
syd_blob = build_tzif_v2(
    [],
    [(36000, 0, 0)],
    b"AEST\x00",
    posix_tz=b"AEST-10AEDT,M10.1.0,M4.1.0/3",
    version=b"3",
)
neg_hr_blob = build_tzif_v2(
    [],
    [(0, 0, 0)],
    b"STD\x00",
    posix_tz=b"STD0DST,M3.2.0/-2,M11.1.0/26",
    version=b"3",
)
tz_ny = ZoneInfo.from_file(io.BytesIO(ny_blob), key="Native/NY")
tz_syd = ZoneInfo.from_file(io.BytesIO(syd_blob), key="Native/Sydney")
tz_neghr = ZoneInfo.from_file(io.BytesIO(neg_hr_blob), key="Native/NegHr")

# Cross-timezone astimezone conversions in 2050 and 2099
for year in (2050, 2099):
    dt_ny = datetime.datetime(year, 7, 4, 15, 30, tzinfo=tz_ny)
    dt_syd = dt_ny.astimezone(tz_syd)
    dt_ist = dt_ny.astimezone(tz_ist)
    back = dt_syd.astimezone(tz_ny)
    print(f"xzone_{year}:", dt_ny.isoformat(), "->", dt_syd.isoformat(), "->", dt_ist.isoformat(), "back_eq:", back == dt_ny)

# Negative & >24h transition times (2024-03-10 -2h = 2024-03-09 22:00; 2024-11-03 +26h = 2024-11-04 02:00)
for d in (
    datetime.datetime(2024, 3, 9, 21, 30, tzinfo=tz_neghr),
    datetime.datetime(2024, 3, 9, 23, 30, tzinfo=tz_neghr),
    datetime.datetime(2024, 11, 4, 1, 30, tzinfo=tz_neghr, fold=0),
    datetime.datetime(2024, 11, 4, 1, 30, tzinfo=tz_neghr, fold=1),
):
    print("neghr:", d.isoformat(), d.dst(), d.tzname())

# ---------------------------------------------------------------------------
# 6. fromutc validation & datetime subclass preservation
# ---------------------------------------------------------------------------
try:
    tz_ny.fromutc("not a datetime")
except TypeError:
    print("fromutc_bad_type -> TypeError")

try:
    tz_ny.fromutc(datetime.datetime(2024, 6, 1, 12, 0, tzinfo=tz_syd))
except ValueError:
    print("fromutc_wrong_tz -> ValueError")

sdt = SubDateTime(2050, 11, 6, 6, 30, tzinfo=tz_ny)
sdt_res = tz_ny.fromutc(sdt)
print("fromutc_subdt:", type(sdt_res) is SubDateTime, sdt_res.isoformat(), sdt_res.fold)

# ---------------------------------------------------------------------------
# 7. Signature & error checks (from_file, clear_cache, invalid TZif)
# ---------------------------------------------------------------------------
zi_int_key = ZoneInfo.from_file(io.BytesIO(fixed_utc_blob), key=123)
print("from_file_int_key:", zi_int_key.key, repr(zi_int_key))
try:
    str(zi_int_key)
except TypeError:
    print("from_file_int_key_str -> TypeError")

try:
    ZoneInfo.from_file(file_obj=io.BytesIO(fixed_utc_blob))
except TypeError:
    print("from_file_posonly -> TypeError")

try:
    ZoneInfo.clear_cache(["Native/NY"])
except TypeError:
    print("clear_cache_kwonly -> TypeError")

for name, bad in [
    ("empty", b""),
    ("bad_magic", b"NOPE1234"),
    ("bad_ver", b"TZifX" + b"\x00" * 39),
    ("zero_types", b"TZif\x00" + b"\x00" * 15 + struct.pack(">6I", 0, 0, 0, 0, 0, 0)),
    ("bad_posix_tz", build_tzif_v2([], [(0, 0, 0)], b"UTC\x00", posix_tz=b"EST5EDT")),
]:
    try:
        ZoneInfo.from_file(io.BytesIO(bad))
    except ValueError:
        print("bad_tzif", name, "-> ValueError")

# ---------------------------------------------------------------------------
# 8. Key validation edge cases
# ---------------------------------------------------------------------------
for bad_key in (
    "",
    ".",
    "..",
    "/etc/passwd",
    "../foo",
    "foo/../bar",
    "foo/bar/..",
    "a/./b",
    "a//b",
    "a/b/",
    "a\\b",
    123,
    None,
    b"UTC",
):
    try:
        ZoneInfo(bad_key)
    except (ValueError, TypeError, ZoneInfoNotFoundError) as e:
        print("validate_key", repr(bad_key), "->", type(e).__name__)

# ---------------------------------------------------------------------------
# 9. Synthetic TZPATH directory: caching, LRU > 8, subclasses, PathLike, pickle
# ---------------------------------------------------------------------------
orig_env = os.environ.get("PYTHONTZPATH")
try:
    with tempfile.TemporaryDirectory() as tmpdir:
        # Create 12 synthetic zones + ignored dirs/files
        zones_dir = os.path.join(tmpdir, "Synth")
        nested_dir = os.path.join(tmpdir, "Synth", "Deep")
        posix_dir = os.path.join(tmpdir, "posix")
        right_dir = os.path.join(tmpdir, "right")
        os.makedirs(nested_dir)
        os.makedirs(posix_dir)
        os.makedirs(right_dir)

        for i in range(10):
            with open(os.path.join(zones_dir, f"Z{i}"), "wb") as f:
                f.write(ny_blob if i % 2 == 0 else syd_blob)
        with open(os.path.join(nested_dir, "Leaf"), "wb") as f:
            f.write(dublin_blob)
        with open(os.path.join(tmpdir, "posixrules"), "wb") as f:
            f.write(ny_blob)
        with open(os.path.join(posix_dir, "SkipPosix"), "wb") as f:
            f.write(ny_blob)
        with open(os.path.join(right_dir, "SkipRight"), "wb") as f:
            f.write(ny_blob)
        with open(os.path.join(zones_dir, "README.txt"), "wb") as f:
            f.write(b"not a tzif file")

        reset_tzpath([tmpdir])
        print("tzpath_set_ok:", zoneinfo.TZPATH == (tmpdir,))
        avail = sorted(available_timezones())
        print("avail_count:", len(avail))
        print("avail_has_leaf:", "Synth/Deep/Leaf" in avail)
        print(
            "avail_skips:",
            "posixrules" not in avail
            and "posix/SkipPosix" not in avail
            and "right/SkipRight" not in avail
            and "Synth/README.txt" not in avail,
        )

        # Strong LRU cache (>8) + weak cache identity for live references
        z0 = ZoneInfo("Synth/Z0")
        z0_kw = ZoneInfo(key="Synth/Z0")
        print("kw_cache_hit:", z0 is z0_kw)
        others = [ZoneInfo(f"Synth/Z{i}") for i in range(1, 10)]
        # z0 is evicted from the 8-entry strong cache, but still alive in weak cache!
        print("weak_cache_still_hits_live:", ZoneInfo("Synth/Z0") is z0)
        # Keep `others` referenced until after check
        print("others_len:", len(others))

        # Subclass isolated cache, repr/str, and pickle round-trip across protocols 0..5
        sz1 = SubZone("Synth/Z0")
        sz2 = SubZone("Synth/Z0")
        sz_nc = SubZone.no_cache("Synth/Z0")
        print("sub_cache:", sz1 is sz2, sz1 is not z0, sz_nc is not sz1, type(sz1) is SubZone)
        print("sub_repr_str:", repr(sz1), str(sz1))
        print("base_repr_str:", repr(z0), str(z0))

        SubZone.clear_cache()
        print("sub_clear_isolated:", ZoneInfo("Synth/Z0") is z0, SubZone("Synth/Z0") is not sz1)

        sz_fresh = SubZone("Synth/Z0")
        for proto in range(pickle.HIGHEST_PROTOCOL + 1):
            p_base = pickle.loads(pickle.dumps(z0, protocol=proto))
            p_nc = pickle.loads(pickle.dumps(ZoneInfo.no_cache("Synth/Z0"), protocol=proto))
            p_sub = pickle.loads(pickle.dumps(sz_fresh, protocol=proto))
            assert p_base is z0, f"proto {proto}: base cached identity"
            assert p_nc is not z0 and p_nc.key == "Synth/Z0", f"proto {proto}: no_cache"
            assert p_sub is sz_fresh and type(p_sub) is SubZone, f"proto {proto}: sub identity"
        print("pickle_all_protocols_ok:", True)

        # from_file pickling rejected for both keyed & unkeyed
        for zf in (
            ZoneInfo.from_file(io.BytesIO(ny_blob)),
            ZoneInfo.from_file(io.BytesIO(ny_blob), key="Synth/Z0"),
        ):
            try:
                pickle.dumps(zf)
            except pickle.PicklingError:
                print("from_file_unpicklable -> PicklingError")

        # reset_tzpath invalid argument types
        for bad_to, expected in [
            ("not-a-list", TypeError),
            (b"/abs/bytes", TypeError),
            (["rel/path"], ValueError),
        ]:
            try:
                reset_tzpath(bad_to)
            except expected:
                print("reset_tzpath_err", type(bad_to).__name__, "->", expected.__name__)

        # PYTHONTZPATH warning with relative entry
        os.environ["PYTHONTZPATH"] = os.pathsep.join([tmpdir, "bad_rel_dir"])
        with warnings.catch_warnings(record=True) as w:
            warnings.simplefilter("always")
            reset_tzpath()
        print(
            "env_warn_ok:",
            len(w) == 1
            and issubclass(w[0].category, InvalidTZPathWarning)
            and zoneinfo.TZPATH == (tmpdir,),
        )

        # Missing key -> ZoneInfoNotFoundError (subclass of KeyError)
        try:
            ZoneInfo("Synth/NoSuchZone")
        except ZoneInfoNotFoundError as exc:
            print("not_found_is_keyerror:", isinstance(exc, KeyError))
finally:
    if orig_env is None:
        if "PYTHONTZPATH" in os.environ:
            del os.environ["PYTHONTZPATH"]
    else:
        os.environ["PYTHONTZPATH"] = orig_env
    ZoneInfo.clear_cache()
    SubZone.clear_cache()
    reset_tzpath()
