"""CPython 3.12.3 differential parity fixture for sqlite3, socket, and ssl
constants, enums, and offline helpers (ChanyaVRC/pyrust#4278, T15).

100% offline: zero DNS queries, zero external network access, zero sleeps.
"""

import enum
import socket
import sqlite3
import ssl


def capture_err(fn):
    try:
        return ("OK", fn())
    except Exception as exc:
        return (type(exc).__name__, exc.args)


# ── 1. sqlite3 primary and extended result codes ─────────────────────────────
print("== 1. sqlite3 result codes ==")
SQLITE_RESULT_CODES = (
    "SQLITE_OK SQLITE_ERROR SQLITE_INTERNAL SQLITE_PERM SQLITE_ABORT "
    "SQLITE_BUSY SQLITE_LOCKED SQLITE_NOMEM SQLITE_READONLY SQLITE_INTERRUPT "
    "SQLITE_IOERR SQLITE_CORRUPT SQLITE_NOTFOUND SQLITE_FULL SQLITE_CANTOPEN "
    "SQLITE_PROTOCOL SQLITE_EMPTY SQLITE_SCHEMA SQLITE_TOOBIG SQLITE_CONSTRAINT "
    "SQLITE_MISMATCH SQLITE_MISUSE SQLITE_NOLFS SQLITE_AUTH SQLITE_FORMAT "
    "SQLITE_RANGE SQLITE_NOTADB SQLITE_NOTICE SQLITE_WARNING SQLITE_ROW "
    "SQLITE_DONE SQLITE_ABORT_ROLLBACK SQLITE_AUTH_USER SQLITE_BUSY_RECOVERY "
    "SQLITE_BUSY_SNAPSHOT SQLITE_BUSY_TIMEOUT SQLITE_CANTOPEN_CONVPATH "
    "SQLITE_CANTOPEN_DIRTYWAL SQLITE_CANTOPEN_FULLPATH SQLITE_CANTOPEN_ISDIR "
    "SQLITE_CANTOPEN_NOTEMPDIR SQLITE_CANTOPEN_SYMLINK SQLITE_CONSTRAINT_CHECK "
    "SQLITE_CONSTRAINT_COMMITHOOK SQLITE_CONSTRAINT_FOREIGNKEY "
    "SQLITE_CONSTRAINT_FUNCTION SQLITE_CONSTRAINT_NOTNULL "
    "SQLITE_CONSTRAINT_PINNED SQLITE_CONSTRAINT_PRIMARYKEY "
    "SQLITE_CONSTRAINT_ROWID SQLITE_CONSTRAINT_TRIGGER SQLITE_CONSTRAINT_UNIQUE "
    "SQLITE_CONSTRAINT_VTAB SQLITE_CORRUPT_INDEX SQLITE_CORRUPT_SEQUENCE "
    "SQLITE_CORRUPT_VTAB SQLITE_ERROR_MISSING_COLLSEQ SQLITE_ERROR_RETRY "
    "SQLITE_ERROR_SNAPSHOT SQLITE_IOERR_ACCESS SQLITE_IOERR_AUTH "
    "SQLITE_IOERR_BEGIN_ATOMIC SQLITE_IOERR_BLOCKED "
    "SQLITE_IOERR_CHECKRESERVEDLOCK SQLITE_IOERR_CLOSE "
    "SQLITE_IOERR_COMMIT_ATOMIC SQLITE_IOERR_CONVPATH SQLITE_IOERR_CORRUPTFS "
    "SQLITE_IOERR_DATA SQLITE_IOERR_DELETE SQLITE_IOERR_DELETE_NOENT "
    "SQLITE_IOERR_DIR_CLOSE SQLITE_IOERR_DIR_FSYNC SQLITE_IOERR_FSTAT "
    "SQLITE_IOERR_FSYNC SQLITE_IOERR_GETTEMPPATH SQLITE_IOERR_LOCK "
    "SQLITE_IOERR_MMAP SQLITE_IOERR_NOMEM SQLITE_IOERR_RDLOCK SQLITE_IOERR_READ "
    "SQLITE_IOERR_ROLLBACK_ATOMIC SQLITE_IOERR_SEEK SQLITE_IOERR_SHMLOCK "
    "SQLITE_IOERR_SHMMAP SQLITE_IOERR_SHMOPEN SQLITE_IOERR_SHMSIZE "
    "SQLITE_IOERR_SHORT_READ SQLITE_IOERR_TRUNCATE SQLITE_IOERR_UNLOCK "
    "SQLITE_IOERR_VNODE SQLITE_IOERR_WRITE SQLITE_LOCKED_SHAREDCACHE "
    "SQLITE_LOCKED_VTAB SQLITE_NOTICE_RECOVER_ROLLBACK SQLITE_NOTICE_RECOVER_WAL "
    "SQLITE_OK_LOAD_PERMANENTLY SQLITE_OK_SYMLINK SQLITE_READONLY_CANTINIT "
    "SQLITE_READONLY_CANTLOCK SQLITE_READONLY_DBMOVED SQLITE_READONLY_DIRECTORY "
    "SQLITE_READONLY_RECOVERY SQLITE_READONLY_ROLLBACK SQLITE_WARNING_AUTOINDEX"
).split()
print("result_codes:", [(n, getattr(sqlite3, n)) for n in SQLITE_RESULT_CODES])

# ── 2. sqlite3 action, limit, dbconfig, and DB-API constants ─────────────────
print("== 2. sqlite3 action/limit/dbconfig ==")
SQLITE_OTHER_CONSTANTS = (
    "SQLITE_DENY SQLITE_IGNORE SQLITE_CREATE_INDEX SQLITE_CREATE_TABLE "
    "SQLITE_CREATE_TEMP_INDEX SQLITE_CREATE_TEMP_TABLE "
    "SQLITE_CREATE_TEMP_TRIGGER SQLITE_CREATE_TEMP_VIEW SQLITE_CREATE_TRIGGER "
    "SQLITE_CREATE_VIEW SQLITE_CREATE_VTABLE SQLITE_DELETE SQLITE_DROP_INDEX "
    "SQLITE_DROP_TABLE SQLITE_DROP_TEMP_INDEX SQLITE_DROP_TEMP_TABLE "
    "SQLITE_DROP_TEMP_TRIGGER SQLITE_DROP_TEMP_VIEW SQLITE_DROP_TRIGGER "
    "SQLITE_DROP_VIEW SQLITE_DROP_VTABLE SQLITE_INSERT SQLITE_PRAGMA "
    "SQLITE_READ SQLITE_SELECT SQLITE_TRANSACTION SQLITE_UPDATE SQLITE_ATTACH "
    "SQLITE_DETACH SQLITE_ALTER_TABLE SQLITE_REINDEX SQLITE_ANALYZE "
    "SQLITE_FUNCTION SQLITE_SAVEPOINT SQLITE_RECURSIVE SQLITE_LIMIT_LENGTH "
    "SQLITE_LIMIT_SQL_LENGTH SQLITE_LIMIT_COLUMN SQLITE_LIMIT_EXPR_DEPTH "
    "SQLITE_LIMIT_COMPOUND_SELECT SQLITE_LIMIT_VDBE_OP SQLITE_LIMIT_FUNCTION_ARG "
    "SQLITE_LIMIT_ATTACHED SQLITE_LIMIT_LIKE_PATTERN_LENGTH "
    "SQLITE_LIMIT_VARIABLE_NUMBER SQLITE_LIMIT_TRIGGER_DEPTH "
    "SQLITE_LIMIT_WORKER_THREADS SQLITE_DBCONFIG_DEFENSIVE "
    "SQLITE_DBCONFIG_DQS_DDL SQLITE_DBCONFIG_DQS_DML SQLITE_DBCONFIG_ENABLE_FKEY "
    "SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION "
    "SQLITE_DBCONFIG_ENABLE_QPSG SQLITE_DBCONFIG_ENABLE_TRIGGER "
    "SQLITE_DBCONFIG_ENABLE_VIEW SQLITE_DBCONFIG_LEGACY_ALTER_TABLE "
    "SQLITE_DBCONFIG_LEGACY_FILE_FORMAT SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE "
    "SQLITE_DBCONFIG_RESET_DATABASE SQLITE_DBCONFIG_TRIGGER_EQP "
    "SQLITE_DBCONFIG_TRUSTED_SCHEMA SQLITE_DBCONFIG_WRITABLE_SCHEMA"
).split()
print("other_consts:", [(n, getattr(sqlite3, n)) for n in SQLITE_OTHER_CONSTANTS])
print("dbapi:", sqlite3.PARSE_DECLTYPES, sqlite3.PARSE_COLNAMES,
      sqlite3.LEGACY_TRANSACTION_CONTROL, sqlite3.paramstyle,
      sqlite3.apilevel, sqlite3.threadsafety in (0, 1, 3))

# ── 3. sqlite3 sqlite_errorcode / sqlite_errorname & complete_statement ──────
print("== 3. sqlite3 errors & complete_statement ==")
con = sqlite3.connect(":memory:")
try:
    con.execute("PRAGMA foreign_keys = ON")
    con.execute("CREATE TABLE p (id INTEGER PRIMARY KEY, u TEXT UNIQUE, "
                "nn TEXT NOT NULL, chk INT CHECK(chk > 0))")
    con.execute("CREATE TABLE c (pid INTEGER REFERENCES p(id))")
    con.execute("INSERT INTO p VALUES (1, 'a', 'ok', 1)")
    for label, sql in (
        ("unique", "INSERT INTO p VALUES (2, 'a', 'ok', 1)"),
        ("pk", "INSERT INTO p VALUES (1, 'b', 'ok', 1)"),
        ("notnull", "INSERT INTO p VALUES (2, 'b', NULL, 1)"),
        ("check", "INSERT INTO p VALUES (2, 'b', 'ok', 0)"),
        ("fk", "INSERT INTO c VALUES (99)"),
        ("syntax", "SELECT FROM WHERE"),
    ):
        try:
            con.execute(sql)
        except sqlite3.Error as exc:
            print(label, type(exc).__name__, exc.sqlite_errorcode, exc.sqlite_errorname)
finally:
    con.close()

try:
    con.execute("SELECT 1")
except sqlite3.ProgrammingError as exc:
    print("closed:", hasattr(exc, "sqlite_errorcode"), hasattr(exc, "sqlite_errorname"))

for stmt in (
    "", "   \t\n", "SELECT 1", "SELECT 1;", "SELECT 1;   \n",
    "SELECT ';'", "SELECT ';';", 'SELECT ";"', 'SELECT ";";',
    "-- comment;", "-- comment\nSELECT 1;", "/* ; */", "/* ; */ SELECT 1;",
    "SELECT 1\nFROM\n(SELECT 2);",
    "CREATE TRIGGER tr AFTER INSERT ON p BEGIN SELECT 1; END;",
    "CREATE TRIGGER tr AFTER INSERT ON p BEGIN SELECT 1;",
):
    print("complete:", repr(stmt), sqlite3.complete_statement(stmt))

# ── 4. socket constants and IntEnum / IntFlag classes ────────────────────────
print("== 4. socket constants & enums ==")
print("enum_bases:", issubclass(socket.AddressFamily, enum.IntEnum),
      issubclass(socket.SocketKind, enum.IntEnum),
      issubclass(socket.MsgFlag, enum.IntFlag),
      issubclass(socket.AddressInfo, enum.IntFlag))
for name in ("AF_UNSPEC", "AF_INET", "AF_INET6"):
    v = getattr(socket, name)
    print(name, type(v).__name__, v is getattr(socket.AddressFamily, name), int(v))
if hasattr(socket, "AF_UNIX"):
    print("AF_UNIX", socket.AF_UNIX is socket.AddressFamily.AF_UNIX, int(socket.AF_UNIX))
for name in ("SOCK_STREAM", "SOCK_DGRAM", "SOCK_RAW"):
    v = getattr(socket, name)
    print(name, type(v).__name__, v is getattr(socket.SocketKind, name), int(v))
for name in ("AI_PASSIVE AI_CANONNAME AI_NUMERICHOST AI_NUMERICSERV "
             "AI_ADDRCONFIG AI_ALL AI_V4MAPPED").split():
    v = getattr(socket, name)
    print(name, v is getattr(socket.AddressInfo, name), int(v))
for name in ("MSG_OOB", "MSG_PEEK", "MSG_DONTROUTE", "MSG_WAITALL"):
    v = getattr(socket, name)
    print(name, v is getattr(socket.MsgFlag, name), int(v))
SOCK_INT_CONSTS = (
    "IPPROTO_IP IPPROTO_ICMP IPPROTO_TCP IPPROTO_UDP IPPROTO_IPV6 IPPROTO_RAW "
    "SOL_SOCKET SO_REUSEADDR SO_KEEPALIVE SO_BROADCAST SO_RCVBUF SO_SNDBUF "
    "SO_ERROR SO_TYPE TCP_NODELAY SHUT_RD SHUT_WR SHUT_RDWR INADDR_ANY "
    "INADDR_LOOPBACK INADDR_BROADCAST INADDR_NONE IPPORT_RESERVED "
    "IPPORT_USERRESERVED IP_TTL IP_TOS IPV6_V6ONLY EAI_NONAME NI_DGRAM "
    "NI_MAXHOST NI_MAXSERV NI_NAMEREQD NI_NOFQDN NI_NUMERICHOST NI_NUMERICSERV"
).split()
print("sock_consts:", [(n, getattr(socket, n)) for n in SOCK_INT_CONSTS])
print("somaxconn:", type(socket.SOMAXCONN) is int and socket.SOMAXCONN > 0)

# ── 5. socket offline byte-order and IP conversion helpers ───────────────────
print("== 5. socket byte-order & IP helpers ==")
for fn in (socket.htons, socket.ntohs):
    print(fn.__name__, [hex(fn(x)) for x in (0, 1, 0x1234, 0xFFFF)])
    for bad in (-1, 0x10000, 0x100000000):
        print(fn.__name__, bad, capture_err(lambda f=fn, b=bad: f(b)))
for fn in (socket.htonl, socket.ntohl):
    print(fn.__name__, [hex(fn(x)) for x in (0, 1, 0x12345678, 0xFFFFFFFF)])
    for bad in (-1, 0x100000000):
        print(fn.__name__, bad, capture_err(lambda f=fn, b=bad: f(b)))
for ip in ("0.0.0.0", "127.0.0.1", "192.0.2.1", "255.255.255.255", "10.1"):
    packed = socket.inet_aton(ip)
    print("aton/ntoa:", ip, packed.hex(), socket.inet_ntoa(packed))
for bad in ("", "256.0.0.1", "1.2.3.4.5"):
    print("aton_err:", bad, capture_err(lambda b=bad: socket.inet_aton(b))[0])
print("ntoa_err:", capture_err(lambda: socket.inet_ntoa(b"\x01\x02"))[0])
for af, ip in ((socket.AF_INET, "0.0.0.0"), (socket.AF_INET, "192.0.2.1"),
               (socket.AF_INET6, "::"), (socket.AF_INET6, "::1"),
               (socket.AF_INET6, "fe80::1"), (socket.AF_INET6, "::ffff:192.0.2.1"),
               (socket.AF_INET6, "2001:db8:0:1::1")):
    raw = socket.inet_pton(af, ip)
    print("pton/ntop:", af.name, ip, raw.hex(), socket.inet_ntop(af, raw))
for af, bad in ((socket.AF_INET, "1.2.3"), (socket.AF_INET, "::1"),
                (socket.AF_INET6, "192.0.2.1"), (socket.AF_INET6, "gggg::1")):
    print("pton_err:", af.name, bad, capture_err(lambda a=af, b=bad: socket.inet_pton(a, b)))
try:
    socket.inet_pton(99999, "127.0.0.1")
except OSError:
    print("pton_bad_af: OSError")
print("ntop_errs:", capture_err(lambda: socket.inet_ntop(socket.AF_INET, b"\x01\x02")),
      capture_err(lambda: socket.inet_ntop(socket.AF_INET6, b"\x01\x02\x03\x04")),
      capture_err(lambda: socket.inet_ntop(99999, b"\x01\x02\x03\x04")))

# ── 6. socket timeout, create_server validation & loopback socketpair ────────
print("== 6. socket timeout, create_server & socketpair ==")
print("has_ipv6:", type(socket.has_ipv6) is bool, socket.has_ipv6)
orig_timeout = socket.getdefaulttimeout()
try:
    socket.setdefaulttimeout(1.5)
    print("timeout_set:", socket.getdefaulttimeout())
    socket.setdefaulttimeout(None)
    print("timeout_none:", socket.getdefaulttimeout())
    print("timeout_neg:", capture_err(lambda: socket.setdefaulttimeout(-1))[0])
    print("timeout_type:", capture_err(lambda: socket.setdefaulttimeout("1"))[0])
finally:
    socket.setdefaulttimeout(orig_timeout)
print("create_server_bad_dual:",
      capture_err(lambda: socket.create_server(("127.0.0.1", 0), family=socket.AF_INET, dualstack_ipv6=True)))
srv = socket.create_server(("127.0.0.1", 0))
try:
    host, port = srv.getsockname()
    print("create_server_ok:", host == "127.0.0.1", isinstance(port, int) and port > 0, srv.family is socket.AF_INET)
finally:
    srv.close()
if hasattr(socket, "socketpair"):
    s1, s2 = socket.socketpair()
    try:
        s1.sendall(b"hello")
        r1 = s2.recv(16)
        s2.sendall(b"world")
        r2 = s1.recv(16)
        print("socketpair:", r1, r2, s1.family is s2.family,
              isinstance(s1.family, socket.AddressFamily),
              s1.getsockname() == s2.getpeername(),
              s2.getsockname() == s1.getpeername())
    finally:
        s1.close()
        s2.close()

# ── 7. ssl enums, flags, and protocol constants ──────────────────────────────
print("== 7. ssl enums & flags ==")
print("Purpose:", ssl.Purpose.SERVER_AUTH.oid, ssl.Purpose.CLIENT_AUTH.oid,
      ssl.Purpose.SERVER_AUTH.value, ssl.Purpose.CLIENT_AUTH.value)
print("TLSVersion:", [(m.name, int(m)) for m in ssl.TLSVersion])
print("VerifyMode:", [(m.name, int(m)) for m in ssl.VerifyMode])
print("VerifyFlags:", [(m.name, int(m)) for m in ssl.VerifyFlags],
      int(ssl.VERIFY_CRL_CHECK_CHAIN), int(ssl.VERIFY_DEFAULT))
print("Options_list:", [(m.name, int(m)) for m in ssl.Options])
for name in ("OP_ALL OP_NO_SSLv2 OP_NO_SSLv3 OP_NO_TLSv1 OP_NO_TLSv1_1 "
             "OP_NO_TLSv1_2 OP_NO_TLSv1_3 OP_NO_COMPRESSION OP_SINGLE_DH_USE "
             "OP_SINGLE_ECDH_USE OP_CIPHER_SERVER_PREFERENCE "
             "OP_ENABLE_MIDDLEBOX_COMPAT OP_NO_TICKET OP_NO_RENEGOTIATION "
             "OP_IGNORE_UNEXPECTED_EOF OP_LEGACY_SERVER_CONNECT OP_ENABLE_KTLS").split():
    v = getattr(ssl, name)
    print(name, v is getattr(ssl.Options, name), v.name, int(v))
print("AlertDescription:", len(list(ssl.AlertDescription)),
      [(m.name, int(m)) for m in ssl.AlertDescription])
print("SSLErrorNumber:", [(m.name, int(m)) for m in ssl.SSLErrorNumber])
print("_SSLMethod:", [(m.name, int(m)) for m in ssl._SSLMethod],
      ssl.PROTOCOL_TLS is ssl.PROTOCOL_SSLv23,
      ssl.PROTOCOL_TLS_CLIENT is ssl._SSLMethod.PROTOCOL_TLS_CLIENT,
      ssl.PROTOCOL_TLS_SERVER is ssl._SSLMethod.PROTOCOL_TLS_SERVER)
print("pem_markers:", ssl.PEM_HEADER, ssl.PEM_FOOTER, ssl.CHANNEL_BINDING_TYPES)

# ── 8. ssl SSLContext offline defaults/toggles & MemoryBIO ───────────────────
print("== 8. ssl SSLContext & MemoryBIO ==")
c_ctx, s_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT), ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
print("client_ctx:", c_ctx.protocol, c_ctx.verify_mode, c_ctx.check_hostname,
      c_ctx.minimum_version, c_ctx.maximum_version, c_ctx.verify_flags)
print("server_ctx:", s_ctx.protocol, s_ctx.verify_mode, s_ctx.check_hostname,
      s_ctx.minimum_version, s_ctx.maximum_version, s_ctx.verify_flags)
print("ctx_opts_bits:", isinstance(c_ctx.options, ssl.Options),
      bool(c_ctx.options & ssl.OP_NO_SSLv3), bool(c_ctx.options & ssl.OP_NO_COMPRESSION))
print("cert_none_err:", capture_err(lambda: setattr(c_ctx, "verify_mode", ssl.CERT_NONE)))
c_ctx.check_hostname = False
c_ctx.verify_mode = ssl.CERT_NONE
print("toggled_off:", c_ctx.check_hostname, c_ctx.verify_mode)
c_ctx.check_hostname = True
print("toggled_on:", c_ctx.check_hostname, c_ctx.verify_mode)
bio = ssl.MemoryBIO()
print("bio_init:", bio.pending, bio.eof, bio.read(0), bio.read())
print("bio_write:", bio.write(b"abcdef"), bio.pending, bio.eof)
print("bio_read2:", bio.read(2), bio.pending, bio.eof)
bio.write_eof()
print("bio_eof_pending:", bio.pending, bio.eof)
print("bio_write_after_eof:", capture_err(lambda: bio.write(b"z")))
print("bio_drain:", bio.read(), bio.pending, bio.eof)

# ── 9. ssl PEM/DER round-trip, HAS_* flags, SSLError hierarchy ───────────────
print("== 9. ssl PEM/DER, HAS_* & SSLError ==")
for payload in (b"", b"\x30\x82\x00\x04tiny", bytes(range(72))):
    pem = ssl.DER_cert_to_PEM_cert(payload)
    print("pem_der:", len(payload), ssl.PEM_cert_to_DER_cert(pem) == payload,
          pem.startswith(ssl.PEM_HEADER + "\n"), pem.endswith(ssl.PEM_FOOTER + "\n"))
print("pem_bad:", capture_err(lambda: ssl.PEM_cert_to_DER_cert("NOT-PEM"))[0],
      capture_err(lambda: ssl.PEM_cert_to_DER_cert(ssl.PEM_HEADER + "\nAAAA\nBAD"))[0])
for flag in ("HAS_SNI HAS_ALPN HAS_ECDH HAS_NPN HAS_SSLv2 HAS_SSLv3 "
             "HAS_TLSv1_2 HAS_TLSv1_3 HAS_NEVER_CHECK_COMMON_NAME").split():
    print(flag, getattr(ssl, flag))
for exc_cls in (ssl.SSLZeroReturnError, ssl.SSLWantReadError, ssl.SSLWantWriteError,
                ssl.SSLSyscallError, ssl.SSLEOFError, ssl.SSLCertVerificationError):
    print(exc_cls.__name__, issubclass(exc_cls, ssl.SSLError), issubclass(exc_cls, OSError))
print("cert_err_alias:", ssl.CertificateError is ssl.SSLCertVerificationError)
print("proto_names:", ssl.get_protocol_name(ssl.PROTOCOL_TLS_CLIENT),
      ssl.get_protocol_name(ssl.PROTOCOL_TLS_SERVER),
      ssl.get_protocol_name(999), ssl.get_protocol_name("bad"))
