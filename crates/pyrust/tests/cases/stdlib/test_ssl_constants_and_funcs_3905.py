"""CPython 3.12.3 differential parity tests for ssl / _ssl constants, enums,
helper functions, Purpose, and DefaultVerifyPaths (issue #3905 / U29).
"""

import enum
import os
import socket
import ssl
import _ssl
import subprocess
import sys
import tempfile

# ---------------------------------------------------------------------------
# Hardcoded offline ECDSA P-256 test CA + server cert/key (valid until 2098)
# SANs: DNS:localhost, IP:127.0.0.1
# ---------------------------------------------------------------------------
TEST_CA_CERT_PEM = """-----BEGIN CERTIFICATE-----
MIIBuzCCAWGgAwIBAgIUR0pB+4yV55iF7GoiW28y74jE/nYwCgYIKoZIzj0EAwIw
KjEXMBUGA1UEAwwOUHlSdXN0IFRlc3QgQ0ExDzANBgNVBAoMBlB5UnVzdDAgFw0y
NjExMjUyMjExNTVaGA8yMDk4MDEzMTIyMTE1NVowKjEXMBUGA1UEAwwOUHlSdXN0
IFRlc3QgQ0ExDzANBgNVBAoMBlB5UnVzdDBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABMtGRVH2hmDzPLjAmAuJNAyuTkL8quhFLAJPgsMIAX5sRuwmHY5/P/0vaRVW
EaZzFZLiRh5dkvGkIVZ9X/k2A0ejYzBhMA8GA1UdEwEB/wQFMAMBAf8wDgYDVR0P
AQH/BAQDAgEGMB0GA1UdDgQWBBSKEVK7ygRMD4UPTvuki1WCxnfnTzAfBgNVHSME
GDAWgBSKEVK7ygRMD4UPTvuki1WCxnfnTzAKBggqhkjOPQQDAgNIADBFAiB9MK8a
T0+E827Lx/nheX16TfKUPondTQOInY9SqAzSTgIhAIDwgZ9+rlIO9W7LVr9JS+nn
8ojKrg8V67ml9ZWXbBSi
-----END CERTIFICATE-----
"""

TEST_SERVER_CERT_PEM = """-----BEGIN CERTIFICATE-----
MIIB/DCCAaKgAwIBAgIUcuEHd4Ljar/irUvyBlvrpZyMqfIwCgYIKoZIzj0EAwIw
KjEXMBUGA1UEAwwOUHlSdXN0IFRlc3QgQ0ExDzANBgNVBAoMBlB5UnVzdDAgFw0y
NjExMjUyMjExNTVaGA8yMDk4MDEzMTIyMTE1NVowMTESMBAGA1UEAwwJbG9jYWxo
b3N0MRswGQYDVQQKDBJQeVJ1c3QgVGVzdCBTZXJ2ZXIwWTATBgcqhkjOPQIBBggq
hkjOPQMBBwNCAAQxmf7ESOfIlo+nRtvX567US2IX+qLAxk/45fijzZZ8+A8KSboo
fxguGkq2Shhv4/BCu1k4NCnyriTEi4SzGBmso4GcMIGZMAwGA1UdEwEB/wQCMAAw
DgYDVR0PAQH/BAQDAgeAMB0GA1UdJQQWMBQGCCsGAQUFBwMBBggrBgEFBQcDAjAa
BgNVHREEEzARgglsb2NhbGhvc3SHBH8AAAEwHQYDVR0OBBYEFD+udiC6WbAeNEXm
/KUD74K5Jce5MB8GA1UdIwQYMBaAFIoRUrvKBEwPhQ9O+6SLVYLGd+dPMAoGCCqG
SM49BAMCA0gAMEUCID3oip3ams1Z9BL1JeH2gwTp2kz0+ceevd4r1bAKtpnJAiEA
0F9sIQaFhT8p/O6qmRLwsjZzSW+mqnze5Hab2mUoA8I=
-----END CERTIFICATE-----
"""

TEST_SERVER_KEY_PEM = """-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIF1ZvAHMX6GiJJ8rWXpLnY+YRpPx7fjVEkpt+HQENlzfoAoGCCqGSM49
AwEHoUQDQgAEMZn+xEjnyJaPp0bb1+eu1EtiF/qiwMZP+OX4o82WfPgPCkm6KH8Y
LhpKtkoYb+PwQrtZODQp8q4kxIuEsxgZrA==
-----END EC PRIVATE KEY-----
"""

# ---------------------------------------------------------------------------
# 1. AlertDescription (IntEnum) and all 27 ALERT_DESCRIPTION_* constants
# ---------------------------------------------------------------------------
EXPECTED_ALERTS = [
    ("ALERT_DESCRIPTION_CLOSE_NOTIFY", 0),
    ("ALERT_DESCRIPTION_UNEXPECTED_MESSAGE", 10),
    ("ALERT_DESCRIPTION_BAD_RECORD_MAC", 20),
    ("ALERT_DESCRIPTION_RECORD_OVERFLOW", 22),
    ("ALERT_DESCRIPTION_DECOMPRESSION_FAILURE", 30),
    ("ALERT_DESCRIPTION_HANDSHAKE_FAILURE", 40),
    ("ALERT_DESCRIPTION_BAD_CERTIFICATE", 42),
    ("ALERT_DESCRIPTION_UNSUPPORTED_CERTIFICATE", 43),
    ("ALERT_DESCRIPTION_CERTIFICATE_REVOKED", 44),
    ("ALERT_DESCRIPTION_CERTIFICATE_EXPIRED", 45),
    ("ALERT_DESCRIPTION_CERTIFICATE_UNKNOWN", 46),
    ("ALERT_DESCRIPTION_ILLEGAL_PARAMETER", 47),
    ("ALERT_DESCRIPTION_UNKNOWN_CA", 48),
    ("ALERT_DESCRIPTION_ACCESS_DENIED", 49),
    ("ALERT_DESCRIPTION_DECODE_ERROR", 50),
    ("ALERT_DESCRIPTION_DECRYPT_ERROR", 51),
    ("ALERT_DESCRIPTION_PROTOCOL_VERSION", 70),
    ("ALERT_DESCRIPTION_INSUFFICIENT_SECURITY", 71),
    ("ALERT_DESCRIPTION_INTERNAL_ERROR", 80),
    ("ALERT_DESCRIPTION_USER_CANCELLED", 90),
    ("ALERT_DESCRIPTION_NO_RENEGOTIATION", 100),
    ("ALERT_DESCRIPTION_UNSUPPORTED_EXTENSION", 110),
    ("ALERT_DESCRIPTION_CERTIFICATE_UNOBTAINABLE", 111),
    ("ALERT_DESCRIPTION_UNRECOGNIZED_NAME", 112),
    ("ALERT_DESCRIPTION_BAD_CERTIFICATE_STATUS_RESPONSE", 113),
    ("ALERT_DESCRIPTION_BAD_CERTIFICATE_HASH_VALUE", 114),
    ("ALERT_DESCRIPTION_UNKNOWN_PSK_IDENTITY", 115),
]

assert issubclass(ssl.AlertDescription, enum.IntEnum)
assert len(list(ssl.AlertDescription)) == 27
for name, expected in EXPECTED_ALERTS:
    enum_member = getattr(ssl.AlertDescription, name)
    mod_member = getattr(ssl, name)
    c_val = getattr(_ssl, name)
    assert enum_member == expected
    assert mod_member is enum_member
    assert isinstance(mod_member, ssl.AlertDescription)
    assert isinstance(mod_member, int)
    assert c_val == expected
    assert type(c_val) is int
print("alerts_ok")

# ---------------------------------------------------------------------------
# 2. SSLErrorNumber (IntEnum) and all 9 SSL_ERROR_* constants
# ---------------------------------------------------------------------------
EXPECTED_ERRS = [
    ("SSL_ERROR_SSL", 1),
    ("SSL_ERROR_WANT_READ", 2),
    ("SSL_ERROR_WANT_WRITE", 3),
    ("SSL_ERROR_WANT_X509_LOOKUP", 4),
    ("SSL_ERROR_SYSCALL", 5),
    ("SSL_ERROR_ZERO_RETURN", 6),
    ("SSL_ERROR_WANT_CONNECT", 7),
    ("SSL_ERROR_EOF", 8),
    ("SSL_ERROR_INVALID_ERROR_CODE", 10),
]

assert issubclass(ssl.SSLErrorNumber, enum.IntEnum)
assert len(list(ssl.SSLErrorNumber)) == 9
for name, expected in EXPECTED_ERRS:
    enum_member = getattr(ssl.SSLErrorNumber, name)
    mod_member = getattr(ssl, name)
    c_val = getattr(_ssl, name)
    assert enum_member == expected
    assert mod_member is enum_member
    assert isinstance(mod_member, ssl.SSLErrorNumber)
    assert c_val == expected
    assert type(c_val) is int
print("ssl_error_number_ok")

# ---------------------------------------------------------------------------
# 3. CertificateError, CHANNEL_BINDING_TYPES, OP_ENABLE_KTLS, SSLSession
# ---------------------------------------------------------------------------
assert ssl.CertificateError is ssl.SSLCertVerificationError
assert not hasattr(_ssl, "CertificateError")

assert isinstance(ssl.CHANNEL_BINDING_TYPES, list)
assert ssl.CHANNEL_BINDING_TYPES == ["tls-unique"]
assert not hasattr(_ssl, "CHANNEL_BINDING_TYPES")

assert ssl.OP_ENABLE_KTLS == 0x8
assert ssl.Options.OP_ENABLE_KTLS == 0x8
assert ssl.OP_ENABLE_KTLS is ssl.Options.OP_ENABLE_KTLS
assert _ssl.OP_ENABLE_KTLS == 0x8
assert (ssl.Options.OP_ENABLE_KTLS | ssl.Options.OP_NO_TICKET) == (0x8 | 0x4000)

assert ssl.SSLSession is _ssl.SSLSession
assert ssl.SSLSession.__module__ == "_ssl"
for attr in ("id", "time", "timeout", "ticket_lifetime_hint", "has_ticket"):
    assert hasattr(ssl.SSLSession, attr), f"missing SSLSession.{attr}"
try:
    ssl.SSLSession()
    assert False, "expected TypeError creating SSLSession"
except TypeError:
    pass
try:
    class _SubSession(ssl.SSLSession):
        pass
    assert False, "expected TypeError subclassing SSLSession"
except TypeError:
    pass
print("misc_constants_and_session_ok")

# ---------------------------------------------------------------------------
# 4. RAND_bytes, RAND_status, RAND_add
# ---------------------------------------------------------------------------
assert ssl.RAND_bytes is _ssl.RAND_bytes
assert ssl.RAND_status is _ssl.RAND_status
assert ssl.RAND_add is _ssl.RAND_add

assert ssl.RAND_status() is True
assert type(ssl.RAND_status()) is bool

b0 = ssl.RAND_bytes(0)
assert b0 == b"" and type(b0) is bytes
b8 = ssl.RAND_bytes(8)
assert type(b8) is bytes and len(b8) == 8
assert len(ssl.RAND_bytes(True)) == 1
assert ssl.RAND_bytes(32) != ssl.RAND_bytes(32)

try:
    ssl.RAND_bytes(-1)
    assert False, "expected ValueError for negative RAND_bytes"
except ValueError:
    pass

for bad in ("8", 1.5, None):
    try:
        ssl.RAND_bytes(bad)
        assert False, f"expected TypeError for RAND_bytes({bad!r})"
    except TypeError:
        pass

try:
    ssl.RAND_bytes(n=4)
    assert False, "expected TypeError for keyword arg to RAND_bytes"
except TypeError:
    pass

assert ssl.RAND_add(b"entropy", 1.5) is None
assert ssl.RAND_add("entropy-str", 2) is None
assert ssl.RAND_add(bytearray(b"buf"), 0.0) is None
assert ssl.RAND_add(b"neg", -1.0) is None
assert ssl.RAND_add(b"bool-entropy", True) is None

for bad_s, bad_e in [(123, 1.0), (None, 1.0), (b"x", "1.0"), (b"x", 1j), (b"x", None)]:
    try:
        ssl.RAND_add(bad_s, bad_e)
        assert False, f"expected TypeError for RAND_add({bad_s!r}, {bad_e!r})"
    except TypeError:
        pass

try:
    ssl.RAND_add(string=b"x", entropy=1.0)
    assert False, "expected TypeError for keyword args to RAND_add"
except TypeError:
    pass
print("rand_ok")

# ---------------------------------------------------------------------------
# 5. cert_time_to_seconds
# ---------------------------------------------------------------------------
VALID_TIMES = [
    ("May  9 00:00:00 2007 GMT", 1178668800),
    ("Jan  1 00:00:00 1970 GMT", 0),
    ("Dec 31 23:59:59 1969 GMT", -1),
    ("Feb 29 12:34:56 2024 GMT", 1709210096),
    ("Dec 31 23:59:59 2099 GMT", 4102444799),
    ("May 09 00:00:00 2007 GMT", 1178668800),
    ("May 9 00:00:00 2007 GMT", 1178668800),
    ("may  9 00:00:00 2007 GMT", 1178668800),
    ("MAY  9 00:00:00 2007 gmt", 1178668800),
    ("May  9 1:2:3 2007 GMT", 1178672523),
    ("Feb 29 00:00:00 2023 GMT", 1677628800),
    ("May  9 00:00:60 2007 GMT", 1178668860),
]
for ts, expected in VALID_TIMES:
    got = ssl.cert_time_to_seconds(ts)
    assert got == expected and type(got) is int, (ts, got, expected)

INVALID_TIMES = [
    "",
    "invalid",
    "Xxx  9 00:00:00 2007 GMT",
    "May  9 00:00:00 2007 UTC",
    "May  9 00:00:00 2007",
    "May  9 00:00:00 2007 GMT ",
    "May 32 00:00:00 2007 GMT",
    "May  0 00:00:00 2007 GMT",
    "May  9 24:00:00 2007 GMT",
    "May  9 00:60:00 2007 GMT",
    "May  9 00:00:62 2007 GMT",
]
for bad in INVALID_TIMES:
    try:
        ssl.cert_time_to_seconds(bad)
        assert False, f"expected ValueError for {bad!r}"
    except ValueError:
        pass

for bad in (123, None):
    try:
        ssl.cert_time_to_seconds(bad)
        assert False, f"expected TypeError for {bad!r}"
    except TypeError:
        pass
print("cert_time_ok")

# ---------------------------------------------------------------------------
# 6. Purpose & _ASN1Object attributes
# ---------------------------------------------------------------------------
sa = ssl.Purpose.SERVER_AUTH
ca = ssl.Purpose.CLIENT_AUTH

for attr in ("oid", "nid", "shortname", "longname"):
    assert hasattr(ssl.Purpose, attr), f"missing Purpose.{attr}"
    assert hasattr(sa, attr), f"missing Purpose.SERVER_AUTH.{attr}"
    assert hasattr(ca, attr), f"missing Purpose.CLIENT_AUTH.{attr}"

assert ssl.Purpose._fields == ("nid", "shortname", "longname", "oid")
assert isinstance(sa, ssl.Purpose)
assert isinstance(sa, ssl._ASN1Object)
assert isinstance(sa, tuple)
assert isinstance(sa, enum.Enum)
assert not isinstance(sa, int)

assert sa.nid == 129
assert sa.shortname == "serverAuth"
assert sa.longname == "TLS Web Server Authentication"
assert sa.oid == "1.3.6.1.5.5.7.3.1"
assert sa == (129, "serverAuth", "TLS Web Server Authentication", "1.3.6.1.5.5.7.3.1")
assert sa.name == "SERVER_AUTH"

assert ca.nid == 130
assert ca.shortname == "clientAuth"
assert ca.longname == "TLS Web Client Authentication"
assert ca.oid == "1.3.6.1.5.5.7.3.2"
assert ca == (130, "clientAuth", "TLS Web Client Authentication", "1.3.6.1.5.5.7.3.2")
assert ca.name == "CLIENT_AUTH"

assert ssl._ASN1Object("1.3.6.1.5.5.7.3.1") == sa
assert ssl._ASN1Object.fromnid(129) == sa
assert ssl._ASN1Object.fromname("clientAuth") == ca
assert ssl.Purpose(sa.value) is sa

ctx_srv = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
assert ctx_srv.protocol == ssl.PROTOCOL_TLS_SERVER
ctx_cli = ssl.create_default_context(ssl.Purpose.SERVER_AUTH)
assert ctx_cli.protocol == ssl.PROTOCOL_TLS_CLIENT
try:
    ssl.create_default_context(129)
    assert False, "expected TypeError for non-Purpose int"
except TypeError:
    pass
print("purpose_ok")

# ---------------------------------------------------------------------------
# 7. DefaultVerifyPaths class-level and instance fields
# ---------------------------------------------------------------------------
DVP_FIELDS = (
    "cafile",
    "capath",
    "openssl_cafile_env",
    "openssl_cafile",
    "openssl_capath_env",
    "openssl_capath",
)
assert ssl.DefaultVerifyPaths._fields == DVP_FIELDS
for f in DVP_FIELDS:
    assert hasattr(ssl.DefaultVerifyPaths, f), f"missing DefaultVerifyPaths.{f}"

custom_dvp = ssl.DefaultVerifyPaths("a", "b", "c", "d", "e", "f")
assert isinstance(custom_dvp, ssl.DefaultVerifyPaths)
assert isinstance(custom_dvp, tuple)
assert custom_dvp.cafile == "a"
assert custom_dvp.capath == "b"
assert custom_dvp.openssl_cafile_env == "c"
assert custom_dvp.openssl_cafile == "d"
assert custom_dvp.openssl_capath_env == "e"
assert custom_dvp.openssl_capath == "f"
assert custom_dvp._asdict()["openssl_cafile_env"] == "c"
assert custom_dvp._replace(cafile="z").cafile == "z"

dvp = ssl.get_default_verify_paths()
assert isinstance(dvp, ssl.DefaultVerifyPaths)
assert isinstance(dvp, tuple) and len(dvp) == 6
assert dvp.openssl_cafile_env == "SSL_CERT_FILE"
assert dvp.openssl_capath_env == "SSL_CERT_DIR"
assert isinstance(dvp.openssl_cafile, str)
assert isinstance(dvp.openssl_capath, str)
assert dvp.cafile is None or isinstance(dvp.cafile, str)
assert dvp.capath is None or isinstance(dvp.capath, str)

raw_dvp = _ssl.get_default_verify_paths()
assert isinstance(raw_dvp, tuple) and len(raw_dvp) == 4
assert raw_dvp[0] == "SSL_CERT_FILE"
assert raw_dvp[2] == "SSL_CERT_DIR"
print("default_verify_paths_ok")

# ---------------------------------------------------------------------------
# 8. Windows-only enum_certificates & enum_crls
# ---------------------------------------------------------------------------
if sys.platform == "win32":
    assert ssl.enum_certificates is _ssl.enum_certificates
    assert ssl.enum_crls is _ssl.enum_crls

    certs = ssl.enum_certificates("CA")
    assert isinstance(certs, list)
    for item in certs:
        assert isinstance(item, tuple) and len(item) == 3
        cert_bytes, enc_type, trust = item
        assert isinstance(cert_bytes, bytes) and len(cert_bytes) > 0
        assert enc_type in ("x509_asn", "pkcs_7_asn") or isinstance(enc_type, int)
        assert trust is True or (
            isinstance(trust, frozenset) and all(isinstance(o, str) for o in trust)
        )

    certs_kw = ssl.enum_certificates(store_name="CA")
    assert len(certs_kw) == len(certs)

    crls = ssl.enum_crls("CA")
    assert isinstance(crls, list)
    for item in crls:
        assert isinstance(item, tuple) and len(item) == 2
        crl_bytes, enc_type = item
        assert isinstance(crl_bytes, bytes) and len(crl_bytes) > 0
        assert enc_type in ("x509_asn", "pkcs_7_asn") or isinstance(enc_type, int)

    assert ssl.enum_certificates("NONEXISTENT_STORE_PYRUST_3905") == []
    assert ssl.enum_crls("NONEXISTENT_STORE_PYRUST_3905") == []

    for bad in (123, b"CA", None):
        try:
            ssl.enum_certificates(bad)
            assert False, f"expected TypeError for enum_certificates({bad!r})"
        except TypeError:
            pass
        try:
            ssl.enum_crls(bad)
            assert False, f"expected TypeError for enum_crls({bad!r})"
        except TypeError:
            pass
    try:
        ssl.enum_certificates("CA\x00")
        assert False, "expected ValueError for embedded NUL"
    except ValueError:
        pass
else:
    assert not hasattr(ssl, "enum_certificates")
    assert not hasattr(_ssl, "enum_certificates")
    assert not hasattr(ssl, "enum_crls")
    assert not hasattr(_ssl, "enum_crls")
print("win_cert_store_ok")

# ---------------------------------------------------------------------------
# 9. get_server_certificate offline loopback test
# ---------------------------------------------------------------------------
_TLS_SERVER_CODE = r"""
import socket
import ssl
import sys

cert_file = sys.argv[1]
key_file = sys.argv[2]
n_conns = int(sys.argv[3])

ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(cert_file, key_file)

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", 0))
srv.listen(5)
port = srv.getsockname()[1]
sys.stdout.write(f"READY {port}\n")
sys.stdout.flush()

for _ in range(n_conns):
    conn, _ = srv.accept()
    try:
        with ctx.wrap_socket(conn, server_side=True) as sconn:
            try:
                sconn.recv(16)
            except OSError:
                pass
    except OSError:
        pass
    finally:
        conn.close()
srv.close()
"""

with tempfile.TemporaryDirectory() as tmpdir:
    ca_file = os.path.join(tmpdir, "ca.pem")
    cert_file = os.path.join(tmpdir, "srv.pem")
    key_file = os.path.join(tmpdir, "srv.key")
    with open(ca_file, "w", encoding="ascii") as f:
        f.write(TEST_CA_CERT_PEM)
    with open(cert_file, "w", encoding="ascii") as f:
        f.write(TEST_SERVER_CERT_PEM)
    with open(key_file, "w", encoding="ascii") as f:
        f.write(TEST_SERVER_KEY_PEM)

    proc = subprocess.Popen(
        [sys.executable, "-c", _TLS_SERVER_CODE, cert_file, key_file, "3"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        ready = proc.stdout.readline().decode("ascii").strip()
        assert ready.startswith("READY "), f"unexpected server output: {ready!r}"
        port = int(ready.split()[1])

        # 9a. Unverified fetch (default ca_certs=None)
        pem1 = ssl.get_server_certificate(("127.0.0.1", port), timeout=5)
        assert pem1 == TEST_SERVER_CERT_PEM

        # 9b. Verified fetch against our test CA
        pem2 = ssl.get_server_certificate(
            ("127.0.0.1", port),
            ssl_version=ssl.PROTOCOL_TLS_CLIENT,
            ca_certs=ca_file,
            timeout=5,
        )
        assert pem2 == TEST_SERVER_CERT_PEM

        # 9c. Default timeout (_GLOBAL_DEFAULT_TIMEOUT)
        pem3 = ssl.get_server_certificate(("127.0.0.1", port))
        assert pem3 == TEST_SERVER_CERT_PEM
    finally:
        try:
            proc.wait(timeout=10)
        except Exception:
            proc.kill()
            proc.wait(timeout=5)
        if proc.stdout:
            proc.stdout.close()
        if proc.stderr:
            proc.stderr.close()

    assert proc.returncode == 0
print("get_server_certificate_ok")
print("ssl_3905_all_ok")
