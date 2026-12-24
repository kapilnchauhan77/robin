#!/usr/bin/env python3
"""Tests of compare.py: python3 scripts/test_compare.py"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

import compare

HERE = os.path.dirname(os.path.abspath(__file__))


def turns(app, times, path="model", valid=True, right=None, **more):
    right = right or [True] * len(times)
    return [dict({"kind": "turn", "app": app, "case": "C1", "goal": 1, "mode": "model", "path": path, "valid": valid, "load1": 1, "model": "haiku", "effort": "low", "first_command_ms": t, "turn_ms": t + 1, "correct": ok}, **more)
            for t, ok in zip(times, right)]


def row(records, measure="first_command_ms"):
    return next(r for r in compare.rows(records) if r["measure"] == measure)


class Compare(unittest.TestCase):
    def test_verdicts(self):
        fast, slow = [900 + i for i in range(20)], [1500 + i for i in range(20)]
        self.assertEqual(row(turns("robin", fast) + turns("freefall", slow))["verdict"], "Win")
        self.assertEqual(row(turns("robin", slow) + turns("freefall", fast))["verdict"], "Loss")
        self.assertEqual(row(turns("robin", [t + 10 for t in fast]) + turns("freefall", fast))["verdict"], "No worse")
        wide = [500 + 100 * i for i in range(20)]
        self.assertEqual(row(turns("robin", wide) + turns("freefall", wide))["verdict"], "Open")
        # 5% of a long time is more than 50 ms
        self.assertEqual(compare.verdict(60, 90, 2000), "No worse")
        self.assertEqual(compare.verdict(60, 90, 1000), "Loss")

    def test_what_does_not_count(self):
        fast, slow = [900 + i for i in range(20)], [1500 + i for i in range(20)]
        r = row(turns("robin", fast, valid=False) + turns("freefall", slow))
        self.assertEqual((r["verdict"], r["high"] < 0), ("not valid", True), "the difference shows, the win does not")
        self.assertEqual(row(turns("robin", fast[:19]) + turns("freefall", slow))["verdict"], "too few rounds")
        self.assertEqual(row(turns("robin", [1] * 20, path="instant") + turns("freefall", slow))["verdict"], "other path", "a command is not faster than a model")
        self.assertEqual(row(turns("robin", fast))["verdict"], "Open")
        task = lambda app, n: [{"kind": "task", "app": app, "case": "C4", "goal": 1, "mode": "model", "path": "model", "models": ["haiku low"], "valid": True, "load1": 1, "correct": True, "task_ms": 100 if app == "robin" else 900}] * n
        self.assertEqual(row(task("robin", 9) + task("freefall", 10), "task_ms")["verdict"], "too few rounds")
        self.assertEqual(row(task("robin", 10) + task("freefall", 10), "task_ms")["verdict"], "Win")

    def test_a_load_over_the_limit_does_not_count_whatever_the_record_says(self):
        fast, slow = [900 + i for i in range(20)], [1500 + i for i in range(20)]
        for load, verdict in ((10, "Win"), (10.1, "not valid"), (60, "not valid"), (None, "not valid")):
            one = turns("freefall", slow[:1], load1=load) + turns("freefall", slow[1:])
            self.assertEqual(row(turns("robin", fast) + one)["verdict"], verdict, load)
        self.assertEqual(row(turns("robin", fast, assumed_load=True) + turns("freefall", slow))["verdict"], "not valid", "the load of a test")

    def test_two_models_are_not_compared(self):
        fast, slow = [900 + i for i in range(20)], [1500 + i for i in range(20)]
        r = turns("robin", fast[1:]) + turns("robin", fast[:1], model="sonnet", effort="medium") + turns("freefall", slow)
        self.assertEqual(row(r)["verdict"], "other model")
        self.assertIn("| model: haiku low, sonnet medium |", compare.table(r))
        self.assertEqual(row(turns("robin", fast, effort="high") + turns("freefall", slow))["verdict"], "other model")
        def task(app, ms, **models):
            return [dict({"kind": "task", "app": app, "case": "C3", "goal": 1, "mode": "model", "path": "model", "valid": True, "load1": 1, "correct": True, "task_ms": ms}, **models)] * 10
        other = task("freefall", 900, models=["haiku low"])
        self.assertEqual(row(task("robin", 100, models=["haiku low"]) + other, "task_ms")["verdict"], "Win")
        self.assertEqual(row(task("robin", 100, models=["haiku low", "sonnet medium"]) + other, "task_ms")["verdict"], "other model")
        self.assertEqual(row(task("robin", 100) + task("freefall", 900), "task_ms")["verdict"], "other model", "nobody knows which")

    def test_a_middle_time_was_measured(self):
        self.assertEqual((compare.pct([4, 1, 3, 2], 0.5), compare.pct(range(1, 21), 0.95), compare.pct([], 0.5)), (2, 19, None))

    def test_a_runner_that_ends_early_is_reported(self):
        with tempfile.TemporaryDirectory() as d:
            p = subprocess.run([sys.executable, os.path.join(HERE, "compare.py"), "run", "--robin", "/usr/bin/false", "--other", "/usr/bin/true", "--out", d, "--cases", "C7"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(p.returncode, 1)
        self.assertIn("robin --case C7", p.stderr)

    def test_a_wrong_turn_has_no_time_but_is_counted(self):
        r = row(turns("robin", [100, 1, 100, 100], right=[True, False, True, True]) + turns("freefall", [100]))
        self.assertEqual((r["robin"]["times"], r["robin"]["n"], r["robin"]["right"]), ([100, 100, 100], 4, 0.75))
        self.assertIn("75% of 4", compare.table(turns("robin", [100, 1, 100, 100], right=[True, False, True, True])))

    def test_a_change_that_is_missed_loses(self):
        def s(app, delay):
            return {"kind": "settle", "app": app, "case": "C6", "mode": "shipped", "valid": False, "change_ms": 900, "walk_ms": 24, "delay_ms": delay, "correct": delay is not None}
        self.assertEqual(row([s("robin", None), s("freefall", 200)], "delay_ms")["verdict"], "Loss")
        self.assertEqual(row([s("robin", 120), s("freefall", 200)], "delay_ms")["verdict"], "Win")

    def test_phrases_compare_the_commands_only(self):
        def p(app, i, path, ms, ok=True):
            return {"kind": "phrase", "app": app, "case": "C7", "mode": "shipped", "goal": i, "path": path, "valid": True, "load1": 1, "dispatch_ms": ms, "correct": ok}
        rec = [p("robin", i, "instant" if i % 2 else "model", 1 if i % 2 else 50) for i in range(40)] + [p("freefall", i, "instant", 5, i != 0) for i in range(40)]
        self.assertEqual(row(rec, "dispatch_ms")["verdict"], "Win")
        self.assertIn("Robin 50.0% at once, 0.0% wrong; Freefall 97.5% at once, 2.5% wrong", compare.table(rec))

    def test_pictures_are_drawn_for_both_apps(self):
        with tempfile.TemporaryDirectory() as d:
            log = os.path.join(d, "log")
            tool = "#!%s\nimport json, os, sys\na = sys.argv\ng = lambda k: a[a.index(k) + 1]\n" % sys.executable
            for name, text in (("swiftc", "open(g('-o'), 'w').write(open(next(x for x in a if x.endswith('draw.swift'))).read())\n"),
                               ("app", "open(%r, 'a').write(json.dumps([g('--draw'), os.path.isfile(g('--draw')) and 'JPEG' in open(g('--draw')).read()]) + '\\n')\n" % log)):
                with open(os.path.join(d, name), "w") as f:
                    f.write(tool + text)
                os.chmod(os.path.join(d, name), 0o755)
            cmd = [sys.executable, os.path.join(HERE, "compare.py"), "run", "--robin", d + "/app", "--other", d + "/app", "--out", d + "/out", "--cases", "C2", "--paths", "model", "--rounds", "1", "--valid"]
            env = dict(os.environ, PATH=d + ":" + os.environ["PATH"])
            p = subprocess.run(cmd + ["--draw", "none"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            self.assertEqual((p.returncode, os.path.exists(log)), (2, False), "nothing that counts runs without pictures")
            self.assertEqual(subprocess.run(cmd, env=env, stdout=subprocess.PIPE).returncode, 0)
            with open(log) as f:
                drawn = [json.loads(line) for line in f]
            self.assertEqual((len(drawn), drawn[0], drawn[0][1]), (2, drawn[1], True), "one program, built from draw.swift")

    def test_slower_than_before(self):
        before = turns("robin", [100] * 5)
        self.assertEqual(compare.slower(turns("robin", [109] * 5), before), [])
        self.assertEqual(len(compare.slower(turns("robin", [111] * 5), before)), 2)
        self.assertEqual(compare.slower(turns("robin", [111] * 5, path="instant"), before), [])
        with tempfile.TemporaryDirectory() as d:
            for name, ms in (("old", 100), ("new", 120)):
                with open(os.path.join(d, name), "w") as f:
                    f.writelines(json.dumps(r) + "\n" for r in turns("robin", [ms]))
            p = [sys.executable, os.path.join(HERE, "compare.py"), "table"]
            self.assertEqual(subprocess.run(p + [d + "/new", "--against", d + "/old"], stdout=subprocess.PIPE).returncode, 1)
            self.assertEqual(subprocess.run(p + [d + "/old", "--against", d + "/new"], stdout=subprocess.PIPE).returncode, 0)

    def test_a_run_takes_turns_and_hands_on_no_session(self):
        with tempfile.TemporaryDirectory() as d:
            log = os.path.join(d, "log")
            for app in ("robin", "freefall"):
                with open(os.path.join(d, app), "w") as f:
                    f.write("#!%s\nimport json, os, sys\na = sys.argv\ng = lambda k: a[a.index(k) + 1]\n" % sys.executable
                            + "open(%r, 'a').write(json.dumps([%r, g('--case'), g('--round'), '--world' in a, sorted(k for k in os.environ if k.startswith(('CLAUDE', 'ANTHROPIC'))), g('--claude')]) + '\\n')\n" % (log, app)
                            + "print('not a record')\nprint(json.dumps({'kind': 'turn', 'app': %r, 'case': g('--case'), 'goal': 1, 'mode': g('--path'), 'path': 'model', 'valid': '--valid' in a, 'load1': 1, 'model': 'haiku', 'effort': 'low', 'first_command_ms': 5, 'turn_ms': 6, 'correct': True}))\n" % app)
                os.chmod(os.path.join(d, app), 0o755)
            env = dict(os.environ, CLAUDE_CODE_SESSION_ID="x", ANTHROPIC_MODEL="x", CLAUDE_CONFIG_DIR="/c")
            p = subprocess.run([sys.executable, os.path.join(HERE, "compare.py"), "run", "--robin", d + "/robin", "--other", d + "/freefall", "--out", d + "/out", "--cases", "C1,C7", "--paths", "model", "--rounds", "3", "--draw", "none"],
                               env=env, stdout=subprocess.PIPE, text=True)
            self.assertEqual(p.returncode, 0)
            with open(log) as f:
                calls = [json.loads(line) for line in f]
            self.assertEqual([(c[0][0], c[1], c[2]) for c in calls], [("r", "C1", "1"), ("f", "C1", "1"), ("f", "C1", "2"), ("r", "C1", "2"), ("r", "C1", "3"), ("f", "C1", "3"), ("r", "C7", "1"), ("f", "C7", "1")])
            self.assertEqual({(c[0], c[3]) for c in calls}, {("robin", False), ("freefall", True)}, "the other runner gets Robin's made-up app")
            self.assertEqual({tuple(c[4]) for c in calls}, {("CLAUDE_CONFIG_DIR",)})
            self.assertEqual(len({c[5] for c in calls}), 1, "both ask the same claude")
            folder = p.stdout.strip().splitlines()[-1]
            self.assertEqual(len(compare.read([folder + "/records.jsonl"])), 8)
            with open(folder + "/table.md") as f:
                self.assertIn("| C1 | 1 | model | first command | model: haiku low | 5 | 5 | 100% of 3 | model: haiku low | 5 | 5 | 100% of 3 | 0 to 0 | not valid |", f.read())


if __name__ == "__main__":
    unittest.main()
