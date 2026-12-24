#!/usr/bin/env python3
"""Stands in for `codex` and `claude` in scripts/test-joint.sh, by the name it is called with. It works in the folder it is in:
`finish` lets a sign-in end well, `fail` lets it end without an account, `reply` is the answer to every question, and
`asked` gets every prompt."""
import json, os, sys, time

home = os.path.dirname(os.path.abspath(__file__))
name = os.path.basename(__file__)
args = sys.argv[1:]
account = os.path.join(home, ".codex/auth.json" if name == "codex" else "claude-account")


def there(f):
    return os.path.exists(os.path.join(home, f))


def out(o):
    print(json.dumps(o), flush=True)


def answer(text):
    if text.startswith(("(Warm-up", "(Nobody", "You are taking over")):
        return '{"skip":true}'
    with open(os.path.join(home, "asked"), "a") as f:
        f.write(json.dumps({"ai": name, "text": text}) + "\n")
    if there("reply"):
        return open(os.path.join(home, "reply")).read()
    return json.dumps({"marks": [], "say": f"{name} zebrafinch answers."})


def sign_in():
    with open(os.path.join(home, "browser"), "a") as f:
        f.write(f"{os.getpid()}\n")
    while not there("finish"):
        if there("fail") or os.getppid() == 1:
            sys.exit(1)
        time.sleep(0.05)
    os.makedirs(os.path.dirname(account), exist_ok=True)
    with open(account + ".new", "w") as f:
        f.write("account")
    os.replace(account + ".new", account)


def codex():
    threads = turns = 0
    for line in sys.stdin:
        m = json.loads(line)
        if "id" not in m:
            continue
        r, more = {}, []
        if m["method"] == "account/read":
            works = os.path.exists(os.path.join(os.environ["CODEX_HOME"], "auth.json"))
            r = {"account": {"type": "chatgpt"} if works else None}
        elif m["method"] == "thread/start":
            threads += 1
            r = {"thread": {"id": f"th{threads}"}}
        elif m["method"] == "turn/start":
            turns += 1
            turn, thread = f"tu{turns}", m["params"]["threadId"]
            text = answer("\n".join(i.get("text", "") for i in m["params"]["input"]))
            r = {"turn": {"id": turn}}
            item = {"type": "agentMessage", "text": text}
            more = [("item/started", {"turnId": turn, "item": item}), ("item/agentMessage/delta", {"turnId": turn, "delta": text}),
                    ("item/completed", {"turnId": turn, "item": item}), ("turn/completed", {"turn": {"id": turn, "status": "completed", "error": None}})]
        out({"id": m["id"], "result": r})
        for method, p in more:
            out({"method": method, "params": {**p, "threadId": thread}})


def claude():
    first = True
    for line in sys.stdin:
        m = json.loads(line)
        if m.get("type") == "control_request":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"),
                 "response": {"account": {"subscriptionType": "Max", "apiProvider": "firstParty"} if os.path.exists(account) else {}}}})
        if m.get("type") != "user":
            continue
        if first:
            first = False
            out({"type": "system", "subtype": "init", "apiKeySource": "none"})
        if not os.path.exists(account):
            out({"type": "assistant", "error": "authentication_failed"})
            out({"type": "result", "is_error": True, "result": "Not logged in"})
            continue
        text = answer("\n".join(c["text"] for c in m["message"]["content"] if c["type"] == "text"))
        out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text + "\n"}}})
        out({"type": "result", "is_error": False, "result": text})


if args[:2] in (["login", "status"], ["auth", "status"]):
    on = os.path.exists(account)
    if name == "codex":
        print("Logged in using ChatGPT" if on else "Not logged in", file=sys.stderr)
    else:
        print(json.dumps({"loggedIn": on, "authMethod": "claude.ai" if on else "none"}))
    sys.exit(0 if on else 1)
elif args == ["login"] or args == ["auth", "login"]:
    sign_in()
elif args == ["app-server"]:
    codex()
else:
    claude()
