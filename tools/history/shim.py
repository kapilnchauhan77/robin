#!/usr/bin/env python3 -I
"""OpenAI-compatible /v1/chat/completions on 127.0.0.1, answered by `codex app-server` (ChatGPT sign-in).

Shim for Ontology Anything, run by `robin-history refresh` (crates/robind/src/history_build.rs). Stdlib only. Never logs content or the token.
Env in: SHIM_TOKEN (bearer), SHIM_PORT_FILE (where to write the chosen port), SHIM_CACHE (dir),
SHIM_MODEL (default gpt-6.1-terra), SHIM_EFFORT (default low), SHIM_CONCURRENCY (default 3).
"""
import hashlib, hmac, http.server, json, os, queue, socketserver, subprocess, sys, threading, time

TOKEN = os.environ["SHIM_TOKEN"]
MODEL = os.environ.get("SHIM_MODEL", "gpt-6.1-terra")
EFFORT = os.environ.get("SHIM_EFFORT", "low")
CACHE = os.environ["SHIM_CACHE"]
CODEX_HOME = os.path.expanduser("~/Library/Caches/Robin/codex")
CWD = os.environ.get("SHIM_CWD", CACHE)
ALLOWED = {"userMessage", "agentMessage", "reasoning", "plan", "contextCompaction"}
SIGNED_OUT = "codex_signed_out_or_api_key"
RECYCLE_AFTER = 25
TURN_TIMEOUT = 240
SLOTS = threading.BoundedSemaphore(int(os.environ.get("SHIM_CONCURRENCY", "3")))
STATS = {"calls": 0, "cache_hits": 0, "errors": 0, "refused": 0, "secs": 0.0}
STATS_LOCK = threading.Lock()


def log(msg):
    print(f"shim: {msg}", file=sys.stderr, flush=True)


class Conn:
    """One app-server process: JSON-RPC lines over stdio."""

    def __init__(self):
        home = os.environ["HOME"]
        env = {
            "HOME": home,
            "PATH": f"/opt/homebrew/bin:/usr/local/bin:{home}/.local/bin:/usr/bin:/bin",
            "CODEX_HOME": CODEX_HOME,
            "LANG": os.environ.get("LANG", "en_US.UTF-8"),
            "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
        }
        self.p = subprocess.Popen(["codex", "app-server"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env, cwd=CODEX_HOME, text=True, bufsize=1,
                                  preexec_fn=lambda: os.umask(0o077))
        self.lock = threading.Lock()
        self.next_id = 0
        self.pending = {}
        self.threads = {}
        self.started = 0
        self.active = 0
        threading.Thread(target=self.reader, daemon=True).start()
        try:
            self.handshake()
        except BaseException:
            # Nobody else holds this connection: its Codex would stay until the run ends.
            self.close()
            raise

    def handshake(self):
        self.call("initialize", {"clientInfo": {"name": "robin-history-shim", "title": "Robin history", "version": "0.1"}})
        self.send({"method": "initialized"})
        acct = self.call("account/read", {})
        if (acct.get("account") or {}).get("type") != "chatgpt":
            raise RuntimeError(SIGNED_OUT)

    def alive(self):
        return self.p.poll() is None

    def send(self, m):
        with self.lock:
            self.p.stdin.write(json.dumps(m) + "\n")
            self.p.stdin.flush()

    def fire(self, method, params):
        with self.lock:
            self.next_id += 1
            rid = self.next_id
        self.send({"id": rid, "method": method, "params": params})

    def call(self, method, params, timeout=30):
        q = queue.Queue()
        with self.lock:
            self.next_id += 1
            rid = self.next_id
            self.pending[rid] = q
        self.send({"id": rid, "method": method, "params": params})
        r = q.get(timeout=timeout)
        if "error" in r:
            raise RuntimeError(f"codex_error:{method}")
        return r.get("result", {})

    def reader(self):
        for line in self.p.stdout:
            try:
                m = json.loads(line)
            except ValueError:
                continue
            method, rid = m.get("method"), m.get("id")
            if method and rid is not None:
                # A server request (approval, tool call): refuse it and fail that thread's turn.
                self.send({"id": rid, "error": {"code": -32000, "message": "not allowed"}})
                t = (m.get("params") or {}).get("threadId")
                if t in self.threads:
                    self.threads[t].put({"method": "shim/refused"})
            elif method:
                t = (m.get("params") or {}).get("threadId")
                if t in self.threads:
                    self.threads[t].put(m)
            elif rid is not None:
                q = self.pending.pop(rid, None)
                if q:
                    q.put(m)
        for q in list(self.threads.values()):
            q.put({"method": "shim/down"})
        for q in list(self.pending.values()):
            q.put({"error": {}})

    def turn(self, system, text):
        r = self.call("thread/start", {"model": MODEL, "baseInstructions": system, "approvalPolicy": "never",
                                       "sandbox": "read-only", "ephemeral": True, "cwd": CWD})
        tid = r["thread"]["id"]
        q = queue.Queue()
        self.threads[tid] = q
        turn_id = None
        try:
            r = self.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": text}],
                                         "effort": EFFORT})
            turn_id = r["turn"]["id"]
            buf, done = "", None
            deadline = time.time() + TURN_TIMEOUT
            while True:
                m = q.get(timeout=max(1, deadline - time.time()))
                p = m.get("params") or {}
                of = p.get("turnId") or (p.get("turn") or {}).get("id")
                if of and of != turn_id:
                    continue
                meth = m.get("method")
                if meth == "shim/refused":
                    raise PermissionError("tool_refused")
                if meth == "shim/down":
                    raise RuntimeError("codex_down")
                if meth == "item/started":
                    ty = (p.get("item") or {}).get("type", "")
                    if ty not in ALLOWED:
                        raise PermissionError("tool_refused")
                    if ty == "agentMessage":
                        buf = ""
                elif meth == "item/agentMessage/delta":
                    buf += p.get("delta", "")
                elif meth == "item/completed" and (p.get("item") or {}).get("type") == "agentMessage":
                    done = (p["item"] or {}).get("text")
                elif meth == "turn/completed":
                    turn_id = None
                    t = p.get("turn") or {}
                    if t.get("status") == "completed":
                        return done if done is not None else buf
                    info = json.dumps(t.get("error", {})).lower()
                    raise RuntimeError("codex_limit" if ("usagelimit" in info or "ratelimit" in info) else "model")
        finally:
            if turn_id:
                try:
                    self.fire("turn/interrupt", {"threadId": tid, "turnId": turn_id})
                except Exception:
                    pass
            self.threads.pop(tid, None)
            try:
                self.fire("thread/unsubscribe", {"threadId": tid})
            except Exception:
                pass

    def close(self):
        try:
            self.p.stdin.close()
            self.p.terminate()
        except Exception:
            pass


class Pool:
    def __init__(self):
        self.lock = threading.Lock()
        self.conn = None
        self.signed_out = False

    def acquire(self):
        with self.lock:
            # Signing in does not happen during a run: the other notes fail at once, without a Codex each.
            if self.signed_out:
                raise RuntimeError(SIGNED_OUT)
            if self.conn is None or not self.conn.alive() or self.conn.started >= RECYCLE_AFTER:
                old = self.conn
                try:
                    self.conn = Conn()
                except RuntimeError as e:
                    self.signed_out = str(e) == SIGNED_OUT
                    raise
                if old and old.active == 0:
                    old.close()
            c = self.conn
            c.started += 1
            c.active += 1
            return c

    def release(self, c):
        with self.lock:
            c.active -= 1
            if c is not self.conn and c.active == 0:
                c.close()


POOL = Pool()


def prompt_from(body):
    system, parts = [], []
    for m in body.get("messages", []):
        content = m.get("content")
        if isinstance(content, list):
            content = "\n".join(c.get("text", "") for c in content if c.get("type") == "text")
        content = content or ""
        if m.get("role") == "system":
            system.append(content)
        else:
            parts.append(content if len(body["messages"]) <= 2 else f"[{m.get('role')}]\n{content}")
    rf = body.get("response_format") or {}
    if rf.get("type") == "json_schema":
        schema = (rf.get("json_schema") or {}).get("schema")
        parts.append("Reply with one JSON object only, no prose and no code fence, matching this JSON Schema:\n"
                     + json.dumps(schema))
    elif rf.get("type") == "json_object":
        parts.append("Reply with one JSON object only, no prose and no code fence.")
    sys_text = "\n\n".join(system) or "You are a precise information extraction engine."
    sys_text += "\nYou have no tools. Never call a tool, run a command or read a file. Answer from the text given."
    return sys_text, "\n\n".join(parts)


def strip_fence(s):
    t = s.strip()
    if t.startswith("```"):
        t = t.split("\n", 1)[1] if "\n" in t else ""
        if t.rstrip().endswith("```"):
            t = t.rstrip()[:-3]
    return t.strip()


def usable(body, answer):
    """Whether the answer is what was asked for: JSON when the request has a response_format."""
    if not body.get("response_format"):
        return True
    try:
        json.loads(answer)
        return True
    except ValueError:
        return False


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def reply(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authed(self):
        got = self.headers.get("Authorization", "")
        return hmac.compare_digest(got.encode(), f"Bearer {TOKEN}".encode())

    def do_GET(self):
        if not self.authed():
            return self.reply(401, {"error": {"message": "unauthorized"}})
        if self.path.rstrip("/").endswith("/models"):
            return self.reply(200, {"object": "list", "data": [{"id": MODEL, "object": "model"}]})
        if self.path.rstrip("/").endswith("/stats"):
            with STATS_LOCK:
                return self.reply(200, dict(STATS))
        self.reply(404, {"error": {"message": "not found"}})

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(n)
        if not self.authed():
            return self.reply(401, {"error": {"message": "unauthorized"}})
        if not self.path.rstrip("/").endswith("/chat/completions"):
            return self.reply(404, {"error": {"message": "not found"}})
        try:
            body = json.loads(raw)
        except ValueError:
            return self.reply(400, {"error": {"message": "bad json"}})
        if body.get("stream"):
            return self.reply(400, {"error": {"message": "streaming not supported"}})
        if body.get("logprobs"):
            return self.reply(400, {"error": {"message": "logprobs not supported"}})
        if body.get("tools") or body.get("functions"):
            return self.reply(400, {"error": {"message": "tools not supported"}})
        system, text = prompt_from(body)
        key = hashlib.sha256(json.dumps([MODEL, EFFORT, system, text]).encode()).hexdigest()
        path = os.path.join(CACHE, key + ".json")
        answer = None
        if os.path.exists(path):
            with open(path) as f:
                answer = json.load(f)["answer"]
        if answer is not None and usable(body, answer):
            with STATS_LOCK:
                STATS["cache_hits"] += 1
            # Marks the answer as used in this run: robin-history keeps only those (history_build.rs prune_unused).
            os.utime(path)
        else:
            with SLOTS:
                c = None
                t0 = time.time()
                try:
                    c = POOL.acquire()
                    answer = c.turn(system, text)
                except PermissionError:
                    with STATS_LOCK:
                        STATS["refused"] += 1
                    log("turn refused (tool item)")
                    return self.reply(502, {"error": {"message": "tool_refused"}})
                except Exception as e:
                    code = str(e).split(":")[0] if str(e) else type(e).__name__
                    with STATS_LOCK:
                        STATS["errors"] += 1
                    log(f"turn failed ({code})")
                    status = 429 if code == "codex_limit" else 502
                    return self.reply(status, {"error": {"message": code}})
                finally:
                    if c:
                        POOL.release(c)
                dt = time.time() - t0
            with STATS_LOCK:
                STATS["calls"] += 1
                STATS["secs"] += dt
            if body.get("response_format"):
                answer = strip_fence(answer)
            if not usable(body, answer):
                # Never cached: the same prompt is asked again next run.
                with STATS_LOCK:
                    STATS["errors"] += 1
                log("turn failed (bad_json)")
                return self.reply(502, {"error": {"message": "bad_json"}})
            tmp = path + ".tmp"
            fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w") as f:
                json.dump({"answer": answer}, f)
            os.replace(tmp, path)
            log(f"turn ok {dt:.1f}s")
        self.reply(200, {
            "id": "chatcmpl-" + key[:24], "object": "chat.completion", "created": int(time.time()),
            "model": MODEL,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": answer}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
        })


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


def main():
    os.umask(0o077)
    os.makedirs(CACHE, mode=0o700, exist_ok=True)
    srv = Server(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    with open(os.environ["SHIM_PORT_FILE"], "w") as f:
        f.write(str(port))
    log(f"listening on 127.0.0.1:{port}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
