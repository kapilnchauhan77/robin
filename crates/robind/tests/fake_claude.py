#!/usr/bin/env python3
# A stand-in for `claude -p` in stream-json mode, for robind's tests. It answers `initialize` with a subscription
# account and draws one node per "Heard:" or "Request:" line. To "we are finished" said to Robin it answers with an end,
# as the real model does. FAKE_LOG: append each user message. FAKE_DELAY:
# seconds to wait before answering a real turn (warm-ups answer at once). FAKE_SAY: answer every real turn as a question
# about the screen, with this text and no marks. FAKE_HOLD: seconds between its first words and the rest.
# FAKE_TASK: plan a task that types this text and is done after it.
# FAKE_LINES: Hands in lines mode. A JSON list with the pieces of the text of each real turn of this process, in order
# (a turn past the list says `done`). FAKE_HOLD is the time between two pieces. FAKE_LINES_LOG: a file that gets
# "turn <n> pid <pid> goal <the message holds the goal> changes <it holds a change list>" when a turn begins and
# "end <n>" when its last piece is written.
import json, os, re, sys, time

log = os.environ.get("FAKE_LOG")
delay = float(os.environ.get("FAKE_DELAY", "0"))
inited = False
turn_no = 0

def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("type") == "control_request":
        out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"),
             "response": {"account": {"subscriptionType": "Max", "apiProvider": "firstParty"}}}})
        continue
    if m.get("type") != "user":
        continue
    text = next(c["text"] for c in m["message"]["content"] if c["type"] == "text")
    if log:
        with open(log, "a") as f:
            f.write(json.dumps(text) + "\n")
    if not inited:
        inited = True
        out({"type": "system", "subtype": "init", "apiKeySource": "none"})
    warm = text.startswith("(Warm-up") or text.startswith("(Nobody") or text.startswith("You are taking over")
    if not warm and delay:
        time.sleep(delay)
    if os.environ.get("FAKE_LINES") and text.startswith("Warm-up"):
        body = '{"fail":"no task"}'
        out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": body}}})
        out({"type": "result", "is_error": False, "result": body})
        continue
    if os.environ.get("FAKE_LINES"):
        script = json.loads(os.environ["FAKE_LINES"])
        pieces = script[turn_no] if turn_no < len(script) else ["done\n"]
        note = os.environ.get("FAKE_LINES_LOG")
        def mark(what):
            if note:
                with open(note, "a") as f:
                    f.write(what + "\n")
        mark("turn %d pid %d goal %s changes %s" % (turn_no, os.getpid(), "<goal>" in text, "Changes since" in text))
        for i, piece in enumerate(pieces):
            if i:
                time.sleep(float(os.environ.get("FAKE_HOLD", "0")))
            out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": piece}}})
        mark("end %d" % turn_no)
        turn_no += 1
        out({"type": "result", "is_error": False, "result": "".join(pieces)})
        continue
    ops = []
    if not warm:
        for l in text.split("\n"):
            mm = re.match(r"(Heard|Request|Heard, may hold a request to you): (.*)", l)
            if not mm:
                continue
            words = re.sub(r"[^A-Za-z0-9 ]", "", mm.group(2)).split()[:4]
            if words:
                ops.append({"node": {"id": "-".join(w.lower() for w in words), "label": " ".join(words).title()}})
        if re.search(r"^(Request|Heard, may).*we are finished", text, re.M):
            ops.append({"end": True})
    body = "\n".join(json.dumps(o) for o in ops) or '{"skip":true}'
    if not warm and os.environ.get("FAKE_SAY"):
        body = json.dumps({"marks": [], "say": os.environ["FAKE_SAY"]})
    if not warm and os.environ.get("FAKE_TASK"):
        body = json.dumps({"say": "Typed it.", "done": True} if "1. type" in text else
                          {"say": "Typing", "action": {"kind": "type", "text": os.environ["FAKE_TASK"], "src": "user"}})
    parts = [body + "\n"]
    if not warm and os.environ.get("FAKE_HOLD"):
        parts = [body[:-8], body[-8:] + "\n"]
    for i, part in enumerate(parts):
        if i:
            time.sleep(float(os.environ["FAKE_HOLD"]))
        out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": part}}})
    out({"type": "result", "is_error": False, "result": body})
