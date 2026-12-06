"""CPython 3.12.3 differential parity tests for SSLContext, SSLSocket, and
SSLObject methods and properties on PyRust's rustls backend (issue #3910 / U30).
"""

import json
import os
import pathlib
import socket
import ssl
import subprocess
import sys
import tempfile
import warnings

# ---------------------------------------------------------------------------
# Hardcoded offline RFC 5280 ECDSA P-256 test CA + leaf cert/key (valid 2098)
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

# Public RFC 3526 MODP Group 14 (2048-bit) DH parameters
RFC3526_DH_PARAMS_PEM = """-----BEGIN DH PARAMETERS-----
MIIBCAKCAQEA///////////JD9qiIWjCNMTGYouA3BzRKQJOCIpnzHQCC76mOxObIlFKCHmONATd
75UZs806QxswKwpt8l8UN0/hNW1tUcJF5IW1dmJefsb0TELppjftawv/XLb0Brft7jhr+1qJn6Wu
nyQRfEsf5kkoZlHs5Fs9wgB8uKFjvwWY2kg2HFXTmmkWP6j9JM9fg2VdI9yjrZYcYvNWIIVSu57V
KQdwlpZtZww1Tkq8mATxdGwIyhghfDKQXkYuNs474553LBgOhgObJ4Oi7Aeij7XFXfBvTFLJ3ivL
9pVYFxg5lUl86pVq5RXSJhiY+gUQFXKOWoqsqmj//////////wIBAg==
-----END DH PARAMETERS-----
"""


def _pump_bio(src_out, dst_in):
    data = src_out.read()
    if data:
        dst_in.write(data)
        return True
    return False


def _run_bio_handshake(client_obj, c_in, c_out, server_obj, s_in, s_out):
    c_done = False
    s_done = False
    for _ in range(32):
        if not c_done:
            try:
                client_obj.do_handshake()
                c_done = True
            except ssl.SSLWantReadError:
                pass
        _pump_bio(c_out, s_in)
        if not s_done:
            try:
                server_obj.do_handshake()
                s_done = True
            except ssl.SSLWantReadError:
                pass
        _pump_bio(s_out, c_in)
        if c_done and s_done:
            return
    raise AssertionError("TLS BIO handshake did not converge")


# ---------------------------------------------------------------------------
# 1. Issue #3910 reproducer & SSLContext defaults
# ---------------------------------------------------------------------------
ctx = ssl.create_default_context()
ciphers = ctx.get_ciphers()
assert isinstance(ciphers, list) and len(ciphers) > 0
assert isinstance(ctx.security_level, int) and ctx.security_level == 2
stats = ctx.session_stats()
assert isinstance(stats, dict)
assert list(stats.keys()) == [
    "number",
    "connect",
    "connect_good",
    "connect_renegotiate",
    "accept",
    "accept_good",
    "accept_renegotiate",
    "hits",
    "misses",
    "timeouts",
    "cache_full",
]
assert all(v == 0 and type(v) is int for v in stats.values())
assert ctx.hostname_checks_common_name is True
assert ctx.num_tickets == 2
assert ctx.keylog_filename is None
assert ctx.sni_callback is None

# security_level is read-only
try:
    ctx.security_level = 1
    assert False, "expected AttributeError setting security_level"
except AttributeError:
    pass

print("reproducer_and_defaults_ok")

# ---------------------------------------------------------------------------
# 2. get_ciphers(), set_ciphers(), and @SECLEVEL interaction
# ---------------------------------------------------------------------------
EXPECTED_CIPHER_KEYS = {
    "id",
    "name",
    "protocol",
    "description",
    "strength_bits",
    "alg_bits",
    "aead",
    "symmetric",
    "digest",
    "kea",
    "auth",
}
for c in ciphers:
    assert set(c.keys()) == EXPECTED_CIPHER_KEYS
    assert isinstance(c["id"], int) and c["id"] > 0
    assert isinstance(c["name"], str) and len(c["name"]) > 0
    assert c["protocol"] in ("TLSv1.3", "TLSv1.2")
    assert isinstance(c["description"], str) and c["name"] in c["description"]
    assert isinstance(c["strength_bits"], int) and c["strength_bits"] >= 128
    assert isinstance(c["alg_bits"], int) and c["alg_bits"] >= 128
    assert isinstance(c["aead"], bool)
    assert isinstance(c["symmetric"], str)
    assert c["digest"] is None or isinstance(c["digest"], str)
    assert isinstance(c["kea"], str)
    assert isinstance(c["auth"], str)

# TLS 1.3 ciphers appear first in OpenSSL default order
tls13_names = [c["name"] for c in ciphers if c["protocol"] == "TLSv1.3"]
assert tls13_names == [
    "TLS_AES_256_GCM_SHA384",
    "TLS_CHACHA20_POLY1305_SHA256",
    "TLS_AES_128_GCM_SHA256",
]

c_cip = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
c_cip.set_ciphers("ECDHE-ECDSA-AES128-GCM-SHA256")
tls12_only = [c["name"] for c in c_cip.get_ciphers() if c["protocol"] == "TLSv1.2"]
assert tls12_only == ["ECDHE-ECDSA-AES128-GCM-SHA256"]

c_cip.set_ciphers("@SECLEVEL=1:ALL")
assert c_cip.security_level == 1
c_cip.set_ciphers("@SECLEVEL=3:ALL")
assert c_cip.security_level == 3

for bad_spec in ("", "NO_SUCH_CIPHER_XYZ", "@SECLEVEL=99:ALL", "@SECLEVEL=abc:ALL"):
    try:
        c_cip.set_ciphers(bad_spec)
        assert False, f"expected SSLError for set_ciphers({bad_spec!r})"
    except ssl.SSLError:
        pass
assert c_cip.security_level == 3

print("ciphers_and_seclevel_ok")

# ---------------------------------------------------------------------------
# 3. num_tickets & hostname_checks_common_name
# ---------------------------------------------------------------------------
cli_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
srv_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)

for val in (0, 1, 2, 4):
    srv_ctx.num_tickets = val
    assert srv_ctx.num_tickets == val

for c_target in (cli_ctx, srv_ctx):
    try:
        c_target.num_tickets = -1
        assert False, "expected ValueError for negative num_tickets"
    except ValueError:
        pass
    for bad in ("2", 1.5, None):
        try:
            c_target.num_tickets = bad
            assert False, f"expected TypeError for num_tickets={bad!r}"
        except TypeError:
            pass
    try:
        c_target.num_tickets = 2**100
        assert False, "expected OverflowError for huge num_tickets"
    except OverflowError:
        pass

try:
    cli_ctx.num_tickets = 1
    assert False, "expected ValueError setting num_tickets on client context"
except ValueError:
    pass

# hostname_checks_common_name coerces via truthiness
cli_ctx.hostname_checks_common_name = False
assert cli_ctx.hostname_checks_common_name is False
cli_ctx.hostname_checks_common_name = 1
assert cli_ctx.hostname_checks_common_name is True
cli_ctx.hostname_checks_common_name = 0
assert cli_ctx.hostname_checks_common_name is False
cli_ctx.hostname_checks_common_name = "yes"
assert cli_ctx.hostname_checks_common_name is True

print("num_tickets_and_hccn_ok")

# ---------------------------------------------------------------------------
# 4. set_ecdh_curve(), load_dh_params(), set_npn_protocols()
# ---------------------------------------------------------------------------
for curve in ("prime256v1", "secp384r1", "X25519", "secp521r1", b"prime256v1"):
    assert srv_ctx.set_ecdh_curve(curve) is None

for bad_curve in ("not_a_curve_xyz", "prime256v1\x00"):
    try:
        srv_ctx.set_ecdh_curve(bad_curve)
        assert False, f"expected ValueError for set_ecdh_curve({bad_curve!r})"
    except ValueError:
        pass

try:
    srv_ctx.set_ecdh_curve(123)
    assert False, "expected TypeError for set_ecdh_curve(123)"
except TypeError:
    pass

with tempfile.TemporaryDirectory() as tmpdir:
    dh_ok = os.path.join(tmpdir, "dh_ok.pem")
    with open(dh_ok, "w", encoding="ascii") as f:
        f.write(RFC3526_DH_PARAMS_PEM)
    assert srv_ctx.load_dh_params(dh_ok) is None
    if sys.platform == "win32":
        try:
            srv_ctx.load_dh_params(pathlib.Path(dh_ok))
            assert False, "expected TypeError for Path in load_dh_params on Windows"
        except TypeError:
            pass
    else:
        assert srv_ctx.load_dh_params(pathlib.Path(dh_ok)) is None

    try:
        srv_ctx.load_dh_params(os.path.join(tmpdir, "missing.pem"))
        assert False, "expected FileNotFoundError"
    except FileNotFoundError as err:
        assert err.errno == 2

    dh_cases = [
        ("empty.pem", b"", "PEM", "NO_START_LINE"),
        ("no_start.pem", b"not pem\n", "PEM", "NO_START_LINE"),
        ("bad_end.pem", b"-----BEGIN DH PARAMETERS-----\nAAAA\n", "PEM", "BAD_END_LINE"),
        (
            "bad_b64.pem",
            b"-----BEGIN DH PARAMETERS-----\n!!!bad!!!\n-----END DH PARAMETERS-----\n",
            "PEM",
            "BAD_BASE64_DECODE",
        ),
        (
            "bad_asn1.pem",
            b"-----BEGIN DH PARAMETERS-----\nAQIDBA==\n-----END DH PARAMETERS-----\n",
            "PEM",
            None,
        ),
        (
            "empty_body.pem",
            b"-----BEGIN DH PARAMETERS-----\n-----END DH PARAMETERS-----\n",
            None,
            None,
        ),
    ]
    for fname, content, exp_lib, exp_reason in dh_cases:
        p = os.path.join(tmpdir, fname)
        with open(p, "wb") as f:
            f.write(content)
        try:
            srv_ctx.load_dh_params(p)
            assert False, f"expected SSLError for {fname}"
        except ssl.SSLError as err:
            assert err.library == exp_lib, (fname, err.library, exp_lib)
            assert err.reason == exp_reason, (fname, err.reason, exp_reason)

# set_npn_protocols
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    try:
        cli_ctx.set_npn_protocols(["http/1.1"])
        assert False, "expected AttributeError when HAS_NPN is False"
    except AttributeError:
        pass
    assert any(issubclass(w.category, DeprecationWarning) for w in caught)

with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    try:
        cli_ctx.set_npn_protocols(123)
        assert False, "expected TypeError for non-iterable npn_protocols"
    except TypeError:
        pass
    for bad_proto in ("", "a" * 256):
        try:
            cli_ctx.set_npn_protocols([bad_proto])
            assert False, "expected SSLError for invalid NPN length"
        except ssl.SSLError:
            pass
    try:
        cli_ctx.set_npn_protocols(["\u2603"])
        assert False, "expected UnicodeEncodeError for non-ASCII NPN protocol"
    except UnicodeEncodeError:
        pass

print("ecdh_dh_npn_ok")

# ---------------------------------------------------------------------------
# 5. sni_callback & set_servername_callback validation
# ---------------------------------------------------------------------------
for bad_val in (None, lambda s, n, c: None, 123):
    try:
        cli_ctx.sni_callback = bad_val
        assert False, "expected ValueError setting sni_callback on client context"
    except ValueError:
        pass

try:
    srv_ctx.sni_callback = 123
    assert False, "expected TypeError for non-callable sni_callback"
except TypeError:
    pass

try:
    srv_ctx.set_servername_callback(123)
    assert False, "expected TypeError for non-callable set_servername_callback"
except TypeError:
    pass


def _noop_sni(sock, name, ctx):
    return None


srv_ctx.sni_callback = _noop_sni
assert srv_ctx.sni_callback is _noop_sni
srv_ctx.sni_callback = None
assert srv_ctx.sni_callback is None

srv_ctx.set_servername_callback(_noop_sni)
assert callable(srv_ctx.sni_callback)
srv_ctx.set_servername_callback(None)
assert srv_ctx.sni_callback is None

print("sni_validation_ok")

# ---------------------------------------------------------------------------
# 6. Pre-handshake SSLSocket & SSLObject attributes and errors
# ---------------------------------------------------------------------------
unver_ctx = ssl._create_unverified_context()
raw_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
ss_pre = unver_ctx.wrap_socket(raw_sock, server_side=False)
try:
    assert ss_pre.session is None
    assert ss_pre.session_reused is None
    assert ss_pre.shared_ciphers() is None
    assert ss_pre.get_channel_binding() is None
    assert ss_pre.get_channel_binding("tls-unique") is None
    try:
        ss_pre.get_channel_binding("invalid-cb")
        assert False, "expected ValueError for invalid cb_type"
    except ValueError:
        pass
    try:
        ss_pre.verify_client_post_handshake()
        assert False, "expected ValueError on unconnected SSLSocket"
    except ValueError:
        pass
    for meth in ("recvmsg", "recvmsg_into", "sendmsg"):
        try:
            getattr(ss_pre, meth)(b"x")
            assert False, f"expected NotImplementedError for {meth}"
        except NotImplementedError as err:
            assert meth in str(err)
finally:
    ss_pre.close()

assert ss_pre.shared_ciphers() is None
assert ss_pre.get_channel_binding() is None
try:
    ss_pre.verify_client_post_handshake()
    assert False, "expected ValueError on closed SSLSocket"
except ValueError:
    pass

bio_i, bio_o = ssl.MemoryBIO(), ssl.MemoryBIO()
so_pre = unver_ctx.wrap_bio(bio_i, bio_o, server_side=False)
assert so_pre.session is None
assert so_pre.session_reused is False
assert so_pre.shared_ciphers() is None
assert so_pre.get_channel_binding() is None
try:
    so_pre.get_channel_binding("invalid-cb")
    assert False, "expected ValueError for invalid cb_type on SSLObject"
except ValueError:
    pass
try:
    so_pre.verify_client_post_handshake()
    assert False, "expected SSLError on pre-handshake SSLObject"
except ssl.SSLError as err:
    assert err.reason == "WRONG_SSL_VERSION"

for bad_sess in (None, 123, "not-a-session"):
    try:
        so_pre.session = bad_sess
        assert False, f"expected TypeError for session={bad_sess!r}"
    except TypeError:
        pass

print("pre_handshake_ok")

# ---------------------------------------------------------------------------
# 7. keylog_filename validation, SSLKEYLOGFILE, and BIO TLS 1.3/1.2 handshakes
# ---------------------------------------------------------------------------
with tempfile.TemporaryDirectory() as tmpdir:
    cert_file = os.path.join(tmpdir, "srv.pem")
    key_file = os.path.join(tmpdir, "srv.key")
    with open(cert_file, "w", encoding="ascii") as f:
        f.write(TEST_SERVER_CERT_PEM)
    with open(key_file, "w", encoding="ascii") as f:
        f.write(TEST_SERVER_KEY_PEM)

    # 7a. keylog_filename validation & SSLKEYLOGFILE env var
    kl_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    try:
        kl_ctx.keylog_filename = 123
        assert False, "expected TypeError for int keylog_filename"
    except TypeError:
        pass
    try:
        kl_ctx.keylog_filename = os.path.join(tmpdir, "no_such_dir", "k.log")
        assert False, "expected FileNotFoundError for missing parent dir"
    except FileNotFoundError as err:
        assert err.errno == 2
    if sys.platform == "win32":
        try:
            kl_ctx.keylog_filename = pathlib.Path(tmpdir) / "p.log"
            assert False, "expected TypeError for Path on Windows"
        except TypeError:
            pass

    kl_env_path = os.path.join(tmpdir, "env_keys.log")
    old_kl_env = os.environ.get("SSLKEYLOGFILE")
    os.environ["SSLKEYLOGFILE"] = kl_env_path
    try:
        env_ctx = ssl.create_default_context(cadata=TEST_CA_CERT_PEM)
        assert env_ctx.keylog_filename == kl_env_path
        env_ctx.keylog_filename = None
        assert env_ctx.keylog_filename is None
    finally:
        if old_kl_env is None:
            if "SSLKEYLOGFILE" in os.environ:
                del os.environ["SSLKEYLOGFILE"]
        else:
            os.environ["SSLKEYLOGFILE"] = old_kl_env
    with open(kl_env_path, "r", encoding="ascii") as f:
        assert f.readline().startswith("# TLS secrets log file")

    # 7b. TLS 1.3 and TLS 1.2 BIO handshakes:
    #     session, session_reused, session_stats, shared_ciphers,
    #     get_channel_binding, verify_client_post_handshake, keylog_filename
    for ver_label, ver in (("TLS1.3", ssl.TLSVersion.TLSv1_3), ("TLS1.2", ssl.TLSVersion.TLSv1_2)):
        kl_file = os.path.join(tmpdir, f"keys_{ver_label}.log")
        sc = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        sc.load_cert_chain(cert_file, key_file)
        sc.minimum_version = ver
        sc.maximum_version = ver

        cc = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        cc.load_verify_locations(cadata=TEST_CA_CERT_PEM)
        cc.minimum_version = ver
        cc.maximum_version = ver
        cc.keylog_filename = kl_file
        assert cc.keylog_filename == kl_file

        ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
        c_obj = cc.wrap_bio(ci, co, server_hostname="localhost")
        s_obj = sc.wrap_bio(si, so, server_side=True)
        assert s_obj.shared_ciphers() is None
        _run_bio_handshake(c_obj, ci, co, s_obj, si, so)

        # In TLS 1.3, server sends NewSessionTicket post-handshake; drain it.
        _pump_bio(so, ci)
        try:
            c_obj.read(1)
        except ssl.SSLWantReadError:
            pass

        # shared_ciphers()
        assert c_obj.shared_ciphers() is None
        sc_list = s_obj.shared_ciphers()
        assert isinstance(sc_list, list) and len(sc_list) > 0
        assert all(
            isinstance(t, tuple) and len(t) == 3 and isinstance(t[0], str)
            and isinstance(t[1], str) and isinstance(t[2], int)
            for t in sc_list
        )
        assert s_obj.cipher() in sc_list

        # get_channel_binding('tls-unique')
        cb_cli = c_obj.get_channel_binding("tls-unique")
        cb_srv = s_obj.get_channel_binding("tls-unique")
        assert isinstance(cb_cli, bytes) and isinstance(cb_srv, bytes)
        assert cb_cli == cb_srv
        if ver == ssl.TLSVersion.TLSv1_2:
            assert len(cb_cli) == 12
        else:
            assert len(cb_cli) in (32, 48)

        # verify_client_post_handshake()
        for side, obj in (("client", c_obj), ("server", s_obj)):
            try:
                obj.verify_client_post_handshake()
                assert False, f"expected SSLError for {ver_label} {side}"
            except ssl.SSLError as err:
                if ver == ssl.TLSVersion.TLSv1_2:
                    assert err.reason == "WRONG_SSL_VERSION"
                elif side == "client":
                    assert err.reason == "NOT_SERVER"
                else:
                    assert err.reason == "EXTENSION_NOT_RECEIVED"

        # session & SSLSession properties
        sess = c_obj.session
        assert isinstance(sess, ssl.SSLSession)
        assert isinstance(sess.id, bytes) and len(sess.id) > 0
        assert isinstance(sess.time, int) and sess.time > 0
        assert sess.timeout == 7200
        assert sess.has_ticket is True
        assert sess.ticket_lifetime_hint > 0
        assert c_obj.session_reused is False
        assert s_obj.session_reused is False
        assert isinstance(s_obj.session, ssl.SSLSession)
        assert sess == sess
        assert (sess == 123) is False
        assert (sess != 123) is True
        try:
            hash(sess)
            assert False, "expected TypeError hashing SSLSession"
        except TypeError:
            pass

        # session_stats after first handshake
        c_stats = cc.session_stats()
        s_stats = sc.session_stats()
        assert c_stats["connect"] == 1 and c_stats["connect_good"] == 1 and c_stats["hits"] == 0
        assert s_stats["accept"] == 1 and s_stats["accept_good"] == 1 and s_stats["hits"] == 0

        # Session resumption via wrap_bio(..., session=sess)
        ci2, co2, si2, so2 = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
        c_obj2 = cc.wrap_bio(ci2, co2, server_hostname="localhost", session=sess)
        assert c_obj2.session == sess
        s_obj2 = sc.wrap_bio(si2, so2, server_side=True)
        _run_bio_handshake(c_obj2, ci2, co2, s_obj2, si2, so2)
        assert c_obj2.session_reused is True
        assert s_obj2.session_reused is True

        # Drain any new TLS 1.3 ticket and also test resumption via obj.session setter
        _pump_bio(so2, ci2)
        try:
            c_obj2.read(1)
        except ssl.SSLWantReadError:
            pass
        sess2 = c_obj2.session
        ci2b, co2b, si2b, so2b = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
        c_obj2b = cc.wrap_bio(ci2b, co2b, server_hostname="localhost")
        c_obj2b.session = sess2
        assert c_obj2b.session == sess2
        s_obj2b = sc.wrap_bio(si2b, so2b, server_side=True)
        _run_bio_handshake(c_obj2b, ci2b, co2b, s_obj2b, si2b, so2b)
        assert c_obj2b.session_reused is True
        assert s_obj2b.session_reused is True

        c_stats2 = cc.session_stats()
        s_stats2 = sc.session_stats()
        assert c_stats2["connect"] == 3 and c_stats2["connect_good"] == 3 and c_stats2["hits"] == 2
        assert s_stats2["accept"] == 3 and s_stats2["accept_good"] == 3 and s_stats2["hits"] == 2

        # Session setter error cases
        other_cc = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ci3, co3 = ssl.MemoryBIO(), ssl.MemoryBIO()
        c_other = other_cc.wrap_bio(ci3, co3, server_hostname="localhost")
        try:
            c_other.session = sess
            assert False, "expected ValueError for wrong SSLContext"
        except ValueError:
            pass
        try:
            c_obj.session = sess
            assert False, "expected ValueError setting session after handshake"
        except ValueError:
            pass
        si3, so3 = ssl.MemoryBIO(), ssl.MemoryBIO()
        s_pre = sc.wrap_bio(si3, so3, server_side=True)
        try:
            s_pre.session = s_obj.session
            assert False, "expected ValueError setting session on server-side"
        except ValueError:
            pass
        try:
            sc.wrap_bio(si3, so3, server_side=True, session=s_obj.session)
            assert False, "expected ValueError for server_side with session="
        except ValueError:
            pass

        # Verify keylog file contains actual secret lines and release handle
        cc.keylog_filename = None
        with open(kl_file, "r", encoding="ascii") as f:
            kl_lines = [ln.strip() for ln in f if ln.strip()]
        assert kl_lines[0].startswith("# TLS secrets log file")
        assert len(kl_lines) >= 2
        if ver == ssl.TLSVersion.TLSv1_2:
            assert any(ln.startswith("CLIENT_RANDOM ") for ln in kl_lines)
        else:
            assert any("TRAFFIC_SECRET" in ln for ln in kl_lines)

    # 7c. num_tickets = 0 disables TLS 1.3 ticket issuance
    sc0 = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    sc0.load_cert_chain(cert_file, key_file)
    sc0.minimum_version = ssl.TLSVersion.TLSv1_3
    sc0.maximum_version = ssl.TLSVersion.TLSv1_3
    sc0.num_tickets = 0
    cc0 = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    cc0.load_verify_locations(cadata=TEST_CA_CERT_PEM)
    cc0.minimum_version = ssl.TLSVersion.TLSv1_3
    cc0.maximum_version = ssl.TLSVersion.TLSv1_3
    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    c0 = cc0.wrap_bio(ci, co, server_hostname="localhost")
    s0 = sc0.wrap_bio(si, so, server_side=True)
    _run_bio_handshake(c0, ci, co, s0, si, so)
    _pump_bio(so, ci)
    try:
        c0.read(1)
    except ssl.SSLWantReadError:
        pass
    assert isinstance(c0.session, ssl.SSLSession)
    assert c0.session.has_ticket is False
    assert c0.session.id == b""

    print("bio_sessions_and_keylog_ok")

    # -----------------------------------------------------------------------
    # 8. sni_callback & set_servername_callback on BIO handshakes
    # -----------------------------------------------------------------------
    # 8a. Normal SNI & no-SNI calls
    sni_events = []
    sc_sni = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    sc_sni.load_cert_chain(cert_file, key_file)

    def _rec_sni(sock, name, ctx_arg):
        sni_events.append((isinstance(sock, ssl.SSLObject), name, ctx_arg is sc_sni))
        return None

    sc_sni.sni_callback = _rec_sni
    cc_sni = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    cc_sni.load_verify_locations(cadata=TEST_CA_CERT_PEM)

    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    _run_bio_handshake(
        cc_sni.wrap_bio(ci, co, server_hostname="localhost"),
        ci, co,
        sc_sni.wrap_bio(si, so, server_side=True),
        si, so,
    )
    assert sni_events == [(True, "localhost", True)]

    sni_events.clear()
    cc_nosni = ssl._create_unverified_context()
    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    _run_bio_handshake(
        cc_nosni.wrap_bio(ci, co),
        ci, co,
        sc_sni.wrap_bio(si, so, server_side=True),
        si, so,
    )
    assert sni_events == [(True, None, True)]

    # 8b. set_servername_callback
    sni_events.clear()
    sc_sni.set_servername_callback(_rec_sni)
    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    _run_bio_handshake(
        cc_sni.wrap_bio(ci, co, server_hostname="localhost"),
        ci, co,
        sc_sni.wrap_bio(si, so, server_side=True),
        si, so,
    )
    assert sni_events == [(True, "localhost", True)]

    # 8c. Alert return from sni_callback
    sc_sni.sni_callback = lambda s, n, c: ssl.ALERT_DESCRIPTION_UNRECOGNIZED_NAME
    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    c_rej = cc_sni.wrap_bio(ci, co, server_hostname="localhost")
    s_rej = sc_sni.wrap_bio(si, so, server_side=True)
    try:
        c_rej.do_handshake()
    except ssl.SSLWantReadError:
        pass
    _pump_bio(co, si)
    try:
        s_rej.do_handshake()
        assert False, "expected server CALLBACK_FAILED"
    except ssl.SSLError as err:
        assert err.reason == "CALLBACK_FAILED"
    _pump_bio(so, ci)
    try:
        c_rej.do_handshake()
        assert False, "expected client TLSV1_UNRECOGNIZED_NAME"
    except ssl.SSLError as err:
        assert err.reason == "TLSV1_UNRECOGNIZED_NAME"

    # 8d. Context switch inside sni_callback (empty initial context -> cert-loaded context)
    sc_empty = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    sc_loaded = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    sc_loaded.load_cert_chain(cert_file, key_file)
    sc_loaded.set_alpn_protocols(["h2"])

    def _switch_ctx(sock, name, ctx_arg):
        assert name == "localhost"
        assert ctx_arg is sc_empty
        sock.context = sc_loaded

    sc_empty.sni_callback = _switch_ctx
    cc_alpn = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    cc_alpn.load_verify_locations(cadata=TEST_CA_CERT_PEM)
    cc_alpn.set_alpn_protocols(["h2", "http/1.1"])

    ci, co, si, so = ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO(), ssl.MemoryBIO()
    c_sw = cc_alpn.wrap_bio(ci, co, server_hostname="localhost")
    s_sw = sc_empty.wrap_bio(si, so, server_side=True)
    _run_bio_handshake(c_sw, ci, co, s_sw, si, so)
    assert s_sw.context is sc_loaded
    assert c_sw.selected_alpn_protocol() == "h2"
    assert s_sw.selected_alpn_protocol() == "h2"

    print("bio_sni_callback_ok")

    # -----------------------------------------------------------------------
    # 9. Local loopback TCP SSLSocket handshake (sni_callback, keylog_filename,
    #    shared_ciphers, get_channel_binding, session, session_reused,
    #    session_stats, recvmsg/sendmsg)
    # -----------------------------------------------------------------------
    _LOOPBACK_SERVER_CODE = r'''
import json
import socket
import ssl
import sys

cert_file, key_file, srv_keylog = sys.argv[1], sys.argv[2], sys.argv[3]

srv_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
srv_ctx.load_cert_chain(cert_file, key_file)
srv_ctx.keylog_filename = srv_keylog
srv_ctx.set_ecdh_curve("prime256v1")

sni_seen = []

def on_sni(sock, name, ctx):
    sni_seen.append([isinstance(sock, ssl.SSLSocket), name, ctx is srv_ctx])
    return None

srv_ctx.sni_callback = on_sni

listen_raw = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listen_raw.bind(("127.0.0.1", 0))
port = listen_raw.getsockname()[1]
listen_raw.listen(4)
listen_ssl = srv_ctx.wrap_socket(listen_raw, server_side=True)

sys.stdout.write(f"READY {port}\n")
sys.stdout.flush()

results = []
try:
    for _ in range(3):
        conn, _ = listen_ssl.accept()
        with conn:
            msg = conn.recv(64)
            assert msg == b"ping"
            cb = conn.get_channel_binding("tls-unique")
            sc = conn.shared_ciphers()
            assert isinstance(sc, list) and len(sc) > 0
            assert conn.cipher() in sc
            assert isinstance(conn.session, ssl.SSLSession)
            try:
                conn.recvmsg(16)
                assert False
            except NotImplementedError:
                pass
            try:
                conn.sendmsg([b"x"])
                assert False
            except NotImplementedError:
                pass
            payload = json.dumps({
                "cb_hex": cb.hex(),
                "reused": conn.session_reused,
                "shared_count": len(sc),
            }).encode("ascii")
            conn.sendall(payload)
            results.append(conn.session_reused)
finally:
    listen_ssl.close()
    srv_ctx.keylog_filename = None

stats = srv_ctx.session_stats()
summary = {
    "sni_seen": sni_seen,
    "reused": results,
    "accept": stats["accept"],
    "accept_good": stats["accept_good"],
    "hits": stats["hits"],
}
sys.stdout.write("DONE " + json.dumps(summary) + "\n")
sys.stdout.flush()
'''

    srv_keylog = os.path.join(tmpdir, "srv_loopback.log")
    cli_keylog = os.path.join(tmpdir, "cli_loopback.log")
    proc = subprocess.Popen(
        [sys.executable, "-c", _LOOPBACK_SERVER_CODE, cert_file, key_file, srv_keylog],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        ready_line = proc.stdout.readline().decode("ascii").strip()
        assert ready_line.startswith("READY "), f"unexpected ready line: {ready_line!r}"
        port = int(ready_line.split()[1])

        cli_loop_ctx = ssl.create_default_context(cadata=TEST_CA_CERT_PEM)
        cli_loop_ctx.keylog_filename = cli_keylog
        cli_loop_ctx.set_ecdh_curve("prime256v1")

        # Connection 1: fresh handshake
        raw1 = socket.create_connection(("127.0.0.1", port), timeout=5)
        with cli_loop_ctx.wrap_socket(raw1, server_hostname="localhost") as s1:
            s1.sendall(b"ping")
            data1 = json.loads(s1.recv(4096).decode("ascii"))
            cb1 = s1.get_channel_binding("tls-unique")
            assert isinstance(cb1, bytes) and cb1.hex() == data1["cb_hex"]
            assert s1.shared_ciphers() is None
            assert s1.session_reused is False
            assert data1["reused"] is False
            assert data1["shared_count"] > 0
            sess1 = s1.session
            assert isinstance(sess1, ssl.SSLSession)
            assert sess1.has_ticket is True

        # Connection 2: resumed handshake via wrap_socket(..., session=sess1)
        raw2 = socket.create_connection(("127.0.0.1", port), timeout=5)
        with cli_loop_ctx.wrap_socket(raw2, server_hostname="localhost", session=sess1) as s2:
            s2.sendall(b"ping")
            data2 = json.loads(s2.recv(4096).decode("ascii"))
            cb2 = s2.get_channel_binding("tls-unique")
            assert isinstance(cb2, bytes) and cb2.hex() == data2["cb_hex"]
            assert cb2 != cb1
            assert s2.session_reused is True
            assert data2["reused"] is True
            sess2 = s2.session

        # Connection 3: resumed handshake via unconnected sock.session setter + connect()
        raw3 = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        raw3.settimeout(5)
        with cli_loop_ctx.wrap_socket(raw3, server_hostname="localhost") as s3:
            s3.session = sess2
            s3.connect(("127.0.0.1", port))
            s3.sendall(b"ping")
            data3 = json.loads(s3.recv(4096).decode("ascii"))
            assert s3.session_reused is True
            assert data3["reused"] is True

        c_loop_stats = cli_loop_ctx.session_stats()
        assert c_loop_stats["connect"] == 3
        assert c_loop_stats["connect_good"] == 3
        assert c_loop_stats["hits"] == 2
        cli_loop_ctx.keylog_filename = None

        done_line = proc.stdout.readline().decode("ascii").strip()
        assert done_line.startswith("DONE "), f"unexpected done line: {done_line!r}"
        srv_summary = json.loads(done_line[5:])
        assert srv_summary["sni_seen"] == [
            [True, "localhost", True],
            [True, "localhost", True],
            [True, "localhost", True],
        ]
        assert srv_summary["reused"] == [False, True, True]
        assert srv_summary["accept"] == 3
        assert srv_summary["accept_good"] == 3
        assert srv_summary["hits"] == 2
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
    for kl_p in (cli_keylog, srv_keylog):
        with open(kl_p, "r", encoding="ascii") as f:
            lines = [ln.strip() for ln in f if ln.strip()]
        assert lines[0].startswith("# TLS secrets log file")
        assert len(lines) >= 2

    print("loopback_sslsocket_ok")

print("ssl_context_socket_methods_3910_all_ok")
