#!/usr/bin/env python3
"""Benchmarks robind on its own socket and in its own empty home folder: no model, no microphone, nothing of the user's.
Usage: scripts/bench.py [path/to/robind] [--disk-full]   Prints one JSON object. Exit 1: robind died."""
import json, os, socket, statistics, struct, subprocess, sys, tempfile, time

args = [a for a in sys.argv[1:] if not a.startswith("--")]
BIN = os.path.abspath(args[0] if args else "target/release/robind")
DISK_FULL = "--disk-full" in sys.argv
now = lambda: time.time() * 1000


class Robind:
    def __init__(self, home, err):
        self.sock, t0 = os.path.join(home, "r.sock"), time.time()
        keep = {k: v for k, v in os.environ.items() if not k.startswith(("ROBIN_", "CLAUDE", "CODEX"))}
        env = {**keep, "HOME": home, "ROBIN_BRAIN": "claude", "ROBIN_CLAUDE": "/usr/bin/false", "ROBIN_BOARD_NO_OPEN": "1"}
        self.p = subprocess.Popen([BIN, "--socket", self.sock, "--audit", os.path.join(home, "audit.jsonl")], env=env, stderr=err)
        while True:
            try:
                self.s = socket.socket(socket.AF_UNIX); self.s.connect(self.sock); break
            except OSError:
                if self.p.poll() is not None or time.time() - t0 > 10: sys.exit("robind did not start")
                time.sleep(0.002)
        self.start_ms, self.buf = (time.time() - t0) * 1000, b""
        self.send(type="hello", version="bench", pid=1)

    def send(self, **m):
        b = json.dumps(m).encode()
        self.s.sendall(struct.pack(">I", len(b)) + b)

    def say(self, u, text, final=True):
        self.send(type="transcript", utterance=u, text=text, final=final, t_heard=now(), t_speech_end=now() if final else None)

    def wait(self, kind, secs):
        end = time.time() + secs
        while time.time() < end:
            if len(self.buf) >= 4 and len(self.buf) >= 4 + (n := struct.unpack(">I", self.buf[:4])[0]):
                m, self.buf = json.loads(self.buf[4:4 + n]), self.buf[4 + n:]
                if m["type"] == kind: return m
                continue
            self.s.settimeout(max(0.001, end - time.time()))
            try: d = self.s.recv(65536)
            except socket.timeout: return None
            if not d: return None
            self.buf += d
        return None

    def open_app(self, u, secs=5):
        t = time.perf_counter(); self.say(u, "Robin, open Calculator")
        m = self.wait("action", secs)
        if not m: return None
        dt = (time.perf_counter() - t) * 1000
        self.send(type="action_result", id=m["id"], ok=True, error=None, t_done=now())
        return dt

    def cpu_rss(self):
        t, rss = subprocess.check_output(["ps", "-o", "time=,rss=", "-p", str(self.p.pid)], text=True).split()
        m, s = t.split(":"); return int(m) * 60 + float(s), int(rss) / 1024


def pct(v): v = sorted(v); return {"p50": round(statistics.median(v), 2), "p95": round(v[int(len(v) * .95)], 2), "max": round(v[-1], 2)}


def main():
    with tempfile.TemporaryDirectory(prefix="rb", dir="/tmp") as home:
        hist = os.path.join(home, "Robin/history"); os.makedirs(hist)
        ents = [{"id": f"p{i}", "name": f"Person{i} Sample{i}", "type": "Person"} for i in range(600)]
        json.dump({"entities": ents, "relations": []}, open(os.path.join(hist, "graph.json"), "w"))
        err = open(os.path.join(home, "err.log"), "wb")
        vol = None
        if DISK_FULL:
            img = os.path.join(home, "d.dmg"); vol = os.path.join(home, "vol"); os.mkdir(vol)
            subprocess.run(["hdiutil", "create", "-size", "2m", "-fs", "HFS+", "-volname", "rb", img], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            subprocess.run(["hdiutil", "attach", img, "-mountpoint", vol, "-nobrowse"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            err = open(os.path.join(vol, "err.log"), "ab", buffering=0)
            try:
                f = open(os.path.join(vol, "fill"), "wb", buffering=0)
                while f.write(b"x" * 4096): pass
            except OSError: pass
            try:
                while err.write(b"x"): pass
            except OSError: pass
        r = None
        try:
            r = Robind(home, err)
            out = {"start_ms": round(r.start_ms, 1)}
            if DISK_FULL:
                out["action_ms"] = r.open_app(1, 2); out["survives_full_disk"] = r.p.poll() is None
                print(json.dumps(out)); return 0 if out["survives_full_disk"] and out["action_ms"] else 1
            time.sleep(1); out["idle_rss_mb"] = round(r.cpu_rss()[1], 1)
            out["command_ms"] = pct([x for x in (r.open_app(u) for u in range(1, 201)) if x is not None])
            c0, _ = r.cpu_rss(); words = ("so we looked at the quarterly numbers and the team said person42 will call back about the billing change next week " * 2).split()
            t = time.perf_counter()
            for u in range(1000, 1200):
                for n in range(1, len(words) + 1): r.say(u, " ".join(words[:n]), n == len(words))
            r.open_app(2000, 60); n = 200 * len(words)
            out["partials"] = {"n": n, "us_each_wall": round((time.perf_counter() - t) * 1e6 / n, 1), "us_each_cpu": round((r.cpu_rss()[0] - c0) * 1e6 / n, 1)}
            c0, _ = r.cpu_rss(); t = time.perf_counter()
            for i in range(20000): r.send(type="user_input", kind="pointer", t=now())
            r.open_app(2001, 60)
            out["user_input"] = {"n": 20000, "us_each_wall": round((time.perf_counter() - t) * 1e6 / 20000, 1), "us_each_cpu": round((r.cpu_rss()[0] - c0) * 1e6 / 20000, 1)}
            out["log_kb"] = os.path.getsize(os.path.join(home, "err.log")) // 1024
            c0, _ = r.cpu_rss(); time.sleep(20); c1, rss = r.cpu_rss()
            out["idle_cpu_pct"] = round((c1 - c0) / 20 * 100, 2); out["rss_after_mb"] = round(rss, 1)
            print(json.dumps(out)); return 0 if r.p.poll() is None else 1
        finally:
            if r: r.p.terminate(); r.p.wait()
            err.close()
            if vol: subprocess.run(["hdiutil", "detach", vol, "-force"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


sys.exit(main())
