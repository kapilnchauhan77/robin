#!/usr/bin/env python3
# A stand-in for `claude -p` in stream-json mode that does a Hands task in the lines format. FAKE_CLICK holds labels,
# split by "|": the Nth turn of a conversation clicks the Nth of them, as the line `click eN` written a piece at a time,
# and says `done` when none is left. Its name has the model it was started with.
import json, os, re, sys, time

inited = False
turn = 0
known = {}

def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()

def delta(text):
    out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}}})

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
    warm = text.startswith("Warm-up, no task yet")
    body = '{"ready":true}'
    if not warm:
        labels = [l for l in os.environ.get("FAKE_CLICK", "").split("|") if l]
        body = ""
        # A kept conversation hears only what changed, so the numbers of the rows are remembered from every screen it saw.
        for n, label in re.findall(r'^[~+]? ?(e\d+) (?!text ")[\w -]+ "([^"]+)"', text, re.M):
            known[label] = n
        if turn < len(labels):
            found = known.get(labels[turn])
            if found:
                delta("click " + found + "\n")
                body = "click " + found + "\n"
                time.sleep(0.05)
        else:
            delta('done "Done."\n')
            body = 'done "Done."\n'
        turn += 1
    usage = {"input_tokens": 1000 if warm else 10, "cache_read_input_tokens": 0 if warm else 20,
             "cache_creation_input_tokens": 0 if warm else 30, "output_tokens": 0 if warm else 5}
    if warm:
        delta(body)
    # As claude does it: the type of a long line is not at its start.
    out({"uuid": "0" * 400, "subtype": "success", "is_error": False, "result": body, "usage": usage, "type": "result"})
