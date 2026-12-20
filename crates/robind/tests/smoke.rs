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

fn start() -> (Daemon, UnixStream, PathBuf) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("robind-smoke-{}-{}-{n}", std::process::id(), now_ms() as u64));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("r.sock");
    let audit = dir.join("audit.jsonl");
    let child = Command::new(env!("CARGO_BIN_EXE_robind"))
        .arg("--socket").arg(&sock).arg("--audit").arg(&audit)
        // No Codex app-server in tests.
        .env("ROBIN_BRAIN", "claude")
        .stderr(std::process::Stdio::null())
        .spawn().unwrap();
    let d = Daemon { child, dir };
    let t0 = Instant::now();
    let stream = loop {
        if let Ok(s) = UnixStream::connect(&sock) { break s; }
        assert!(t0.elapsed() < Duration::from_secs(5), "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    (d, stream, audit)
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
    let sock = d.dir.join("r.sock");
    let out = Command::new(env!("CARGO_BIN_EXE_robind"))
        .arg("--socket").arg(&sock).arg("--audit").arg(d.dir.join("audit2.jsonl"))
        .output().unwrap();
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
