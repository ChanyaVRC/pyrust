"""CPython 3.12.3 parity tests for the native `email` package root (issue #3622)."""

import inspect
import io
import sys
import email


def show_error(label, func, *args, **kwargs):
    try:
        func(*args, **kwargs)
    except Exception as exc:
        print(label, type(exc).__name__, str(exc))
    else:
        print(label, "NO_ERROR")


# --- 1. Lazy import behavior & package metadata -----------------------------

print(
    "lazy_before",
    "email.parser" in sys.modules,
    "email.message" in sys.modules,
    "email.policy" in sys.modules,
    hasattr(email, "parser"),
)

print("name", email.__name__)
print("package", email.__package__)
print("doc", repr(email.__doc__))
print("path_is_list", hasattr(email, "__path__"), isinstance(email.__path__, list))
print("all", email.__all__)
print("public_names", [k for k in vars(email) if not k.startswith("__")])

for fn_name in (
    "message_from_string",
    "message_from_bytes",
    "message_from_file",
    "message_from_binary_file",
):
    fn = getattr(email, fn_name)
    print(
        "fn_meta",
        fn_name,
        fn.__module__,
        fn.__name__,
        fn.__qualname__,
        str(inspect.signature(fn)),
    )
    print("fn_doc", fn_name, repr(fn.__doc__))


# --- 2. Argument binding errors (before email.parser is loaded) -------------

show_error("mfs_missing", email.message_from_string)
show_error("mfb_missing", email.message_from_bytes)
show_error("mff_missing", email.message_from_file)
show_error("mfbf_missing", email.message_from_binary_file)

show_error("mfs_dup", email.message_from_string, "Subject: x\n\n", s="dup")
show_error("mfb_dup", email.message_from_bytes, b"Subject: x\n\n", s=b"dup")
show_error("mff_dup", email.message_from_file, io.StringIO(""), fp=io.StringIO(""))
show_error(
    "mfbf_dup",
    email.message_from_binary_file,
    io.BytesIO(b""),
    fp=io.BytesIO(b""),
)

print("still_lazy_after_arg_errors", "email.parser" in sys.modules)


# --- 3. Parsing with default compat32 policy --------------------------------

SIMPLE_STR = (
    "From: Alice <alice@example.com>\n"
    "To: Bob <bob@example.com>\n"
    "Subject: Hello\n"
    " folded\n"
    "\n"
    "Plain body.\n"
)

MULTIPART_STR = (
    "From: Alice <alice@example.com>\n"
    "To: Bob <bob@example.com>\n"
    "Subject: =?utf-8?b?Q2Fmw6kg5LiW55WM?=\n"
    "MIME-Version: 1.0\n"
    'Content-Type: multipart/mixed; boundary="b1"\n'
    "\n"
    "--b1\n"
    "Content-Type: text/plain; charset=utf-8\n"
    "Content-Transfer-Encoding: quoted-printable\n"
    "\n"
    "Caf=C3=A9 =E4=B8=96=E7=95=8C\n"
    "--b1\n"
    'Content-Type: application/octet-stream; name="bin.dat"\n'
    'Content-Disposition: attachment; filename="bin.dat"\n'
    "Content-Transfer-Encoding: base64\n"
    "\n"
    "AQIDBA==\n"
    "--b1--\n"
)
MULTIPART_BYTES = MULTIPART_STR.encode("utf-8")

m_str = email.message_from_string(SIMPLE_STR)
print(
    "lazy_after_call",
    "email.parser" in sys.modules,
    hasattr(email, "parser"),
    email.parser is sys.modules["email.parser"],
)

import email.message
import email.policy

print(
    "compat32_str",
    type(m_str) is email.message.Message,
    m_str.policy is email.policy.compat32,
    m_str["From"],
    repr(m_str["Subject"]),
    repr(m_str.get_payload()),
)

m_bytes = email.message_from_bytes(SIMPLE_STR.encode("utf-8"))
print(
    "compat32_bytes",
    type(m_bytes) is email.message.Message,
    m_bytes.policy is email.policy.compat32,
    m_bytes["To"],
    repr(m_bytes.get_payload()),
)

m_file = email.message_from_file(io.StringIO(SIMPLE_STR))
print(
    "compat32_file",
    type(m_file) is email.message.Message,
    m_file.policy is email.policy.compat32,
    repr(m_file.get_payload()),
)

m_bfile = email.message_from_binary_file(io.BytesIO(SIMPLE_STR.encode("utf-8")))
print(
    "compat32_bfile",
    type(m_bfile) is email.message.Message,
    m_bfile.policy is email.policy.compat32,
    repr(m_bfile.get_payload()),
)


# --- 4. policy=email.policy.default & non-ASCII / multipart inputs ----------

for label, msg in [
    ("default_str", email.message_from_string(MULTIPART_STR, policy=email.policy.default)),
    ("default_bytes", email.message_from_bytes(MULTIPART_BYTES, policy=email.policy.default)),
    (
        "default_file",
        email.message_from_file(io.StringIO(MULTIPART_STR), policy=email.policy.default),
    ),
    (
        "default_bfile",
        email.message_from_binary_file(
            io.BytesIO(MULTIPART_BYTES), policy=email.policy.default
        ),
    ),
]:
    atts = list(msg.iter_attachments())
    print(
        label,
        type(msg) is email.message.EmailMessage,
        msg.policy is email.policy.default,
        str(msg["Subject"]),
        msg.get_content_type(),
        repr(msg.get_body().get_content()),
        len(atts),
        atts[0].get_filename(),
        atts[0].get_content(),
    )

# Non-ASCII raw bytes with UTF-8 policy
raw_utf8_bytes = (
    "Content-Type: text/plain; charset=utf-8\n"
    "Subject: Café 世界\n"
    "\n"
    "Body naïve 日本語\n"
).encode("utf-8")
m_utf8_bytes = email.message_from_bytes(raw_utf8_bytes, policy=email.policy.SMTPUTF8)
m_utf8_bfile = email.message_from_binary_file(
    io.BytesIO(raw_utf8_bytes), policy=email.policy.SMTPUTF8
)
print(
    "smtputf8",
    str(m_utf8_bytes["Subject"]),
    repr(m_utf8_bytes.get_content()),
    str(m_utf8_bfile["Subject"]),
    repr(m_utf8_bfile.get_content()),
)


# --- 5. Keyword passing of first parameter & custom _class ------------------

m_kw_s = email.message_from_string(s=SIMPLE_STR, policy=email.policy.default)
m_kw_b = email.message_from_bytes(s=MULTIPART_BYTES, policy=email.policy.default)
m_kw_f = email.message_from_file(fp=io.StringIO(SIMPLE_STR), policy=email.policy.default)
m_kw_bf = email.message_from_binary_file(
    fp=io.BytesIO(MULTIPART_BYTES), policy=email.policy.default
)
print(
    "kw_first_param",
    isinstance(m_kw_s, email.message.EmailMessage),
    isinstance(m_kw_b, email.message.EmailMessage),
    isinstance(m_kw_f, email.message.EmailMessage),
    isinstance(m_kw_bf, email.message.EmailMessage),
)


class CustomMessage(email.message.Message):
    pass


for label, msg in [
    ("custom_pos_str", email.message_from_string(SIMPLE_STR, CustomMessage)),
    ("custom_kw_str", email.message_from_string(SIMPLE_STR, _class=CustomMessage)),
    (
        "custom_pos_bytes",
        email.message_from_bytes(SIMPLE_STR.encode("utf-8"), CustomMessage),
    ),
    (
        "custom_kw_bytes",
        email.message_from_bytes(SIMPLE_STR.encode("utf-8"), _class=CustomMessage),
    ),
    ("custom_pos_file", email.message_from_file(io.StringIO(SIMPLE_STR), CustomMessage)),
    (
        "custom_pos_bfile",
        email.message_from_binary_file(
            io.BytesIO(SIMPLE_STR.encode("utf-8")), CustomMessage
        ),
    ),
    (
        "custom_with_policy",
        email.message_from_string(
            SIMPLE_STR, CustomMessage, policy=email.policy.default
        ),
    ),
]:
    print(
        label,
        type(msg) is CustomMessage,
        msg["From"],
        msg.policy is email.policy.default,
    )

# Unexpected keyword forwarded to Parser.__init__
show_error("bad_kw_str", email.message_from_string, SIMPLE_STR, bogus=1)
show_error("bad_kw_bytes", email.message_from_bytes, b"Subject: x\n\n", bogus=1)


# --- 6. Dynamic lookup of email.parser.Parser / BytesParser -----------------

orig_parser = email.parser.Parser
orig_bytes_parser = email.parser.BytesParser
calls = []


class SpyParser:
    def __init__(self, *args, **kwargs):
        calls.append(("Parser.__init__", args, sorted(kwargs.items())))

    def parsestr(self, s):
        calls.append(("Parser.parsestr", s))
        return "PARSESTR_OK"

    def parse(self, fp):
        calls.append(("Parser.parse", fp.read()))
        return "PARSE_OK"


class SpyBytesParser:
    def __init__(self, *args, **kwargs):
        calls.append(("BytesParser.__init__", args, sorted(kwargs.items())))

    def parsebytes(self, s):
        calls.append(("BytesParser.parsebytes", s))
        return "PARSEBYTES_OK"

    def parse(self, fp):
        calls.append(("BytesParser.parse", fp.read()))
        return "BPARSE_OK"


try:
    email.parser.Parser = SpyParser
    email.parser.BytesParser = SpyBytesParser
    print("spy_str", email.message_from_string("A", 1, policy="p"))
    print("spy_file", email.message_from_file(io.StringIO("B"), 2, policy="q"))
    print("spy_bytes", email.message_from_bytes(b"C", 3, policy="r"))
    print("spy_bfile", email.message_from_binary_file(io.BytesIO(b"D"), 4, policy="s"))
    print("spy_calls", calls)
finally:
    email.parser.Parser = orig_parser
    email.parser.BytesParser = orig_bytes_parser

# Missing Parser attribute raises ImportError (matching `from email.parser import Parser`)
try:
    delattr(email.parser, "Parser")
    try:
        email.message_from_string("Subject: x\n\n")
    except ImportError as exc:
        print("missing_parser_import_error", type(exc).__name__, "Parser" in str(exc))
finally:
    email.parser.Parser = orig_parser


# --- 7. Package & submodule imports -----------------------------------------

import email.parser
from email import utils, header, policy, message, mime

print(
    "from_imports",
    email.parser is sys.modules["email.parser"],
    utils is sys.modules["email.utils"] and email.utils is utils,
    header is sys.modules["email.header"] and email.header is header,
    policy is sys.modules["email.policy"] and email.policy is policy,
    message is sys.modules["email.message"] and email.message is message,
    mime is sys.modules["email.mime"] and email.mime is mime,
    mime.__package__,
)

print("ALL EMAIL NATIVE TESTS PASSED")
