"""Comprehensive CPython 3.12.3 parity tests for native Rust `logging` (issue #3662)."""

import collections.abc
import io
import logging
import logging.config
import logging.handlers
import os
import pickle
import sys
import tempfile
import time
import warnings


# ===========================================================================
# 1. Level constants, getLevelName, getLevelNamesMapping, addLevelName
# ===========================================================================
print("=== 1. levels ===")
print(
    logging.CRITICAL,
    logging.FATAL,
    logging.ERROR,
    logging.WARNING,
    logging.WARN,
    logging.INFO,
    logging.DEBUG,
    logging.NOTSET,
    logging.BASIC_FORMAT,
)
orig_map = logging.getLevelNamesMapping()
print("level map keys:", sorted(orig_map.keys()))
orig_map["TEMP_MUT"] = 999
print("copy isolated:", "TEMP_MUT" not in logging.getLevelNamesMapping())

logging.addLevelName(15, "VERBOSE")
print(
    "custom level:",
    logging.getLevelName(15),
    logging.getLevelName("VERBOSE"),
    logging.getLevelNamesMapping().get("VERBOSE"),
    logging.getLevelName(77),
)


# ===========================================================================
# 2. Logger hierarchy, PlaceHolder promotion, getChild, getChildren, __reduce__
# ===========================================================================
print("=== 2. hierarchy & reduce ===")
leaf = logging.getLogger("nat_a.nat_b.nat_c")
print("leaf parent initially:", leaf.parent.name)
print(
    "placeholders created:",
    isinstance(logging.Logger.manager.loggerDict["nat_a"], logging.PlaceHolder),
    isinstance(logging.Logger.manager.loggerDict["nat_a.nat_b"], logging.PlaceHolder),
)

top_a = logging.getLogger("nat_a")
print("after nat_a:", top_a.parent is logging.root, leaf.parent is top_a)
print("nat_a direct children (placeholder skipped):", sorted(c.name for c in top_a.getChildren()))

mid_b = logging.getLogger("nat_a.nat_b")
print("after nat_a.nat_b:", mid_b.parent is top_a, leaf.parent is mid_b)
print("nat_a children now:", sorted(c.name for c in top_a.getChildren()))
print("nat_a.nat_b children:", sorted(c.name for c in mid_b.getChildren()))

sib_d = mid_b.getChild("nat_d")
print("getChild:", sib_d.name, sib_d.parent is mid_b)
print("mid_b children with sibling:", sorted(c.name for c in mid_b.getChildren()))

# Effective level, isEnabledFor, disabled, logging.disable
top_a.setLevel(logging.INFO)
print("effective levels:", top_a.getEffectiveLevel(), mid_b.getEffectiveLevel(), leaf.getEffectiveLevel())
print("enabled:", leaf.isEnabledFor(logging.DEBUG), leaf.isEnabledFor(logging.INFO))
leaf.disabled = True
print("disabled leaf:", leaf.isEnabledFor(logging.CRITICAL))
leaf.disabled = False

logging.disable(logging.WARNING)
print("global disable WARNING:", top_a.isEnabledFor(logging.WARNING), top_a.isEnabledFor(logging.ERROR))
logging.disable(logging.NOTSET)
print("global disable reset:", top_a.isEnabledFor(logging.INFO))

# Pickling / __reduce__ on Logger and RootLogger
r_fn, r_args = logging.root.__reduce__()
l_fn, l_args = leaf.__reduce__()
print("root reduce:", r_fn is logging.getLogger, r_args)
print("logger reduce:", l_fn is logging.getLogger, l_args)
print("pickle roundtrip root:", pickle.loads(pickle.dumps(logging.root)) is logging.root)
print("pickle roundtrip leaf:", pickle.loads(pickle.dumps(leaf)) is leaf)

unregistered = logging.Logger("unregistered_standalone")
try:
    unregistered.__reduce__()
    print("unregistered reduce: UNEXPECTED OK")
except pickle.PicklingError as exc:
    print("unregistered reduce PicklingError:", str(exc))


# ===========================================================================
# 3. Formatter (%, {, $), defaults, validate, formatException/Stack, subclasses
# ===========================================================================
print("=== 3. Formatter & BufferingFormatter ===")
rec = logging.LogRecord(
    "svc.api",
    logging.WARNING,
    "/app/server.py",
    88,
    "code=%d msg=%s",
    (503, "busy"),
    None,
    func="handle_req",
    sinfo="Stack (most recent call last):\n  File \"/app/server.py\", line 88",
    ignored_extra_kw=123,
)
rec.created = 1700000000.456
rec.msecs = 456.0

fmt_pct = logging.Formatter(
    "%(asctime)s [%(levelname)s] %(name)s %(region)s: %(message)s",
    defaults={"region": "us-east"},
)
fmt_pct.converter = time.gmtime
print("pct formatted:", repr(fmt_pct.format(rec)))

fmt_brace = logging.Formatter(
    "{levelname}|{name}|{region}|{message}",
    style="{",
    defaults={"region": "eu-west"},
)
print("brace formatted:", repr(fmt_brace.format(rec)))

fmt_dollar = logging.Formatter(
    "$levelname:${name}:${region}:$message",
    style="$",
    defaults={"region": "ap-ne"},
)
print("dollar formatted:", repr(fmt_dollar.format(rec)))

# Validation errors for all 3 styles + bad style
for spec in [
    {"fmt": "literal only", "style": "%"},
    {"fmt": "literal only", "style": "{"},
    {"fmt": "literal only", "style": "$"},
    {"fmt": "bad $ here", "style": "$"},
    {"fmt": "{message!q}", "style": "{"},
    {"fmt": "%(message)s", "style": "!"},
]:
    try:
        logging.Formatter(**spec)
        print("UNEXPECTED VALID:", spec)
    except ValueError:
        print("invalid rejected:", spec["style"], spec["fmt"])

# Custom Formatter subclass overriding formatTime & formatStack
class CustomFormatter(logging.Formatter):
    def formatTime(self, record, datefmt=None):
        return "FIXED-TIME"

    def formatStack(self, stack_info):
        return f"STACK[{stack_info.splitlines()[0]}]"

cfmt = CustomFormatter("%(asctime)s %(message)s")
print("custom formatter:", repr(cfmt.format(rec)))

# formatException directly
try:
    int("not_an_int")
except ValueError:
    ei = sys.exc_info()
    exc_text = logging.Formatter().formatException(ei)
    print("formatException has ValueError:", "ValueError:" in exc_text, not exc_text.endswith("\n"))

# BufferingFormatter
class BracketBufferingFormatter(logging.BufferingFormatter):
    def formatHeader(self, records):
        return f"<batch n={len(records)}>\n"

    def formatFooter(self, records):
        return "</batch>\n"

r_a = logging.LogRecord("b", logging.INFO, "a.py", 1, "one", (), None)
r_b = logging.LogRecord("b", logging.ERROR, "a.py", 2, "two", (), None)
bf = BracketBufferingFormatter(logging.Formatter("%(levelname)s:%(message)s\n"))
print("buf empty:", repr(bf.format([])))
print("buf batch:", repr(bf.format([r_a, r_b])))


# ===========================================================================
# 4. Filter, callable filters, record replacement
# ===========================================================================
print("=== 4. Filter & Filterer ===")
flt = logging.Filter("alpha.beta")
for candidate in ("alpha.beta", "alpha.beta.gamma", "alpha.beta2", "alpha", "x.alpha.beta"):
    r = logging.LogRecord(candidate, logging.INFO, "f.py", 1, "m", (), None)
    print("prefix filter:", candidate, flt.filter(r))

f_buf = io.StringIO()
f_handler = logging.StreamHandler(f_buf)
f_handler.setFormatter(logging.Formatter("%(name)s:%(message)s"))
f_handler.addFilter(lambda r: "skip_h" not in r.getMessage())

class RewriteFilter(logging.Filter):
    def filter(self, record):
        if record.msg == "rewrite_me":
            return logging.LogRecord(
                record.name, record.levelno, record.pathname, record.lineno, "REWRITTEN", (), None
            )
        return "skip_l" not in record.getMessage()

f_logger = logging.getLogger("nat_flt")
f_logger.propagate = False
f_logger.setLevel(logging.DEBUG)
f_logger.addHandler(f_handler)
f_logger.addFilter(RewriteFilter())

f_logger.info("keep")
f_logger.info("skip_l msg")
f_logger.info("skip_h msg")
f_logger.info("rewrite_me")
print("filtered output:", repr(f_buf.getvalue()))


# ===========================================================================
# 5. Handlers: StreamHandler, FileHandler, NullHandler, custom Handler, names
# ===========================================================================
print("=== 5. Handlers ===")
s_buf = io.StringIO()
sh = logging.StreamHandler(s_buf)
sh.name = "nat_stream_h"
print(
    "handler registry:",
    sh.name,
    sh.get_name(),
    logging.getHandlerByName("nat_stream_h") is sh,
    "nat_stream_h" in logging.getHandlerNames(),
)
sh.close()
print("after close unregistered:", logging.getHandlerByName("nat_stream_h") is None)

# FileHandler with delay=True and encoding='utf-8'
with tempfile.TemporaryDirectory() as tmpdir:
    fpath = os.path.join(tmpdir, "native_delayed.log")
    fh = logging.FileHandler(fpath, mode="w", encoding="utf-8", delay=True)
    fh.setFormatter(logging.Formatter("%(levelname)s:%(message)s"))
    print("delay before emit exists:", os.path.exists(fpath))
    fl = logging.getLogger("nat_file_l")
    fl.propagate = False
    fl.setLevel(logging.DEBUG)
    fl.addHandler(fh)
    fl.info("hello \u3053\u3093\u306b\u3061\u306f")
    print("delay after emit exists:", os.path.exists(fpath))
    fh.close()
    fl.removeHandler(fh)
    with open(fpath, "r", encoding="utf-8") as fp:
        print("file contents:", repr(fp.read()))

# NullHandler
nh = logging.NullHandler()
print("null handler lock:", nh.lock is None)

# Custom Handler subclass + handleError receiving live sys.exc_info()
captured_exc_types = []

class FailingStreamHandler(logging.StreamHandler):
    def emit(self, record):
        super().emit(record)

    def handleError(self, record):
        t, v, tb = sys.exc_info()
        captured_exc_types.append((t.__name__ if t else None, isinstance(v, Exception), tb is not None))

class BrokenStream:
    def write(self, _msg):
        raise RuntimeError("disk full")

    def flush(self):
        pass

fail_logger = logging.getLogger("nat_fail_l")
fail_logger.propagate = False
fail_logger.setLevel(logging.DEBUG)
fail_logger.addHandler(FailingStreamHandler(BrokenStream()))
fail_logger.error("trigger handleError")
print("handleError exc_info:", captured_exc_types)


# ===========================================================================
# 6. LoggerAdapter
# ===========================================================================
print("=== 6. LoggerAdapter ===")
ad_buf = io.StringIO()
ad_h = logging.StreamHandler(ad_buf)
ad_h.setFormatter(logging.Formatter("[%(tenant)s] %(levelname)s:%(message)s"))
ad_l = logging.getLogger("nat_adapter_l")
ad_l.propagate = False
ad_l.setLevel(logging.WARNING)
ad_l.addHandler(ad_h)

ad = logging.LoggerAdapter(ad_l, {"tenant": "acme"})
print(
    "adapter props:",
    ad.name,
    ad.getEffectiveLevel(),
    ad.isEnabledFor(logging.INFO),
    ad.isEnabledFor(logging.WARNING),
    ad.hasHandlers(),
    ad.manager is ad_l.manager,
)
ad.info("dropped")
ad.warning("kept %d", 7)
ad.setLevel(logging.DEBUG)
ad.debug("now kept")
print("adapter output:", repr(ad_buf.getvalue()))


# ===========================================================================
# 7. LogRecord Mapping args, extra, custom factory, makeLogRecord, exc_info=True
# ===========================================================================
print("=== 7. LogRecord & factory ===")
class SmallMapping(collections.abc.Mapping):
    def __init__(self, data):
        self._data = data

    def __getitem__(self, key):
        return self._data[key]

    def __iter__(self):
        return iter(self._data)

    def __len__(self):
        return len(self._data)

r_map = logging.LogRecord("m", logging.INFO, "m.py", 1, "%(a)s-%(b)d", (SmallMapping({"a": "ok", "b": 4}),), None)
print("mapping getMessage:", r_map.getMessage())

orig_fac = logging.getLogRecordFactory()
def tagged_factory(*args, **kwargs):
    r = orig_fac(*args, **kwargs)
    r.tag = "NATIVE"
    return r

logging.setLogRecordFactory(tagged_factory)
try:
    made = logging.makeLogRecord({"name": "mk", "msg": "hi %s", "args": ("you",), "levelno": logging.INFO})
    print("makeLogRecord custom factory:", made.tag, made.name, made.getMessage())

    ex_buf = io.StringIO()
    ex_h = logging.StreamHandler(ex_buf)
    ex_h.setFormatter(logging.Formatter("%(tag)s|%(user)s|%(message)s"))
    ex_l = logging.getLogger("nat_extra_l")
    ex_l.propagate = False
    ex_l.setLevel(logging.DEBUG)
    ex_l.addHandler(ex_h)
    try:
        raise ValueError("bad value")
    except ValueError:
        ex_l.error("failed", extra={"user": "bob"}, exc_info=True)
    out = ex_buf.getvalue()
    print("factory+extra+exc:", "NATIVE|bob|failed" in out, "ValueError: bad value" in out)
finally:
    logging.setLogRecordFactory(orig_fac)


# ===========================================================================
# 8. basicConfig, captureWarnings, logging.handlers & logging.config interop
# ===========================================================================
print("=== 8. basicConfig, warnings, handlers/config interop ===")
bc_buf = io.StringIO()
logging.basicConfig(stream=bc_buf, format="{levelname}:{message}", style="{", level=logging.INFO, force=True)
logging.info("via basicConfig")
print("basicConfig output:", repr(bc_buf.getvalue()))

try:
    logging.basicConfig(stream=io.StringIO(), filename="conflict.log", force=True)
except ValueError as exc:
    print("basicConfig conflict:", str(exc))

# captureWarnings
cw_buf = io.StringIO()
cw_l = logging.getLogger("py.warnings")
cw_l.handlers.clear()
cw_l.propagate = False
cw_l.setLevel(logging.DEBUG)
cw_l.addHandler(logging.StreamHandler(cw_buf))
logging.captureWarnings(True)
try:
    with warnings.catch_warnings():
        warnings.simplefilter("always")
        warnings.warn("native warning test", UserWarning)
finally:
    logging.captureWarnings(False)
print("captureWarnings ok:", "UserWarning: native warning test" in cw_buf.getvalue())

# logging.handlers.MemoryHandler + logging.config.dictConfig interop
dc_buf = io.StringIO()
logging.config.dictConfig(
    {
        "version": 1,
        "disable_existing_loggers": False,
        "formatters": {"f": {"format": "%(levelname)s|%(name)s|%(message)s"}},
        "handlers": {
            "dst": {"class": "logging.StreamHandler", "stream": dc_buf, "formatter": "f"},
            "mem": {
                "class": "logging.handlers.MemoryHandler",
                "capacity": 5,
                "flushLevel": logging.ERROR,
                "target": "dst",
            },
        },
        "loggers": {
            "nat_dc": {"level": "DEBUG", "handlers": ["mem"], "propagate": False},
        },
    }
)
dcl = logging.getLogger("nat_dc")
dcl.info("buffered")
print("before flush:", repr(dc_buf.getvalue()))
dcl.error("flushed")
print("after flush:", dc_buf.getvalue().strip().splitlines())

# Reset root handlers cleanly
for h in list(logging.root.handlers):
    logging.root.removeHandler(h)
    h.close()


# ===========================================================================
# 9. __all__, metadata, and docstrings
# ===========================================================================
print("=== 9. __all__ & docstrings ===")
print(
    "metadata:",
    isinstance(logging.__author__, str),
    logging.__status__,
    logging.__version__,
    logging.__date__,
)
print("all exported exist:", all(hasattr(logging, name) for name in logging.__all__))
print("module doc:", bool(logging.__doc__ and "Logging package" in logging.__doc__))
for obj in (
    logging.LogRecord,
    logging.Formatter,
    logging.BufferingFormatter,
    logging.Filter,
    logging.Filterer,
    logging.Handler,
    logging.StreamHandler,
    logging.FileHandler,
    logging.NullHandler,
    logging.PlaceHolder,
    logging.Manager,
    logging.Logger,
    logging.RootLogger,
    logging.LoggerAdapter,
    logging.getLogger,
    logging.basicConfig,
    logging.getLevelName,
    logging.addLevelName,
    logging.shutdown,
    logging.captureWarnings,
):
    assert isinstance(obj.__doc__, str) and len(obj.__doc__.strip()) > 0, f"missing doc on {obj}"
print("docstrings ok")
