//! The P2 exit test: 20 scripted desktop tasks against the real app (docs/HANDS.md 1.8).
//!
//! `hands-eval --tasks evals/hands/tasks.json` checks the task file and lists the tasks. Nothing runs.
//! `hands-eval --tasks evals/hands/tasks.json --run [--only ID] [--socket PATH] [--audit PATH]` runs them. It drives
//! the real desktop (it opens apps, types, and changes settings for the length of a task), so robind must have been
//! started with `ROBIN_EVAL=1` by a Robin.app that is connected, and nobody should use the Mac meanwhile.
//!
//! For each task: run `setup`, say "Robin, <goal>" through robind's eval socket (`<socket>.eval`), wait for the
//! task's audit record, run `check` (exit 0 passes), then `cleanup`. Prints one JSON line per task and a summary
//! with the pass rate and the median time.
use robind::eprintln;
use robind::hands_eval::{self, EvalTask};
use serde_json::json;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

fn sh(cmd: &str) -> Option<i32> {
    Command::new("/bin/sh").arg("-c").arg(cmd).status().ok().and_then(|s| s.code())
}

/// Reads audit lines appended after `offset` until a task record at or after `since` shows up.
fn wait_task_end(audit: &PathBuf, mut offset: u64, since: f64, timeout: Duration) -> Option<hands_eval::TaskEnd> {
    let t0 = Instant::now();
    let mut pending = String::new();
    while t0.elapsed() < timeout {
        if let Ok(mut f) = std::fs::File::open(audit) {
            if f.seek(SeekFrom::Start(offset)).is_ok() {
                let mut buf = String::new();
                if let Ok(n) = f.read_to_string(&mut buf) {
                    offset += n as u64;
                    pending.push_str(&buf);
                }
            }
        }
        while let Some(i) = pending.find('\n') {
            let line: String = pending.drain(..=i).collect();
            if let Some(e) = hands_eval::task_end(line.trim(), since) {
                return Some(e);
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}

fn run_one(t: &EvalTask, eval_sock: &PathBuf, audit: &PathBuf) -> (bool, Option<f64>, serde_json::Value) {
    let setup = sh(&t.setup);
    std::thread::sleep(Duration::from_millis(1500));
    let offset = std::fs::metadata(audit).map(|m| m.len()).unwrap_or(0);
    let since = now_ms();
    let t0 = Instant::now();
    let sent = UnixStream::connect(eval_sock).and_then(|mut s| s.write_all(&hands_eval::inject_frame(&hands_eval::utterance(&t.goal))));
    let end = match &sent {
        Ok(()) => wait_task_end(audit, offset, since, Duration::from_secs(t.timeout_s)),
        Err(_) => None,
    };
    let ms = end.as_ref().map(|_| t0.elapsed().as_secs_f64() * 1000.0).or(Some(t.timeout_s as f64 * 1000.0));
    std::thread::sleep(Duration::from_millis(500));
    let status = sh(&t.check);
    let ok = hands_eval::passed(status);
    if let Some(c) = &t.cleanup {
        sh(c);
    }
    let line = json!({
        "id": t.id, "app": t.app, "pass": ok, "setup_status": setup, "check_status": status,
        "sent": sent.is_ok(), "ended": end.as_ref().map(|e| e.ended.clone()), "why": end.as_ref().map(|e| e.why.clone()),
        "steps": end.as_ref().map(|e| e.steps), "pauses": end.as_ref().map(|e| e.pauses), "ms": ms.map(f64::round),
    });
    (ok, ms, line)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let dir = home.join("Library/Application Support/Robin");
    let socket = get("--socket").map(PathBuf::from).unwrap_or_else(|| dir.join("robind.sock"));
    let audit = get("--audit").map(PathBuf::from).unwrap_or_else(|| dir.join("audit.jsonl"));
    let path = get("--tasks").unwrap_or_else(|| "evals/hands/tasks.json".into());
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut tasks = hands_eval::load(&text).unwrap_or_else(|e| {
        eprintln!("hands-eval: {e}");
        std::process::exit(2)
    });
    if let Some(only) = get("--only") {
        tasks.retain(|t| t.id == only);
    }
    if !has("--run") {
        for t in &tasks {
            println!("{}", json!({"id": t.id, "app": t.app, "say": hands_eval::utterance(&t.goal)}));
        }
        eprintln!("hands-eval: {} task(s) valid. Add --run to run them on this Mac's desktop.", tasks.len());
        return;
    }
    let mut eval_sock = socket.into_os_string();
    eval_sock.push(".eval");
    let eval_sock = PathBuf::from(eval_sock);
    if UnixStream::connect(&eval_sock).is_err() {
        eprintln!("hands-eval: no eval socket at {} (start Robin with ROBIN_EVAL=1)", eval_sock.display());
        std::process::exit(2);
    }
    let mut results = vec![];
    for t in &tasks {
        let (ok, ms, line) = run_one(t, &eval_sock, &audit);
        println!("{line}");
        let _ = std::io::stdout().lock().flush();
        results.push((ok, ms));
    }
    let s = hands_eval::summarize(&results);
    println!(
        "{}",
        json!({"passed": s.passed, "total": s.total, "median_ms": s.median_ms.map(f64::round), "target_met": s.target_met,
               "target": format!("{} of 20, median under {} s", hands_eval::TARGET_PASSED, hands_eval::TARGET_MEDIAN_MS / 1000.0)})
    );
}
