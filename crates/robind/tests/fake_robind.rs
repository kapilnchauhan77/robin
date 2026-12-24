//! scripts/fake-robind.py, the stand-in the app is tried against: its task must follow the rules the real one follows.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Seconds between two steps of the task.
const HOLD: f64 = 0.7;

struct Fake {
    child: Child,
    app: UnixStream,
    _dir: tempfile::TempDir,
}
impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Fake {
    /// The fake with a task that the words "make a note" just started.
    fn at_work() -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.sock");
        let mut child = Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/fake-robind.py"))
            .arg("60")
            .env("HOME", dir.path())
            .env("ROBIN_SOCKET", &path)
            .env("FAKE_PLAY", "bar")
            .env("FAKE_HOLD", HOLD.to_string())
            .env_remove("FAKE_CODE")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let t0 = Instant::now();
        let app = loop {
            if let Ok(s) = UnixStream::connect(&path) {
                break s;
            }
            if t0.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                panic!("fake-robind.py did not start");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut f = Fake { child, app, _dir: dir };
        f.send(json!({"type":"typed","id":"t1","text":"make a note","pasted":[],"t":0.0}));
        assert_eq!(f.next(5.0).unwrap()["as"], "task");
        f
    }

    fn send(&mut self, v: Value) {
        let b = v.to_string().into_bytes();
        self.app.write_all(&(b.len() as u32).to_be_bytes()).unwrap();
        self.app.write_all(&b).unwrap();
    }

    fn next(&mut self, secs: f64) -> Option<Value> {
        self.app.set_read_timeout(Some(Duration::from_secs_f64(secs))).unwrap();
        let mut len = [0u8; 4];
        self.app.read_exact(&mut len).ok()?;
        let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
        self.app.read_exact(&mut buf).unwrap();
        Some(serde_json::from_slice(&buf).unwrap())
    }

    /// The phase and the step of the next `task_state`.
    fn task(&mut self) -> (String, i64) {
        let m = self.next(HOLD * 10.0).expect("the task went on");
        assert_eq!(m["type"], "task_state");
        (m["phase"].as_str().unwrap().to_string(), m["step"].as_i64().unwrap())
    }
}

fn is(phase: &str, step: i64) -> (String, i64) {
    (phase.to_string(), step)
}

#[test]
fn a_task_on_its_last_step_waits_for_the_bar_and_ends_after_it_lets_go() {
    let mut f = Fake::at_work();
    for step in 1..=4 {
        assert_eq!(f.task(), is("working", step));
    }
    f.send(json!({"type":"bar","focus":true}));
    assert_eq!(f.task(), is("paused", 4));
    assert_eq!(f.next(HOLD * 3.0), None, "a paused task does nothing by itself");
    f.send(json!({"type":"bar","focus":false}));
    assert_eq!(f.task(), is("working", 4));
    assert_eq!(f.task(), is("done", 4));
}

/// docs/PROTOCOL.md: `task` has `stop`, `go_on` and `again`. An app that sends another word must see nothing happen.
#[test]
fn a_task_button_that_does_not_exist_does_not_pause() {
    let mut f = Fake::at_work();
    assert_eq!(f.task(), is("working", 1));
    f.send(json!({"type":"task","do":"pause"}));
    assert_eq!(f.task(), is("working", 2));
}
