"""CPython 3.12.3 differential parity tests for logging.config and logging.handlers gaps (#3934)."""

import contextlib
import io
import json
import logging
import logging.config
import logging.handlers
import os
import re
import socket
import struct
import sys
import tempfile
import threading
import types


def _reset_logging():
    root = logging.getLogger()
    for h in list(root.handlers):
        root.removeHandler(h)
        try:
            h.close()
        except Exception:
            pass
    root.setLevel(logging.WARNING)


def _send_config_payload(port, data):
    framed = struct.pack(">L", len(data)) + data
    with socket.create_connection(("127.0.0.1", port), timeout=5) as s:
        s.sendall(framed)


# ===========================================================================
# 0. Issue #3934 reproducer checks
# ===========================================================================
print("=== 0. reproducer ===")
assert callable(logging.config.listen) and callable(logging.config.stopListening)
assert hasattr(logging.config.BaseConfigurator, "CONVERT_PATTERN")
assert hasattr(logging.handlers, "NTEventLogHandler")
assert hasattr(logging.handlers.BaseRotatingHandler, "namer")
assert hasattr(logging.handlers.BaseRotatingHandler, "rotator")
assert hasattr(logging.handlers.SysLogHandler, "createSocket")
print("reproducer: ok")


# ===========================================================================
# 1. logging.config constants & BaseConfigurator attributes/patterns
# ===========================================================================
print("=== 1. BaseConfigurator patterns & attrs ===")
print("DEFAULT_LOGGING_CONFIG_PORT:", logging.config.DEFAULT_LOGGING_CONFIG_PORT)
print("_listener initially:", logging.config._listener)

BC = logging.config.BaseConfigurator
print("CONVERT_PATTERN:", isinstance(BC.CONVERT_PATTERN, re.Pattern), BC.CONVERT_PATTERN.pattern)
print("WORD_PATTERN:", isinstance(BC.WORD_PATTERN, re.Pattern), BC.WORD_PATTERN.pattern)
print("DOT_PATTERN:", isinstance(BC.DOT_PATTERN, re.Pattern), BC.DOT_PATTERN.pattern)
print("INDEX_PATTERN:", isinstance(BC.INDEX_PATTERN, re.Pattern), BC.INDEX_PATTERN.pattern)
print("DIGIT_PATTERN:", isinstance(BC.DIGIT_PATTERN, re.Pattern), BC.DIGIT_PATTERN.pattern)
print("value_converters:", sorted(BC.value_converters.items()))
print("importer is __import__:", BC.importer is __import__)
print("instance importer is __import__:", BC({}).importer is __import__)
print("importer works:", BC.importer("math").floor(3.7))

m_conv = BC.CONVERT_PATTERN.match("ext://sys.stdout")
print("CONVERT_PATTERN match:", m_conv.groupdict())
print("CONVERT_PATTERN non-match:", BC.CONVERT_PATTERN.match("EXT://sys.stdout"))
print("WORD_PATTERN match:", BC.WORD_PATTERN.match("  foo  ").groups())
print("DOT_PATTERN match:", BC.DOT_PATTERN.match(".  bar ").groups())
print("INDEX_PATTERN match:", BC.INDEX_PATTERN.match("[ 42 ] ").groups())
print("DIGIT_PATTERN match:", bool(BC.DIGIT_PATTERN.match("123")), bool(BC.DIGIT_PATTERN.match("12a")))

# cfg_convert using patterns (including whitespace) & custom value_converters subclass
class CustomConfigurator(BC):
    value_converters = dict(BC.value_converters, upper="upper_convert")

    def upper_convert(self, value):
        return value.upper()


cc = CustomConfigurator(
    {
        "root_item": {"items": ["zero", "one", "two"], "named": {"k": "v"}},
        "spaced": "cfg://  root_item . items [ 2 ] ",
        "named_idx": "cfg://root_item[named].k",
        "up": "upper://hello_world",
    }
)
print("spaced cfg_convert:", cc.config["spaced"])
print("named_idx cfg_convert:", cc.config["named_idx"])
print("custom value_converters:", cc.config["up"])


# ===========================================================================
# 2. logging.config.listen() and stopListening() (JSON, INI, verify)
# ===========================================================================
print("=== 2. listen & stopListening ===")
# Calling stopListening when idle is a safe no-op
logging.config.stopListening()

t = logging.config.listen(0)
print("is Thread:", isinstance(t, threading.Thread), "initial port:", t.port, "ready before start:", t.ready.is_set())
t.start()
try:
    assert t.ready.wait(timeout=5), "listener did not become ready"
    print("started port > 0:", t.port > 0, "has _listener:", logging.config._listener is not None)

    target_logger = logging.getLogger("listen.json.target")
    target_logger.setLevel(logging.WARNING)
    target_logger.propagate = False

    # 2a. JSON dictConfig payload over loopback TCP
    t.ready.clear()
    json_cfg = json.dumps(
        {
            "version": 1,
            "disable_existing_loggers": False,
            "loggers": {
                "listen.json.target": {
                    "level": "DEBUG",
                }
            },
        }
    ).encode("utf-8")
    _send_config_payload(t.port, json_cfg)
    assert t.ready.wait(timeout=5), "JSON config was not processed"
    print("after JSON update level:", target_logger.level == logging.DEBUG)

    # 2b. INI fileConfig payload over loopback TCP
    t.ready.clear()
    ini_cfg = b"""\
[loggers]
keys=root,ini_sample

[handlers]
keys=nullh

[formatters]
keys=simple

[logger_root]
level=WARNING
handlers=nullh

[logger_ini_sample]
level=ERROR
handlers=nullh
qualname=listen.ini.target
propagate=0

[handler_nullh]
class=NullHandler
level=DEBUG
formatter=simple
args=()

[formatter_simple]
format=%(levelname)s:%(message)s
"""
    _send_config_payload(t.port, ini_cfg)
    assert t.ready.wait(timeout=5), "INI config was not processed"
    ini_logger = logging.getLogger("listen.ini.target")
    print(
        "after INI update:",
        ini_logger.level == logging.ERROR,
        ini_logger.propagate == 0,
        len(ini_logger.handlers) == 1,
    )
finally:
    logging.config.stopListening()
    t.join(timeout=5)
print("after stopListening:", t.is_alive(), logging.config._listener)

# 2c. listen() with verify callback (rejection + transformation)
seen_verify = []


def _verify_cb(data):
    seen_verify.append(data[:6])
    if data.startswith(b"VALID:"):
        return data[6:]
    return None


t2 = logging.config.listen(port=0, verify=_verify_cb)
t2.start()
try:
    assert t2.ready.wait(timeout=5), "verify listener did not become ready"
    vlogger = logging.getLogger("listen.verify.target")
    vlogger.setLevel(logging.WARNING)

    # Rejected payload -> level remains WARNING
    t2.ready.clear()
    bad_payload = b"BAD!!:" + json.dumps(
        {
            "version": 1,
            "disable_existing_loggers": False,
            "loggers": {"listen.verify.target": {"level": "DEBUG"}},
        }
    ).encode("utf-8")
    _send_config_payload(t2.port, bad_payload)
    assert t2.ready.wait(timeout=5), "rejected payload not processed"
    print("after rejected payload level unchanged:", vlogger.level == logging.WARNING)

    # Accepted & transformed payload -> level changes to INFO
    t2.ready.clear()
    good_payload = b"VALID:" + json.dumps(
        {
            "version": 1,
            "disable_existing_loggers": False,
            "loggers": {"listen.verify.target": {"level": "INFO"}},
        }
    ).encode("utf-8")
    _send_config_payload(t2.port, good_payload)
    assert t2.ready.wait(timeout=5), "accepted payload not processed"
    print("after accepted payload level changed:", vlogger.level == logging.INFO)
    print("verify saw headers:", seen_verify)
finally:
    logging.config.stopListening()
    t2.join(timeout=5)
print("t2 stopped:", not t2.is_alive(), logging.config._listener is None)


# ===========================================================================
# 3. logging.handlers.NTEventLogHandler
# ===========================================================================
print("=== 3. NTEventLogHandler ===")
print("issubclass Handler:", issubclass(logging.handlers.NTEventLogHandler, logging.Handler))

# 3a. Without win32evtlog / win32evtlogutil installed
saved_welu = sys.modules.get("win32evtlogutil", None)
saved_wel = sys.modules.get("win32evtlog", None)
sys.modules["win32evtlogutil"] = None
sys.modules["win32evtlog"] = None
try:
    out_buf = io.StringIO()
    with contextlib.redirect_stdout(out_buf):
        nth = logging.handlers.NTEventLogHandler("MyApp")
    print("missing pywin32 msg:", out_buf.getvalue().strip())
    print("missing pywin32 _welu:", nth._welu)
    rec = logging.LogRecord("nt", logging.INFO, "f.py", 1, "hello", (), None)
    print("getMessageID:", nth.getMessageID(rec))
    print("getEventCategory:", nth.getEventCategory(rec))
    try:
        nth.getEventType(rec)
        print("getEventType without typemap: NO-ERR")
    except AttributeError:
        print("getEventType without typemap: AttributeError")
    nth.emit(rec)
    nth.close()
finally:
    if saved_welu is None:
        sys.modules.pop("win32evtlogutil", None)
    else:
        sys.modules["win32evtlogutil"] = saved_welu
    if saved_wel is None:
        sys.modules.pop("win32evtlog", None)
    else:
        sys.modules["win32evtlog"] = saved_wel

# 3b. With mocked win32evtlogutil & win32evtlog modules
reg_calls = []
report_calls = []


class _AccessDeniedErr(Exception):
    winerror = 5


fake_wel = types.ModuleType("win32evtlog")
fake_wel.EVENTLOG_INFORMATION_TYPE = 4
fake_wel.EVENTLOG_WARNING_TYPE = 2
fake_wel.EVENTLOG_ERROR_TYPE = 1

fake_welu = types.ModuleType("win32evtlogutil")
fake_welu.__file__ = os.path.join("C:", "fake", "win32", "lib", "win32evtlogutil.py")


def _add_source(appname, dllname, logtype):
    reg_calls.append((appname, os.path.basename(dllname), logtype))
    if appname == "DeniedApp":
        raise _AccessDeniedErr("access denied")


def _report_event(appname, event_id, category, event_type, strings):
    report_calls.append((appname, event_id, category, event_type, strings))


fake_welu.AddSourceToRegistry = _add_source
fake_welu.ReportEvent = _report_event

sys.modules["win32evtlog"] = fake_wel
sys.modules["win32evtlogutil"] = fake_welu
try:
    nth2 = logging.handlers.NTEventLogHandler("DemoApp")
    nth2.setFormatter(logging.Formatter("%(levelname)s:%(message)s"))
    print("reg_calls:", reg_calls)
    print("deftype:", nth2.deftype)
    print(
        "typemap:",
        nth2.typemap[logging.DEBUG],
        nth2.typemap[logging.INFO],
        nth2.typemap[logging.WARNING],
        nth2.typemap[logging.ERROR],
        nth2.typemap[logging.CRITICAL],
    )
    r_warn = logging.LogRecord("nt", logging.WARNING, "f.py", 1, "disk low", (), None)
    r_custom = logging.LogRecord("nt", 25, "f.py", 1, "custom", (), None)
    print("event types:", nth2.getEventType(r_warn), nth2.getEventType(r_custom))
    nth2.emit(r_warn)
    print("report_calls:", report_calls)
    nth2.close()

    # Access denied (winerror == 5) is ignored
    nth3 = logging.handlers.NTEventLogHandler("DeniedApp", dllname="custom.dll", logtype="System")
    print("denied app ok:", nth3.appname, nth3.dllname, nth3.logtype)
    nth3.close()
finally:
    sys.modules.pop("win32evtlog", None)
    sys.modules.pop("win32evtlogutil", None)


# ===========================================================================
# 4. BaseRotatingHandler.namer & BaseRotatingHandler.rotator class attrs
# ===========================================================================
print("=== 4. BaseRotatingHandler.namer & rotator ===")
BRH = logging.handlers.BaseRotatingHandler
RFH = logging.handlers.RotatingFileHandler
TRFH = logging.handlers.TimedRotatingFileHandler
print("BRH class attrs:", BRH.namer is None, BRH.rotator is None)
print("in BRH.__dict__:", "namer" in BRH.__dict__, "rotator" in BRH.__dict__)
print("not in RFH/TRFH.__dict__:", "namer" not in RFH.__dict__, "namer" not in TRFH.__dict__)
print("inherited on subclasses:", RFH.namer is None, RFH.rotator is None, TRFH.namer is None, TRFH.rotator is None)

with tempfile.TemporaryDirectory() as tmpdir:
    rot_log = os.path.join(tmpdir, "rot.log")
    rh = RFH(rot_log, maxBytes=10, backupCount=2, encoding="utf-8")
    print("instance __dict__ has namer/rotator:", "namer" in rh.__dict__, "rotator" in rh.__dict__)

    namer_seen = []
    rotator_seen = []

    def _my_namer(default_name):
        namer_seen.append(os.path.basename(default_name))
        return default_name + ".custom"

    def _my_rotator(source, dest):
        rotator_seen.append((os.path.basename(source), os.path.basename(dest)))
        with open(source, "rb") as sf, open(dest, "wb") as df:
            df.write(b"ROTATED:" + sf.read())
        os.remove(source)

    rh.namer = _my_namer
    rh.rotator = _my_rotator
    rh.setFormatter(logging.Formatter("%(message)s"))
    rh.emit(logging.LogRecord("r", logging.INFO, "", 0, "0123456789", (), None))
    rh.emit(logging.LogRecord("r", logging.INFO, "", 0, "abcdefghij", (), None))
    rh.close()

    print("namer_seen:", namer_seen)
    print("rotator_seen:", rotator_seen)
    with open(rot_log + ".1.custom", "rb") as f:
        print("rotated content:", f.read().strip())


# ===========================================================================
# 5. SysLogHandler.createSocket() (UDP + TCP loopback)
# ===========================================================================
print("=== 5. SysLogHandler.createSocket ===")
SLH = logging.handlers.SysLogHandler
print("facility_names extras:", SLH.facility_names["security"], SLH.facility_names["console"], SLH.facility_names["ntp"], SLH.facility_names["solaris-cron"])

# 5a. UDP loopback + close + createSocket recreate
udp_srv = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
udp_srv.bind(("127.0.0.1", 0))
udp_srv.settimeout(5.0)
udp_port = udp_srv.getsockname()[1]
try:
    sh_udp = SLH(address=("127.0.0.1", udp_port))
    sh_udp.setFormatter(logging.Formatter("%(message)s"))
    print("udp init:", sh_udp.unixsocket, sh_udp.socktype == socket.SOCK_DGRAM, sh_udp.socket is not None)
    sh_udp.emit(logging.LogRecord("s", logging.INFO, "", 0, "udp-one", (), None))
    pkt1, _ = udp_srv.recvfrom(4096)
    print("udp pkt1:", pkt1)

    sh_udp.close()
    print("after close socket is None:", sh_udp.socket is None)
    sh_udp.createSocket()
    print("after createSocket socket recreated:", sh_udp.socket is not None)
    sh_udp.emit(logging.LogRecord("s", logging.WARNING, "", 0, "udp-two", (), None))
    pkt2, _ = udp_srv.recvfrom(4096)
    print("udp pkt2:", pkt2)
    sh_udp.close()
finally:
    udp_srv.close()

# 5b. TCP loopback via createSocket(socktype=SOCK_STREAM)
tcp_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
tcp_srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
tcp_srv.bind(("127.0.0.1", 0))
tcp_srv.listen(1)
tcp_srv.settimeout(5.0)
tcp_port = tcp_srv.getsockname()[1]
received_tcp = []


def _tcp_accept():
    conn, _ = tcp_srv.accept()
    with conn:
        conn.settimeout(5.0)
        data = conn.recv(4096)
        received_tcp.append(data)


accept_t = threading.Thread(target=_tcp_accept)
accept_t.start()
try:
    sh_tcp = SLH(address=("127.0.0.1", tcp_port), socktype=socket.SOCK_STREAM)
    sh_tcp.setFormatter(logging.Formatter("%(message)s"))
    print("tcp init:", sh_tcp.unixsocket, sh_tcp.socktype == socket.SOCK_STREAM, sh_tcp.socket is not None)
    sh_tcp.emit(logging.LogRecord("s", logging.ERROR, "", 0, "tcp-msg", (), None))
    sh_tcp.close()
    accept_t.join(timeout=5)
    print("tcp received:", received_tcp)
finally:
    tcp_srv.close()

_reset_logging()
print("DONE")
