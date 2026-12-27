"""A tiny SOCKS5 server with a password. Logs what clients ask for."""

import socket
import struct
import sys
import threading

port_file, log_file = sys.argv[1:3]
log = open(log_file, "a", buffering=1)


def exactly(s, n):
    data = b""
    while len(data) < n:
        part = s.recv(n - len(data))
        if not part:
            raise ConnectionError
        data += part
    return data


def pump(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    try:
        b.shutdown(socket.SHUT_WR)
    except OSError:
        pass


def serve(c):
    try:
        _, n = exactly(c, 2)
        exactly(c, n)
        c.sendall(b"\x05\x02")
        user = exactly(c, exactly(c, 2)[1])
        password = exactly(c, exactly(c, 1)[0])
        ok = (user, password) == (b"smoke", b"hunter2-proxy-password")
        c.sendall(b"\x01" + (b"\x00" if ok else b"\x01"))
        if not ok:
            return
        kind = exactly(c, 4)[3]
        if kind == 3:
            host = exactly(c, exactly(c, 1)[0]).decode()
        else:
            host = socket.inet_ntop(*((socket.AF_INET, exactly(c, 4)) if kind == 1 else (socket.AF_INET6, exactly(c, 16))))
        port = struct.unpack("!H", exactly(c, 2))[0]
        log.write(f"{'domain' if kind == 3 else 'address'} {host} {port}\n")
        try:
            up = socket.create_connection((host, port), 15)
        except OSError:
            c.sendall(b"\x05\x04\x00\x01" + bytes(6))
            return
        up.settimeout(None)
        c.sendall(b"\x05\x00\x00\x01" + bytes(6))
        t = threading.Thread(target=pump, args=(c, up), daemon=True)
        t.start()
        pump(up, c)
        t.join()
        up.close()
    except (ConnectionError, OSError):
        pass
    finally:
        c.close()


server = socket.create_server(("127.0.0.1", 0))
with open(port_file, "w") as f:
    f.write(str(server.getsockname()[1]))
while True:
    client, _ = server.accept()
    threading.Thread(target=serve, args=(client,), daemon=True).start()
