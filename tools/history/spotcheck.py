"""Print 20 random model-derived facts from graph.json (12 relations, 8 entities, seed 7) beside the vault line they cite.

Usage: python3 -I spotcheck.py [~/Robin/history/graph.json] [/Volumes/Elements/OBSIDIAN]
Mark each one right or wrong by hand: precision is right / 20. Reads local files only.
"""
import json, os, random, sys

graph = os.path.expanduser(sys.argv[1] if len(sys.argv) > 1 else "~/Robin/history/graph.json")
vault = sys.argv[2] if len(sys.argv) > 2 else "/Volumes/Elements/OBSIDIAN"
g = json.load(open(graph))
by = {e["id"]: e for e in g["entities"]}


def notes_prov(x):
    return [p for p in x.get("provenance") or [] if str(p.get("source", "")).startswith("obsidian/")]


def line_of(p):
    path = os.path.join(vault, p["source"][len("obsidian/"):])
    try:
        lines = open(path, encoding="utf-8").read().split("\n")
    except OSError:
        return "(note not readable)"
    n = p.get("line") or 0
    return lines[n - 1][:260] if 0 < n <= len(lines) else "(no such line)"


rels = [r for r in g["relations"] if notes_prov(r)]
ents = [e for e in g["entities"] if notes_prov(e) and "structured" not in (e.get("origins") or [])]
random.seed(7)
pick = [("rel", r) for r in random.sample(rels, min(12, len(rels)))] + [("ent", e) for e in random.sample(ents, min(8, len(ents)))]
for i, (kind, x) in enumerate(pick, 1):
    p = notes_prov(x)[0]
    if kind == "rel":
        fact = f"({by[x['source_id']]['name']}) -{x['type']}-> ({by[x['target_id']]['name']}) {json.dumps(x.get('properties') or {})}"
    else:
        fact = f"({x['name']}) IS_A {x['type']} {json.dumps({k: v for k, v in (x.get('properties') or {}).items()})}"
    print(f"S{i}\t{fact}\n\tcite {p['source']}:{p.get('line')}\n\tevidence: {(p.get('evidence') or '')[:220]}\n\tline: {line_of(p)}\n")
