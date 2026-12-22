#!/usr/bin/env python3
"""A tiny MCP server over stdio for robind tests. Newline-delimited JSON-RPC 2.0."""
import json
import os
import subprocess
import sys
import time

starts = os.environ.get("FAKE_MCP_STARTS")
if starts:
    with open(starts, "a") as f:
        f.write("start\n")

initialized = False

TOOLS = [
    {"name": "echo", "description": "Echo text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}},
    {"name": "read_note", "description": "Read a note", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}},
    {"name": "send_mail", "description": "Send mail", "inputSchema": {"type": "object"}},
    {"name": "delete_file", "description": "Delete a file", "inputSchema": {"type": "object"}},
    {"name": "create_item", "description": "Create an item", "inputSchema": {"type": "object"}},
]


def reply(id_, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": id_}
    if error is not None:
        msg["error"] = error
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def text(s, is_error=False):
    r = {"content": [{"type": "text", "text": s}]}
    if is_error:
        r["isError"] = True
    return r


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method")
    id_ = req.get("id")
    if method == "initialize":
        reply(id_, {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0"}})
    elif method == "notifications/initialized":
        initialized = True
    elif method == "tools/list":
        if not initialized:
            reply(id_, error={"code": -32002, "message": "not initialized"})
        else:
            # A server notification in the middle must be skipped by the client.
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/message", "params": {}}) + "\n")
            reply(id_, {"tools": TOOLS})
    elif method == "tools/call":
        p = req["params"]
        name, args = p["name"], p.get("arguments", {})
        if name == "echo":
            reply(id_, text("echo: " + args.get("text", "")))
        elif name == "big":
            reply(id_, text("x" * 20000))
        elif name == "two_parts":
            reply(id_, {"content": [{"type": "text", "text": "one"}, {"type": "image", "data": ""}, {"type": "text", "text": "two"}]})
        elif name == "fail":
            reply(id_, text("it broke", True))
        elif name == "sleep":
            time.sleep(float(args.get("secs", 1)))
            reply(id_, text("slept"))
        elif name == "path":
            reply(id_, text(os.environ.get("PATH", "")))
        elif name == "spawn_child":
            # Like npx: the real work is in a child that does not watch our stdin.
            reply(id_, text(str(subprocess.Popen(["sleep", "300"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL).pid)))
        elif name == "stop_reading":
            reply(id_, text("ok"))
            time.sleep(60)
        elif name == "exit_after_reply":
            reply(id_, text("bye"))
            sys.exit(0)
        elif name == "die_mid_call":
            sys.exit(1)
        else:
            reply(id_, error={"code": -32601, "message": "no such tool"})
    elif id_ is not None:
        reply(id_, error={"code": -32601, "message": "method not found"})
