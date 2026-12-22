#!/usr/bin/env python3
"""Summarises Robin's audit log: command latency percentiles (nearest rank) and ignored utterances."""
import json, math, sys, os
path = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser('~/Library/Application Support/Robin/audit.jsonl')
# The older records moved aside when the file got large.
old = path[:-len('.jsonl')] + '.1.jsonl' if path.endswith('.jsonl') else ''
rows = [json.loads(l) for p in (old, path) if p and (p == path or os.path.exists(p)) for l in open(p) if l.strip()]
acts = [r for r in rows if r['kind'] != 'ignored']
print(f"{len(acts)} actions ({sum(not r['ok'] for r in acts)} failed), {sum(r['kind'] == 'ignored' for r in rows)} ignored utterances")
for r in acts:
    m = r['ms']
    print(f"  {r['kind']:9} {r['target']:12} ok={r['ok']!s:5} heard {m['speech_end_to_heard']} dispatch {m['speech_end_to_dispatch']} done {m['speech_end_to_done']}" + (f"  error={r['error']}" if r['error'] else ''))
def stat(name, xs):
    neg = sum(1 for x in xs if x is not None and x < 0)
    if neg: print(f"  note: {neg} negative value(s) in {name}: the action ran before the measured speech end")
    xs = sorted(x for x in xs if x is not None)
    if not xs: return print(f"{name}: no samples")
    at = lambda p: xs[max(0, math.ceil(p * len(xs)) - 1)]
    print(f"{name}: p50 {at(.5):.0f} ms, p95 {at(.95):.0f} ms, max {xs[-1]:.0f} ms (n={len(xs)})")
for kind in ('open_app', 'quit_app'):
    k = [r for r in acts if r['kind'] == kind and r['ok']]
    stat(f"{kind} speech end -> dispatch", [r['ms']['speech_end_to_dispatch'] for r in k])
    stat(f"{kind} speech end -> done", [r['ms']['speech_end_to_done'] for r in k])
