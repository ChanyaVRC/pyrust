//! Unconditional Rust integration tests for issue #4000 (U58f): PEP 594 legacy
//! Unix stdlib modules (`_crypt`, `crypt`, `spwd`, `nis`, and `ossaudiodev`).
//!
//! Unlike the differential parity fixture (which guards optional host CPython
//! modules such as `nis`, `spwd`, or `ossaudiodev`), these tests unconditionally
//! verify all 5 native-Rust modules on every Unix CI target (Linux x86_64/aarch64
//! and macOS x86_64/aarch64).

#![cfg(unix)]

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

fn run_pyrust(code: &str) -> String {
    let output = Command::new(pyrust_bin())
        .args(["-c", code])
        .output()
        .expect("run pyrust");
    assert!(
        output.status.success(),
        "pyrust -c failed (status {:?}):\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn crypt_and_underscore_crypt_unconditional() {
    let out = run_pyrust(
        r#"
import warnings

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import _crypt
    import crypt

dep = [(x.category.__name__, str(x.message)) for x in w if issubclass(x.category, DeprecationWarning)]
assert dep == [("DeprecationWarning", "'crypt' is deprecated and slated for removal in Python 3.13")], dep

assert len(crypt._saltchars) == 64
assert crypt.methods == [
    crypt.METHOD_SHA512,
    crypt.METHOD_SHA256,
    crypt.METHOD_BLOWFISH,
    crypt.METHOD_MD5,
    crypt.METHOD_CRYPT,
]
assert repr(crypt.METHOD_SHA512) == "<crypt.METHOD_SHA512>"
assert repr(crypt.METHOD_BLOWFISH) == "<crypt.METHOD_BLOWFISH>"
assert crypt.METHOD_BLOWFISH.ident == "2b"
assert crypt.METHOD_BLOWFISH.salt_chars == 22
assert crypt.METHOD_BLOWFISH.total_size == 60

# Known vectors across all 5 algorithms
assert _crypt.crypt("Hello world!", "$6$saltstring") == (
    "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1"
)
assert _crypt.crypt("Hello world!", "$5$saltstring") == (
    "$5$saltstring$5B8vYYiY.CVt1RlTTf8KbXBH3hsxY/GNooZaBBGWEc5"
)
assert _crypt.crypt("Hello world!", "$1$saltstring") == (
    "$1$saltstri$YMyguxXMBpd2TEZ.vS/3q1"
)
assert _crypt.crypt("abc", "$2b$04$abcdefghijklmnopqrstuu") == (
    "$2b$04$abcdefghijklmnopqrstuuCi15uRb1eH7NAlJ/TgeJertyknQpYn2"
)
assert _crypt.crypt("", "ab") == "abmF1QH4PEr.E"
assert _crypt.crypt("a", "CC") == "CCu3ZS/UCwMaA"

# Blowfish rounds
for log_r in range(4, 7):
    salt = crypt.mksalt(crypt.METHOD_BLOWFISH, rounds=1 << log_r)
    assert f"${log_r:02d}$" in salt
    h = crypt.crypt("mypassword", salt)
    assert len(h) == 60
    assert crypt.crypt("mypassword", h) == h

# Invalid salt raises OSError
try:
    _crypt.crypt("pw", "$9$invalid")
    assert False
except OSError:
    pass

print("crypt_int_ok")
"#,
    );
    assert_eq!(out.trim(), "crypt_int_ok");
}

#[test]
fn spwd_unconditional() {
    let out = run_pyrust(
        r#"
import warnings

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import spwd

dep = [(x.category.__name__, str(x.message)) for x in w if issubclass(x.category, DeprecationWarning)]
assert dep == [("DeprecationWarning", "'spwd' is deprecated and slated for removal in Python 3.13")], dep

assert spwd.struct_spwd.n_sequence_fields == 9
assert spwd.struct_spwd.n_fields == 11
assert spwd.struct_spwd.n_unnamed_fields == 0

s = spwd.struct_spwd(("root", "*", 19000, 0, 99999, 7, -1, -1, -1))
assert len(s) == 9
assert s.sp_namp == "root" and s[0] == "root"
assert s.sp_pwdp == "*" and s[1] == "*"
assert s.sp_lstchg == 19000
assert s.sp_nam is None and s.sp_pwd is None

s2 = spwd.struct_spwd(("root", "*", 19000, 0, 99999, 7, -1, -1, -1, "root", "*"))
assert s2.sp_nam == "root" and s2.sp_pwd == "*"

assert isinstance(spwd.getspall(), list)
try:
    spwd.getspnam("nonexistent_user_pyrust_4000")
    assert False
except (KeyError, PermissionError):
    pass

for bad in (123, b"root"):
    try:
        spwd.getspnam(bad)
        assert False
    except TypeError:
        pass

try:
    spwd.getspnam("bad\x00name")
    assert False
except ValueError:
    pass

print("spwd_int_ok")
"#,
    );
    assert_eq!(out.trim(), "spwd_int_ok");
}

#[test]
fn nis_and_ossaudiodev_unconditional() {
    let out = run_pyrust(
        r#"
import warnings

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import nis
    import ossaudiodev

dep = [(x.category.__name__, str(x.message)) for x in w if issubclass(x.category, DeprecationWarning)]
assert dep == [
    ("DeprecationWarning", "'nis' is deprecated and slated for removal in Python 3.13"),
    ("DeprecationWarning", "'ossaudiodev' is deprecated and slated for removal in Python 3.13"),
], dep

# nis checks
assert issubclass(nis.error, Exception)
assert not issubclass(nis.error, OSError)
try:
    dom = nis.get_default_domain()
    assert isinstance(dom, str)
except nis.error:
    pass

for call in (
    lambda: nis.maps(domain="example.invalid"),
    lambda: nis.cat("passwd", domain="example.invalid"),
    lambda: nis.match("root", "passwd", domain="example.invalid"),
):
    try:
        call()
        assert False, "expected nis.error"
    except nis.error:
        pass

try:
    nis.match(123, "passwd")
    assert False
except TypeError:
    pass

# ossaudiodev checks
assert ossaudiodev.error is ossaudiodev.OSSAudioError
assert issubclass(ossaudiodev.OSSAudioError, Exception)
assert not issubclass(ossaudiodev.OSSAudioError, OSError)
assert ossaudiodev.SOUND_MIXER_NRDEVICES == 25
assert len(ossaudiodev.control_labels) == 25
assert len(ossaudiodev.control_names) == 25
assert ossaudiodev.control_labels[0] == "Vol  "
assert ossaudiodev.control_names[0] == "vol"
assert ossaudiodev.AFMT_S16_LE == 0x10
assert ossaudiodev.AFMT_S16_BE == 0x20
assert ossaudiodev.AFMT_U8 == 0x08
assert ossaudiodev.SOUND_MIXER_PCM == 4
assert isinstance(ossaudiodev.SNDCTL_DSP_SETFMT, int)
assert isinstance(ossaudiodev.SNDCTL_DSP_GETFMTS, int)
assert isinstance(ossaudiodev.SNDCTL_DSP_SPEED, int)

try:
    ossaudiodev.open("invalid")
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

print("nis_oss_int_ok")
"#,
    );
    assert_eq!(out.trim(), "nis_oss_int_ok");
}
