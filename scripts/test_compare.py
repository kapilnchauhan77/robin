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


def typed(app, times, looks, **more):
    """Turns of C1 that carry the two typed fields. A time that is None stands for a first turn that dispatched nothing."""
    return [dict(r, typed_dispatch_ms=t, typed_looks=n) for r, t, n in zip(turns(app, [t or 1 for t in times], **more), times, looks)]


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

    def test_a_typed_dispatch_is_a_row_only_for_records_that_carry_the_fields(self):
        old = turns("robin", [100] * 20) + turns("freefall", [100] * 20)
        self.assertEqual({r["measure"] for r in compare.rows(old)}, {"first_command_ms", "turn_ms"}, "a result without the fields is as it was")
        new = typed("robin", [300] * 20, [1] * 20) + typed("freefall", [280] * 20, [3] * 20)
        self.assertEqual({r["measure"] for r in compare.rows(new)}, {"first_command_ms", "turn_ms", "typed_dispatch_ms", "typed_simulated_ms"})
        self.assertEqual(row(typed("robin", [300] * 20, [1] * 20), "typed_dispatch_ms")["verdict"], "Open", "one side only")
        # One field alone is no measure of a typed dispatch: a count without a time makes no row, a time without a count no simulated row.
        count = [dict(r, typed_looks=1) for r in turns("robin", [100] * 20)]
        self.assertEqual({r["measure"] for r in compare.rows(count)}, {"first_command_ms", "turn_ms"})
        time_ = [{k: v for k, v in r.items() if k != "typed_looks"} for r in typed("robin", [300] * 20, [1] * 20)]
        self.assertEqual({r["measure"] for r in compare.rows(time_)}, {"first_command_ms", "turn_ms", "typed_dispatch_ms"})

    def test_the_simulated_row_prices_every_counted_look_at_24_ms_and_is_never_a_win(self):
        fast = typed("robin", [300 + i % 3 for i in range(20)], [1] * 20) + typed("freefall", [280 + i % 3 for i in range(20)], [3] * 20)
        self.assertEqual(row(fast, "typed_dispatch_ms")["verdict"], "No worse", "raw: 20 ms slower")
        sim = row(fast, "typed_simulated_ms")
        self.assertEqual(sim["verdict"], "simulated win", "300 + 24 against 280 + 72")
        self.assertEqual((sim["robin"]["times"][:3], sim["other"]["times"][:3]), ([324, 325, 326], [352, 353, 354]))
        # Whatever the simulated row says, it says as simulated: a loss, a tie and an open row too.
        slow = typed("robin", [900] * 20, [1] * 20) + typed("freefall", [280] * 20, [3] * 20)
        self.assertEqual(row(slow, "typed_simulated_ms")["verdict"], "simulated loss")
        self.assertEqual(row(typed("robin", [300] * 20, [1] * 20) + typed("freefall", [300] * 20, [1] * 20), "typed_simulated_ms")["verdict"], "simulated no worse")
        self.assertEqual(row(typed("robin", [300] * 20, [1] * 20), "typed_simulated_ms")["verdict"], "simulated open")
        table = compare.table(fast).splitlines()
        priced = [l for l in table if "simulated: typed dispatch + 24 ms a look" in l]
        raw = [l for l in table if "| typed dispatch |" in l]
        self.assertEqual((len(priced), len(raw)), (1, 1))
        self.assertTrue(priced[0].rstrip().endswith("| simulated win |") and "| Win |" not in priced[0])
        self.assertTrue(raw[0].rstrip().endswith("| No worse |"), "the raw row says what it measured")

    def test_a_missing_value_or_count_of_a_right_run_decides_no_typed_row(self):
        fast, slow = typed("robin", [300] * 20, [1] * 20), typed("freefall", [900] * 20, [1] * 20)
        self.assertEqual((row(fast + slow, "typed_dispatch_ms")["verdict"], row(fast + slow, "typed_simulated_ms")["verdict"]), ("Win", "simulated win"))
        for name in ("typed_dispatch_ms", "typed_looks"):
            gap = [dict(r, **{name: None}) if i == 0 else r for i, r in enumerate(slow)]
            for a, b in ((fast, gap), (gap, fast)):
                self.assertEqual(row(a + b, "typed_simulated_ms")["verdict"], "missing values", name)
            self.assertEqual(row(fast + gap, "typed_dispatch_ms")["verdict"], "missing values" if name == "typed_dispatch_ms" else "Win", name)
        # A run that was not right says nothing, and its missing values do not hold the others back.
        wrong = [dict(r, typed_dispatch_ms=None, typed_looks=None, correct=False) if i == 0 else r for i, r in enumerate(typed("freefall", [900] * 21, [1] * 21))]
        self.assertEqual((row(fast + wrong, "typed_dispatch_ms")["verdict"], row(fast + wrong, "typed_simulated_ms")["verdict"]), ("Win", "simulated win"))
        self.assertEqual(row(fast + wrong, "typed_simulated_ms")["other"]["n"], 21)
        self.assertEqual(len(row(fast + wrong, "typed_simulated_ms")["other"]["times"]), 20)

    def test_typed_rows_are_never_pooled_across_paths_formats_models_or_loads(self):
        fast, slow = typed("robin", [300] * 20, [1] * 20), typed("freefall", [900] * 20, [1] * 20)
        for measure in ("typed_dispatch_ms", "typed_simulated_ms"):
            self.assertEqual(row(typed("robin", [3] * 20, [0] * 20, path="instant") + slow, measure)["verdict"], "other path", measure)
            self.assertEqual(row(typed("robin", [300] * 20, [1] * 20, effort="high") + slow, measure)["verdict"], "other model", measure)
            self.assertEqual(row(typed("robin", [300] * 20, [1] * 20, valid=False) + slow, measure)["verdict"], "not valid", measure)
            self.assertEqual(row(typed("robin", [300] * 20, [1] * 20, assumed_load=True) + slow, measure)["verdict"], "not valid", measure)
            self.assertEqual(row(fast[1:] + slow, measure)["verdict"], "too few rounds", measure)
        lines = typed("robin", [300] * 20, [1] * 20, format="lines")
        rows_ = [r for r in compare.rows(lines + slow) if r["measure"] == "typed_dispatch_ms"]
        self.assertEqual([(r["format"], r["verdict"]) for r in rows_], [("json", "Open"), ("lines", "Open")], "the other runner has no lines records here")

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

    def test_two_formats_are_two_rows_and_never_pooled(self):
        fast, slow = [900 + i for i in range(20)], [1500 + i for i in range(20)]
        # Robin is faster in JSON and slower in lines. The other runner has one record set for each block it ran in.
        rec = (turns("robin", fast, format="json") + turns("robin", slow, format="lines") + turns("freefall", [1200 + i for i in range(20)], pair="json")
               + turns("freefall", [1200 + i for i in range(20)], pair="lines"))
        done = [r for r in compare.rows(rec) if r["measure"] == "first_command_ms"]
        self.assertEqual([(r["format"], r["verdict"], r["robin"]["n"], r["other"]["n"]) for r in done], [("json", "Win", 20, 20), ("lines", "Loss", 20, 20)])
        self.assertIn("| Format |", compare.table(rec))
        # A format with nobody to compare with is open, and borrows nothing from the others.
        only = turns("robin", slow, format="lines") + turns("freefall", fast, pair="json")
        self.assertEqual([(r["format"], r["verdict"]) for r in compare.rows(only) if r["measure"] == "first_command_ms"], [("json", "Open"), ("lines", "Open")])

    def test_a_record_from_before_the_lines_format_is_json_and_its_table_is_unchanged(self):
        old = turns("robin", [100] * 5) + turns("freefall", [100] * 5)
        self.assertEqual({r["format"] for r in compare.rows(old)}, {"json"})
        self.assertNotIn("Format", compare.table(old))
        # JSON is compared with the older JSON, lines never with it.
        self.assertEqual(len(compare.slower(turns("robin", [150] * 5, format="json"), old)), 2)
        self.assertEqual(compare.slower(turns("robin", [150] * 5, format="lines"), old), [])
        worse = compare.slower(turns("robin", [150] * 5, format="lines"), turns("robin", [100] * 5, format="lines"))
        self.assertEqual(len(worse), 2)
        self.assertIn("model lines first_command_ms", worse[0])

    def test_only_robin_gets_the_format_and_the_models_of_no_format_run_once(self):
        import types
        a = types.SimpleNamespace(formats="json,lines", cases="C1,C6,C7", paths="model", goals=None, rounds=2, idle_ms=0, fixtures=".", valid=True)
        steps = compare.plan(a)
        self.assertTrue(all("--format" not in args for app, args, form in steps if app == "freefall"), "never a new flag for the other runner")
        self.assertEqual({(app, form, args[args.index("--format") + 1] if "--format" in args else None) for app, args, form in steps if args[1] == "C1"},
                         {("robin", "json", None), ("freefall", "json", None), ("robin", "lines", "lines"), ("freefall", "lines", None)})
        self.assertEqual({(form, args[1]) for app, args, form in steps if args[1] in ("C6", "C7")}, {("json", "C6"), ("json", "C7")}, "no model, no format")
        old = compare.plan(types.SimpleNamespace(formats="json", cases="C1", paths="model", goals=None, rounds=1, idle_ms=0, fixtures=".", valid=False))
        self.assertTrue(all("--format" not in args for app, args, form in old), "the arguments of a run without --formats are as they were")

    def test_a_block_tags_the_other_runners_records_and_refuses_a_record_of_another_format(self):
        with tempfile.TemporaryDirectory() as d:
            for app in ("robin", "freefall"):
                with open(os.path.join(d, app), "w") as f:
                    # Robin says the format it was asked for, or, with FAKE_WRONG, JSON whatever it was asked for.
                    f.write("#!%s\nimport json, os, sys\na = sys.argv\nform = a[a.index('--format') + 1] if '--format' in a else 'json'\n" % sys.executable
                            + "r = {'kind': 'turn', 'app': %r, 'case': 'C1', 'goal': 1, 'mode': 'model', 'path': 'model', 'valid': False, 'load1': 1, 'model': 'haiku', 'effort': 'low', 'first_command_ms': 5, 'turn_ms': 6, 'correct': True}\n" % app
                            + "if %r == 'robin': r['format'] = 'json' if os.environ.get('FAKE_WRONG') else form\n" % app
                            + "print(json.dumps(r))\n")
                os.chmod(os.path.join(d, app), 0o755)
            run = lambda env: subprocess.run([sys.executable, os.path.join(HERE, "compare.py"), "run", "--robin", d + "/robin", "--other", d + "/freefall", "--out", d + "/out" + env, "--cases", "C1", "--paths", "model",
                                              "--formats", "lines", "--rounds", "1", "--draw", "none"], env=dict(os.environ, **({"FAKE_WRONG": "1"} if env else {})), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            p = run("")
            self.assertEqual(p.returncode, 0, p.stderr)
            records = compare.read([p.stdout.strip().splitlines()[-1] + "/records.jsonl"])
            self.assertEqual({(r["app"], compare.fmt(r)) for r in records}, {("robin", "lines"), ("freefall", "lines")})
            self.assertEqual([r.get("pair") for r in records if r["app"] == "freefall"], ["lines"], "tagged by the block it ran in")
            p = run("w")
            self.assertEqual(p.returncode, 1)
            self.assertIn("a record of format json in a block of lines", p.stderr)
            folder = p.stdout.strip().splitlines()[-1]
            self.assertEqual({r["app"] for r in compare.read([folder + "/records.jsonl"])}, {"freefall"}, "the wrong record is not kept")


if __name__ == "__main__":
    unittest.main()
