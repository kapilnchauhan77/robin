#!/usr/bin/env python3
"""Tiny fake robind for testing Robin.app. Usage: ROBIN_SOCKET=/tmp/x.sock fake-robind.py [seconds]

It prints what the app sends. Alone it plays "Open Calculator" on the mark.

FAKE_PLAY=heard,task_state   sends these messages of crates/robind/tests/fixtures/contracts.json instead, FAKE_HOLD
                             seconds apart. FAKE_PLAY=bar sends nothing by itself. With either it also answers the app:
  settings_watch, settings_reload   the settings_state of the fixtures. It never changes
  typed                             a task in `task_state` steps until it is done. "refuse" is refused
  task, bar                         stop, go on, do it again, and a pause while the bar has the keyboard
  provider_test, provider_models    a good answer, or the failure FAKE_CODE (no_key, not_running, ...)

`act`, `act_key`, `capture_screen`, `settings_set_*` and `dot_draft` do something on the Mac they run on: the app
presses keys, takes a picture, writes its settings file or opens a link."""
import json, os, socket, struct, sys, threading, time

path = os.environ["ROBIN_SOCKET"]
life = float(sys.argv[1]) if len(sys.argv) > 1 else 10
hold = float(os.environ.get("FAKE_HOLD", "3"))
play = [n for n in os.environ.get("FAKE_PLAY", "").split(",") if n]
code = os.environ.get("FAKE_CODE")
fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../crates/robind/tests/fixtures")
def fixture(name):
    with open(os.path.join(fixtures, name)) as f:
        return json.load(f)
messages = fixture("contracts.json")["to_app"] if play else {}
unknown = [n for n in play if n not in messages and n != "bar"]
if unknown:
    sys.exit("no such message: %s. There are: %s" % (", ".join(unknown), ", ".join(messages)))
if os.path.exists(path):
    os.unlink(path)
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(path)
srv.listen(1)
srv.settimeout(life)
sending = threading.Lock()

def send(c, obj):
    b = json.dumps(obj).encode()
    with sending:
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
    if play:
        for name in play:
            if name in messages:
                send(c, messages[name])
                time.sleep(hold)
        return
    send(c, {"type": "presence", "state": "listening", "label": None})
    time.sleep(1.0)
    send(c, {"type": "presence", "state": "heard", "label": "Open Calculator"})
    time.sleep(hold)
    send(c, {"type": "presence", "state": "idle", "label": None})

class Task:
    """A task of four model turns that does nothing."""
    turns = ["Opening Notes\u2026", "Reading the window\u2026", "Typing\u2026", "Checking\u2026"]

    def __init__(self, c):
        self.c, self.lock, self.runs = c, threading.Lock(), 0
        self.phase = self.state = None

    def tell(self, phase, label, **more):
        self.phase = phase
        self.state = {**messages["task_state"], "id": "h%d" % self.runs, "phase": phase, "label": label, "step": self.step, "actions": self.step * 2,
                      "ms": self.step * int(hold * 1000), **more}
        send(self.c, self.state)

    def start(self):
        with self.lock:
            self.runs, self.step, self.phase = self.runs + 1, 0, None
            run = self.runs
        threading.Thread(target=self.go, args=(run,), daemon=True).start()

    def go(self, run):
        while True:
            with self.lock:
                if run != self.runs or self.phase == "stopped" and self.step:
                    return
                if self.phase != "paused" or not self.step:
                    if self.step == len(self.turns):
                        return self.tell("done", "Done", say="The note is ready.", end="done")
                    self.step += 1
                    self.tell("working", self.turns[self.step - 1])
            time.sleep(hold)

    def do(self, what):
        with self.lock:
            on = self.phase in ("working", "paused")
            if what == "stop" and on:
                self.tell("stopped", "Stopped", end="esc")
            elif what == "pause" and self.phase == "working":
                self.tell("paused", "Paused")
            elif what == "go_on" and self.phase == "paused":
                self.tell("working", self.turns[self.step - 1])
        if what == "again" and self.phase and not on:
            self.start()

def answer(c, task, m):
    kind = m.get("type")
    if kind in ("settings_reload", "settings_watch") and m.get("on", True):
        send(c, {**fixture("settings_state.json"), "type": "settings_state", "reply_to": m["id"]})
    elif kind == "typed":
        refused = m["text"].strip().lower() == "refuse"
        send(c, {"type": "typed_ok", "id": m["id"], "as": "refused" if refused else "task"})
        if not refused:
            task.start()
    elif kind == "task" and m["do"] in ("stop", "go_on", "again"):
        task.do(m["do"])
    elif kind == "bar":
        task.do("pause" if m["focus"] else "go_on")
    elif kind in ("provider_test", "provider_models"):
        good = messages["provider_done" if kind == "provider_test" else "provider_done_models"]
        send(c, {**(messages["provider_done_failed"] if code else good), "id": m["id"], "code": code})

try:
    c, _ = srv.accept()
except socket.timeout:
    sys.exit(0)
c.settimeout(None)
threading.Thread(target=script, args=(c,), daemon=True).start()
task = Task(c)
end = time.time() + life
while time.time() < end:
    h = recv_exact(c, 4)
    if not h:
        break
    body = recv_exact(c, struct.unpack(">I", h)[0])
    if body is None:
        break
    print(body.decode(), flush=True)
    if play:
        answer(c, task, json.loads(body))
os.unlink(path)
