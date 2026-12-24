#!/usr/bin/env python3
# A stand-in for `claude -p` in stream-json mode that does a Hands task. FAKE_PRESS holds labels, split by "|": each
# turn presses the first of them that is on the screen, each once, and says it is done when none is left. Its name has
# the model it was started with.
import json, os, re, sys

inited = False

def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    m = json.loads(line)
    if m.get("type") == "control_request":
        out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"),
             "response": {"account": {"subscriptionType": "Max", "apiProvider": "firstParty"}}}})
        continue
    if m.get("type") != "user":
        continue
    if not inited:
        inited = True
        out({"type": "system", "subtype": "init", "apiKeySource": "none", "model": "fake-" + sys.argv[sys.argv.index("--model") + 1]})
    content = m["message"]["content"]
    text = content if isinstance(content, str) else next(c["text"] for c in content if c["type"] == "text")
    warm = "Goal: " not in text
    answer = {"done": True, "say": "All done."}
    for label in os.environ.get("FAKE_PRESS", "").split("|"):
        found = re.search(r'^(e\d+) \w+ "' + re.escape(label) + '"', text, re.M)
        # A step's result is on its line under "Steps so far", and what it pressed is under the same number in the block.
        done = any(re.search(rf'^{n}\. press ok$', text, re.M) for n in re.findall(r'^(\d+)\. "' + re.escape(label) + '"', text, re.M))
        if found and not done:
            answer = {"say": "Pressing it.", "action": {"kind": "press", "el": found.group(1)}}
            break
    body = '{"ready":true}' if warm else json.dumps(answer)
    usage = {"input_tokens": 1000 if warm else 10, "cache_read_input_tokens": 0 if warm else 20,
             "cache_creation_input_tokens": 0 if warm else 30, "output_tokens": 0 if warm else 5}
    out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": body}}})
    # As claude does it: the type of a long line is not at its start.
    out({"uuid": "0" * 400, "subtype": "success", "is_error": False, "result": body, "usage": usage, "type": "result"})
