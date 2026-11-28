# CPython 3.12.3 parity tests for the native `http` package (issue #3507):
# `HTTPStatus` (`@_simple_enum(IntEnum)`) and `HTTPMethod`
# (`@_simple_enum(StrEnum)`).

import enum
import http
import pickle
from http import HTTPMethod, HTTPStatus

# ── Module surface ──────────────────────────────────────────────────────────
print("__all__:", http.__all__)
print("module:", http.__name__, http.__doc__)
print("exports:", http.HTTPStatus is HTTPStatus, http.HTTPMethod is HTTPMethod)
print("module attrs:", sorted(k for k in vars(http) if not k.startswith("__")))
print("star:", sorted(n for n in http.__all__))

# ── HTTPStatus class ────────────────────────────────────────────────────────
print("status mro:", [c.__name__ for c in HTTPStatus.__mro__])
print("status module:", HTTPStatus.__module__, HTTPStatus.__name__, HTTPStatus.__qualname__)
print("status doc:", HTTPStatus.__doc__)
print("status len:", len(HTTPStatus))
print("status subclass:", issubclass(HTTPStatus, enum.IntEnum), issubclass(HTTPStatus, int))
print("status isinstance:", isinstance(HTTPStatus.OK, int), isinstance(HTTPStatus.OK, enum.IntEnum))
print("status member type:", HTTPStatus._member_type_)
print(
    "status class attrs:",
    sorted(
        k
        for k in vars(HTTPStatus)
        if not k.isupper() and k not in ("__doc__", "__dict__", "__weakref__")
    ),
)

for member in HTTPStatus:
    print(
        "status:",
        member.name,
        member.value,
        member._value_,
        repr(member.phrase),
        repr(member.description),
        member.is_informational,
        member.is_success,
        member.is_redirection,
        member.is_client_error,
        member.is_server_error,
        str(member),
        repr(member),
        format(member),
        int(member),
        hash(member) == hash(member.value),
        HTTPStatus(member.value) is member,
        HTTPStatus[member.name] is member,
        getattr(HTTPStatus, member.name) is member,
        member == member.value,
        sorted(k for k in member.__dict__ if k != "__objclass__"),
    )

print("order:", [m.value for m in HTTPStatus] == sorted(m.value for m in HTTPStatus))
print("OK identity:", HTTPStatus(200) is HTTPStatus.OK, HTTPStatus["NOT_FOUND"] is HTTPStatus.NOT_FOUND)
print("members:", list(HTTPStatus.__members__)[:5], len(HTTPStatus.__members__))
print("arith:", HTTPStatus.OK + 1, HTTPStatus.NOT_FOUND < HTTPStatus.INTERNAL_SERVER_ERROR)
print("dict key:", {200: "x"}[HTTPStatus.OK], {HTTPStatus.OK: "y"}[200])
print("fstring:", f"{HTTPStatus.OK}", "%d" % HTTPStatus.OK, "%s" % HTTPStatus.OK)
print("pickle:", pickle.loads(pickle.dumps(HTTPStatus.IM_A_TEAPOT)) is HTTPStatus.IM_A_TEAPOT)
print("contains:", HTTPStatus.OK in HTTPStatus, 200 in HTTPStatus, 999 in HTTPStatus)

for bad in (999, 0, -1, 1000):
    try:
        HTTPStatus(bad)
    except ValueError as exc:
        print("status ValueError:", exc)
for bad in ("OK_", "ok", "NOPE"):
    try:
        HTTPStatus[bad]
    except KeyError as exc:
        print("status KeyError:", exc)

try:
    HTTPStatus.OK.phrase = "Fine"
    print("phrase set:", HTTPStatus.OK.phrase)
    HTTPStatus.OK.phrase = "OK"
except Exception as exc:
    print("phrase set error:", type(exc).__name__)

try:
    HTTPStatus.OK = 1
except AttributeError as exc:
    print("reassign:", exc)

try:
    class Sub(HTTPStatus):
        pass
except TypeError as exc:
    print("subclass:", type(exc).__name__, "cannot extend" in str(exc))

for prop in (
    "is_informational",
    "is_success",
    "is_redirection",
    "is_client_error",
    "is_server_error",
):
    attr = getattr(HTTPStatus, prop)
    print("property:", prop, type(attr).__name__, attr.fget is not None)

print(
    "ranges:",
    [m.name for m in HTTPStatus if m.is_informational],
    [m.name for m in HTTPStatus if m.is_redirection],
)

# ── HTTPMethod class ────────────────────────────────────────────────────────
print("method mro:", [c.__name__ for c in HTTPMethod.__mro__])
print("method module:", HTTPMethod.__module__, HTTPMethod.__name__, HTTPMethod.__qualname__)
print("method doc:", HTTPMethod.__doc__)
print("method len:", len(HTTPMethod))
print("method subclass:", issubclass(HTTPMethod, enum.StrEnum), issubclass(HTTPMethod, str))
print("method member type:", HTTPMethod._member_type_)
print(
    "method class attrs:",
    sorted(
        k
        for k in vars(HTTPMethod)
        if not k.isupper() and k not in ("__doc__", "__dict__", "__weakref__")
    ),
)

for member in HTTPMethod:
    print(
        "method:",
        member.name,
        member.value,
        member._value_,
        repr(member.description),
        str(member),
        repr(member),
        format(member),
        isinstance(member, str),
        isinstance(member, enum.StrEnum),
        hash(member) == hash(member.value),
        HTTPMethod(member.value) is member,
        HTTPMethod[member.name] is member,
        member == member.value,
        member.upper(),
        member.lower(),
        sorted(k for k in member.__dict__ if k != "__objclass__"),
    )

print("GET identity:", HTTPMethod("GET") is HTTPMethod.GET, HTTPMethod["POST"] is HTTPMethod.POST)
print("method dict key:", {"GET": 1}[HTTPMethod.GET], {HTTPMethod.GET: 2}["GET"])
print("method fstring:", f"{HTTPMethod.GET}", "%s" % HTTPMethod.GET)
print("method pickle:", pickle.loads(pickle.dumps(HTTPMethod.PATCH)) is HTTPMethod.PATCH)
print("method contains:", HTTPMethod.GET in HTTPMethod, "GET" in HTTPMethod, "get" in HTTPMethod)

for bad in ("INVALID", "get", "", "Get"):
    try:
        HTTPMethod(bad)
    except ValueError as exc:
        print("method ValueError:", exc)
for bad in ("get", "NOPE"):
    try:
        HTTPMethod[bad]
    except KeyError as exc:
        print("method KeyError:", exc)

# ── Package submodule interop ───────────────────────────────────────────────
import http.client
import http.cookies
import http.server

print("submodules:", http.client.__name__, http.cookies.__name__, http.server.__name__)
print("client status:", http.client.OK is HTTPStatus.OK, http.client.responses[HTTPStatus.OK])
print("client names:", http.client.NOT_FOUND, http.client.INTERNAL_SERVER_ERROR)
print("server responses:", http.server.BaseHTTPRequestHandler.responses[HTTPStatus.NOT_FOUND])
print("cookies:", http.cookies.SimpleCookie("a=b")["a"].value)
print("status via client:", http.client.HTTPStatus is HTTPStatus if hasattr(http.client, "HTTPStatus") else "n/a")
