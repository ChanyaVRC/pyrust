# Manager RPC authenticates with an HMAC challenge (the authkey never crosses
# the wire) and caps pre-auth frames at 256 bytes (#4337).
import socket
import struct
import threading
from multiprocessing import AuthenticationError, Pipe
from multiprocessing.managers import SyncManager

def main():
    KEY = b"wire-secret-key-4337"
    mgr = SyncManager(address=("127.0.0.1", 0), authkey=KEY)
    mgr.start()

    captured = bytearray()
    lock = threading.Lock()


    def pump(src, dst):
        try:
            while True:
                data = src.recv(65536)
                if not data:
                    break
                with lock:
                    captured.extend(data)
                dst.sendall(data)
        except OSError:
            pass
        finally:
            try:
                dst.shutdown(socket.SHUT_WR)
            except OSError:
                pass


    relay = socket.socket()
    relay.bind(("127.0.0.1", 0))
    relay.listen()


    def serve():
        while True:
            try:
                client_side, _ = relay.accept()
                server_side = socket.create_connection(mgr.address)
            except OSError:
                return
            threading.Thread(target=pump, args=(client_side, server_side), daemon=True).start()
            threading.Thread(target=pump, args=(server_side, client_side), daemon=True).start()


    threading.Thread(target=serve, daemon=True).start()

    client = SyncManager(address=relay.getsockname(), authkey=KEY)
    client.connect()
    d = client.dict()
    d["k"] = 41
    d["k"] = d["k"] + 1
    print("rpc through relay", d["k"])
    with lock:
        print("authkey on the wire", KEY in bytes(captured), len(captured) > 0)

    wrong = SyncManager(address=relay.getsockname(), authkey=b"wrong-key")
    try:
        wrong.connect()
        wrong.dict()
        print("wrong key", "accepted")
    except AuthenticationError:
        print("wrong key", "AuthenticationError")

    # An oversized pre-auth length header is refused: the server drops the peer
    # instead of waiting for (or allocating) a 4 GiB body.
    sock = socket.create_connection(mgr.address)
    sock.settimeout(10)
    header = sock.recv(4)
    challenge = sock.recv(struct.unpack(">I", header)[0])
    print("challenge", challenge.startswith(b"#CHALLENGE#"))
    sock.sendall(struct.pack(">I", 0x7FFFFFFF))
    while sock.recv(4096):
        pass
    print("server closed")
    sock.close()

    # Connection.recv_bytes(maxlength) checks the header before reading the body.
    a, b = Pipe()
    a.send_bytes(b"x" * 1000)
    try:
        b.recv_bytes(10)
    except OSError as exc:
        print("recv_bytes", type(exc).__name__, exc)
    # The oversized frame disables reading on a duplex end (it stays open for
    # sending); the unread body is never parsed as a header.
    print("duplex", b.closed, b.readable, b.writable)
    b.send_bytes(b"ok")
    print(a.recv_bytes())
    try:
        b.recv_bytes()
    except OSError as exc:
        print("recv_bytes again", type(exc).__name__, exc)
    # A read-only end has nothing left to do and closes.
    r, w = Pipe(duplex=False)
    w.send_bytes(b"x" * 1000)
    try:
        r.recv_bytes(10)
    except OSError as exc:
        print("read-only", type(exc).__name__, exc, r.closed)

    # Drop the proxy first: its finalizer talks to the manager through the relay.
    del d
    relay.close()
    mgr.shutdown()


if __name__ == "__main__":
    main()
