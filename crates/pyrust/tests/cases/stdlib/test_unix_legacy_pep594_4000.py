"""CPython 3.12.3 differential parity tests for issue #4000 (U58f):
PEP 594 legacy Unix stdlib modules `crypt`/`_crypt`, `spwd`, `nis`, and
`ossaudiodev`.

Runs byte-identically against CPython 3.12.3 on both Windows and POSIX.
"""

import sys
import warnings

WIN = sys.platform == "win32"

if WIN:
    # On Windows, CPython 3.12.3's `Lib/crypt.py` raises `ImportError` with an
    # explicit unsupported-on-Windows message and never caches `crypt` in sys.modules.
    for attempt in (1, 2):
        with warnings.catch_warnings(record=True) as w:
            warnings.simplefilter("always")
            try:
                __import__("crypt")
                print("win_crypt_unexpected:", attempt)
            except ImportError as exc:
                print(
                    "win_crypt_err:",
                    attempt,
                    type(exc).__name__,
                    str(exc),
                    "crypt" in sys.modules,
                    len(w),
                )

    # Unix-only C extension modules raise ModuleNotFoundError on Windows.
    for mod_name in ("_crypt", "spwd", "nis", "ossaudiodev"):
        try:
            __import__(mod_name)
            print("win_unexpected:", mod_name)
        except ModuleNotFoundError as exc:
            print(
                "win_missing:",
                mod_name,
                type(exc).__name__,
                str(exc),
                mod_name in sys.modules,
            )
else:
    # ── 1. crypt & _crypt ────────────────────────────────────────────────────
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        import _crypt
        import crypt

    dep_msgs = [
        (x.category.__name__, str(x.message))
        for x in w
        if issubclass(x.category, DeprecationWarning)
    ]
    print("crypt_dep_warning:", dep_msgs)
    assert hasattr(crypt, "__all__") is False

    print("crypt_saltchars_len:", len(crypt._saltchars))
    for name in ("METHOD_SHA512", "METHOD_SHA256", "METHOD_MD5", "METHOD_CRYPT"):
        m = getattr(crypt, name)
        print(
            "crypt_method:",
            name,
            repr(m),
            m.name,
            m.ident,
            m.salt_chars,
            m.total_size,
            isinstance(m, tuple),
            isinstance(m, crypt._Method),
        )

    # Official Ulrich Drepper / Poul-Henning Kamp / POSIX crypt(3) vectors
    print(
        "vec_sha512:",
        _crypt.crypt("Hello world!", "$6$saltstring"),
    )
    print(
        "vec_sha512_rounds:",
        crypt.crypt("", "$6$rounds=1000$saltstring"),
    )
    print(
        "vec_sha256:",
        _crypt.crypt("Hello world!", "$5$saltstring"),
    )
    print(
        "vec_sha256_rounds:",
        crypt.crypt("", "$5$rounds=1000$saltstring"),
    )
    print(
        "vec_md5:",
        _crypt.crypt("Hello world!", "$1$saltstring"),
    )
    print(
        "vec_des_empty:",
        _crypt.crypt("", "ab"),
    )
    print(
        "vec_des_a:",
        crypt.crypt("a", "CC"),
    )
    if crypt.METHOD_BLOWFISH in crypt.methods:
        print(
            "vec_bcrypt:",
            _crypt.crypt("abc", "$2b$04$abcdefghijklmnopqrstuu"),
        )

    # Round-trip default and per-method crypt/mksalt
    cr = crypt.crypt("mypassword")
    assert crypt.crypt("mypassword", cr) == cr
    for m in crypt.methods:
        s = crypt.mksalt(m)
        h = crypt.crypt("assword", s)
        assert len(h) == m.total_size, (m, len(h), m.total_size)
        assert crypt.crypt("assword", h) == h
        h2 = crypt.crypt("assword", m)
        assert len(h2) == m.total_size
        assert crypt.crypt("assword", h2) == h2

    # SHA-2 custom rounds
    for m in (crypt.METHOD_SHA256, crypt.METHOD_SHA512):
        for r in (1000, 10_000):
            s = crypt.mksalt(m, rounds=r)
            assert f"$rounds={r}$" in s
            h = crypt.crypt("mypassword", s)
            assert crypt.crypt("mypassword", h) == h

    # Validation errors on mksalt
    for bad_type in ("4096", 4096.0):
        try:
            crypt.mksalt(crypt.METHOD_SHA512, rounds=bad_type)
            assert False, "expected TypeError"
        except TypeError as exc:
            print("mksalt_type_err:", type(bad_type).__name__, str(exc))

    for bad_val in (0, 1, -1, 1 << 999):
        try:
            crypt.mksalt(crypt.METHOD_SHA512, rounds=bad_val)
            assert False, "expected ValueError"
        except ValueError as exc:
            print("mksalt_sha_val_err:", bad_val == 1 << 999, str(exc))

    for bad_bf in (0, -1, 1000, 1, 1 << 999):
        try:
            crypt.mksalt(crypt.METHOD_BLOWFISH, rounds=bad_bf)
            assert False, "expected ValueError"
        except ValueError as exc:
            print("mksalt_bf_val_err:", bad_bf == 1 << 999, str(exc))

    for m in (crypt.METHOD_CRYPT, crypt.METHOD_MD5):
        try:
            crypt.mksalt(m, rounds=4096)
            assert False, "expected ValueError"
        except ValueError as exc:
            print("mksalt_unsupported_rounds:", m.name, str(exc))

    try:
        _crypt.crypt("bad\x00word", "ab")
        assert False, "expected ValueError"
    except ValueError:
        print("crypt_nul_err: ValueError")

    print("crypt_ok")

    # ── 2. spwd (guarded for non-Linux Unix CPython builds; unconditionally
    #       tested on PyRust in tests/unix_legacy_pep594_4000.rs) ────────────
    try:
        with warnings.catch_warnings(record=True) as w:
            warnings.simplefilter("always")
            import spwd

        spwd_dep = [
            (x.category.__name__, str(x.message))
            for x in w
            if issubclass(x.category, DeprecationWarning)
        ]
        assert spwd_dep == [
            (
                "DeprecationWarning",
                "'spwd' is deprecated and slated for removal in Python 3.13",
            )
        ], spwd_dep
        assert spwd.struct_spwd.n_sequence_fields == 9
        assert spwd.struct_spwd.n_fields == 11
        assert spwd.struct_spwd.n_unnamed_fields == 0

        s = spwd.struct_spwd(("alice", "x", 19000, 0, 99999, 7, -1, -1, -1))
        assert len(s) == 9
        assert s.sp_namp == "alice" and s[0] == "alice"
        assert s.sp_pwdp == "x" and s[1] == "x"
        assert s.sp_lstchg == 19000 and s[2] == 19000
        assert s.sp_min == 0 and s.sp_max == 99999 and s.sp_warn == 7
        assert s.sp_inact == -1 and s.sp_expire == -1 and s.sp_flag == -1
        assert s.sp_nam is None and s.sp_pwd is None

        s2 = spwd.struct_spwd(
            ("alice", "x", 19000, 0, 99999, 7, -1, -1, -1, "alice", "x")
        )
        assert len(s2) == 9 and s2.sp_nam == "alice" and s2.sp_pwd == "x"

        for bad in (0, b"root"):
            try:
                spwd.getspnam(bad)
                assert False
            except TypeError:
                pass
        try:
            spwd.getspnam("a\x00b")
            assert False
        except ValueError:
            pass
        assert isinstance(spwd.getspall(), list)
        try:
            spwd.getspnam("nonexistent_user_pyrust_4000")
            assert False
        except (KeyError, PermissionError):
            pass
    except ModuleNotFoundError:
        pass
    print("spwd_ok")

    # ── 3. nis (guarded for CPython builds without libnsl; unconditionally
    #       tested on PyRust in tests/unix_legacy_pep594_4000.rs) ────────────
    try:
        with warnings.catch_warnings(record=True) as w:
            warnings.simplefilter("always")
            import nis

        nis_dep = [
            (x.category.__name__, str(x.message))
            for x in w
            if issubclass(x.category, DeprecationWarning)
        ]
        assert nis_dep == [
            (
                "DeprecationWarning",
                "'nis' is deprecated and slated for removal in Python 3.13",
            )
        ], nis_dep
        assert issubclass(nis.error, Exception)
        assert not issubclass(nis.error, OSError)
        assert callable(nis.get_default_domain)
        assert callable(nis.match)
        assert callable(nis.cat)
        assert callable(nis.maps)
        try:
            dom = nis.get_default_domain()
            assert isinstance(dom, str)
        except nis.error:
            pass
    except ModuleNotFoundError:
        pass
    print("nis_ok")

    # ── 4. ossaudiodev (guarded for non-Linux Unix CPython builds; unconditionally
    #       tested on PyRust in tests/unix_legacy_pep594_4000.rs) ────────────
    try:
        with warnings.catch_warnings(record=True) as w:
            warnings.simplefilter("always")
            import ossaudiodev

        oss_dep = [
            (x.category.__name__, str(x.message))
            for x in w
            if issubclass(x.category, DeprecationWarning)
        ]
        assert oss_dep == [
            (
                "DeprecationWarning",
                "'ossaudiodev' is deprecated and slated for removal in Python 3.13",
            )
        ], oss_dep
        assert ossaudiodev.error is ossaudiodev.OSSAudioError
        assert issubclass(ossaudiodev.OSSAudioError, Exception)
        assert not issubclass(ossaudiodev.OSSAudioError, OSError)
        assert ossaudiodev.SOUND_MIXER_NRDEVICES == 25
        assert len(ossaudiodev.control_labels) == 25
        assert len(ossaudiodev.control_names) == 25
        assert ossaudiodev.control_names[:5] == [
            "vol",
            "bass",
            "treble",
            "synth",
            "pcm",
        ]
        assert ossaudiodev.control_labels[:5] == [
            "Vol  ",
            "Bass ",
            "Trebl",
            "Synth",
            "Pcm  ",
        ]
        assert ossaudiodev.AFMT_QUERY == 0
        assert ossaudiodev.AFMT_MU_LAW == 1
        assert ossaudiodev.AFMT_A_LAW == 2
        assert ossaudiodev.AFMT_U8 == 8
        assert ossaudiodev.AFMT_S16_LE == 16
        assert ossaudiodev.AFMT_S16_BE == 32
        assert ossaudiodev.SOUND_MIXER_VOLUME == 0
        assert ossaudiodev.SOUND_MIXER_PCM == 4
        assert ossaudiodev.SOUND_MIXER_MONITOR == 24

        try:
            ossaudiodev.open("invalid_mode")
            assert False
        except ossaudiodev.OSSAudioError as exc:
            assert str(exc) == "mode must be 'r', 'w', or 'rw'"

        try:
            ossaudiodev.open("/nonexistent_oss_dev_4000", "w")
            assert False
        except FileNotFoundError:
            pass

        try:
            ossaudiodev.openmixer("/nonexistent_oss_mixer_4000")
            assert False
        except FileNotFoundError:
            pass
    except ModuleNotFoundError:
        pass
    print("ossaudiodev_ok")

print("unix_legacy_pep594_4000_ok")
