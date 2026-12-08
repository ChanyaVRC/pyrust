"""Comprehensive CPython 3.12.3 parity tests for PEP 594 legacy network modules
`telnetlib` and `nntplib` (issue #3999).

Uses deterministic 127.0.0.1 ephemeral-port (port 0) mock TCP servers with no
external network access.
"""

import datetime
import io
import os
import re
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import warnings

# ===========================================================================
# 1. Exact DeprecationWarning on import
# ===========================================================================
with warnings.catch_warnings(record=True) as _caught:
    warnings.simplefilter("always")
    import telnetlib
    import nntplib

_dep_msgs = [
    (w.category.__name__, str(w.message))
    for w in _caught
    if issubclass(w.category, DeprecationWarning)
]
assert (
    "DeprecationWarning",
    "'telnetlib' is deprecated and slated for removal in Python 3.13",
) in _dep_msgs, f"missing telnetlib DeprecationWarning: {_dep_msgs!r}"
assert (
    "DeprecationWarning",
    "'nntplib' is deprecated and slated for removal in Python 3.13",
) in _dep_msgs, f"missing nntplib DeprecationWarning: {_dep_msgs!r}"
print("deprecation_warnings_ok")

# ===========================================================================
# 2. telnetlib constants, __all__, and unconnected defaults
# ===========================================================================
assert telnetlib.__all__ == ["Telnet"]
assert telnetlib.TELNET_PORT == 23
assert telnetlib.DEBUGLEVEL == 0

_EXPECTED_TELNET_BYTES = {
    "IAC": 255,
    "DONT": 254,
    "DO": 253,
    "WONT": 252,
    "WILL": 251,
    "theNULL": 0,
    "SE": 240,
    "NOP": 241,
    "DM": 242,
    "BRK": 243,
    "IP": 244,
    "AO": 245,
    "AYT": 246,
    "EC": 247,
    "EL": 248,
    "GA": 249,
    "SB": 250,
    "BINARY": 0,
    "ECHO": 1,
    "RCP": 2,
    "SGA": 3,
    "NAMS": 4,
    "STATUS": 5,
    "TM": 6,
    "RCTE": 7,
    "NAOL": 8,
    "NAOP": 9,
    "NAOCRD": 10,
    "NAOHTS": 11,
    "NAOHTD": 12,
    "NAOFFD": 13,
    "NAOVTS": 14,
    "NAOVTD": 15,
    "NAOLFD": 16,
    "XASCII": 17,
    "LOGOUT": 18,
    "BM": 19,
    "DET": 20,
    "SUPDUP": 21,
    "SUPDUPOUTPUT": 22,
    "SNDLOC": 23,
    "TTYPE": 24,
    "EOR": 25,
    "TUID": 26,
    "OUTMRK": 27,
    "TTYLOC": 28,
    "VT3270REGIME": 29,
    "X3PAD": 30,
    "NAWS": 31,
    "TSPEED": 32,
    "LFLOW": 33,
    "LINEMODE": 34,
    "XDISPLOC": 35,
    "OLD_ENVIRON": 36,
    "AUTHENTICATION": 37,
    "ENCRYPT": 38,
    "NEW_ENVIRON": 39,
    "TN3270E": 40,
    "XAUTH": 41,
    "CHARSET": 42,
    "RSP": 43,
    "COM_PORT_OPTION": 44,
    "SUPPRESS_LOCAL_ECHO": 45,
    "TLS": 46,
    "KERMIT": 47,
    "SEND_URL": 48,
    "FORWARD_X": 49,
    "PRAGMA_LOGON": 138,
    "SSPI_LOGON": 139,
    "PRAGMA_HEARTBEAT": 140,
    "EXOPL": 255,
    "NOOPT": 0,
}
for _name, _val in _EXPECTED_TELNET_BYTES.items():
    assert getattr(telnetlib, _name) == bytes([_val]), f"{_name} mismatch"

_tn_empty = telnetlib.Telnet()
assert _tn_empty.host is None
assert _tn_empty.port == 0
assert _tn_empty.sock is None
assert _tn_empty.timeout is socket._GLOBAL_DEFAULT_TIMEOUT
assert _tn_empty.rawq == b""
assert _tn_empty.cookedq == b""
assert _tn_empty.sbdataq == b""
assert _tn_empty.eof == 0
_tn_empty.close()
assert _tn_empty.eof is True
print("telnetlib_constants_ok")

# ===========================================================================
# 3. telnetlib.Telnet loopback server tests (IAC, SB/SE, read_until, expect)
# ===========================================================================


def _run_one_shot_tcp_server(handler):
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 0))
    srv.listen(4)
    port = srv.getsockname()[1]
    errors = []

    def _worker():
        try:
            srv.settimeout(10)
            conn, _ = srv.accept()
            with conn:
                conn.settimeout(10)
                handler(conn)
        except Exception as exc:
            errors.append(exc)
        finally:
            srv.close()

    t = threading.Thread(target=_worker, daemon=True)
    t.start()
    return port, t, errors


# 3a. Auto-refuse IAC negotiation, IAC-IAC escape, SB/SE, write escaping, read_until, expect, read_all
_srv_received_auto = []


def _telnet_auto_handler(conn):
    # Send DO ECHO, WILL SGA, SB TTYPE \x01 SE, null/XON, escaped IAC, and prompt
    conn.sendall(
        telnetlib.IAC
        + telnetlib.DO
        + telnetlib.ECHO
        + telnetlib.IAC
        + telnetlib.WILL
        + telnetlib.SGA
        + telnetlib.IAC
        + telnetlib.SB
        + telnetlib.TTYPE
        + b"\x01"
        + telnetlib.IAC
        + telnetlib.SE
        + b"Hi"
        + telnetlib.theNULL
        + b"\x11"
        + telnetlib.IAC
        + telnetlib.IAC
        + b"PROMPT>"
    )
    # Expect client auto-refusals: IAC WONT ECHO + IAC DONT SGA (6 bytes)
    # followed by client's write() payload with doubled IAC
    buf = b""
    expected_tail = b"hello" + telnetlib.IAC + telnetlib.IAC + b"world\r\n"
    while expected_tail not in buf:
        chunk = conn.recv(1024)
        if not chunk:
            break
        buf += chunk
    _srv_received_auto.append(buf)
    # Send line for expect(), then trailing data, then close for EOF
    conn.sendall(b"noise LINE 42\r\ntail-end")


_port, _t, _errs = _run_one_shot_tcp_server(_telnet_auto_handler)
with telnetlib.Telnet("127.0.0.1", _port, timeout=5) as tn:
    assert tn.get_socket() is tn.sock
    assert tn.fileno() >= 0
    tn.set_debuglevel(0)

    got = tn.read_until(b"PROMPT>", timeout=5)
    assert got == b"Hi\xffPROMPT>", f"got={got!r}"
    assert tn.read_sb_data() == telnetlib.TTYPE + b"\x01"
    assert tn.read_sb_data() == b""

    # Write payload containing IAC; must be doubled on the wire
    tn.write(b"hello" + telnetlib.IAC + b"world\r\n")

    # expect() with compiled and uncompiled regexes
    idx, m, text = tn.expect([b"NOPE", re.compile(rb"LINE (\d+)\r\n")], timeout=5)
    assert idx == 1
    assert m is not None and m.group(1) == b"42"
    assert text == b"noise LINE 42\r\n"

    # read_all() drains remaining bytes until EOF
    rest = tn.read_all()
    assert rest == b"tail-end"

    # Subsequent read_very_lazy() raises EOFError
    try:
        tn.read_very_lazy()
        assert False, "expected EOFError"
    except EOFError:
        pass

_t.join(timeout=5)
assert not _errs, f"server errors: {_errs!r}"
assert len(_srv_received_auto) == 1
_wire = _srv_received_auto[0]
assert (telnetlib.IAC + telnetlib.WONT + telnetlib.ECHO) in _wire
assert (telnetlib.IAC + telnetlib.DONT + telnetlib.SGA) in _wire
assert (b"hello" + telnetlib.IAC + telnetlib.IAC + b"world\r\n") in _wire
print("telnetlib_auto_negotiation_ok")

# 3b. Custom option_negotiation_callback, open() on unconnected Telnet, expect timeout
_cb_events = []
_srv_received_cb = []


def _telnet_cb_handler(conn):
    conn.sendall(
        telnetlib.IAC
        + telnetlib.DO
        + telnetlib.NAWS
        + telnetlib.IAC
        + telnetlib.SB
        + telnetlib.TTYPE
        + b"xterm"
        + telnetlib.IAC
        + telnetlib.SE
        + b"READY\n"
    )
    # Wait briefly to verify client sent custom reply (IAC WILL NAWS), not WONT
    data = conn.recv(64)
    _srv_received_cb.append(data)
    conn.sendall(b"DONE")


_port, _t, _errs = _run_one_shot_tcp_server(_telnet_cb_handler)
tn2 = telnetlib.Telnet()
_sb_seen_in_cb = []


def _opt_cb(sock, cmd, opt):
    _cb_events.append((cmd, opt))
    if cmd == telnetlib.DO and opt == telnetlib.NAWS:
        sock.sendall(telnetlib.IAC + telnetlib.WILL + telnetlib.NAWS)
    elif cmd == telnetlib.SE:
        _sb_seen_in_cb.append(tn2.read_sb_data())


tn2.set_option_negotiation_callback(_opt_cb)
tn2.open("127.0.0.1", _port, timeout=5)
try:
    line = tn2.read_until(b"READY\n", timeout=5)
    assert line == b"READY\n"
    assert (telnetlib.DO, telnetlib.NAWS) in _cb_events
    assert (telnetlib.SB, telnetlib.NOOPT) in _cb_events
    assert (telnetlib.SE, telnetlib.NOOPT) in _cb_events
    assert _sb_seen_in_cb == [telnetlib.TTYPE + b"xterm"]
    # read_some() gets "DONE"
    chunk = tn2.read_some()
    assert chunk == b"DONE"
    assert tn2.read_some() == b""
finally:
    tn2.close()
assert tn2.sock is None and tn2.eof is True

_t.join(timeout=5)
assert not _errs, f"cb server errors: {_errs!r}"
assert _srv_received_cb == [telnetlib.IAC + telnetlib.WILL + telnetlib.NAWS]
print("telnetlib_callback_ok")

# 3c. expect() timeout returning (-1, None, b"")
_release_ev = threading.Event()


def _telnet_slow_handler(conn):
    _release_ev.wait(timeout=5)


_port, _t, _errs = _run_one_shot_tcp_server(_telnet_slow_handler)
try:
    with telnetlib.Telnet("127.0.0.1", _port, timeout=5) as tn3:
        idx, m, text = tn3.expect([b"NEVER"], timeout=0.05)
        assert (idx, m, text) == (-1, None, b"")
finally:
    _release_ev.set()
_t.join(timeout=5)
assert not _errs
print("telnetlib_timeout_ok")

# ===========================================================================
# 4. nntplib constants, exceptions, namedtuples, and helpers
# ===========================================================================
assert nntplib.__all__ == [
    "NNTP",
    "NNTPError",
    "NNTPReplyError",
    "NNTPTemporaryError",
    "NNTPPermanentError",
    "NNTPProtocolError",
    "NNTPDataError",
    "decode_header",
    "NNTP_SSL",
]
assert nntplib.NNTP_PORT == 119
assert nntplib.NNTP_SSL_PORT == 563
assert nntplib._MAXLINE == 2048
assert nntplib._CRLF == b"\r\n"
assert "220" in nntplib._LONGRESP
assert "215" in nntplib._LONGRESP
assert nntplib.NNTP.debug is nntplib.NNTP.set_debuglevel

assert issubclass(nntplib.NNTPError, Exception)
assert issubclass(nntplib.NNTPReplyError, nntplib.NNTPError)
assert issubclass(nntplib.NNTPTemporaryError, nntplib.NNTPError)
assert issubclass(nntplib.NNTPPermanentError, nntplib.NNTPError)
assert issubclass(nntplib.NNTPProtocolError, nntplib.NNTPError)
assert issubclass(nntplib.NNTPDataError, nntplib.NNTPError)
assert issubclass(nntplib.NNTP_SSL, nntplib.NNTP)

assert nntplib.NNTPError().response == "No response given"
assert nntplib.NNTPError("400 bye").response == "400 bye"

assert nntplib.GroupInfo._fields == ("group", "last", "first", "flag")
assert nntplib.ArticleInfo._fields == ("number", "message_id", "lines")
_gi = nntplib.GroupInfo("comp.lang.python", "100", "1", "y")
assert _gi.group == "comp.lang.python" and _gi[1] == "100"
_ai = nntplib.ArticleInfo(10, "<a@b>", [b"line"])
assert _ai.number == 10 and _ai.message_id == "<a@b>" and _ai.lines == [b"line"]

# decode_header
assert nntplib.decode_header("plain text") == "plain text"
assert (
    nntplib.decode_header("=?utf-8?b?44GT44KT44Gr44Gh44Gv?=")
    == "\u3053\u3093\u306b\u3061\u306f"
)
assert nntplib.decode_header("=?iso-8859-1?q?caf=e9?=") == "caf\xe9"

# _parse_overview_fmt & _parse_overview
_fmt = nntplib._parse_overview_fmt(
    [
        "Subject:",
        "From:",
        "Date:",
        "Message-ID:",
        "References:",
        "Bytes:",
        "Lines:",
        "Xref:full",
    ]
)
assert _fmt == [
    "subject",
    "from",
    "date",
    "message-id",
    "references",
    ":bytes",
    ":lines",
    "xref",
]
try:
    nntplib._parse_overview_fmt(["Subject:", "From:"])
    assert False
except nntplib.NNTPDataError:
    pass

_parsed_ov = nntplib._parse_overview(
    [
        "10\tHello\talice@example\tMon, 1 Jan 2024\t<10@ex>\t\t123\t4\tXref: host comp.lang.python:10",
        "11\tWorld\tbob@example\tTue, 2 Jan 2024\t<11@ex>\t<10@ex>\t456\t8\t",
    ],
    _fmt,
)
assert _parsed_ov == [
    (
        10,
        {
            "subject": "Hello",
            "from": "alice@example",
            "date": "Mon, 1 Jan 2024",
            "message-id": "<10@ex>",
            "references": "",
            ":bytes": "123",
            ":lines": "4",
            "xref": "host comp.lang.python:10",
        },
    ),
    (
        11,
        {
            "subject": "World",
            "from": "bob@example",
            "date": "Tue, 2 Jan 2024",
            "message-id": "<11@ex>",
            "references": "<10@ex>",
            ":bytes": "456",
            ":lines": "8",
            "xref": None,
        },
    ),
]

# _parse_datetime & _unparse_datetime
assert nntplib._parse_datetime("20240315102030") == datetime.datetime(
    2024, 3, 15, 10, 20, 30
)
assert nntplib._parse_datetime("991231", "235959") == datetime.datetime(
    1999, 12, 31, 23, 59, 59
)
assert nntplib._parse_datetime("240102", "030405") == datetime.datetime(
    2024, 1, 2, 3, 4, 5
)
assert nntplib._unparse_datetime(datetime.date(2024, 3, 15)) == ("20240315", "000000")
assert nntplib._unparse_datetime(
    datetime.datetime(2024, 3, 15, 9, 8, 7), legacy=True
) == ("240315", "090807")
print("nntplib_helpers_ok")

# ===========================================================================
# 5. nntplib.NNTP loopback server tests (full protocol coverage)
# ===========================================================================
_nntp_posted = []
_nntp_ihave = []


def _nntp_handler(conn):
    f = conn.makefile("rwb")

    def send(s):
        f.write(s.encode("utf-8") + b"\r\n")
        f.flush()

    def send_lines(header, lines):
        send(header)
        for ln in lines:
            if isinstance(ln, str):
                ln = ln.encode("utf-8")
            f.write(ln + b"\r\n")
        f.write(b".\r\n")
        f.flush()

    send("200 PyRust Mock NNTP server ready (posting ok)")

    while True:
        raw = f.readline()
        if not raw:
            break
        cmd = raw.decode("utf-8").strip()
        upper = cmd.upper()

        if upper == "CAPABILITIES":
            send_lines(
                "101 Capability list:",
                [
                    "VERSION 2",
                    "IMPLEMENTATION PyRustMock 1.0",
                    "READER",
                    "OVER",
                    "POST",
                    "IHAVE",
                ],
            )
        elif upper == "LIST":
            send_lines(
                "215 list of newsgroups follows",
                [
                    "comp.lang.python 11 10 y",
                    "comp.lang.rust 5 1 m",
                ],
            )
        elif upper.startswith("LIST ACTIVE "):
            send_lines(
                "215 list of active newsgroups follows",
                ["comp.lang.python 11 10 y"],
            )
        elif upper.startswith("LIST NEWSGROUPS "):
            send_lines(
                "215 descriptions follow",
                [
                    "comp.lang.python\tPython language discussion",
                    "comp.lang.rust\tRust language discussion",
                ],
            )
        elif upper == "LIST OVERVIEW.FMT":
            send_lines(
                "215 Order of fields in overview database.",
                [
                    "Subject:",
                    "From:",
                    "Date:",
                    "Message-ID:",
                    "References:",
                    ":bytes",
                    ":lines",
                    "Xref:full",
                ],
            )
        elif upper.startswith("NEWGROUPS "):
            send_lines(
                "231 list of new newsgroups follows",
                ["comp.lang.new 3 1 y"],
            )
        elif upper.startswith("NEWNEWS "):
            send_lines(
                "230 list of new articles follows",
                ["<10@example>", "<11@example>"],
            )
        elif upper.startswith("GROUP "):
            grp = cmd.split(None, 1)[1]
            if grp == "no.such.group":
                send("411 no such newsgroup")
            elif grp == "perm.error":
                send("502 access denied")
            elif grp == "proto.error":
                send("999 bogus protocol")
            elif grp == "bad.reply":
                send("200 unexpected non-211 reply")
            else:
                send(f"211 2 10 11 {grp.upper()}")
        elif upper == "HELP":
            send_lines("100 Help text follows", ["GROUP", "ARTICLE", "QUIT"])
        elif upper == "STAT 10":
            send("223 10 <10@example> status")
        elif upper == "NEXT":
            send("223 11 <11@example> next")
        elif upper == "LAST":
            send("223 10 <10@example> last")
        elif upper == "HEAD 10":
            send_lines(
                "221 10 <10@example> head",
                [b"From: alice@example", b"Subject: Hello"],
            )
        elif upper == "BODY 10":
            send_lines(
                "222 10 <10@example> body",
                [b"First line", b"..dot-stuffed line", b"Last line"],
            )
        elif upper == "ARTICLE 10":
            send_lines(
                "220 10 <10@example> article",
                [b"From: alice@example", b"", b"Body text"],
            )
        elif upper == "SLAVE":
            send("202 slave status noted")
        elif upper.startswith("XHDR "):
            send_lines(
                "221 subject fields follow",
                ["10 Hello", "11 World"],
            )
        elif upper.startswith("OVER ") or upper.startswith("XOVER "):
            send_lines(
                "224 Overview information follows",
                [
                    "10\tHello\talice@example\tMon, 1 Jan 2024\t<10@example>\t\t100\t3\tXref: mock comp.lang.python:10",
                ],
            )
        elif upper == "DATE":
            send("111 20240315102030")
        elif upper == "POST":
            send("340 send article to be posted")
            posted = []
            while True:
                ln = f.readline()
                if not ln or ln == b".\r\n":
                    break
                posted.append(ln)
            _nntp_posted.append(posted)
            send("240 article posted ok")
        elif upper.startswith("IHAVE "):
            send("335 send article to be transferred")
            got_lines = []
            while True:
                ln = f.readline()
                if not ln or ln == b".\r\n":
                    break
                got_lines.append(ln)
            _nntp_ihave.append(got_lines)
            send("235 article transferred ok")
        elif upper.startswith("AUTHINFO USER "):
            send("381 password required")
        elif upper.startswith("AUTHINFO PASS "):
            pw = cmd.split(None, 2)[2]
            if pw == "secret":
                send("281 authentication accepted")
            else:
                send("481 authentication rejected")
        elif upper == "QUIT":
            send("205 closing connection")
            break
        else:
            send(f"500 unknown command: {cmd}")
    f.close()


_port, _t, _errs = _run_one_shot_tcp_server(_nntp_handler)
with nntplib.NNTP("127.0.0.1", _port, timeout=5) as s:
    assert s.getwelcome() == "200 PyRust Mock NNTP server ready (posting ok)"
    caps = s.getcapabilities()
    assert caps["VERSION"] == ["2"]
    assert "OVER" in caps and "READER" in caps
    assert s.nntp_version == 2
    assert s.nntp_implementation == "PyRustMock 1.0"
    s.set_debuglevel(0)

    # list / active
    resp, groups = s.list()
    assert resp.startswith("215")
    assert len(groups) == 2
    assert groups[0] == nntplib.GroupInfo("comp.lang.python", "11", "10", "y")
    resp, filtered = s.list("comp.lang.python")
    assert len(filtered) == 1

    # descriptions
    assert s.description("comp.lang.python") == "Python language discussion"
    resp, descs = s.descriptions("comp.*")
    assert descs["comp.lang.rust"] == "Rust language discussion"

    # newgroups / newnews
    resp, ng = s.newgroups(datetime.date(2024, 1, 1))
    assert ng == [nntplib.GroupInfo("comp.lang.new", "3", "1", "y")]
    resp, nn = s.newnews("comp.*", datetime.datetime(2024, 1, 1, 12, 0, 0))
    assert nn == ["<10@example>", "<11@example>"]
    try:
        s.newgroups("20240101")
        assert False
    except TypeError:
        pass

    # group + error classes
    resp, count, first, last, name = s.group("Comp.Lang.Python")
    assert (count, first, last, name) == (2, 10, 11, "comp.lang.python")

    try:
        s.group("no.such.group")
        assert False
    except nntplib.NNTPTemporaryError as e:
        assert e.response == "411 no such newsgroup"

    try:
        s.group("perm.error")
        assert False
    except nntplib.NNTPPermanentError as e:
        assert e.response == "502 access denied"

    try:
        s.group("proto.error")
        assert False
    except nntplib.NNTPProtocolError as e:
        assert e.response == "999 bogus protocol"

    try:
        s.group("bad.reply")
        assert False
    except nntplib.NNTPReplyError as e:
        assert e.response == "200 unexpected non-211 reply"

    # help, stat, next, last
    resp, help_lines = s.help()
    assert help_lines == ["GROUP", "ARTICLE", "QUIT"]
    assert s.stat(10) == ("223 10 <10@example> status", 10, "<10@example>")
    assert s.next() == ("223 11 <11@example> next", 11, "<11@example>")
    assert s.last() == ("223 10 <10@example> last", 10, "<10@example>")

    # head, body (including dot-unstuffing & file=BytesIO), article
    resp, hinfo = s.head(10)
    assert hinfo == nntplib.ArticleInfo(
        10, "<10@example>", [b"From: alice@example", b"Subject: Hello"]
    )
    resp, binfo = s.body(10)
    assert binfo == nntplib.ArticleInfo(
        10,
        "<10@example>",
        [b"First line", b".dot-stuffed line", b"Last line"],
    )
    bio = io.BytesIO()
    resp, binfo_file = s.body(10, file=bio)
    assert binfo_file.lines == []
    assert bio.getvalue() == b"First line\r\n.dot-stuffed line\r\nLast line\r\n"

    resp, ainfo = s.article(10)
    assert ainfo.lines == [b"From: alice@example", b"", b"Body text"]

    # slave, xhdr, over, xover, date
    assert s.slave().startswith("202")
    resp, xh = s.xhdr("subject", "10-11")
    assert xh == [("10", "Hello"), ("11", "World")]

    resp, ov = s.over((10, 11))
    assert len(ov) == 1 and ov[0][0] == 10
    assert ov[0][1]["subject"] == "Hello"
    assert ov[0][1]["xref"] == "mock comp.lang.python:10"

    resp, xov = s.xover(10, 11)
    assert xov == ov

    resp, dt = s.date()
    assert resp == "111 20240315102030"
    assert dt == datetime.datetime(2024, 3, 15, 10, 20, 30)

    # post (with dot-stuffing) & ihave
    post_resp = s.post(b"From: a@b\nSubject: Hi\n\n.leading-dot\nhello\n")
    assert post_resp == "240 article posted ok"
    ihave_resp = s.ihave("<msg@ex>", [b"From: a@b\r\n", b"\r\n", b"body\r\n"])
    assert ihave_resp == "235 article transferred ok"

    # login
    s.login(user="alice", password="secret", usenetrc=False)
    try:
        s.login(user=None, password=None, usenetrc=False)
        assert False
    except ValueError:
        pass

_t.join(timeout=5)
assert not _errs, f"NNTP server errors: {_errs!r}"
assert _nntp_posted == [
    [
        b"From: a@b\r\n",
        b"Subject: Hi\r\n",
        b"\r\n",
        b"..leading-dot\r\n",
        b"hello\r\n",
    ]
]
assert _nntp_ihave == [[b"From: a@b\r\n", b"\r\n", b"body\r\n"]]
print("nntplib_loopback_ok")

# ===========================================================================
# 6. nntplib.NNTP_SSL & starttls smoke test with local ECDSA test cert
# ===========================================================================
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

_NNTP_TLS_SERVER_CODE = r'''
import select
import socket
import ssl
import sys

cert_file, key_file = sys.argv[1], sys.argv[2]
srv_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
srv_ctx.load_cert_chain(certfile=cert_file, keyfile=key_file)

ssl_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
ssl_srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
ssl_srv.bind(("127.0.0.1", 0))
ssl_srv.listen(4)
ssl_port = ssl_srv.getsockname()[1]

stls_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
stls_srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
stls_srv.bind(("127.0.0.1", 0))
stls_srv.listen(4)
stls_port = stls_srv.getsockname()[1]

sys.stdout.write(f"READY {ssl_port} {stls_port}\n")
sys.stdout.flush()

def serve_tls(tls_conn, caps_lines):
    f = tls_conn.makefile("rwb")
    try:
        while True:
            ln = f.readline()
            if not ln:
                break
            cmd = ln.decode("utf-8").strip().upper()
            if cmd == "CAPABILITIES":
                f.write(("101 Caps:\r\n" + "\r\n".join(caps_lines) + "\r\n.\r\n").encode("utf-8"))
                f.flush()
            elif cmd == "QUIT":
                f.write(b"205 bye\r\n")
                f.flush()
                break
    finally:
        f.close()

handled = 0
while handled < 2:
    readable, _, _ = select.select([ssl_srv, stls_srv], [], [], 10.0)
    if not readable:
        break
    for s in readable:
        conn, _ = s.accept()
        handled += 1
        with conn:
            conn.settimeout(10)
            if s is ssl_srv:
                with srv_ctx.wrap_socket(conn, server_side=True) as tls_conn:
                    f = tls_conn.makefile("rwb")
                    f.write(b"200 TLS NNTP ready\r\n")
                    f.flush()
                    f.close()
                    serve_tls(tls_conn, ["VERSION 2"])
            else:
                f = conn.makefile("rwb")
                f.write(b"200 STARTTLS NNTP ready\r\n")
                f.flush()
                while True:
                    ln = f.readline()
                    if not ln:
                        break
                    cmd = ln.decode("utf-8").strip().upper()
                    if cmd == "CAPABILITIES":
                        f.write(b"101 Caps:\r\nVERSION 2\r\nSTARTTLS\r\n.\r\n")
                        f.flush()
                    elif cmd == "STARTTLS":
                        f.write(b"382 Continue with TLS negotiation\r\n")
                        f.flush()
                        f.close()
                        with srv_ctx.wrap_socket(conn, server_side=True) as tls_conn:
                            serve_tls(tls_conn, ["VERSION 2", "READER"])
                        break
                    elif cmd == "QUIT":
                        f.write(b"205 bye\r\n")
                        f.flush()
                        f.close()
                        break

ssl_srv.close()
stls_srv.close()
'''

with tempfile.TemporaryDirectory() as _tmpdir:
    _ca = os.path.join(_tmpdir, "ca.pem")
    _cert = os.path.join(_tmpdir, "srv.pem")
    _key = os.path.join(_tmpdir, "srv.key")
    with open(_ca, "w", encoding="ascii") as _f:
        _f.write(TEST_CA_CERT_PEM)
    with open(_cert, "w", encoding="ascii") as _f:
        _f.write(TEST_SERVER_CERT_PEM)
    with open(_key, "w", encoding="ascii") as _f:
        _f.write(TEST_SERVER_KEY_PEM)

    _cli_ctx = ssl.create_default_context(cafile=_ca)
    with subprocess.Popen(
        [sys.executable, "-c", _NNTP_TLS_SERVER_CODE, _cert, _key],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as _tls_proc:
        _ready = _tls_proc.stdout.readline().decode("ascii").strip()
        assert _ready.startswith("READY "), f"unexpected TLS server line: {_ready!r}"
        _, _ssl_p, _stls_p = _ready.split()
        _ssl_port = int(_ssl_p)
        _stls_port = int(_stls_p)

        with nntplib.NNTP_SSL(
            "127.0.0.1", _ssl_port, ssl_context=_cli_ctx, timeout=5
        ) as ss:
            assert ss.getwelcome() == "200 TLS NNTP ready"
            assert ss.nntp_version == 2
            assert isinstance(ss.sock, ssl.SSLSocket)

        with nntplib.NNTP("127.0.0.1", _stls_port, timeout=5) as s2:
            assert "STARTTLS" in s2.getcapabilities()
            assert not s2.tls_on
            s2.starttls(context=_cli_ctx)
            assert s2.tls_on
            assert "READER" in s2.getcapabilities()
            assert isinstance(s2.sock, ssl.SSLSocket)
            try:
                s2.starttls(context=_cli_ctx)
                assert False
            except ValueError:
                pass
        _tls_proc.wait(timeout=10)
        _stderr = _tls_proc.stderr.read().decode("utf-8", errors="replace")
        assert _tls_proc.returncode == 0, f"TLS server failed: {_stderr}"
    print("nntplib_ssl_ok")

print("telnetlib_nntplib_all_ok")
