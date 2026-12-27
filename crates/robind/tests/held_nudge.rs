use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

fn send(stream: &mut UnixStream, frame: Value) {
    let bytes = serde_json::to_vec(&frame).unwrap();
    stream.write_all(&(bytes.len() as u32).to_be_bytes()).unwrap();
    stream.write_all(&bytes).unwrap();
}

fn receive_until(stream: &mut UnixStream, mut done: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "expected daemon frame");
        stream.set_read_timeout(Some(left)).unwrap();
        let mut length = [0; 4];
        stream.read_exact(&mut length).expect("expected daemon frame");
        let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
        stream.read_exact(&mut bytes).unwrap();
        let frame: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!matches!(frame["type"].as_str(), Some("action" | "act" | "choice_card")));
        if done(&frame) {
            return frame;
        }
    }
}

fn held_stop(stream: &mut UnixStream, utterance: u32, end: f64) {
    send(stream, json!({"type":"held_transcript", "utterance":utterance, "text":"stop", "final":true,
        "t_speech_end":end, "t_heard":now_ms()}));
}

#[test]
fn held_stop_survives_a_nudge_before_the_first_action() {
    for (format, take_over, nudge, interrupt) in [
        ("json", "wait", "pointer", "click"),
        ("json", "wait", "scroll", "click"),
        ("lines", "off", "pointer", "esc"),
    ] {
        let home = tempfile::Builder::new().prefix("hn").tempdir().unwrap();
        let dir = home.path();
        let socket = dir.join("r.sock");
        let settings = dir.join("settings.json");
        std::fs::write(&settings, json!({"take_over":take_over}).to_string()).unwrap();
        let _daemon = Daemon(Command::new(env!("CARGO_BIN_EXE_robind"))
            .args(["--socket", socket.to_str().unwrap(), "--audit", dir.join("audit").to_str().unwrap()])
            .env_clear()
            .env("HOME", dir)
            .env("CFFIXED_USER_HOME", dir)
            .env("ROBIN_SETTINGS", settings)
            .env("ROBIN_EVAL", "1")
            .env("ROBIN_HANDS_FORMAT", format)
            .env("ROBIN_CLAUDE", dir.join("no-claude"))
            .env("ROBIN_CODEX", dir.join("no-codex"))
            .env("ROBIN_SECURITY", dir.join("no-provider-store"))
            .env("ROBIN_LOOK_SPARES", "0")
            .stderr(Stdio::null())
            .spawn().unwrap());
        let started = Instant::now();
        let mut stream = loop {
            if let Ok(stream) = UnixStream::connect(&socket) {
                break stream;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "daemon did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        send(&mut stream, json!({"type":"hello", "version":"test"}));

        // The synthetic app leaves the first look pending, so no model or real screen is consulted.
        let start_task = |stream: &mut UnixStream, id: &str, previous_task: Option<&str>| {
            send(stream, json!({"type":"typed", "id":id, "text":"press the Bold button", "pasted":[], "t":now_ms()}));
            // The first capture is <task>.c1 in both formats. Default JSON omits `task`.
            let mut captures = HashSet::new();
            let mut working = HashSet::new();
            let mut task = None;
            receive_until(stream, |frame| {
                let Some(id) = frame["id"].as_str() else { return false };
                match frame["type"].as_str() {
                    Some("capture_screen") => {
                        let Some(id) = id.strip_suffix(".c1") else { return false };
                        captures.insert(id.to_owned());
                        task = working.get(id).cloned();
                    }
                    Some("task_state") if Some(id) != previous_task => {
                        if frame["phase"] == "working" && frame["end"].is_null() {
                            working.insert(id.to_owned());
                            task = captures.contains(id).then(|| id.to_owned());
                        } else {
                            working.remove(id);
                        }
                    }
                    _ => {}
                }
                task.is_some()
            });
            task.expect("expected a working task with its first capture request")
        };
        let check_stop = |stream: &mut UnixStream, task: &str| {
            send(stream, json!({"type":"rule_check", "id":77, "text":""}));
            let frame = receive_until(stream, |frame| {
                frame["type"] == "rule_checked" || frame["type"] == "task_state" && frame["id"] == task && frame["end"].is_string()
            });
            assert_eq!(frame["phase"], "stopped", "held stop was lost after {nudge}");
            assert_eq!(frame["end"], "user");
            assert_eq!(frame["actions"], 0);
            receive_until(stream, |frame| frame["type"] == "rule_checked");
        };

        let task = start_task(&mut stream, "t1", None);
        let end = now_ms();
        send(&mut stream, json!({"type":"user_input", "kind":nudge}));
        held_stop(&mut stream, 1, end);
        check_stop(&mut stream, &task);

        let task = start_task(&mut stream, "t2", Some(&task));
        let end = now_ms();
        send(&mut stream, json!({"type":"user_input", "kind":interrupt}));
        held_stop(&mut stream, 2, end);
        send(&mut stream, json!({"type":"rule_check", "id":78, "text":""}));
        let mut paused = false;
        receive_until(&mut stream, |frame| {
            if frame["type"] == "task_state" && frame["id"] == task {
                assert!(frame["end"].is_null(), "held stop from before {interrupt} ended the task");
                paused |= frame["phase"] == "paused";
            }
            frame["type"] == "rule_checked"
        });
        if interrupt == "click" {
            assert!(paused, "the click should pause the task");
        }
        // A new held stop still works, even if the task was paused by the interrupt.
        held_stop(&mut stream, 3, now_ms());
        check_stop(&mut stream, &task);
    }
}
