use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Daemon {
    child: Child,
    dir: PathBuf,
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

fn send(s: &mut UnixStream, v: serde_json::Value) {
    let b = v.to_string().into_bytes();
    s.write_all(&(b.len() as u32).to_be_bytes()).unwrap();
    s.write_all(&b).unwrap();
}

fn recv(s: &mut UnixStream, timeout: Duration) -> Option<serde_json::Value> {
    s.set_read_timeout(Some(timeout)).unwrap();
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    s.read_exact(&mut buf).ok()?;
    Some(serde_json::from_slice(&buf).unwrap())
}

/// robind with the empty `dir` as its home: it reads and writes nothing of the user's.
fn robind(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_robind"));
    c.arg("--socket").arg(dir.join("r.sock"))
        .env("HOME", dir)
        .env("ROBIN_SETTINGS", dir.join("settings.json"))
        // The fake Claude only: no Codex app-server in tests.
        .env("ROBIN_BRAIN", "claude")
        .env("ROBIN_CLAUDE", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.py"))
        // An open settings window asks both how they are signed in: never the user's own codex.
        .env("ROBIN_CODEX", dir.join("codex"))
        .env("ROBIN_LOOK_SPARES", "0")
        .stderr(std::process::Stdio::null());
    c
}

fn connect(sock: &Path) -> UnixStream {
    let t0 = Instant::now();
    loop {
        if let Ok(s) = UnixStream::connect(sock) { break s; }
        // macOS checks a freshly built program at its first start, which takes long on a busy Mac.
        assert!(t0.elapsed() < Duration::from_secs(30), "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn temp_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("robind-smoke-{}-{}-{n}", std::process::id(), now_ms() as u64));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start() -> (Daemon, UnixStream, PathBuf) {
    let dir = temp_dir();
    let audit = dir.join("audit.jsonl");
    let child = robind(&dir).arg("--audit").arg(&audit).spawn().unwrap();
    let d = Daemon { child, dir };
    let stream = connect(&d.dir.join("r.sock"));
    (d, stream, audit)
}

/// The next message of type `kind`, dropping others, within `ms`.
fn next(s: &mut UnixStream, kind: &str, ms: u64) -> Option<serde_json::Value> {
    let until = Instant::now() + Duration::from_millis(ms);
    while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        match recv(s, left) {
            Some(m) if m["type"] == kind => return Some(m),
            Some(_) => {}
            None => return None,
        }
    }
    None
}

fn transcript(u: i64, text: &str, fin: bool, se: Option<f64>) -> serde_json::Value {
    serde_json::json!({"type":"transcript","utterance":u,"text":text,"final":fin,"t_speech_end":se,"t_heard":now_ms()})
}

#[test]
fn wake_word_opens_calculator_and_others_are_ignored() {
    assert!(Path::new("/System/Applications/Calculator.app").exists(), "needs Calculator.app");
    let (_d, mut s, audit) = start();
    send(&mut s, serde_json::json!({"type":"hello","version":"test","pid":1}));
    send(&mut s, serde_json::json!({"type":"future","x":1}));

    send(&mut s, transcript(1, "Robin", false, None));
    std::thread::sleep(Duration::from_millis(40));
    send(&mut s, transcript(1, "Robin, open", false, None));
    std::thread::sleep(Duration::from_millis(40));
    let se = now_ms();
    send(&mut s, transcript(1, "Robin, open Calculator", false, None));
    let last = Instant::now();
    // the speaker pauses after the command words: the recogniser text is unchanged, the speech end is known
    std::thread::sleep(Duration::from_millis(20));
    send(&mut s, transcript(1, "Robin, open Calculator", false, Some(se)));

    let mut got = None;
    while last.elapsed() < Duration::from_millis(1000) {
        let left = Duration::from_millis(1000).saturating_sub(last.elapsed()).max(Duration::from_millis(1));
        match recv(&mut s, left) {
            Some(m) if m["type"] == "action" => { got = Some((m, last.elapsed())); break; }
            Some(_) => continue,
            None => break,
        }
    }
    let (m, dt) = got.expect("no action arrived");
    assert_eq!(m["kind"], "open_app");
    assert!(m["path"].as_str().unwrap().ends_with("Calculator.app"));
    assert!(dt < Duration::from_millis(400), "action took {dt:?}");
    let id = m["id"].as_str().unwrap().to_string();
    send(&mut s, serde_json::json!({"type":"action_result","id":id,"ok":true,"error":null,"t_done":now_ms()}));

    // wait out the follow-up window, then speak without a wake word
    std::thread::sleep(Duration::from_millis(8300));
    send(&mut s, transcript(2, "open Calculator", true, Some(now_ms())));
    let mut saw_action = false;
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(600) {
        if let Some(m) = recv(&mut s, Duration::from_millis(100)) {
            if m["type"] == "action" { saw_action = true; }
        }
    }
    assert!(!saw_action, "action for utterance without wake word");

    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(log.contains("\"kind\":\"open_app\"") && log.contains("\"ignored\""), "{log}");
    assert!(!log.to_lowercase().contains("robin,"), "transcript leaked into audit");
}

#[test]
fn second_daemon_in_the_same_directory_exits_with_status_2() {
    let (d, mut s, _audit) = start();
    let out = robind(&d.dir).arg("--audit").arg(d.dir.join("audit2.jsonl")).stderr(std::process::Stdio::piped()).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
    // the first daemon still owns its socket and answers
    send(&mut s, transcript(1, "Robin, open Calculator", true, Some(now_ms())));
    let mut got = false;
    for _ in 0..10 {
        if let Some(m) = recv(&mut s, Duration::from_millis(300)) { if m["type"] == "action" { got = true; break; } } else { break; }
    }
    assert!(got, "live daemon lost its socket");
}

#[test]
fn settings_state_comes_on_connect_and_answers_a_reload_with_the_file_in_use() {
    let (d, mut s, audit) = start();
    let first = next(&mut s, "settings_state", 2000).expect("sent on connect");
    assert_eq!((&first["reply_to"], &first["settings_file"]["state"]), (&serde_json::Value::Null, &"missing".into()));
    assert_eq!(first["settings"]["speak_answers"], serde_json::json!({"value": true, "source": "default", "problem": null}));
    assert_eq!(first["settings"]["brain"]["source"], "env");
    assert_eq!(next(&mut s, "settings_state", 300), None, "one per connection");

    std::fs::write(d.dir.join("settings.json"), "{\"speak_answers\": false}\n").unwrap();
    std::fs::create_dir_all(d.dir.join("Robin")).unwrap();
    std::fs::write(d.dir.join("Robin/rules.md"), "## Never\n- send in `Mail`\n").unwrap();
    let t0 = Instant::now();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":7}));
    let m = next(&mut s, "settings_state", 2000).expect("an answer");
    assert!(t0.elapsed() < Duration::from_millis(300), "{:?}", t0.elapsed());
    assert_eq!(m["reply_to"], 7);
    // printf '{"speak_answers": false}\n' | shasum -a 256
    assert_eq!(m["settings_file"], serde_json::json!({"state": "ok", "in_use": "file", "rev": "75c874188874a4b7"}));
    assert_eq!(m["settings"]["speak_answers"], serde_json::json!({"value": false, "source": "file", "problem": null}));
    assert_eq!(m["rules"]["never"], serde_json::json!([{"text": "send in `Mail`", "words": ["send"], "app": "Mail"}]));

    send(&mut s, serde_json::json!({"type":"rule_check","id":8,"text":"post in `Slack`"}));
    let m = next(&mut s, "rule_checked", 1000).unwrap();
    assert_eq!((&m["id"], &m["words"], &m["app"]), (&8.into(), &serde_json::json!(["post"]), &"Slack".into()));

    let log = std::fs::read_to_string(&audit).unwrap();
    let settings: Vec<serde_json::Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|v: &serde_json::Value| v["kind"] == "settings").collect();
    assert_eq!(settings.len(), 1, "{log}");
    assert_eq!((&settings[0]["event"], &settings[0]["ok"]), (&"reload".into(), &true.into()));
    assert!(!log.contains("Mail") && !log.contains("Slack") && !log.contains("speak_answers"), "{log}");
}

/// A bar that comes before the part of robind that takes its words must not wait for an answer, and nothing it sends may
/// cost the connection.
#[test]
fn typed_words_are_answered_and_every_new_message_is_taken() {
    let (_d, mut s, audit) = start();
    let sent: serde_json::Value = serde_json::from_str(include_str!("fixtures/contracts.json")).unwrap();
    for m in sent["to_daemon"].as_object().unwrap().values() {
        send(&mut s, m.clone());
    }
    assert_eq!(next(&mut s, "typed_ok", 2000).expect("an answer"), serde_json::json!({"type": "typed_ok", "id": "t1", "as": "task"}));
    send(&mut s, serde_json::json!({"type": "settings_reload", "id": 5}));
    assert_eq!(state_when(&mut s, "the connection stays", |m| m["reply_to"] == 5)["v"], 1);
    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(!log.contains("Dana") && !log.contains("9f3a0c12") && !log.contains("Delete this note"), "{log}");
}

/// A whole task that types "hello": `ask` starts it. Returns the states it told of, by phase.
fn typed_hello(ask: serde_json::Value) -> Vec<String> {
    let dir = temp_dir();
    let (audit, log) = (dir.join("audit.jsonl"), dir.join("log"));
    let child = robind(&dir).arg("--audit").arg(&audit).env("FAKE_TASK", "hello").stderr(std::fs::File::create(&log).unwrap()).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, ask);
    let (mut phases, mut typed) = (vec![], 0);
    let until = Instant::now() + Duration::from_secs(30);
    let end = loop {
        assert!(Instant::now() < until, "no end: {phases:?}, typed {typed}");
        let Some(m) = recv(&mut s, Duration::from_secs(10)) else { continue };
        match m["type"].as_str().unwrap() {
            "capture_screen" => send(&mut s, serde_json::json!({"type": "screen", "id": m["id"], "image_b64": "QUJDRA==", "media_type": "image/jpeg",
                "width": 100, "height": 100, "display": {"x": 0, "y": 0, "w": 100, "h": 100}, "scale": 1, "front_app": "Notes",
                "window_title": "Untitled", "snapshot": "s1", "t_captured": now_ms(),
                "elements": [{"id": "e1", "role": "AXTextArea", "label": "Body", "frame": {"x": 0, "y": 0, "w": 90, "h": 90}, "focused": true, "enabled": true}]})),
            "act" => {
                assert_eq!((m["action"]["kind"].as_str(), m["action"]["text"].as_str()), (Some("type"), Some("hello")));
                typed += 1;
                send(&mut s, serde_json::json!({"type": "act_result", "id": m["id"], "ok": true, "t_done": now_ms()}));
            }
            "task_state" => {
                phases.push(m["phase"].as_str().unwrap().to_string());
                if phases.last().is_some_and(|p| p != "working") {
                    break m;
                }
            }
            _ => {}
        }
    };
    assert_eq!((typed, end["say"].as_str(), end["actions"].as_u64()), (1, Some("Typed it."), Some(1)));
    for f in [&audit, &log] {
        let text = std::fs::read_to_string(f).unwrap();
        assert!(!text.is_empty() && !text.contains("hello") && !text.contains("Typed it"), "{text}");
    }
    phases.dedup();
    phases
}

#[test]
fn a_typed_task_and_a_spoken_one_run_to_their_end_and_no_log_has_their_words() {
    // An app that knows `typed`, and one from before it, which sends speech and drops `task_state`.
    for ask in [serde_json::json!({"type": "typed", "id": "t1", "text": "open Notes and write hello", "pasted": [], "t": now_ms()}),
        transcript(1, "Robin, write hello", true, Some(now_ms()))] {
        assert_eq!(typed_hello(ask), ["working", "done"]);
    }
}

#[test]
fn an_open_settings_window_hears_of_a_change_until_it_closes() {
    let (d, mut s, _audit) = start();
    next(&mut s, "settings_state", 2000).expect("sent on connect");
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    assert_eq!(next(&mut s, "settings_state", 2000).unwrap()["reply_to"], 1);
    std::fs::write(d.dir.join("settings.json"), "{\"ambient_help\": true}").unwrap();
    let m = state_when(&mut s, "an edit by hand is in use", |m| m["settings"]["ambient_help"]["value"] == true);
    assert_eq!(m["reply_to"], serde_json::Value::Null);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":false}));
    std::thread::sleep(Duration::from_millis(100));
    std::fs::write(d.dir.join("settings.json"), "{}").unwrap();
    assert_eq!(next(&mut s, "settings_state", 3500), None);
}

/// Asks about the screen and returns whether the answer on the card was also said.
fn answer_is_spoken(s: &mut UnixStream, utterance: i64) -> bool {
    send(s, transcript(utterance, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
    let id = next(s, "capture_screen", 5000).expect("a look")["id"].clone();
    send(s, serde_json::json!({"type":"screen","id":id,"image_b64":"QUJDRA==","media_type":"image/jpeg","width":100,"height":100,
        "display":{"x":0,"y":0,"w":100,"h":100},"scale":1,"pointer":{"x":1,"y":1},"front_app":"Notes","t_captured":now_ms()}));
    let mut spoken = false;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        match recv(s, Duration::from_secs(1)) {
            // `an.` speech is sent just before its card.
            Some(m) if m["type"] == "speak" => spoken |= m["id"].as_str().unwrap().starts_with("an."),
            Some(m) if m["type"] == "card" => {
                assert_eq!(m["text"], "A shopping list.");
                return spoken;
            }
            _ => {}
        }
    }
    panic!("no answer");
}

#[test]
fn robin_quiet_mutes_answers_and_stays_after_a_restart_once_the_app_wrote_it() {
    let run = |dir: &Path| {
        robind(dir).arg("--audit").arg(dir.join("audit.jsonl")).env("FAKE_SAY", "A shopping list.").spawn().unwrap()
    };
    let dir = temp_dir();
    let mut d = Daemon { child: run(&dir), dir };
    let sock = d.dir.join("r.sock");
    let mut s = connect(&sock);
    assert!(answer_is_spoken(&mut s, 1), "answers are said by default");

    send(&mut s, transcript(2, "Robin, quiet.", true, Some(now_ms() - 50.0)));
    let m = next(&mut s, "settings_set", 2000).expect("the app is asked to keep it");
    assert_eq!(m, serde_json::json!({"type": "settings_set", "key": "speak_answers", "value": false}));
    assert!(!answer_is_spoken(&mut s, 3), "muted at once");

    // What the app does with it.
    std::fs::write(d.dir.join("settings.json"), "{\"speak_answers\": false}").unwrap();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":1}));
    assert_eq!(next(&mut s, "settings_state", 2000).unwrap()["settings"]["speak_answers"]["value"], false);
    drop(s);
    d.child.kill().unwrap();
    d.child.wait().unwrap();
    d.child = run(&d.dir);
    let mut s = connect(&sock);
    assert!(!answer_is_spoken(&mut s, 1), "still muted after a restart");
}

/// The next `settings_state` that `want` holds for: an open settings window gets each change within a second.
fn state_when(s: &mut UnixStream, what: &str, want: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        match next(s, "settings_state", 1000) {
            Some(m) if want(&m) => return m,
            _ => {}
        }
    }
    panic!("no settings_state where {what}");
}

/// The answer to request `id`: its `ok` and `code`.
fn done(s: &mut UnixStream, id: i64) -> (bool, Option<String>) {
    let m = next(s, "settings_done", 20_000).expect("an answer");
    assert_eq!(m["id"], id, "{m}");
    (m["ok"].as_bool().unwrap(), m["code"].as_str().map(String::from))
}

fn code(c: &str) -> (bool, Option<String>) {
    (false, Some(c.into()))
}

const DONE: (bool, Option<String>) = (true, None);

/// The `kind: settings` records of the audit file, as event and result.
fn settings_audit(audit: &Path) -> Vec<(String, bool)> {
    std::fs::read_to_string(audit)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["kind"] == "settings")
        .map(|v| {
            assert_eq!(v.as_object().unwrap().len(), 4, "only t, kind, event and ok: {v}");
            (v["event"].as_str().unwrap().into(), v["ok"].as_bool().unwrap())
        })
        .collect()
}

fn program(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A codex whose sign-in works once the file `finish` is there. Until then a child does the waiting, as in the real one,
/// and the file `pids` has both process ids.
const FAKE_CODEX: &str = r#"case "$*" in
"login status") if [ -e "$HOME/account" ]; then echo "Logged in using ChatGPT" >&2; else echo "Not logged in" >&2; exit 1; fi ;;
login) if [ -e "$HOME/finish" ]; then touch "$HOME/account"; exit 0; fi
  sleep 300 & echo $$ $! > "$HOME/pids.tmp"; mv "$HOME/pids.tmp" "$HOME/pids"; wait ;;
*) exit 9 ;;
esac"#;

/// The process ids of the fake sign-in that runs. They are read once.
fn pids(dir: &Path) -> Vec<i32> {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if let Ok(t) = std::fs::read_to_string(dir.join("pids")) {
            std::fs::remove_file(dir.join("pids")).unwrap();
            return t.split_whitespace().map(|p| p.parse().unwrap()).collect();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the sign-in did not start");
}

fn up(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn gone(pids: &[i32]) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if !pids.iter().any(|p| up(*p)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn an_open_settings_window_hears_how_each_ai_is_signed_in() {
    let dir = temp_dir();
    program(&dir.join("codex"), "echo 'Logged in using an API key - sk-xx***xx' >&2");
    program(&dir.join("claude"), r#"echo '{"loggedIn": false, "authMethod": "none"}'; exit 1"#);
    let child = robind(&dir).env("ROBIN_CLAUDE", dir.join("claude")).arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let ai = |m: &serde_json::Value| (m["ai"]["codex"]["state"].clone(), m["ai"]["claude"]["state"].clone());
    let checking = ("checking".into(), "checking".into());
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), checking);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), checking, "the answer does not wait for the checks");
    let known = ("api_key".into(), "signed_out".into());
    state_when(&mut s, "both checks answered", |m| ai(m) == known);
    // A window that opens again shows what is known, not `checking`.
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), known);
}

#[test]
fn a_sign_in_ends_with_its_child_on_cancel_and_when_the_app_goes() {
    let dir = temp_dir();
    program(&dir.join("codex"), FAKE_CODEX);
    let audit = dir.join("audit.jsonl");
    let child = robind(&dir).arg("--audit").arg(&audit).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let codex = |m: &serde_json::Value, state: &str| m["ai"]["codex"]["state"] == state;
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, "Codex is signed out", |m| codex(m, "signed_out"));

    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":2,"ai":"codex"}));
    let kids = pids(&d.dir);
    assert!(kids.len() == 2 && kids.iter().all(|k| up(*k)));
    state_when(&mut s, "the sign-in runs", |m| codex(m, "signing_in"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":3,"ai":"claude"}));
    assert_eq!(done(&mut s, 3), code("busy"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in_cancel","id":4}));
    assert_eq!(done(&mut s, 4), DONE);
    assert_eq!(done(&mut s, 2), code("cancelled"));
    assert!(gone(&kids), "still runs after Cancel");
    state_when(&mut s, "Codex is signed out again", |m| codex(m, "signed_out"));

    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":5,"ai":"codex"}));
    let kids = pids(&d.dir);
    drop(s);
    assert!(gone(&kids), "still runs without the app");

    let mut s = connect(&d.dir.join("r.sock"));
    // The lost one is over once its check answered. Its answer never reaches the new connection.
    let until = Instant::now() + Duration::from_secs(20);
    while settings_audit(&audit).len() < 3 {
        assert!(Instant::now() < until, "the lost sign-in never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut s, serde_json::json!({"type":"ai_sign_in_cancel","id":6}));
    assert_eq!(done(&mut s, 6), DONE, "also when nothing runs");
    std::fs::write(d.dir.join("finish"), "").unwrap();
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":7,"ai":"codex"}));
    assert_eq!(done(&mut s, 7), DONE);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":8,"on":true}));
    assert!(codex(&next(&mut s, "settings_state", 2000).unwrap(), "ready"));
    let want = [false, false, false, true].map(|ok| ("sign_in".to_string(), ok));
    assert_eq!(settings_audit(&audit), want, "busy, cancelled, lost, signed in");
}

/// A codex that has an account once `~/.codex/auth.json` is there, which works when the file says "new". Its app-server
/// looks in its own CODEX_HOME, so only through Robin's link.
const CODEX_WITH_SERVER: &str = r#"#!/usr/bin/env python3
import json, os, sys
own = os.path.join(os.environ["HOME"], ".codex", "auth.json")
args = " ".join(sys.argv[1:])
if args == "login status":
    print("Logged in using ChatGPT" if os.path.exists(own) else "Not logged in", file=sys.stderr)
elif args == "login":
    os.makedirs(os.path.dirname(own), exist_ok=True)
    with open(own + ".new", "w") as f:
        f.write("new")
    os.replace(own + ".new", own)
elif args == "app-server":
    for line in sys.stdin:
        m = json.loads(line)
        if "id" not in m:
            continue
        link = os.path.join(os.environ["CODEX_HOME"], "auth.json")
        works = os.path.exists(link) and open(link).read() == "new"
        account = {"account": {"type": "chatgpt"} if works else None}
        print(json.dumps({"id": m["id"], "result": account if m["method"] == "account/read" else {}}), flush=True)
"#;

/// Starts robind on that codex, signed out, runs `sign_in` and waits for Codex to be ready without a question asked.
/// `old`: there is an account already, which no longer works.
fn codex_is_ready_after(old: bool, sign_in: impl FnOnce(&mut UnixStream, &Path)) {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    if old {
        std::fs::create_dir(dir.join(".codex")).unwrap();
        std::fs::write(dir.join(".codex/auth.json"), "old").unwrap();
    }
    std::fs::write(dir.join("codex"), CODEX_WITH_SERVER).unwrap();
    std::fs::set_permissions(dir.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = robind(&dir).env("ROBIN_BRAIN", "codex").env_remove("CODEX_HOME").arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let codex = |m: &serde_json::Value, state: &str| m["ai"]["codex"]["state"] == state;
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, "Codex is signed out", |m| codex(m, "signed_out"));
    sign_in(&mut s, &d.dir);
    state_when(&mut s, "Codex is ready", |m| codex(m, "ready"));
}

#[test]
fn after_a_sign_in_codex_answers_at_once() {
    codex_is_ready_after(true, |s, _| {
        send(s, serde_json::json!({"type":"ai_sign_in","id":2,"ai":"codex"}));
        assert_eq!(done(s, 2), DONE);
    });
}

#[test]
fn a_sign_in_in_terminal_counts_once_the_window_asks_again() {
    codex_is_ready_after(false, |s, dir| {
        assert!(Command::new(dir.join("codex")).arg("login").env("HOME", dir).status().unwrap().success());
        // The window uses a check of the last ten seconds.
        std::thread::sleep(Duration::from_millis(10_100));
        send(s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
    });
}

#[test]
fn a_run_without_the_users_stores_says_so() {
    let (_d, mut s, audit) = start();
    send(&mut s, serde_json::json!({"type":"people_list","id":1}));
    assert_eq!(next(&mut s, "people_names", 2000).unwrap(), serde_json::json!({"type":"people_names","id":1,"names":[],"more":0}));
    send(&mut s, serde_json::json!({"type":"people_forget","id":2,"name":"Jonas Berg"}));
    assert_eq!(done(&mut s, 2), code("off"));
    send(&mut s, serde_json::json!({"type":"people_clear","id":3}));
    assert_eq!(done(&mut s, 3), code("off"));
    send(&mut s, serde_json::json!({"type":"activity_erase","id":4}));
    assert_eq!(done(&mut s, 4), code("off"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":5,"ai":"codex"}));
    assert_eq!(done(&mut s, 5), code("not_installed"));
    let want = ["people_forget", "people_clear", "activity_erase", "sign_in"].map(|e| (e.to_string(), false));
    assert_eq!(settings_audit(&audit), want);
}

// robind on its default socket under a made-up home: only there it opens connectors, names and memory. A fake answers
// for the Keychain, which only a debug build takes (`memory::run_security`).
#[cfg(debug_assertions)]
mod home {
    use super::*;

    struct Home {
        d: Daemon,
        s: UnixStream,
        audit: PathBuf,
        out: PathBuf,
        err: PathBuf,
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A new home with `files` in it, and robind on it.
    fn start(files: &[(&str, &str)]) -> Home {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // Under /tmp: a socket path has room for 103 bytes, and the usual temporary folder takes half of them.
        let dir = PathBuf::from(format!("/tmp/rb{}.{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            write(&dir.join(name), text);
        }
        program(&dir.join("security"), &format!("echo {}", "0123456789abcdef".repeat(4)));
        program(&dir.join("codex"), FAKE_CODEX);
        let app = dir.join("Library/Application Support/Robin");
        std::fs::create_dir_all(&app).unwrap();
        let (sock, audit, out, err) = (app.join("s"), dir.join("audit.jsonl"), dir.join("out"), dir.join("err"));
        // Not `robind(&dir)`: its socket argument stands already.
        let child = Command::new(env!("CARGO_BIN_EXE_robind"))
            .arg("--socket").arg(&sock).arg("--audit").arg(&audit)
            .env("HOME", &dir)
            .env_remove("ROBIN_SETTINGS")
            .env("ROBIN_BRAIN", "claude")
            .env("ROBIN_CLAUDE", dir.join("no-claude"))
            .env("ROBIN_CODEX", dir.join("codex"))
            .env("ROBIN_SECURITY", dir.join("security"))
            .env("ROBIN_LOOK_SPARES", "0")
            .stdout(std::fs::File::create(&out).unwrap())
            .stderr(std::fs::File::create(&err).unwrap())
            .spawn()
            .unwrap();
        let d = Daemon { child, dir };
        let s = connect(&sock);
        Home { d, s, audit, out, err }
    }

    fn seen(names: &[&str]) -> String {
        names.iter().enumerate().map(|(i, n)| serde_json::json!({"t": 1000 + i, "name": n, "kind": "person", "app": "Slack"}).to_string() + "\n").collect()
    }

    fn state(s: &mut UnixStream, id: i64) -> serde_json::Value {
        send(s, serde_json::json!({"type":"settings_reload","id":id}));
        let m = next(s, "settings_state", 5000).unwrap();
        if m["reply_to"] == id { m } else { next(s, "settings_state", 5000).unwrap() }
    }

    fn names(s: &mut UnixStream, id: i64) -> (Vec<String>, i64) {
        send(s, serde_json::json!({"type":"people_list","id":id}));
        let m = next(s, "people_names", 5000).unwrap();
        assert_eq!(m["id"], id);
        (m["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().into()).collect(), m["more"].as_i64().unwrap())
    }

    #[test]
    fn people_are_listed_forgotten_and_cleared() {
        // Mira was seen in two apps and is one person.
        let rows = seen(&["Mira Holt", "Jonas Berg", "Ada Quill"]) + &seen(&["Mira Holt"]).replace("Slack", "Messages");
        let mut h = start(&[("Robin/history/interactions.jsonl", &rows)]);
        let (s, history) = (&mut h.s, h.d.dir.join("Robin/history"));
        assert_eq!(state(s, 1)["people"], serde_json::json!({"state": "on", "count": 3}));
        assert_eq!(names(s, 2), (vec!["Ada Quill".into(), "Jonas Berg".into(), "Mira Holt".into()], 0));

        send(s, serde_json::json!({"type":"people_forget","id":3,"name":"Nobody Here"}));
        assert_eq!(done(s, 3), code("not_found"));
        send(s, serde_json::json!({"type":"people_forget","id":4,"name":"Jonas Berg"}));
        assert_eq!(done(s, 4), DONE);
        assert_eq!(names(s, 5).0, ["Ada Quill", "Mira Holt"]);
        let forgotten = std::fs::read_to_string(history.join("forgotten.json")).unwrap();
        assert_eq!(forgotten, "[\"jonas berg\"]");
        assert!(!std::fs::read_to_string(history.join("interactions.jsonl")).unwrap().contains("Jonas"));

        send(s, serde_json::json!({"type":"people_clear","id":6}));
        assert_eq!(done(s, 6), DONE);
        assert_eq!(names(s, 7), (vec![], 0));
        assert_eq!(state(s, 8)["people"]["count"], 0);
        assert_eq!(std::fs::read_to_string(history.join("forgotten.json")).unwrap(), forgotten, "a cleared name can return");

        // Nobody is forgotten while the list of forgotten names cannot be read.
        std::fs::write(history.join("forgotten.json"), "[\"jonas berg\",").unwrap();
        send(s, serde_json::json!({"type":"people_forget","id":9,"name":"Mira Holt"}));
        assert_eq!(done(s, 9), code("io"));
        let got: Vec<_> = settings_audit(&h.audit).into_iter().filter(|(e, _)| e != "reload").collect();
        assert_eq!(got, [("people_forget", false), ("people_forget", true), ("people_clear", true), ("people_forget", false)].map(|(e, ok)| (e.to_string(), ok)));
    }

    #[test]
    fn a_long_list_of_people_says_how_many_it_left_out() {
        let many: Vec<String> = (0..503).map(|i| format!("Person {i:03}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut h = start(&[("Robin/history/interactions.jsonl", &seen(&many))]);
        let (list, more) = names(&mut h.s, 1);
        assert_eq!((list.len(), list.last().map(String::as_str), more), (500, Some("Person 499"), 3));
    }

    #[test]
    fn connectors_show_their_tools_and_activity_can_be_erased() {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp.py");
        let config = serde_json::json!({"mcpServers": {
            "notes": {"command": "/usr/bin/env", "args": ["python3", fake]},
            "broken": {"command": "/no/such/program"},
            "web": {"url": "https://example.com"},
        }});
        let mut h = start(&[("Robin/mcp.json", &config.to_string()), ("Robin/rules.md", "## When\n- when I open Calendar, mute Slack\n")]);
        let s = &mut h.s;
        let first = state(s, 1);
        assert_eq!(first["connectors"]["skipped"], 1);
        assert_eq!(first["connectors"]["servers"], serde_json::json!([
            {"name": "broken", "state": "not_started", "tools": 0}, {"name": "notes", "state": "not_started", "tools": 0}]));
        assert_eq!(first["activity"], serde_json::json!({"state": "on", "app_switches": 0, "facts": 0, "lesson_concepts": 0}));

        send(s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
        // Ambient help asks the connectors for their tools.
        send(s, serde_json::json!({"type":"ambient","on":true}));
        let known = serde_json::json!([{"name": "broken", "state": "failed", "tools": 0}, {"name": "notes", "state": "ok", "tools": 5}]);
        state_when(s, "the connectors were asked", |m| m["connectors"]["servers"] == known);

        send(s, serde_json::json!({"type":"front_app","name":"Notes","bundle_id":"com.example.notes"}));
        send(s, serde_json::json!({"type":"front_app","name":"Calendar","bundle_id":"com.example.calendar"}));
        let card = next(s, "choice_card", 5000).expect("the rule's card")["id"].clone();
        // The timeline has the rule's own row too, which is no switch.
        state_when(s, "two switches are kept", |m| m["activity"]["app_switches"] == 2);
        send(s, serde_json::json!({"type":"activity_erase","id":3}));
        assert_eq!(next(s, "dismiss_choice", 2000).unwrap()["id"], card);
        assert_eq!(done(s, 3), DONE);
        state_when(s, "nothing is kept", |m| m["activity"]["app_switches"] == 0);
        assert_eq!(settings_audit(&h.audit).last(), Some(&("activity_erase".to_string(), true)));
    }

    #[test]
    fn nothing_the_user_wrote_reaches_a_log_or_the_audit_file() {
        const MARK: &str = "zebrafinch";
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp.py");
        let config = serde_json::json!({"mcpServers": {"notes": {"command": "/usr/bin/env", "args": ["python3", fake], "env": {"TOKEN": MARK}}}});
        let name = format!("{MARK} Holt");
        let settings = format!(r#"{{"ambient_help": "{MARK}", "{MARK}": "{MARK}", "speak_answers": false}}"#);
        let mut h = start(&[
            ("Robin/settings.json", &settings),
            ("Robin/rules.md", &format!("## Never\n- send {MARK} in `{MARK}`\n\n## Quiet hours\n- {MARK}\n")),
            ("Robin/me.md", &format!("I am {MARK}.\n")),
            ("Robin/mcp.json", &config.to_string()),
            ("Robin/history/interactions.jsonl", &seen(&[&name, "Mira Holt"])),
        ]);
        program(&h.d.dir.join("codex"), &format!("echo {MARK}; echo {MARK} >&2"));
        let s = &mut h.s;
        send(s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
        let m = state_when(s, "the check answered", |m| m["ai"]["codex"]["state"] == "unknown");
        assert!(m["settings"]["speak_answers"]["value"] == false && m["rules"]["never"].to_string().contains(MARK), "the files are read: {m}");
        send(s, serde_json::json!({"type":"ambient","on":true}));
        state_when(s, "the connector runs", |m| m["connectors"]["servers"][0]["state"] == "ok");
        send(s, serde_json::json!({"type":"rule_check","id":2,"text":format!("send {MARK}")}));
        next(s, "rule_checked", 2000).unwrap();
        assert_eq!(names(s, 3).0.len(), 2);
        send(s, serde_json::json!({"type":"ai_sign_in","id":4,"ai":"codex"}));
        assert_eq!(done(s, 4), code("not_signed_in"));
        send(s, serde_json::json!({"type":"people_forget","id":5,"name":name}));
        assert_eq!(done(s, 5), DONE);
        send(s, serde_json::json!({"type":"people_forget","id":6,"name":MARK}));
        assert_eq!(done(s, 6), code("not_found"));
        // A file that breaks says so in the log.
        for f in ["settings.json", "mcp.json"] {
            std::fs::write(h.d.dir.join("Robin").join(f), format!("{{\"{MARK}\": ")).unwrap();
        }
        state(s, 7);
        send(s, serde_json::json!({"type":"people_clear","id":8}));
        assert_eq!(done(s, 8), DONE);
        // Shut down as launchd does: what is said on the way out counts too.
        // SAFETY: the pid is this test's own child, not yet waited for.
        unsafe { libc::kill(h.d.child.id() as i32, libc::SIGTERM) };
        h.d.child.wait().unwrap();

        let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap()).to_lowercase();
        let (out, err, audit) = (read(&h.out), read(&h.err), read(&h.audit));
        assert!(err.contains("sign-in codex ended") && audit.contains("people_forget"), "both are written: {err}");
        for (file, text) in [("stdout", out), ("stderr", err), ("audit", audit)] {
            assert!(!text.contains(MARK), "{file}: {text}");
        }
    }
}
