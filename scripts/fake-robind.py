#!/usr/bin/env python3
"""Tiny fake robind for testing Robin.app. Usage: ROBIN_SOCKET=/tmp/x.sock fake-robind.py [seconds]"""
import json, os, socket, struct, sys, threading, time

path = os.environ["ROBIN_SOCKET"]
life = float(sys.argv[1]) if len(sys.argv) > 1 else 10
hold = float(os.environ.get("FAKE_HOLD", "3"))
if os.path.exists(path):
    os.unlink(path)
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(path)
srv.listen(1)
srv.settimeout(life)

def send(c, obj):
    b = json.dumps(obj).encode()
    c.sendall(struct.pack(">I", len(b)) + b)

def recv_exact(c, n):
    buf = b""
    while len(buf) < n:
        d = c.recv(n - len(buf))
        if not d:
            return None
        buf += d
    return buf

def script(c):
    send(c, {"type": "presence", "state": "listening", "label": None})
    time.sleep(1.0)
    send(c, {"type": "presence", "state": "heard", "label": "Open Calculator"})
    time.sleep(hold)
    send(c, {"type": "presence", "state": "idle", "label": None})

try:
    c, _ = srv.accept()
except socket.timeout:
    sys.exit(0)
c.settimeout(None)
threading.Thread(target=script, args=(c,), daemon=True).start()
end = time.time() + life
while time.time() < end:
    h = recv_exact(c, 4)
    if not h:
        break
    body = recv_exact(c, struct.unpack(">I", h)[0])
    if body is None:
        break
    print(body.decode(), flush=True)
os.unlink(path)
