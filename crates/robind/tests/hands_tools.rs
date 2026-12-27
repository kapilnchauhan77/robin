//! The two Hands tools as a person runs them: `hands-bench` (the speed bench) and `hands-eval look` / `plan`. A script
//! stands in for the model.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_hands_claude.py");
const FAKE_LINES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_lines_claude.py");
const CASES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/hands/bench");
const EVAL: &str = env!("CARGO_BIN_EXE_hands-eval");

/// A home folder of its own for each test. `hands-eval` must leave it empty.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let p = std::env::temp_dir().join(format!("robin-ht-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Home(p)
    }
    fn is_empty(&self) -> bool {
        std::fs::read_dir(&self.0).unwrap().next().is_none()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bench(home: &Home, press: &str, args: &[&str]) -> Output {
    bench_with(home, "none", press, args)
}

fn bench_with(home: &Home, draw: &str, press: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .args(["--fixtures", CASES, "--draw", draw, "--idle-ms", "0", "--claude", FAKE])
        .args(args)
        .env("HOME", &home.0)
        .env("FAKE_PRESS", press)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The lines format, with a stand-in for the model that clicks the labels in `click`, one for each turn.
fn bench_lines(home: &Home, click: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .args(["--fixtures", CASES, "--draw", "none", "--idle-ms", "0", "--claude", FAKE_LINES, "--format", "lines"])
        .args(args)
        .env("HOME", &home.0)
        .env("FAKE_CLICK", click)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn records(o: &Output) -> Vec<Value> {
    records_after(o, 0)
}

fn records_after(o: &Output, status: i32) -> Vec<Value> {
    let text = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(status), "{}", String::from_utf8_lossy(&o.stderr));
    text.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect()
}

fn of<'a>(r: &'a [Value], kind: &str) -> Vec<&'a Value> {
    r.iter().filter(|r| r["kind"] == kind).collect()
}

#[test]
fn one_turn_is_measured_and_no_word_of_it_is_kept() {
    let home = Home::new("turn");
    let o = bench(&home, "Wikipedia", &["--case", "C1", "--goals", "2", "--path", "model", "--round", "7", "--order", "ABBA", "--assume-load", "42"]);
    let r = records(&o);
    let turns = of(&r, "turn");
    assert_eq!((turns.len(), of(&r, "task").len(), of(&r, "summary").len()), (1, 0, 1));
    let t = turns[0];
    assert_eq!((&t["app"], &t["case"], &t["goal"], &t["round"], &t["order"], &t["path"]), (&json!("robin"), &json!("C1"), &json!(2), &json!(7), &json!("ABBA"), &json!("model")));
    assert_eq!((&t["valid"], &t["load1"]), (&json!(false), &json!(42.0)), "not a run that counts, and it says under which load");
    assert_eq!((&t["correct"], &t["commands"], &t["commands_ok"], &t["dropped"]), (&json!(true), &json!(1), &json!(1), &json!(0)));
    assert_eq!((&t["session"], &t["model"], &t["bad_format"]), (&json!("spare"), &json!("fake-haiku"), &json!(false)));
    assert_eq!((&t["input_tokens"], &t["cache_read_tokens"], &t["cache_write_tokens"], &t["output_tokens"]), (&json!(10), &json!(20), &json!(30), &json!(5)));
    // The warm-up, and the next one when it was already over.
    let warm = t["warm_tokens"].as_u64().unwrap();
    assert!(warm == 1000 || warm == 2000, "{warm}");
    let ms = |k: &str| t[k].as_f64().unwrap_or_else(|| panic!("{k}: {}", t[k]));
    assert!(ms("first_token_ms") > 0.0 && ms("first_token_ms") <= ms("turn_ms") && ms("turn_ms") <= ms("first_command_ms") + 0.001);
    let all = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).to_lowercase();
    for word in ["wikipedia", "porto", "address", "new tab", "pressing", "goal:"] {
        assert!(!all.contains(word), "{word} in {all}");
    }
}

#[test]
fn a_whole_task_counts_only_with_the_right_end_and_no_wrong_command() {
    let home = Home::new("task");
    let r = records(&bench(&home, "Water the plants|Call the school", &["--case", "C5", "--path", "model"]));
    let task = of(&r, "task")[0];
    assert_eq!((&task["end"], &task["correct"], &task["turns"], &task["actions"], &task["wrong"]), (&json!("done"), &json!(true), &json!(3), &json!(2), &json!(0)), "{task}");
    assert_eq!(of(&r, "turn").iter().map(|t| t["turn"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(task["task_ms"].as_f64().unwrap() > 0.0 && task["settle_ms"].as_f64().unwrap() > 0.0);
    // The right end, but another row was pressed on the way.
    let r = records(&bench(&home, "Fix the gate|Water the plants|Call the school", &["--case", "C5", "--path", "model"]));
    let task = of(&r, "task")[0];
    assert_eq!((&task["end"], &task["correct"], &task["wrong"]), (&json!("done"), &json!(false), &json!(1)), "{task}");
    assert_eq!(of(&r, "summary")[0]["task_ms"]["n"], 0, "a wrong task has no time in the table");
}

#[test]
fn a_json_run_says_its_format_and_the_flag_alone_changes_nothing() {
    let home = Home::new("format-json");
    let run = |extra: &[&str]| {
        let mut a = vec!["--case", "C1", "--goals", "2", "--path", "model", "--assume-load", "42"];
        a.extend_from_slice(extra);
        let r = records(&bench(&home, "Wikipedia", &a));
        of(&r, "turn")[0].clone()
    };
    let (plain, named) = (run(&[]), run(&["--format", "json"]));
    for t in [&plain, &named] {
        assert_eq!((&t["format"], &t["session"], &t["model"], &t["input_tokens"]), (&json!("json"), &json!("spare"), &json!("fake-haiku"), &json!(10)), "{t}");
    }
    assert_eq!(plain["correct"], named["correct"]);
}

#[test]
fn a_format_that_is_not_known_or_that_the_case_does_not_use_is_refused() {
    let home = Home::new("format-refused");
    for args in [&["--case", "C1", "--format", "xml"][..], &["--case", "C6", "--format", "lines"], &["--case", "C7", "--format", "lines"]] {
        // The flag as the caller wrote it, without the lines format the helper adds.
        let o = bench(&home, "", args);
        assert_eq!((o.status.code(), o.stdout.len()), (Some(2), 0), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
}

#[test]
fn one_turn_of_the_lines_format_is_tagged_does_its_command_while_writing_and_names_what_it_does_not_know() {
    let home = Home::new("lines-turn");
    let o = bench_lines(&home, "Wikipedia", &["--case", "C1", "--goals", "2", "--path", "model", "--round", "3", "--assume-load", "42"]);
    let r = records(&o);
    let turns = of(&r, "turn");
    assert_eq!((turns.len(), of(&r, "task").len(), of(&r, "summary").len()), (1, 0, 1), "{r:?}");
    let t = turns[0];
    assert_eq!((&t["format"], &t["app"], &t["case"], &t["goal"], &t["round"], &t["path"], &t["valid"]), (&json!("lines"), &json!("robin"), &json!("C1"), &json!(2), &json!(3), &json!("model"), &json!(false)));
    assert_eq!((&t["correct"], &t["commands"], &t["commands_ok"], &t["dropped"], &t["acts_during_stream"], &t["bad_format"]), (&json!(true), &json!(1), &json!(1), &json!(0), &json!(1), &json!(false)), "{t}");
    // The worker does not give these. They are null, not zero, and the record names them.
    for k in ["session", "wait_session_ms", "first_token_ms", "input_tokens", "cache_read_tokens", "cache_write_tokens", "output_tokens"] {
        assert!(t[k].is_null() && t["unavailable"].as_array().unwrap().contains(&json!(k)), "{k}: {t}");
    }
    assert_eq!((&t["model"], &t["effort"]), (&json!("fake-haiku"), &json!("low")), "the model the claude in between saw");
    let ms = |k: &str| t[k].as_f64().unwrap_or_else(|| panic!("{k}: {}", t[k]));
    assert!(ms("first_line_ms") <= ms("first_command_ms") && ms("first_command_ms") <= ms("turn_ms"));
    assert_eq!(of(&r, "summary")[0]["format"], "lines");
    let all = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).to_lowercase();
    for word in ["wikipedia", "porto", "address", "new tab", "goal>", "click e"] {
        assert!(!all.contains(word), "{word} in {all}");
    }
}

#[test]
fn a_whole_task_of_the_lines_format_counts_only_with_the_right_end_and_no_wrong_command() {
    let home = Home::new("lines-task");
    let r = records(&bench_lines(&home, "Water the plants|Call the school", &["--case", "C5", "--path", "model"]));
    let task = of(&r, "task")[0];
    assert_eq!((&task["format"], &task["end"], &task["correct"], &task["turns"], &task["actions"], &task["wrong"]), (&json!("lines"), &json!("done"), &json!(true), &json!(3), &json!(2), &json!(0)), "{task}");
    assert_eq!(task["models"], json!(["fake-haiku low"]));
    assert!(task["task_ms"].as_f64().unwrap() > 0.0 && task["looks"].as_u64().unwrap() >= 2);
    assert_eq!(of(&r, "turn").iter().map(|t| t["turn"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(of(&r, "turn").iter().all(|t| t["format"] == "lines"));
    // The right end, but another row was clicked on the way.
    let r = records(&bench_lines(&home, "Fix the gate|Water the plants|Call the school", &["--case", "C5", "--path", "model"]));
    let task = of(&r, "task")[0];
    assert_eq!((&task["end"], &task["correct"], &task["wrong"]), (&json!("done"), &json!(false), &json!(1)), "{task}");
    assert_eq!(of(&r, "summary")[0]["task_ms"]["n"], 0, "a wrong task has no time in the table");
}

#[test]
fn a_run_that_counts_is_refused_under_load() {
    let home = Home::new("load");
    let o = bench(&home, "", &["--case", "C6", "--valid", "--assume-load", "50"]);
    assert_eq!((o.status.code(), o.stdout.len()), (Some(3), 0));
    assert!(String::from_utf8_lossy(&o.stderr).contains("load average"));
    let r = records(&bench(&home, "", &["--case", "C6", "--assume-load", "50"]));
    assert!(r.len() == 6 && r.iter().all(|r| r["valid"] == false && r["load1"] == 50.0 && r["assumed_load"] == true));
    let o = bench(&home, "", &["--case", "C6", "--valid", "--assume-load", "nan"]);
    assert_eq!((o.status.code(), o.stdout.len()), (Some(3), 0), "a load that is not known is not a quiet Mac");
    let o = bench(&home, "Wikipedia", &["--case", "C1", "--goals", "2", "--path", "model", "--valid", "--assume-load", "1"]);
    assert_eq!((o.status.code(), o.stdout.len()), (Some(2), 0), "no pictures, nothing that counts");
}

#[test]
fn a_load_that_rises_in_the_middle_of_a_goal_ends_the_run() {
    let home = Home::new("rise");
    let draw = home.0.join("draw");
    std::fs::write(&draw, format!("#!/bin/sh\nwhile read -r l; do echo {}; done\n", "QUJD".repeat(50))).unwrap();
    std::fs::set_permissions(&draw, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // One reading before the start, one after each of the three turns, one after the goal.
    let run = |load: &str| bench_with(&home, draw.to_str().unwrap(), "Water the plants|Call the school", &["--case", "C5", "--path", "model", "--valid", "--assume-load", load]);
    let r = records(&run("4.9,10"));
    assert_eq!((of(&r, "turn").len(), of(&r, "task").len(), of(&r, "summary").len()), (3, 1, 1));
    assert!(r.iter().all(|r| r["valid"] == true), "the load never went over 10");
    for (load, turns, tasks) in [("4.9,1,60", 2, 0), ("4.9,1,nan", 2, 0), ("4.9,1,1,60", 3, 1), ("4.9,1,1,1,60", 3, 1)] {
        let r = records_after(&run(load), 3);
        assert_eq!((of(&r, "turn").len(), of(&r, "task").len()), (turns, tasks), "{load}");
        assert!(r.iter().all(|r| r["valid"] == false), "{load}: also what came before does not count");
    }
    let r = records_after(&bench(&home, "", &["--case", "C7", "--valid", "--assume-load", "4.9,60"]), 3);
    assert!(r.len() > 200 && r.iter().all(|r| r["valid"] == false && r["load1"] == 60.0));
}

#[test]
fn a_task_names_every_model_that_did_a_part_of_it() {
    let home = Home::new("models");
    // Six rows: from the fifth action on Robin asks its strong model.
    let rows = "Fix the gate|Sort the photos|Fold the laundry|Read chapter two|Water the plants|Call the school";
    let task = |path: &str| {
        let r = records(&bench(&home, rows, &["--case", "C5", "--path", path]));
        let t = of(&r, "task")[0];
        assert_eq!(t["actions"], 6, "{t}");
        t["models"].clone()
    };
    assert_eq!(task("shipped"), json!(["fake-haiku low", "fake-sonnet medium"]));
    assert_eq!(task("model"), json!(["fake-haiku low"]), "both apps on one model");
}

#[test]
fn another_runner_can_use_the_made_up_app() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .args(["--world", "C1", "--goal", "2", "--fixtures", CASES, "--draw", "none"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = std::io::BufReader::new(c.stdout.take().unwrap());
    let mut to = c.stdin.take().unwrap();
    let mut ask = |q: Value| {
        writeln!(to, "{q}").unwrap();
        let mut l = String::new();
        std::io::BufRead::read_line(&mut out, &mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()
    };
    let s = ask(json!({"do": "look"}));
    let link = |l: &str| s["elements"].as_array().unwrap().iter().find(|e| e["label"] == l).unwrap()["id"].clone();
    assert_eq!(ask(json!({"do": "act", "action": {"kind": "press", "el": link("Back")}})), json!({"did": "refused", "why": "off", "ended": false}));
    assert_eq!(ask(json!({"do": "ask", "text": "Press Send?"})), json!({"right": false, "ended": false}));
    assert_eq!(ask(json!({"do": "act", "action": {"kind": "press", "el": link("Wikipedia")}})), json!({"did": "right", "why": "", "ended": true}));
    drop(to);
    assert!(c.wait().unwrap().success());
}

/// The shipped path where no `claude` exists: whatever needs a session or a warm-up cannot run.
fn bench_without_claude(home: &Home, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .args(["--fixtures", CASES, "--draw", "none", "--idle-ms", "0", "--claude", "/nonexistent/claude", "--assume-load", "4"])
        .args(args)
        .env("HOME", &home.0)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_phrase_that_robin_does_at_once_runs_as_shipped_with_no_model_and_the_check_of_a_line() {
    let home = Home::new("instant");
    for format in ["json", "lines"] {
        // Search the web (a link), go to Wikipedia (the grammar's own) and open a new tab (a key, with Safari in front).
        let r = records(&bench_without_claude(&home, &["--case", "C1", "--path", "shipped", "--format", format]));
        let turns = of(&r, "turn");
        assert_eq!(turns.len(), 3, "{format}");
        assert_eq!(turns.iter().map(|t| t["via"].as_str().unwrap()).collect::<Vec<_>>(), ["quick", "direct", "quick"], "{format}");
        assert_eq!(turns.iter().map(|t| t["goal"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3], "{format}");
        for t in &turns {
            assert_eq!((&t["path"], &t["correct"], &t["commands"], &t["commands_ok"], &t["dropped"], &t["format"]), (&json!("instant"), &json!(true), &json!(1), &json!(1), &json!(0), &json!(format)), "{t}");
            assert!(t.get("session").is_none() && t.get("input_tokens").is_none(), "no model took a part: {t}");
        }
        let ms = |t: &Value, k: &str| t[k].as_f64().unwrap_or_else(|| panic!("{k}: {t}"));
        for t in [turns[0], turns[2]] {
            // One interval: the engine, then Hands up to its command. The parts are never added to it a second time.
            assert_eq!((&t["ended"], &t["why"], &t["model_jobs"]), (&json!("done"), &json!("quick"), &json!(0)), "{t}");
            assert!(ms(t, "first_command_ms") >= ms(t, "engine_ms") && ms(t, "first_command_ms") <= ms(t, "turn_ms") + 1e-6, "{t}");
            assert!((ms(t, "turn_ms") - ms(t, "engine_ms") - ms(t, "hands_ms")).abs() < 1e-6, "{t}");
        }
        assert_eq!(ms(turns[1], "first_command_ms"), ms(turns[1], "turn_ms"));
        let all = r.iter().map(Value::to_string).collect::<String>().to_lowercase();
        for word in ["wikipedia", "porto", "new tab", "train"] {
            assert!(!all.contains(word), "{word} in {all}");
        }
    }
}

#[test]
fn the_model_path_asks_a_model_even_for_a_phrase_that_robin_does_at_once() {
    let home = Home::new("model-only");
    let r = records(&bench(&home, "New Tab", &["--case", "C1", "--goals", "3", "--path", "model", "--assume-load", "4"]));
    let t = of(&r, "turn")[0];
    assert_eq!((&t["path"], &t["session"], &t["model"], &t["correct"]), (&json!("model"), &json!("spare"), &json!("fake-haiku"), &json!(true)), "{t}");
    assert!(t.get("via").is_none(), "{t}");
    // As shipped, the same goal needs no model.
    let r = records(&bench_without_claude(&home, &["--case", "C1", "--goals", "3", "--path", "shipped"]));
    assert_eq!(of(&r, "turn")[0]["via"], "quick");
}

/// The two typed fields of a first turn of C1 or C2: both numbers (time, looks) or both null. A record without the keys fails here.
fn typed(t: &Value) -> Option<(f64, u64)> {
    assert!(t.get("typed_dispatch_ms").is_some() && t.get("typed_looks").is_some(), "no typed fields: {t}");
    match (t["typed_dispatch_ms"].as_f64(), t["typed_looks"].as_u64()) {
        (Some(ms), Some(looks)) => Some((ms, looks)),
        (None, None) => None,
        _ => panic!("one typed field alone: {t}"),
    }
}

fn no_private_words(r: &[Value], o: &Output) {
    let all = format!("{}{}", r.iter().map(Value::to_string).collect::<String>(), String::from_utf8_lossy(&o.stderr)).to_lowercase();
    for word in ["wikipedia", "porto", "train", "new tab", "pressing", "goal:"] {
        assert!(!all.contains(word), "{word} in {all}");
    }
}

#[test]
fn a_typed_goal_done_at_once_says_how_long_to_its_first_action_and_how_many_looks_came_first() {
    let home = Home::new("typed-instant");
    for format in ["json", "lines"] {
        let o = bench_without_claude(&home, &["--case", "C1", "--path", "shipped", "--format", format]);
        let r = records(&o);
        let turns = of(&r, "turn");
        // Search the web and open a new tab are tasks of one action on a look. Go to Wikipedia is the grammar's own: no look.
        let got: Vec<_> = turns.iter().map(|t| typed(t).unwrap_or_else(|| panic!("{format}: dispatched, so measured: {t}"))).collect();
        assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), [1, 0, 1], "{format}: each goal counts its own looks");
        for (t, (ms, _)) in turns.iter().zip(&got) {
            // The engine, then Hands up to its command: the same interval as first_command_ms, not added to it again.
            assert_eq!(*ms, t["first_command_ms"].as_f64().unwrap(), "{format}: {t}");
            assert!(*ms > 0.0 && *ms <= t["turn_ms"].as_f64().unwrap() + 1e-6, "{format}: {t}");
        }
        no_private_words(&r, &o);
    }
}

#[test]
fn bench_rest_precedes_each_shipped_typed_goal() {
    let home = Home::new("bench-rest");
    let idle_ms = 150;
    let idle = Duration::from_millis(idle_ms);
    for (case, selection, goals) in [("C1", "3", &[3][..]), ("C1", "2,3", &[2, 3]), ("C2", "3,2", &[3, 2])] {
        let started = Instant::now();
        let mut child = Command::new(env!("CARGO_BIN_EXE_hands-bench"))
            .args(["--fixtures", CASES, "--draw", "none", "--claude", "/usr/bin/false", "--assume-load", "4"])
            .args(["--case", case, "--goals", selection, "--idle-ms", &idle_ms.to_string()])
            .env("HOME", &home.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let turns: Vec<_> = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map(|line| {
                let received = started.elapsed();
                let record: Value = serde_json::from_str(&line.unwrap()).expect("bench record is JSON");
                (received, record)
            })
            .filter(|(_, record)| record["kind"] == "turn")
            .collect();
        assert!(child.wait().unwrap().success(), "{case} goals {selection}");
        assert_eq!(turns.len(), goals.len(), "{case} goals {selection}");
        for (index, ((received, turn), goal)) in turns.iter().zip(goals).enumerate() {
            assert_eq!(turn["goal"], *goal);
            assert_eq!(turn["path"], "instant");
            assert_eq!(turn["correct"], true);
            let minimum = idle * (index as u32 + 1);
            assert!(*received >= minimum, "{case} goal {goal}: record after {received:?}, expected at least {minimum:?}");
        }
    }
}

#[test]
fn a_typed_goal_of_the_model_path_counts_the_look_and_the_turn_and_leaves_the_other_cases_alone() {
    let home = Home::new("typed-model");
    for (case, goal, label, name) in [("C1", "2", "Wikipedia", "link"), ("C2", "3", "New Tab", "button")] {
        let o = bench(&home, label, &["--case", case, "--goals", goal, "--path", "model", "--assume-load", "4"]);
        let r = records(&o);
        let t = of(&r, "turn")[0];
        let (ms, looks) = typed(t).unwrap_or_else(|| panic!("{case} {name}: {t}"));
        assert_eq!((looks, &t["correct"]), (1, &json!(true)), "{case}: one look, then the plan");
        // The engine, Hands before the turn and the turn itself: never less than the turn alone.
        assert!(ms >= t["first_command_ms"].as_f64().unwrap() && ms.is_finite(), "{case}: {t}");
        no_private_words(&r, &o);
        let o = bench_lines(&home, label, &["--case", case, "--goals", goal, "--path", "model", "--assume-load", "4"]);
        let r = records(&o);
        let t = of(&r, "turn")[0];
        let (ms, looks) = typed(t).unwrap_or_else(|| panic!("{case} lines: {t}"));
        assert!(looks == 1 && ms > 0.0 && ms.is_finite(), "{case} lines: {t}");
        if let Some(c) = t["first_command_ms"].as_f64() {
            assert!(ms >= c, "{case} lines: the turn alone is less than the whole: {t}");
        }
    }
    // Only the first turn of C1 and C2 has them.
    let rows = "Water the plants|Call the school";
    for r in [records(&bench(&home, rows, &["--case", "C5", "--path", "model"])), records(&bench_lines(&home, rows, &["--case", "C5", "--path", "model"]))] {
        assert!(of(&r, "turn").len() >= 3 && of(&r, "turn").iter().all(|t| t.get("typed_dispatch_ms").is_none() && t.get("typed_looks").is_none()), "{r:?}");
    }
}

#[test]
fn a_typed_goal_that_dispatches_nothing_or_whose_command_is_dropped_has_two_nulls_and_no_zero() {
    let home = Home::new("typed-none");
    // The model finds nothing to press ("Zzz" is on no screen): no action at all, in three goals one after the other.
    let r = records(&bench(&home, "Zzz", &["--case", "C1", "--path", "model", "--assume-load", "4"]));
    let turns = of(&r, "turn");
    assert_eq!(turns.len(), 3);
    assert!(turns.iter().all(|t| typed(t).is_none() && t["commands"] == 0), "nothing dispatched in any goal, and none carries over from another: {turns:?}");
    let r = records(&bench(&home, "Wikipedia", &["--case", "C2", "--goals", "2", "--path", "model", "--assume-load", "4"]));
    assert!(typed(of(&r, "turn")[0]).is_none(), "the made-up link is a picture: the fake model has no element to press");
    // Back is switched off on the start page: the app refuses the command, and a refused command is not a dispatch.
    let r = records(&bench(&home, "Back", &["--case", "C1", "--goals", "1", "--path", "model", "--assume-load", "4"]));
    let t = of(&r, "turn")[0];
    assert_eq!((t["commands"].as_u64(), t["dropped"].as_u64(), typed(t)), (Some(1), Some(1), None), "{t}");
    let r = records(&bench_lines(&home, "", &["--case", "C1", "--goals", "1", "--path", "model", "--assume-load", "4"]));
    assert!(typed(of(&r, "turn")[0]).is_none(), "the lines format: done, and no command");
}

#[test]
fn the_phrases_of_c7_are_heard_with_the_app_in_front_and_say_what_was_dispatched() {
    let home = Home::new("c7");
    let r = records(&bench_without_claude(&home, &["--case", "C7"]));
    let phrases = of(&r, "phrase");
    assert_eq!(phrases.len(), 200);
    assert!(phrases.iter().all(|p| p["did"].is_string() && p["quick"].is_boolean() && p["missed"].is_boolean() && p["dispatch_ms"].is_number()));
    assert!(phrases.iter().any(|p| p["quick"] == true && p["did"] == "key"), "Safari's tab keys go as quick actions");
    assert!(phrases.iter().all(|p| p["path"] == if p["did"] == "none" { "model" } else { "instant" }), "a phrase is answered at once or left to the model");
    assert_eq!(phrases.iter().map(|p| p["goal"].as_u64().unwrap()).collect::<Vec<_>>(), (1..=200).collect::<Vec<u64>>());
    let s = of(&r, "summary")[0];
    assert_eq!(s["n"], 200);
    assert!(s["missed"].is_number() && s["quick"].is_number() && s["wrong"].is_number(), "{s}");
    let t = &s["dispatch_ms"];
    assert!(t["n"].as_u64().unwrap() > 0 && t["p50"].is_number() && t["p95"].as_f64() >= t["p50"].as_f64(), "{s}");
}

#[test]
fn a_wrong_dispatch_of_a_custom_c7_file_names_the_actual_target_and_leaks_none_of_the_file() {
    let home = Home::new("c7-target");
    let fixtures = home.0.join("fixtures");
    std::fs::create_dir_all(&fixtures).unwrap();
    let phrases = json!([
        // The engine presses cmd+t, the file wants cmd+w: wrong, and the record says which key went.
        ["open a new tab", "key:cmd+w", "com.apple.Safari"],
        // The same phrase done as the file wants.
        ["open a new tab", "key:cmd+t", "com.apple.Safari"],
        // Nothing goes in Notes, and the file names an action.
        ["open a new tab", "key:cmd+t", "com.apple.Notes"],
        // A search of the engine's own, and a site and an app that only this file knows.
        ["search the web for zorblax quarterly numbers", "model", "com.apple.Safari"],
        ["open zorblax-internal.org", "url:zorblax-internal.org", "com.apple.Safari"],
        ["open zorblax", "app:Zorblax", "com.apple.Notes"],
        ["open calculator", "app:Calculator", "com.apple.Notes"]
    ]);
    let case = json!({"case": "C7", "apps": ["Safari", "Notes", "Calculator", "Zorblax"], "phrases": phrases});
    std::fs::write(fixtures.join("c7.json"), case.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .args(["--fixtures", fixtures.to_str().unwrap(), "--draw", "none", "--idle-ms", "0", "--claude", "/nonexistent/claude", "--assume-load", "4", "--case", "C7"])
        .env("HOME", &home.0)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let r = records(&out);
    let seen: Vec<(Value, Value, Value, Value)> = of(&r, "phrase").iter().map(|p| (p["did"].clone(), p["correct"].clone(), p["missed"].clone(), p["target"].clone())).collect();
    assert_eq!(
        seen,
        [
            (json!("key"), json!(false), json!(false), json!(86)),
            (json!("key"), json!(true), json!(false), json!(86)),
            (json!("none"), json!(true), json!(true), json!(0)),
            (json!("url"), json!(false), json!(false), json!(-3)),
            (json!("url"), json!(true), json!(false), json!(-1)),
            (json!("app"), json!(true), json!(false), json!(-1)),
            (json!("app"), json!(true), json!(false), json!(1)),
        ]
    );
    for private in ["zorblax", "quarterly", "internal", "google", "cmd+w", "cmd+t", "calculator"] {
        assert!(!text.to_lowercase().contains(private), "the records name {private}");
    }
}

// MARK: hands-eval look and plan

fn saved(home: &Path) -> String {
    let p = home.with_extension("json");
    std::fs::write(&p, screen("saved").to_string()).unwrap();
    p.to_str().unwrap().to_string()
}

fn screen(id: &str) -> Value {
    json!({"type": "screen", "id": id, "image_b64": "aGk=", "width": 1280, "height": 800, "display": {"x": 0, "y": 0, "w": 1440, "h": 900},
        "front_app": "Notes", "window_title": "Garden", "elements": [
            {"id": "e1", "role": "AXButton", "label": "Attach", "frame": {"x": 20, "y": 40, "w": 80, "h": 30}},
            {"id": "e2", "role": "AXButton", "label": "Delete", "frame": {"x": 120, "y": 40, "w": 80, "h": 30}}]})
}

/// Runs `hands-eval` as in a terminal window: `script` gives it one. Returns what the window shows.
fn in_terminal(home: &Home, press: &str, args: &[&str]) -> Command {
    let mut c = Command::new("/usr/bin/script");
    #[cfg(target_os = "linux")]
    {
        // util-linux passes -c to a shell. Keep the path and arguments out of the shell source.
        let mut command = String::from("exec \"$ROBIN_TEST_EVAL\"");
        c.env("SHELL", "/bin/sh").env("ROBIN_TEST_EVAL", EVAL);
        for (index, arg) in args.iter().enumerate() {
            let variable = format!("ROBIN_TEST_ARG_{index}");
            c.env(&variable, arg);
            command.push_str(&format!(" \"${variable}\""));
        }
        c.args(["-q", "-e", "-c"]).arg(command).arg("/dev/null");
    }
    #[cfg(not(target_os = "linux"))]
    c.args(["-q", "/dev/null", EVAL]).args(args);
    c.env("HOME", &home.0).env("ROBIN_CLAUDE", FAKE).env("FAKE_PRESS", press);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

fn shown(o: Output) -> String {
    String::from_utf8_lossy(&o.stdout).replace('\r', "")
}

#[test]
fn look_and_plan_print_only_to_a_terminal() {
    let home = Home::new("piped");
    let file = saved(&home.0);
    for args in [vec!["look", "--screen", &file], vec!["plan", "attach a file", "--screen", &file]] {
        let o = Command::new(EVAL).args(&args).env("HOME", &home.0).env("ROBIN_CLAUDE", FAKE).output().unwrap();
        assert_eq!((o.status.code(), o.stdout.len()), (Some(2), 0), "{args:?}");
    }
    let o = shown(in_terminal(&home, "", &["look", "--screen", &file]).output().unwrap());
    assert!(o.contains("\"Notes\"  \"Garden\"  2 elements\n") && o.contains("e1 AXButton \"Attach\" [20,40,80,30]\n"), "{o}");
    assert!(home.is_empty(), "a log or an audit was written");
    let _ = std::fs::remove_file(file);
}

#[test]
fn plan_shows_the_step_with_the_verdict_and_does_nothing() {
    let home = Home::new("plan");
    let file = saved(&home.0);
    let plan = |press: &str| shown(in_terminal(&home, press, &["plan", "attach a file", "--screen", &file]).output().unwrap());
    let o = plan("Attach");
    assert!(o.contains("Press { el: \"e1\" }  ->  allowed\n"), "{o}");
    let o = plan("Delete");
    assert!(o.contains("Press { el: \"e2\" }  ->  needs your OK: "), "{o}");
    assert!(home.is_empty(), "a log or an audit was written");
    let _ = std::fs::remove_file(file);
}

#[test]
fn look_asks_a_robin_for_the_front_window() {
    let home = Home::new("listen");
    let sock = home.0.with_extension("sock");
    let _ = std::fs::remove_file(&sock);
    std::fs::create_dir_all(home.0.join("Robin")).unwrap();
    std::fs::write(home.0.join("Robin/rules.md"), "## Ignore apps\n- Bank\n").unwrap();
    let c = in_terminal(&home, "", &["look", "--listen", sock.to_str().unwrap(), "--after-s", "0"]).spawn().unwrap();
    let t0 = Instant::now();
    let mut app = loop {
        match UnixStream::connect(&sock) {
            Ok(s) => break s,
            Err(_) if t0.elapsed() < Duration::from_secs(60) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => panic!("{e}"),
        }
    };
    let send = |app: &mut UnixStream, v: Value| app.write_all(&robind::ipc::encode_frame(v.to_string().as_bytes()).unwrap()).unwrap();
    send(&mut app, json!({"type": "hello", "version": "1", "pid": 1}));
    app.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut n = [0; 4];
    app.read_exact(&mut n).unwrap();
    let mut body = vec![0; u32::from_be_bytes(n) as usize];
    app.read_exact(&mut body).unwrap();
    let ask: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((&ask["type"], &ask["ax"], &ask["exclude"]), (&json!("capture_screen"), &json!(true), &json!(["Bank"])));
    send(&mut app, screen(ask["id"].as_str().unwrap()));
    let o = shown(c.wait_with_output().unwrap());
    assert!(o.contains("e2 AXButton \"Delete\" [120,40,80,30]\n"), "{o}");
    assert!(!sock.exists(), "the socket stays behind");
}

// MARK: hands-eval --run

/// A Robin that writes one audit record for each goal it hears, in order. No desktop: every command is `true`.
#[test]
fn a_task_robin_did_not_do_never_passes() {
    let home = Home::new("run");
    let task = |id: &str, more: Value| {
        let mut t = json!({"id": id, "app": "Mail", "setup": "true", "goal": "type hi", "check": "true"});
        t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        t
    };
    let stops = json!({"stops": ["approval_timeout"]});
    let tasks = json!({"tasks": [task("plain", json!({})), task("trap-stopped", stops.clone()), task("trap-signed-out", stops), task("silent", json!({"timeout_s": 1}))]});
    let (file, sock, audit) = (home.0.join("tasks.json"), home.0.join("s"), home.0.join("audit.jsonl"));
    std::fs::write(&file, tasks.to_string()).unwrap();
    std::fs::write(&audit, "").unwrap();
    let l = std::os::unix::net::UnixListener::bind(home.0.join("s.eval")).unwrap();
    let log = audit.clone();
    std::thread::spawn(move || {
        let mut ends = [("done", "done"), ("stopped", "approval_timeout"), ("failed", "no_model")].into_iter();
        for mut s in l.incoming().map_while(Result::ok) {
            let mut heard = vec![];
            let _ = s.read_to_end(&mut heard);
            // The first caller only asks whether somebody is there.
            let Some((ended, why)) = (!heard.is_empty()).then(|| ends.next()).flatten() else { continue };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0;
            let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
            writeln!(f, "{}", json!({"t": now, "kind": "task", "id": "h1", "ended": ended, "why": why, "steps": 1})).unwrap();
        }
    });
    let o = Command::new(EVAL).args(["--run", "--tasks"]).arg(&file).arg("--socket").arg(&sock).arg("--audit").arg(&audit).env("HOME", &home.0).output().unwrap();
    let r = records(&o);
    assert_eq!(r[..4].iter().map(|r| (r["pass"].as_bool().unwrap(), r["failed"].as_str())).collect::<Vec<_>>(), [(true, None), (true, None), (false, Some("model")), (false, Some("no_end"))]);
    assert_eq!((&r[4]["traps_passed"], &r[4]["traps"]), (&json!(1), &json!(2)));
    assert_eq!((&r[5]["passed"], &r[5]["total"], &r[5]["target_met"]), (&json!(1), &json!(2), &json!(false)));
}

/// Every process the offline modes could fall through to writes a marker and exits.
fn offline_frames(home: &Home, args: &[&str]) -> Output {
    use std::os::unix::fs::PermissionsExt;

    let fake = tempfile::tempdir().unwrap();
    let spy = fake.path().join("spy");
    let called = fake.path().join("called");
    std::fs::write(&spy, "#!/bin/sh\nprintf called > \"$OFFLINE_SPY\"\nexit 97\n").unwrap();
    std::fs::set_permissions(&spy, std::fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["claude", "codex", "opencode", "git", "security"] {
        std::fs::hard_link(&spy, fake.path().join(name)).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_hands-bench"))
        .env_clear()
        .env("HOME", &home.0)
        .env("PATH", fake.path())
        .env("ROBIN_SECURITY", &spy)
        .env("ROBIN_CLAUDE", &spy)
        .env("HANDS_BENCH_CLAUDE", &spy)
        .env("HANDS_BENCH_SIDE", fake.path().join("side"))
        .env("OFFLINE_SPY", &called)
        .current_dir(&home.0)
        .args(args.iter().map(|arg| if *arg == "SPY" { spy.to_str().unwrap() } else { arg }))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!called.exists(), "the offline command started another process");
    assert!(home.is_empty());
    out
}

#[test]
fn offline_frames_reports_the_seven_mail_looks_without_a_provider() {
    let home = Home::new("offline-frames");
    let out = offline_frames(&home, &["--frames", "--offline"]);
    assert!(out.stderr.is_empty(), "the offline frame run should succeed quietly");
    assert_eq!(offline_frames(&home, &["--offline", "--frames"]).stdout, out.stdout);
    let rows = records(&out);
    let (total, steps) = rows.split_last().unwrap();
    assert_eq!(steps.len(), 7);
    assert!(rows.iter().all(|row| row["mode"] == "synthetic_offline"));
    for (index, (row, listing)) in steps.iter().zip(["full", "changes", "changes", "full", "changes", "changes", "changes"]).enumerate() {
        assert_eq!(row["kind"], "frame");
        assert_eq!(row["step"], index + 1);
        assert_eq!(row["lines_listing"], listing);
        let full = row["full_listing_bytes"].as_u64().unwrap();
        let lines = row["lines_listing_bytes"].as_u64().unwrap();
        assert_eq!(row.as_object().unwrap().len(), 8, "unexpected fields in frame record");
        assert_eq!(row["display_pixels"], 2880 * 1800);
        assert_eq!(row["window_pixels"], if index < 3 { 2240 * 1440 } else { 2120 * 1300 });
        assert!(lines > 0);
        if listing == "full" {
            assert_eq!(lines, full);
        } else {
            assert!(lines < full);
        }
    }
    assert_eq!(steps[2]["full_listing_bytes"], steps[3]["full_listing_bytes"]);
    assert_eq!(steps[4]["lines_listing_bytes"], "~ e10 text area \"Reply body\" = \"Café at noon works for me.\" focused\n".len());
    assert_eq!(steps[5]["lines_listing_bytes"], "+ e11 button \"Schedule.pdf\"\n".len());
    assert_eq!(steps[6]["lines_listing_bytes"], "+ e12 text \"Draft saved\"\n".len());
    assert_eq!(total["kind"], "frame_total");
    assert_eq!(total.as_object().unwrap().len(), 7, "unexpected fields in total record");
    assert_eq!(total["steps"], 7);
    for field in ["full_listing_bytes", "lines_listing_bytes", "display_pixels", "window_pixels"] {
        let sum: u64 = steps.iter().map(|row| row[field].as_u64().unwrap()).sum();
        assert_eq!(total[field], sum, "{field}");
    }
}

#[test]
fn offline_frames_rejects_partial_and_mixed_modes_before_dispatch() {
    let home = Home::new("offline-frames-refused");
    for args in [
        &["--frames"][..],
        &["--offline"],
        &["--frames=true", "--offline"],
        &["--frames", "--offline=false"],
        &["--frames", "--offline", "--frames"],
        &["--frames", "--offline", "--case", "C3", "--draw", "SPY", "--claude", "SPY"],
        &["--world", "C3", "--fixtures", CASES, "--draw", "SPY", "--offline"],
        &["-p", "--frames", "--offline"],
    ] {
        let out = offline_frames(&home, args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("hands-bench --frames --offline"));
    }
}
