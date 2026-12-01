"""CPython 3.12 parity tests for email.policy and email._policybase (issue #3619)."""

import abc
import email
import email._policybase as policybase
import email.charset
import email.contentmanager
import email.errors
import email.header
import email.headerregistry
import email.message
import email.policy
import email.utils
import inspect
import re
import sys
from email import policy as policy_module
from email._policybase import Compat32, Policy, compat32
from email.errors import HeaderParseError, MessageDefect
from email.policy import EmailPolicy, HTTP, SMTP, SMTPUTF8, default, strict

P = email.policy
PB = email._policybase


def show(label, value):
    print(label, re.sub(r"0x[0-9a-fA-F]+", "0xADDR", repr(value)))


def raises_type(label, exc_type, func, *args, **kwargs):
    # Argument-binding errors of native methods use the interpreter's own
    # wording, so only the exception type is compared.
    try:
        func(*args, **kwargs)
    except Exception as exc:
        print(label, "raised", type(exc).__name__, exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED")
    else:
        print(label, "returned")


def raises(label, exc_type, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "raised", type(exc).__name__, exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED", exc)
    else:
        print(label, "returned", repr(result))


# --- module surface -------------------------------------------------------

print("policy all", P.__all__)
print("policybase all", PB.__all__)
print("policy names", [n for n in vars(P) if not n.startswith("__")])
print("policybase names", [n for n in vars(PB) if not n.startswith("__")])
print("policy module doc", P.__doc__)
print("policybase module doc", PB.__doc__)
print("same classes", P.Policy is PB.Policy, P.Compat32 is PB.Compat32, P.compat32 is PB.compat32)
print("same helpers", P._extend_docstrings is PB._extend_docstrings, P._has_surrogates is email.utils._has_surrogates)
print("imports", P.HeaderRegistry is email.headerregistry.HeaderRegistry, P.raw_data_manager is email.contentmanager.raw_data_manager, P.EmailMessage is email.message.EmailMessage)
print("policybase imports", PB.abc is abc, PB._charset is email.charset, PB.header is email.header)
print("linesep_splitter", P.linesep_splitter.pattern, P.linesep_splitter.split("a\nb\rc"))
print("modules", P.__name__, PB.__name__, P.__package__, PB.__package__)
print("class modules", Policy.__module__, Compat32.__module__, EmailPolicy.__module__, PB._PolicyBase.__module__)
print("class names", Policy.__name__, Policy.__qualname__, EmailPolicy.__qualname__, Compat32.__qualname__)
print("bases", Policy.__bases__ == (PB._PolicyBase,), Compat32.__bases__ == (Policy,), EmailPolicy.__bases__ == (Policy,))
print("mro", [c.__name__ for c in EmailPolicy.__mro__], [c.__name__ for c in Compat32.__mro__])
print("metaclass", type(Policy) is abc.ABCMeta, type(Compat32) is abc.ABCMeta, type(EmailPolicy) is abc.ABCMeta, type(PB._PolicyBase) is type)
print("abstract", sorted(Policy.__abstractmethods__), sorted(Compat32.__abstractmethods__), sorted(EmailPolicy.__abstractmethods__))

# --- docstrings and signatures --------------------------------------------

print("Policy doc", Policy.__doc__)
print("Compat32 doc", Compat32.__doc__)
print("EmailPolicy doc", EmailPolicy.__doc__)
print("_PolicyBase doc", PB._PolicyBase.__doc__)
ABSTRACT = ("header_source_parse", "header_store_parse", "header_fetch_parse", "fold", "fold_binary")
METHODS = (
    (PB._PolicyBase, ("__init__", "__repr__", "clone", "__setattr__", "__add__")),
    (Policy, ("handle_defect", "register_defect", "header_max_count") + ABSTRACT),
    (Compat32, ("_sanitize_header", "_fold") + ABSTRACT),
    (EmailPolicy, ("__init__", "header_max_count", "_fold") + ABSTRACT),
)
for owner, names in METHODS:
    for name in sorted(names):
        member = vars(owner)[name]
        print("doc", owner.__name__, name, repr(member.__doc__))
        if not (owner is Policy and name in ABSTRACT):
            print("sig", owner.__name__, name, inspect.signature(member))
print("append_doc sig", inspect.signature(PB._append_doc), inspect.signature(PB._extend_docstrings))
print("append_doc", repr(PB._append_doc("one\ntwo\n    ", "+\nadded\n    ")))
print("abstract flags", [getattr(vars(Policy)[n], "__isabstractmethod__", False) for n in sorted(Policy.__abstractmethods__)])

# --- default attribute values ---------------------------------------------

ATTRS = ("max_line_length", "linesep", "cte_type", "raise_on_defect", "mangle_from_", "utf8", "refold_source")
print("verify_generated_headers", hasattr(default, "verify_generated_headers"), hasattr(Policy, "verify_generated_headers"))
for label, pol in (("compat32", compat32), ("default", default), ("strict", strict), ("SMTP", SMTP), ("SMTPUTF8", SMTPUTF8), ("HTTP", HTTP)):
    print(label, [getattr(pol, a, "<missing>") for a in ATTRS])
    print(label, "message_factory", getattr(pol, "message_factory", None) is email.message.EmailMessage)
    show(label + " repr", pol)
    show(label + " dict", vars(pol))
print("class defaults", [getattr(Policy, a, "<missing>") for a in ATTRS])
print("class defaults compat32", [getattr(Compat32, a, "<missing>") for a in ATTRS])
print("class defaults email", [getattr(EmailPolicy, a, "<missing>") for a in ATTRS])
print("content_manager", default.content_manager is email.contentmanager.raw_data_manager, EmailPolicy.content_manager is email.contentmanager.raw_data_manager)
print("header_factory", type(default.header_factory).__name__, default.header_factory is EmailPolicy.header_factory)
print("preset factories", strict.header_factory is default.header_factory, SMTP.header_factory is HTTP.header_factory)
print("instance factories", EmailPolicy().header_factory is EmailPolicy.header_factory, EmailPolicy().header_factory is EmailPolicy().header_factory)
custom_factory = email.headerregistry.HeaderRegistry()
print("explicit factory", EmailPolicy(header_factory=custom_factory).header_factory is custom_factory)
print("presets are EmailPolicy", [type(p).__name__ for p in (default, strict, SMTP, SMTPUTF8, HTTP, compat32)])
print("preset dict keys", list(vars(default)), list(vars(strict)), list(vars(SMTP)), list(vars(SMTPUTF8)), list(vars(HTTP)))

# --- construction, clone, add, immutability -------------------------------

show("compat32 ctor", Compat32(max_line_length=100))
show("email ctor", EmailPolicy(linesep="\r\n", utf8=True, refold_source="none"))
show("kwargs order", EmailPolicy(utf8=True, linesep="\r\n"))
raises("ctor unknown", TypeError, Compat32, bogus=1)
raises("ctor unknown email", TypeError, EmailPolicy, bogus=1)
raises_type("ctor positional", TypeError, Compat32, 1)
raises("abstract Policy", TypeError, Policy)
raises("abstract Policy kw", TypeError, Policy, linesep="x")
raises("clone unknown", TypeError, default.clone, bogus=1)
raises("clone unknown compat32", TypeError, compat32.clone, utf8=True)
raises_type("clone positional", TypeError, default.clone, 1)
show("clone linesep", default.clone(linesep="\r\n"))
show("clone many", default.clone(linesep="\r\n", max_line_length=40, utf8=True, raise_on_defect=True))
show("clone keeps type", type(compat32.clone(linesep="\r\n")).__name__)
show("clone none", default.clone())
print("clone distinct", default.clone() is not default, default.clone().header_factory is default.header_factory)
print("clone mangle", compat32.clone(mangle_from_=False).mangle_from_, compat32.mangle_from_)
show("clone message_factory", default.clone(message_factory=None).message_factory)
show("clone header_factory", default.clone(header_factory=custom_factory).header_factory is custom_factory)
combined = default + SMTP
show("add default+SMTP", combined)
show("add SMTP+default", SMTP + default)
show("add compat32+compat32", compat32 + Compat32(max_line_length=10))
show("add email", EmailPolicy(utf8=True) + EmailPolicy(linesep="\r\n"))
show("add clone", default.clone(max_line_length=60) + HTTP)
print("add types", type(combined).__name__, type(compat32 + compat32).__name__)
raises("add unknown", TypeError, lambda: compat32 + default)
raises("add non-policy", AttributeError, lambda: default + 1)
raises("setattr existing", AttributeError, setattr, default, "linesep", "x")
raises("setattr new", AttributeError, setattr, default, "newattr", 1)
raises("setattr compat32", AttributeError, setattr, compat32, "max_line_length", 5)
raises("setattr class attr", AttributeError, setattr, compat32, "mangle_from_", False)
raises("delattr", AttributeError, delattr, compat32, "linesep")
object.__setattr__(compat32, "marker", 1)
print("object setattr result", compat32.marker)
del compat32.marker
raises("default.__setattr__", AttributeError, default.__setattr__, "utf8", True)
print("unchanged", default.utf8, compat32.max_line_length)

# --- repr ------------------------------------------------------------------

show("repr empty", repr(Compat32()))
show("repr empty email", EmailPolicy())
show("repr str", str(Compat32(linesep="\r\n")))
show("repr nested", repr(Compat32(message_factory=int)))


class Sub(Compat32):
    pass


class SubEmail(EmailPolicy):
    custom = "x"


show("repr subclass", Sub(max_line_length=1))
show("repr subclass email", SubEmail(utf8=True))
show("repr eval-able", Compat32(linesep="\r\n", max_line_length=5).linesep)
print("subclass clone", type(Sub().clone(linesep="\r")).__name__, type(SubEmail().clone(utf8=True)).__name__)
print("subclass add", type(Sub() + Sub(linesep="\r")).__name__)
print("subclass new attr", SubEmail(custom="y").custom, SubEmail().custom)
raises("subclass setattr", AttributeError, setattr, SubEmail(), "custom", "z")


# --- handle_defect / register_defect --------------------------------------


class Holder:
    def __init__(self):
        self.defects = []


class NoDefects:
    pass


holder = Holder()
defect = MessageDefect("boom")
print("handle result", compat32.handle_defect(holder, defect))
print("registered", holder.defects == [defect], len(holder.defects))
print("register result", compat32.register_defect(holder, defect), len(holder.defects))
strict_holder = Holder()
raises("handle raise", MessageDefect, strict.handle_defect, strict_holder, defect)
print("strict registered nothing", strict_holder.defects)
raises("handle raise subclass", HeaderParseError, strict.handle_defect, strict_holder, HeaderParseError("hpe"))
raises("handle raise class", MessageDefect, strict.handle_defect, strict_holder, MessageDefect)
raises("handle raise non-exception", TypeError, strict.handle_defect, strict_holder, 5)
raises("handle no defects attr", AttributeError, compat32.handle_defect, NoDefects(), defect)
raises("handle none obj", AttributeError, compat32.handle_defect, None, defect)
raises("register list", AttributeError, compat32.register_defect, [], defect)
raise_policy = Compat32(raise_on_defect=True)
raises("raise_on_defect true", MessageDefect, raise_policy.handle_defect, Holder(), defect)
raises_type("handle arity", TypeError, compat32.handle_defect, holder)


class CustomPolicy(Compat32):
    def register_defect(self, obj, defect):
        obj.defects.append(("custom", defect))


custom_holder = Holder()
CustomPolicy().handle_defect(custom_holder, defect)
print("custom register", custom_holder.defects[0][0], custom_holder.defects[0][1] is defect)

# --- header_max_count ------------------------------------------------------

print("compat32 max_count", compat32.header_max_count("Subject"), compat32.header_max_count("X-Anything"))
for name in ("Subject", "subject", "To", "From", "Cc", "Date", "Message-ID", "MIME-Version", "Content-Type", "Content-Transfer-Encoding", "Content-Disposition", "Content-ID", "Received", "X-Custom", "Sender", "Reply-To", "Bcc", "Resent-Date", "Orig-Date"):
    print("default max_count", name, default.header_max_count(name), compat32.header_max_count(name))

# --- compat32 header parsing ----------------------------------------------

show("c32 source simple", compat32.header_source_parse(["Subject: hello\n"]))
show("c32 source folded", compat32.header_source_parse(["Subject: hello\r\n", " world\r\n"]))
show("c32 source tab", compat32.header_source_parse(["Subject: \t hello  \r\n", "\tworld\r\n"]))
show("c32 source colon", compat32.header_source_parse(["X: a: b: c\n"]))
show("c32 source nowhitespace", compat32.header_source_parse(["Name:value"]))
show("c32 source empty value", compat32.header_source_parse(["Name:\n"]))
show("c32 source spaced name", compat32.header_source_parse(["Name : v\n"]))
show("c32 source tuple", compat32.header_source_parse(("Subject: a\n", " b\n")))
show("c32 source surrogate", compat32.header_source_parse(["Subject: caf\udcc3\udca9\n"]))
raises("c32 source no colon", ValueError, compat32.header_source_parse, ["no colon here\n"])
raises("c32 source empty", IndexError, compat32.header_source_parse, [])
show("c32 store", compat32.header_store_parse("Subject", "hello\nworld"))
show("c32 store obj", compat32.header_store_parse("X", 5))
show("c32 fetch", compat32.header_fetch_parse("Subject", "hello"))
fetched = compat32.header_fetch_parse("Subject", "caf\udcc3\udca9")
print("c32 fetch surrogate", type(fetched).__name__, str(fetched), fetched.charset.input_charset if hasattr(fetched, "charset") else None)
hdr = email.header.Header("abc")
print("c32 fetch header obj", compat32.header_fetch_parse("Subject", hdr) is hdr)
print("c32 fetch other", compat32.header_fetch_parse("Subject", 12), compat32.header_fetch_parse("Subject", b"bytes"))
print("c32 sanitize", compat32._sanitize_header("x", "plain"), compat32._sanitize_header("x", hdr) is hdr)
print("c32 sanitize surrogate", type(compat32._sanitize_header("x", "a\udc80")).__name__)

# --- compat32 folding ------------------------------------------------------

show("c32 fold short", compat32.fold("Subject", "hello"))
show("c32 fold crlf", Compat32(linesep="\r\n").fold("Subject", "hello"))
long_value = "word " * 30
show("c32 fold long", compat32.fold("Subject", long_value.strip()))
show("c32 fold long crlf", Compat32(linesep="\r\n").fold("Subject", long_value.strip()))
show("c32 fold maxlen 20", Compat32(max_line_length=20).fold("Subject", long_value.strip()))
show("c32 fold maxlen None", Compat32(max_line_length=None).fold("Subject", long_value.strip()))
show("c32 fold maxlen 0", Compat32(max_line_length=0).fold("Subject", long_value.strip()))
show("c32 fold existing newline", compat32.fold("Subject", "one\n two\n three"))
show("c32 fold nonascii", compat32.fold("Subject", "caf\xe9 日本"))
show("c32 fold surrogate", compat32.fold("Subject", "caf\udcc3\udca9"))
show("c32 fold header obj", compat32.fold("Subject", email.header.Header("caf\xe9", "utf-8")))
show("c32 fold header obj long", compat32.fold("Subject", email.header.Header(long_value, header_name="Subject")))
show("c32 fold name pct", compat32.fold("X-%s", "v"))
raises("c32 fold bad obj", AttributeError, compat32.fold, "Subject", 5)
show("c32 fold_binary", compat32.fold_binary("Subject", "hello"))
show("c32 fold_binary crlf", Compat32(linesep="\r\n").fold_binary("Subject", long_value.strip()))
show("c32 fold_binary surrogate 8bit", compat32.fold_binary("Subject", "caf\udcc3\udca9"))
show("c32 fold_binary surrogate 7bit", Compat32(cte_type="7bit").fold_binary("Subject", "caf\udcc3\udca9"))
show("c32 fold_binary nonascii", compat32.fold_binary("Subject", "caf\xe9"))
show("c32 _fold sanitize", compat32._fold("Subject", "caf\udcc3\udca9", sanitize=True))
show("c32 _fold nosanitize", compat32._fold("Subject", "caf\udcc3\udca9", sanitize=False))
show("c32 _fold positional", compat32._fold("Subject", "x", True))
raises_type("c32 _fold missing", TypeError, compat32._fold, "Subject", "x")

# --- abstract Policy -------------------------------------------------------


class Partial(Policy):
    def header_source_parse(self, sourcelines):
        return ("n", "v")


raises("partial abstract", TypeError, Partial)
print("partial abstract set", sorted(Partial.__abstractmethods__))


class Complete(Policy):
    def header_source_parse(self, sourcelines):
        return (sourcelines[0], "src")

    def header_store_parse(self, name, value):
        return (name, "store:" + value)

    def header_fetch_parse(self, name, value):
        return "fetch:" + value

    def fold(self, name, value):
        return "%s=%s%s" % (name, value, self.linesep)

    def fold_binary(self, name, value):
        return self.fold(name, value).encode("ascii")


complete = Complete(linesep="\r\n")
show("complete", complete)
print("complete abstract", sorted(Complete.__abstractmethods__))
print("complete methods", complete.header_source_parse(["a"]), complete.header_store_parse("n", "v"), complete.header_fetch_parse("n", "v"), complete.fold("n", "v"), complete.fold_binary("n", "v"))
print("complete defaults", complete.max_line_length, complete.linesep, complete.cte_type, complete.mangle_from_, complete.raise_on_defect, complete.message_factory, complete.header_max_count("x"))
show("complete clone", complete.clone(max_line_length=5))
print("complete add", type(complete + Complete(max_line_length=1)).__name__, (complete + Complete(max_line_length=1)).max_line_length)
raises("complete setattr", AttributeError, setattr, complete, "linesep", "x")
cm = Complete()
cm_holder = Holder()
cm.handle_defect(cm_holder, defect)
print("complete defect", cm_holder.defects == [defect])
for name in sorted(Policy.__abstractmethods__):
    method = getattr(Policy, name)
    print("abstract access", name, method.__name__, method.__qualname__, method.__isabstractmethod__)


class SuperCaller(Complete):
    def fold(self, name, value):
        return super().fold(name, value) + "!"

    def header_store_parse(self, name, value):
        return super().header_store_parse(name, value.upper())


sc = SuperCaller()
print("super calls", sc.fold("a", "b"), sc.header_store_parse("a", "b"))


class CallsAbstract(Complete):
    def fold(self, name, value):
        return Policy.fold(self, name, value)


raises("call abstract fold", NotImplementedError, CallsAbstract().fold, "a", "b")
for meth, args in (("header_source_parse", (["x: y"],)), ("header_store_parse", ("a", "b")), ("header_fetch_parse", ("a", "b")), ("fold_binary", ("a", "b"))):
    try:
        getattr(Policy, meth)(complete, *args)
    except NotImplementedError as exc:
        print("abstract body", meth, "NotImplementedError", exc.args)
print("abstract unbound call", Policy.fold.__doc__ is not None)

# --- EmailPolicy header parsing --------------------------------------------

show("email source simple", default.header_source_parse(["Subject: hello\n"]))
show("email source folded", default.header_source_parse(["Subject: hello\r\n", " world\r\n"]))
show("email source surrogate", default.header_source_parse(["Subject: caf\udcc3\udca9\n"]))
raises("email source no colon", ValueError, default.header_source_parse, ["nocolon\n"])

stored_name, stored = default.header_store_parse("Subject", "hello world")
print("email store", stored_name, str(stored), stored.name, isinstance(stored, str))
stored_name, stored = default.header_store_parse("To", "a@example.com, B <b@example.com>")
print("email store address", stored_name, str(stored), stored.name, [str(a) for a in stored.addresses])
stored_name, stored = default.header_store_parse("Date", "Mon, 01 Jan 2024 00:00:00 +0000")
print("email store date", stored_name, str(stored), stored.name, stored.datetime.isoformat())
stored_name, stored = default.header_store_parse("Content-Type", 'text/plain; charset="utf-8"')
print("email store ctype", stored_name, str(stored), stored.name, stored.maintype, stored.subtype)
stored_name, stored = default.header_store_parse("subject", "case")
print("email store lower name", stored_name, str(stored), stored.name)
already = default.header_factory("Subject", "pre-parsed")
print("email store existing", default.header_store_parse("subject", already)[1] is already, default.header_store_parse("Subject", already)[0])
other_name, restored = default.header_store_parse("X-Other", already)
print("email store other name", other_name, str(restored), restored.name, restored is already)
raises("email store linefeed", ValueError, default.header_store_parse, "Subject", "a\nb")
raises("email store cr", ValueError, default.header_store_parse, "Subject", "a\rb")
raises("email store crlf", ValueError, default.header_store_parse, "Subject", "a\r\nb")
print("email store trailing newline", str(default.header_store_parse("Subject", "a\n")[1]))
print("email store unicode", str(default.header_store_parse("Subject", "caf\xe9")[1]))
print("email store empty", repr(str(default.header_store_parse("Subject", "")[1])))

fetch = default.header_fetch_parse("Subject", "hello\r\n world")
print("email fetch", repr(str(fetch)), fetch.name, isinstance(fetch, str))
print("email fetch passthrough", default.header_fetch_parse("Subject", already) is already)
fetch = default.header_fetch_parse("Subject", "=?utf-8?q?caf=C3=A9?= au lait")
print("email fetch rfc2047", repr(str(fetch)))
fetch = default.header_fetch_parse("X-Custom", "line1\nline2\rline3")
print("email fetch linesep", repr(str(fetch)))
fetch = default.header_fetch_parse("From", "Name <n@example.com>")
print("email fetch address", repr(str(fetch)), [(a.display_name, a.addr_spec) for a in fetch.addresses])
fetch = default.header_fetch_parse("Message-ID", "<abc@example.com>")
print("email fetch msgid", repr(str(fetch)), fetch.name)
fetch = default.header_fetch_parse("subject", "x")
print("email fetch name case", fetch.name)
raises("email fetch non-str", TypeError, default.header_fetch_parse, "Subject", 5)

# --- EmailPolicy folding ---------------------------------------------------

show("email fold short", default.fold("Subject", "hello"))
show("email fold crlf", SMTP.fold("Subject", "hello"))
show("email fold long", default.fold("Subject", ("word " * 30).strip()))
show("email fold long smtp", SMTP.fold("Subject", ("word " * 30).strip()))
show("email fold long http", HTTP.fold("Subject", ("word " * 30).strip()))
show("email fold long maxlen", default.clone(max_line_length=30).fold("Subject", ("word " * 30).strip()))
folded = default.fold("Subject", "caf\xe9 au lait")
print("email fold nonascii", folded.isascii(), folded.startswith("Subject: =?utf-8?"), folded.count("\n"))
show("email fold nonascii utf8", SMTPUTF8.fold("Subject", "caf\xe9 au lait"))
show("email fold nonascii utf8 long", SMTPUTF8.fold("Subject", ("caf\xe9 " * 20).strip()))
show("email fold lines kept", default.fold("Subject", "one\n two\n three"))
show("email fold lines kept crlf", SMTP.fold("Subject", "one\r\n two\r\n three"))
show("email fold refold all", default.clone(refold_source="all").fold("Subject", "one\n two"))
show("email fold refold none", default.clone(refold_source="none").fold("Subject", ("word " * 30).strip()))
folded = default.clone(refold_source="none").fold("Subject", "caf\xe9")
print("email fold refold none nonascii", folded.isascii(), folded.startswith("Subject: =?utf-8?"))
show("email fold refold none nonascii utf8", SMTPUTF8.clone(refold_source="none").fold("Subject", "caf\xe9"))
print("email fold surrogate", default.fold("Subject", "caf\udcc3\udca9").isascii())
show("email fold header obj", default.fold("Subject", default.header_factory("Subject", "obj value")))
print("email fold header obj nonascii", default.fold("Subject", default.header_factory("Subject", "caf\xe9")).isascii())
show("email fold header obj smtp", SMTP.fold("Subject", default.header_factory("Subject", "obj value")))
show("email fold header obj long", default.fold("Subject", default.header_factory("Subject", ("word " * 30).strip())))
show("email fold header obj address", default.fold("To", default.header_factory("To", "a@example.com, b@example.com")))
show("email fold empty", default.fold("Subject", ""))
show("email fold empty lines", default.fold("X-Empty", "\n"))
raises("email fold non-str", AttributeError, default.fold, "Subject", 5)
show("email fold_binary", default.fold_binary("Subject", "hello"))
folded = default.fold_binary("Subject", "caf\xe9")
print("email fold_binary nonascii", type(folded).__name__, folded.isascii(), folded.startswith(b"Subject: =?utf-8?"))
show("email fold_binary utf8", SMTPUTF8.fold_binary("Subject", "caf\xe9"))
print("email fold_binary surrogate", default.fold_binary("Subject", "caf\udcc3\udca9").isascii())
print("email fold_binary surrogate 7bit", default.clone(cte_type="7bit").fold_binary("Subject", "caf\udcc3\udca9").isascii())
show("email fold_binary surrogate utf8", SMTPUTF8.fold_binary("Subject", "caf\udcc3\udca9"))
show("email _fold", default._fold("Subject", "hello"))
print("email _fold refold_binary", SMTPUTF8._fold("Subject", "caf\udcc3\udca9", refold_binary=True).startswith("Subject: "))
show("email _fold no refold_binary", SMTPUTF8._fold("Subject", "caf\udcc3\udca9"))

# --- policies driving real messages ---------------------------------------

msg = email.message_from_string("Subject: Hello\nTo: a@example.com\n\nBody\n", policy=default)
print("parsed type", type(msg).__name__, msg.policy is default)
print("parsed headers", msg["Subject"], msg["To"], msg["subject"].name)
print("parsed addresses", [a.addr_spec for a in msg["To"].addresses])
print("parsed as_string", repr(msg.as_string()))
print("parsed as_bytes", msg.as_bytes())
msg = email.message_from_string("Subject: Hello\r\nTo: a@example.com\r\n\r\nBody\r\n", policy=SMTP)
print("smtp as_string", repr(msg.as_string()))
msg = email.message_from_string("Subject: =?utf-8?q?caf=C3=A9?=\n\nBody\n", policy=default)
print("encoded subject", repr(str(msg["Subject"])), repr(msg.as_string()))
msg = email.message_from_string("Subject: Hello\n\nBody\n", policy=compat32)
print("compat32 message", type(msg).__name__, repr(msg["Subject"]), repr(msg.as_string()))
raises("strict defect", MessageDefect, email.message_from_string, "Content-Type: multipart/mixed\n\nBody\n", policy=strict)
msg = email.message_from_string("Content-Type: multipart/mixed\n\nBody\n", policy=default)
print("default defects", any(type(d).__name__ == "NoBoundaryInMultipartDefect" for d in msg.defects))
msg = email.message_from_string("Content-Type: multipart/mixed\n\nBody\n", policy=compat32)
print("compat32 defects", any(type(d).__name__ == "NoBoundaryInMultipartDefect" for d in msg.defects))

em = email.message.EmailMessage()
print("EmailMessage policy", em.policy is default)
em["Subject"] = "Hi"
em["To"] = "a@example.com"
em["From"] = "Me <me@example.com>"
em.set_content("Hello body\n")
print("em as_string", repr(em.as_string()))
print("em as_bytes", em.as_bytes())
raises("em duplicate Subject", ValueError, em.__setitem__, "Subject", "again")
raises("em linefeed", ValueError, em.__setitem__, "X-Bad", "a\nb")
em2 = email.message.EmailMessage(policy=SMTPUTF8)
em2["Subject"] = "caf\xe9"
em2.set_content("body\n")
print("em2 as_bytes", em2.as_bytes())
em3 = email.message.EmailMessage(policy=default.clone(utf8=False))
em3["Subject"] = "caf\xe9"
em3.set_content("body\n")
print("em3 as_bytes", em3.as_bytes().startswith(b"Subject: =?utf-8?"), em3.as_bytes().isascii())
em4 = email.message.EmailMessage(policy=HTTP)
em4["Subject"] = ("word " * 30).strip()
print("em4 as_string", repr(em4.as_string()))

m32 = email.message.Message()
print("Message policy", m32.policy is compat32)
m32["Subject"] = "plain"
m32["Subject"] = "dup allowed"
print("compat32 dup", m32.get_all("Subject"), repr(m32.as_string()))
print("Message with policy", email.message.Message(policy=default).policy is default)


class FactoryPolicy(EmailPolicy):
    message_factory = email.message.Message


msg = email.message_from_string("Subject: x\n\nb\n", policy=FactoryPolicy())
print("custom factory", type(msg).__name__)
msg = email.message_from_string("Subject: x\n\nb\n", policy=default.clone(message_factory=email.message.Message))
print("clone factory", type(msg).__name__)
msg = email.message_from_bytes(b"Subject: x\n\nb\n", policy=default)
print("from_bytes", type(msg).__name__, msg["Subject"])
msg = email.message_from_bytes(b"Subject: caf\xc3\xa9\n\nb\n", policy=default)
print("from_bytes 8bit", repr(str(msg["Subject"])), msg.as_bytes().isascii())
msg = email.message_from_bytes(b"Subject: caf\xc3\xa9\n\nb\n", policy=compat32)
print("from_bytes 8bit compat32", repr(msg["Subject"]) if isinstance(msg["Subject"], str) else type(msg["Subject"]).__name__, msg.as_bytes())

# --- Python subclasses of the native classes -------------------------------


class NoisyEmail(EmailPolicy):
    def __init__(self, **kw):
        kw.setdefault("linesep", "\r\n")
        super().__init__(**kw)

    def header_max_count(self, name):
        return 2 if name.lower() == "x-twice" else super().header_max_count(name)


noisy = NoisyEmail()
show("noisy", noisy)
print("noisy factory", noisy.header_factory is not default.header_factory, noisy.header_max_count("X-Twice"), noisy.header_max_count("Subject"))
show("noisy clone", noisy.clone(utf8=True))
print("noisy clone type", type(noisy.clone()).__name__)
show("noisy fold", noisy.fold("Subject", "hello"))
em5 = email.message.EmailMessage(policy=noisy)
em5["X-Twice"] = "1"
em5["X-Twice"] = "2"
raises("noisy third", ValueError, em5.__setitem__, "X-Twice", "3")
print("noisy headers", em5.get_all("X-Twice"))


class OverrideFold(Compat32):
    def fold(self, name, value):
        return "FOLD(" + name + ")\n"


show("override fold", OverrideFold().fold("a", "b"))
show("override inherits", OverrideFold().fold_binary("a", "b"))
m = email.message.Message(policy=OverrideFold())
m["Subject"] = "x"
print("override in message", repr(m.as_string()))

# --- module level objects --------------------------------------------------

print("instances", type(default) is EmailPolicy, type(compat32) is Compat32, isinstance(default, Policy), isinstance(compat32, Policy), isinstance(default, Compat32))
print("issubclass", issubclass(EmailPolicy, Policy), issubclass(Compat32, Policy), issubclass(Compat32, EmailPolicy), issubclass(Policy, PB._PolicyBase))
print("hasattr checks", [hasattr(default, n) for n in ("clone", "fold", "fold_binary", "handle_defect", "register_defect", "header_max_count", "header_source_parse", "header_store_parse", "header_fetch_parse", "_fold", "content_manager", "header_factory")])
print("hasattr compat32", [hasattr(compat32, n) for n in ("_fold", "_sanitize_header", "content_manager", "header_factory", "utf8", "refold_source")])
print("policy module attrs", sorted(n for n in dir(P) if not n.startswith("__")))
print("policybase module attrs", sorted(n for n in dir(PB) if not n.startswith("__")))
print("policy dir", sorted(n for n in dir(default) if not n.startswith("__")))
print("compat32 dir", sorted(n for n in dir(compat32) if not n.startswith("__")))
print("equality", default == default, default == default.clone(), compat32 == Compat32(), default is policy_module.default)
print("hashable", isinstance(hash(default), int))
print("policy sys import", P.sys is sys)
