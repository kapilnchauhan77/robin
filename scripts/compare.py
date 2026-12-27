#!/usr/bin/env python3
"""Runs Robin's speed bench and another app's runner in turn and prints one table (docs/HANDS.md, "Speed bench").

  compare.py run --robin target/release/hands-bench --other PATH --out FOLDER [--cases C1,C2] [--paths shipped,model]
             [--formats json,lines] [--goals 1] [--rounds 20] [--idle-ms 3000] [--draw PROGRAM] [--claude PATH] [--other-rev TEXT] [--valid]
  compare.py table RECORDS.jsonl... [--against OLDER.jsonl]

`run` starts each program once per round, in the order A B B A, and writes `records.jsonl` and `table.md` to a new
folder in --out. The other runner takes the same options, reads the same case files and prints the same records. `--formats` names the
formats of Hands that Robin runs, one block of rounds for each (default json: the arguments are then exactly as before).
Only Robin's program gets `--format`, never the other one. Each record belongs to one format: Robin's `format`, and for
the other runner the format of the block it ran in (`pair`, added here). Rows, tables and the comparison with an older run
are made per format, never across: a record without a format is JSON. C6 and C7 need no model and run once, with JSON.
Each round of C1 to C5 makes model calls on the signed-in account. Without --draw it builds the program that draws the
screens (evals/hands/bench/draw.swift). `--draw none` sends no pictures and is for tests: not together with --valid.
The first turn of C1 and C2 may carry `typed_dispatch_ms` and `typed_looks` (typed words to the first action dispatched). They make
a row of their own, and a second row, labelled simulated, that adds 24 ms for each counted look. Only records that have the fields
get them. A right run without a time or count in it gives its row no verdict.
`table` prints the table of older runs. With --against it ends with 1 when a time of Robin got more than 10% worse.
"""
import argparse
import json
import math
import os
import random
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
CASES = os.path.join(HERE, "..", "evals", "hands", "bench")
# The fewest right rounds that count: single turns, and whole tasks.
MIN_ROUNDS = {"turn": 20, "task": 10}
# What was measured over this load average does not count, whatever its record says.
LOAD_END = 10
WORSE = 1.10


def pct(values, p):
    """Nearest rank, like hands-bench: a measured value, never one in between."""
    s = sorted(values)
    return s[max(math.ceil(len(s) * p), 1) - 1] if s else None


def interval(a, b, times=2000):
    """The 95% interval of p50(a) - p50(b), from random draws of the same sizes. The same input gives the same answer."""
    rnd = random.Random(1)
    d = [pct(rnd.choices(a, k=len(a)), 0.5) - pct(rnd.choices(b, k=len(b)), 0.5) for _ in range(times)]
    return pct(d, 0.025), pct(d, 0.975)


def verdict(low, high, other_p50):
    """Of Robin's p50 minus the other's: all below 0 wins, less than 50 ms (or 5%) more is no worse."""
    if high < 0:
        return "Win"
    if high < max(50.0, 0.05 * other_p50):
        return "No worse"
    return "Loss" if low > 0 else "Open"


def fmt(r):
    """The format of Hands a record belongs to. Robin says it in `format`, and an older record has none: it is JSON. The
    other runner has no format of its own: it belongs to the block it ran in, which `run` writes as `pair`."""
    return (r.get("format") if r.get("app") == "robin" else r.get("pair")) or "json"


def key(r):
    if r["kind"] == "settle":
        return ("C6", "change %g, walk %g" % (r["change_ms"], r["walk_ms"]), "-")
    if r["kind"] == "phrase":
        return ("C7", "all", r["mode"])
    return (r["case"], str(r["goal"]), r["mode"])


# What each counted look costs in the simulated typed row. It is a price put on a count, not a time that was measured.
READ_MS = 24
# Typed, Return to the first action (PLAN row 35): the first turn of C1 and C2 carries `typed_dispatch_ms` and `typed_looks`, both
# numbers or both null. A row exists only for records that have the keys, so a result without them is as it was.
TYPED = ["typed_dispatch_ms", "typed_simulated_ms"]
SIMULATED = "typed_simulated_ms"
LABELS = {SIMULATED: "simulated: typed dispatch + %g ms a look" % READ_MS}

# What is measured for each kind of record.
MEASURES = {"turn": ["first_command_ms", "turn_ms"] + TYPED, "task": ["task_ms"], "settle": ["delay_ms"], "phrase": ["dispatch_ms"]}


def priced(r):
    """The record with the time of its first action plus READ_MS for each look counted before it. Only a record that has both
    numbers gets one: a missing count is not 0 looks."""
    if "typed_dispatch_ms" not in r or "typed_looks" not in r:
        return r
    t, n = r["typed_dispatch_ms"], r["typed_looks"]
    ok = all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in (t, n))
    return dict(r, **{SIMULATED: t + READ_MS * n if ok else None})


def cells(records):
    """{(case, goal, mode, format, measure): {app: [record, ...]}}. Two formats are two rows, whatever else they share."""
    out = {}
    for r in map(priced, records):
        for m in MEASURES.get(r["kind"], []):
            if m in TYPED and m not in r:
                continue
            out.setdefault(key(r) + (fmt(r), m), {}).setdefault(r["app"], []).append(r)
    return out


def counts(r):
    """Measured on a quiet Mac, as far as the record can tell. A made-up load is for tests."""
    load = r.get("load1")
    return r["valid"] is True and isinstance(load, (int, float)) and load <= LOAD_END and not r.get("assumed_load")


def models(rs):
    """Every "model effort" that did a part of these turns or tasks."""
    out = set()
    for r in rs:
        if r["kind"] == "task":
            out.update(r.get("models", []))
        elif r["kind"] == "turn" and r.get("model"):
            out.add("%s %s" % (r["model"], r["effort"]))
    return sorted(out)


def side(rs, measure):
    """One app's part of a row. A time counts only when the commands were right."""
    if not rs:
        return {"n": 0, "path": "none", "models": [], "times": [], "right": None}
    if rs[0]["kind"] == "phrase":  # how many are answered at once is a row of its own
        rs = [r for r in rs if r["path"] == "instant"] or rs
    paths = sorted({r["path"] for r in rs if "path" in r}) or ["no model"]
    timed = [r for r in rs if r["correct"] and r.get(measure) is not None]
    return {"n": len(rs), "path": "+".join(paths), "models": models(timed), "times": [r[measure] for r in timed], "right": sum(r["correct"] for r in rs) / len(rs)}


def rows(records):
    out = []
    for (case, goal, mode, form, measure), by in cells(records).items():
        kind = next(iter(by.values()))[0]["kind"]
        a, b = side(by.get("robin"), measure), side(by.get("freefall"), measure)
        row = {"case": case, "goal": goal, "mode": mode, "format": form, "measure": measure, "robin": a, "other": b, "low": None, "high": None}
        if kind == "settle" and a["n"] and b["n"] and bool(a["times"]) != bool(b["times"]):
            row["verdict"] = "Win" if a["times"] else "Loss"  # one of them planned on the old screen
        elif measure in TYPED and any(r["correct"] and r.get(measure) is None for rs in by.values() for r in rs):
            row["verdict"] = "missing values"  # a right run with no time or count is not left out of the row
        elif not a["times"] or not b["times"]:
            row["verdict"] = "Open"
        elif a["path"] != b["path"]:
            row["verdict"] = "other path"
        else:
            row["low"], row["high"] = interval(a["times"], b["times"])
            counted = all(counts(r) for rs in by.values() for r in rs)
            fewest = min(len(a["times"]), len(b["times"]))
            if kind == "settle":  # a moved clock: no load, no noise
                row["verdict"] = verdict(row["low"], row["high"], pct(b["times"], 0.5))
            elif not counted:
                row["verdict"] = "not valid"
            elif a["models"] != b["models"] or kind in MIN_ROUNDS and "model" in a["path"] and not a["models"]:
                row["verdict"] = "other model"  # or one that no record names
            elif fewest < MIN_ROUNDS.get(kind, 20):
                row["verdict"] = "too few rounds"
            else:
                row["verdict"] = verdict(row["low"], row["high"], pct(b["times"], 0.5))
        if measure == SIMULATED and row["verdict"] in ("Win", "No worse", "Loss", "Open"):
            row["verdict"] = "simulated " + row["verdict"].lower()
        out.append(row)
    return sorted(out, key=lambda r: (r["case"], r["goal"], r["format"] != "json", r["format"], r["mode"] != "shipped", r["measure"]))


def show_ms(v):
    if v is None:
        return "-"
    return "%.0f" % v if abs(v) >= 100 else "%.3g" % v


def show_side(s):
    if not s["n"]:
        return ["-", "-", "-", "-"]
    return [": ".join([s["path"]] + ([", ".join(s["models"])] if s["models"] else [])), show_ms(pct(s["times"], 0.5)), show_ms(pct(s["times"], 0.95)), "%.0f%% of %d" % (100 * s["right"], s["n"])]


def table(records):
    head = ["Case", "Goal", "Run as", "Time", "Robin path", "p50 ms", "p95 ms", "right", "Freefall path", "p50 ms", "p95 ms", "right", "Robin minus Freefall, 95%", "Verdict"]
    done = rows(records)
    # A table of JSON records only is the one it always was. The format is a column as soon as another one is there.
    several = any(r["format"] != "json" for r in done)
    if several:
        head.insert(3, "Format")
    lines = [head, ["---"] * len(head)]
    for r in done:
        diff = "-" if r["low"] is None else "%s to %s" % (show_ms(r["low"]), show_ms(r["high"]))
        cols = [r["case"], r["goal"], r["mode"]] + ([r["format"]] if several else []) + [LABELS.get(r["measure"], r["measure"][:-3].replace("_", " "))]
        lines.append(cols + show_side(r["robin"]) + show_side(r["other"]) + [diff, r["verdict"]])
    text = "\n".join("| " + " | ".join(x) + " |" for x in lines) + "\n"
    share = []
    for app, name in (("robin", "Robin"), ("freefall", "Freefall")):
        p = [r for r in records if r["kind"] == "phrase" and r["app"] == app]
        if p:
            n = len(p)
            share.append("%s %.1f%% at once, %.1f%% wrong" % (name, 100 * sum(r["path"] == "instant" and r["correct"] for r in p) / n, 100 * sum(not r["correct"] for r in p) / n))
    return text + ("\nC7 commands: " + "; ".join(share) + "\n" if share else "")


def slower(now, before):
    """The rows where Robin's p50 is more than 10% worse than in an older run, with the same path."""
    old = {(r["case"], r["goal"], r["mode"], r["format"], r["measure"]): r["robin"] for r in rows(before)}
    out = []
    for r in rows(now):
        a, b = r["robin"], old.get((r["case"], r["goal"], r["mode"], r["format"], r["measure"]))
        if b and a["times"] and b["times"] and a["path"] == b["path"] and pct(a["times"], 0.5) > WORSE * pct(b["times"], 0.5):
            out.append("%s goal %s %s%s %s: %s ms, was %s ms" % (r["case"], r["goal"], r["mode"], "" if r["format"] == "json" else " " + r["format"], r["measure"], show_ms(pct(a["times"], 0.5)), show_ms(pct(b["times"], 0.5))))
    return out


def order(rounds):
    """Who goes first in each round: A B, B A, A B, …, so that a slow drift of the Mac hits both the same."""
    return ["AB" if i % 2 == 0 else "BA" for i in range(rounds)]


def clean_env():
    """Without what a Claude session around this script would hand on to both apps' own sessions."""
    return {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC")) or k == "CLAUDE_CONFIG_DIR"}


def read(paths):
    out = []
    for p in paths:
        with open(p) as f:
            out += [json.loads(line) for line in f if line.strip()]
    return out


def plan(a):
    """Every start of a program, in order: (app, arguments, format of the block). Only Robin's program gets `--format`, and
    only for a format other than JSON. C6 and C7 need no model and no format: once, in the JSON block."""
    out = []
    for form in a.formats.split(","):
        for case in a.cases.split(","):
            still = case in ("C6", "C7")
            if still and form != "json":
                continue
            for mode in ["shipped"] if still else a.paths.split(","):
                for i, who in enumerate(order(1 if still else a.rounds)):
                    for letter in who:
                        args = ["--case", case, "--path", mode, "--round", str(i + 1), "--order", who, "--idle-ms", str(a.idle_ms), "--fixtures", os.path.abspath(a.fixtures)]
                        if a.goals and not still:
                            args += ["--goals", a.goals]
                        if a.valid:
                            args.append("--valid")
                        if letter == "A" and form != "json":
                            args += ["--format", form]
                        out.append(("robin" if letter == "A" else "freefall", args, form))
    return out


def tag(app, form, line):
    """One record line of a block, with its format. The other runner's records get the block's (`pair`). Robin's must say
    that format themselves: a record of another one is refused, so that two formats are never in one row."""
    r = json.loads(line)
    if app == "freefall":
        r["pair"] = form
    elif (r.get("format") or "json") != form:
        raise ValueError("a record of format %s in a block of %s" % (r.get("format"), form))
    return json.dumps(r)


def drawing(folder):
    """Builds the program that draws the screens, for both apps."""
    out = os.path.join(folder, "bench-draw")
    subprocess.run(["swiftc", "-O", os.path.join(CASES, "draw.swift"), "-o", out], check=True)
    return out


def run(a):
    folder = os.path.join(a.out, time.strftime("%Y%m%d-%H%M%S"))
    os.makedirs(folder)
    env, failed = clean_env(), 0
    pictures = any(c not in ("C6", "C7") for c in a.cases.split(","))
    with tempfile.TemporaryDirectory() as empty, tempfile.TemporaryDirectory() as built, open(os.path.join(folder, "records.jsonl"), "w") as f:
        draw = a.draw or (drawing(built) if pictures else "none")
        for app, args, form in plan(a):
            if app == "robin":
                cmd = [a.robin] + args + ["--draw", draw]
            else:
                cmd = [a.other] + args + ["--draw", draw, "--world", os.path.abspath(a.robin), "--cwd", empty, "--rev", a.other_rev]
            cmd += ["--claude", a.claude or shutil.which("claude") or "claude"]
            p = subprocess.run(cmd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
            # An app keeps the records of the rounds it did.
            lines = [line for line in p.stdout.splitlines() if line.startswith("{")]
            try:
                lines = [tag(app, form, line) for line in lines]
            except ValueError as e:
                print("%s %s: %s" % (app, " ".join(args[:4]), e), file=sys.stderr)
                lines, p.returncode = [], p.returncode or 4
            f.writelines(line + "\n" for line in lines)
            f.flush()
            if p.returncode:
                failed += 1
                print("%s %s ended with %d" % (app, " ".join(args[:4]), p.returncode), file=sys.stderr)
                if p.returncode == 3:  # too much load for a run that counts
                    break
    text = table(read([os.path.join(folder, "records.jsonl")]))
    with open(os.path.join(folder, "table.md"), "w") as f:
        f.write(text)
    print(text + "\n" + folder)
    return 1 if failed else 0


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="do", required=True)
    r = sub.add_parser("run")
    for name in ("--robin", "--other", "--out"):
        r.add_argument(name, required=True)
    r.add_argument("--cases", default="C1,C2,C3,C4,C5,C6,C7")
    r.add_argument("--paths", default="shipped,model")
    r.add_argument("--formats", default="json")
    r.add_argument("--goals")
    r.add_argument("--rounds", type=int, default=20)
    r.add_argument("--idle-ms", type=int, default=3000)
    r.add_argument("--draw")
    r.add_argument("--claude")
    r.add_argument("--other-rev", default="")
    r.add_argument("--fixtures", default=CASES)
    r.add_argument("--valid", action="store_true")
    t = sub.add_parser("table")
    t.add_argument("records", nargs="+")
    t.add_argument("--against")
    a = p.parse_args()
    if a.do == "run":
        if a.valid and a.draw == "none":
            p.error("a run that counts needs pictures: leave --draw out, or name the program")
        if not a.formats or not set(a.formats.split(",")) <= {"json", "lines"}:
            p.error("--formats is json, lines or both")
        return run(a)
    now = read(a.records)
    print(table(now))
    worse = slower(now, read([a.against])) if a.against else []
    for line in worse:
        print("Slower: " + line)
    return 1 if worse else 0


if __name__ == "__main__":
    sys.exit(main())
