# Oversized widths / precisions / lengths must raise Python exceptions, never
# panic or abort the process (#4325).  Each case runs in the same process, so
# an abort fails the whole fixture.


def outcome(label, operation):
    try:
        result = operation()
        print(label, "value", type(result).__name__, len(result))
    except Exception as exc:
        print(label, type(exc).__name__, exc)


# --- "%" formatting: literal width / precision beyond ssize_t / int ---
outcome("str width 20 digits", lambda: "%99999999999999999999d" % 1)
outcome("str width 2**63", lambda: "%9223372036854775808d" % 1)
outcome("str prec 20 digits", lambda: "%.99999999999999999999f" % 1.0)
outcome("str prec INT_MAX+1 f", lambda: "%.2147483648f" % 1.0)
outcome("str prec INT_MAX+1 s", lambda: "%.2147483648s" % "a")
outcome("str prec 1e12 d", lambda: "%.1000000000000d" % 1)
outcome("bytes width 20 digits", lambda: b"%99999999999999999999d" % 1)
outcome("bytes prec 20 digits", lambda: b"%.99999999999999999999f" % 1.0)
outcome("bytes prec INT_MAX+1 s", lambda: b"%.2147483648s" % b"a")

# --- "%" formatting: valid but unallocatable widths ---
outcome("str width 1e12", lambda: "%1000000000000d" % 1)
outcome("str width 1e12 s", lambda: "%1000000000000s" % "a")
outcome("str width 1e12 left", lambda: "%-1000000000000s" % "a")
outcome("str width 1e12 zero", lambda: "%01000000000000d" % 1)
outcome("str width 2**63-1", lambda: "%9223372036854775807d" % 1)
outcome("str star width 2**62", lambda: "%*d" % (1 << 62, 1))
outcome("str star width -2**62", lambda: "%*d" % (-(1 << 62), 1))
outcome("bytes width 1e12", lambda: b"%1000000000000d" % 1)
outcome("bytes width 1e12 s", lambda: b"%1000000000000s" % b"a")
outcome("bytes star width 2**62", lambda: b"%*d" % (1 << 62, 1))

# --- "%" formatting: star precision outside C int ---
outcome("str star prec 2**62", lambda: "%.*f" % (1 << 62, 1.0))
outcome("str star prec -2**62", lambda: "%.*s" % (-(1 << 62), "a"))
outcome("bytes star prec 2**62", lambda: b"%.*d" % (1 << 62, 1))

# --- bytes(n) / bytearray(n) ---
outcome("bytes 1<<62", lambda: bytes(1 << 62))
outcome("bytes 1<<40", lambda: bytes(1 << 40))
outcome("bytes 1<<63", lambda: bytes(1 << 63))
outcome("bytearray 1<<62", lambda: bytearray(1 << 62))
outcome("bytearray 1<<40", lambda: bytearray(1 << 40))
outcome("bytearray 1<<63", lambda: bytearray(1 << 63))


class Index:
    def __init__(self, n):
        self.n = n

    def __index__(self):
        return self.n


outcome("bytes __index__ 1<<40", lambda: bytes(Index(1 << 40)))
outcome("bytearray __index__ 1<<40", lambda: bytearray(Index(1 << 40)))

# --- int.to_bytes ---
outcome("to_bytes big 1<<62", lambda: (1).to_bytes(1 << 62, "big"))
outcome("to_bytes little 1<<62", lambda: (1).to_bytes(1 << 62, "little"))
outcome("to_bytes big 1<<40", lambda: (1).to_bytes(1 << 40, "big"))
outcome("to_bytes signed -1 1<<40", lambda: (-1).to_bytes(1 << 40, "big", signed=True))
outcome("to_bytes zero 1<<40", lambda: (0).to_bytes(1 << 40, "big"))
outcome("to_bytes big int 1<<40", lambda: (1 << 100).to_bytes(1 << 40, "big"))
outcome("to_bytes 1<<63", lambda: (1).to_bytes(1 << 63, "big"))

# --- expandtabs: tabsize is a C int ---
outcome("str expandtabs 1<<31", lambda: "\t".expandtabs(1 << 31))
outcome("str expandtabs 1<<40", lambda: "\t".expandtabs(1 << 40))
outcome("str expandtabs -(1<<40)", lambda: "\t".expandtabs(-(1 << 40)))
outcome("bytes expandtabs 1<<31", lambda: b"\t".expandtabs(1 << 31))
outcome("bytes expandtabs 1<<40", lambda: b"\t".expandtabs(1 << 40))
outcome("bytearray expandtabs 1<<40", lambda: bytearray(b"\t").expandtabs(1 << 40))
outcome("str expandtabs ok", lambda: "a\tb".expandtabs(4))
outcome("bytes expandtabs ok", lambda: b"a\tb".expandtabs(4))

# --- ordinary use still works ---
print("%5d|%-5d|%05d|%.3f|%10.2f" % (1, 2, 3, 1.5, 2.25))
print(b"%5d|%-5d|%05d|%.3f" % (1, 2, 3, 1.5))
print(len(bytes(10)), len(bytearray(10)), (258).to_bytes(3, "little"))

# --- read / recv / padding lengths are fallible too (#4337) ---
import io
import os
import socket
import tempfile

fd, path = tempfile.mkstemp()
os.write(fd, b"hello")
os.close(fd)
with open(path, "rb") as f:
    outcome("file read 1<<40", lambda: f.read(1 << 40))
with open(path, "rb") as f:
    outcome("file read1 1<<40", lambda: f.read1(1 << 40))
outcome("BufferedReader buffer 1<<40", lambda: io.BufferedReader(io.BytesIO(b"x"), 1 << 40))
if os.name == "posix":  # CPython clamps os.read to INT_MAX on Windows
    rfd = os.open(path, os.O_RDONLY)
    outcome("os.read 1<<40", lambda: os.read(rfd, 1 << 40))
    os.close(rfd)
os.remove(path)

left, right = socket.socketpair()
outcome("sock.recv 1<<40", lambda: left.recv(1 << 40))
outcome("sock.recvfrom 1<<40", lambda: left.recvfrom(1 << 40))
left.close()
right.close()

for name in ("center", "ljust", "rjust"):
    outcome("bytes." + name + " 1<<40", lambda: getattr(b"x", name)(1 << 40))
    outcome("bytearray." + name + " 1<<40", lambda: getattr(bytearray(b"x"), name)(1 << 40))
outcome("bytes.zfill 1<<40", lambda: b"x".zfill(1 << 40))
outcome("bytearray.zfill 1<<40", lambda: bytearray(b"x").zfill(1 << 40))
outcome("bytes.center ok", lambda: b"x".center(5, b"-"))
