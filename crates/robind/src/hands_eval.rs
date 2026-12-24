//! The P2 exit test (docs/HANDS.md 1.8): the task file, the audit watch and the summary. The `hands-eval` binary
//! runs each task's setup, says the goal to robind through its eval socket, waits for the task's audit record and
//! runs the check command, which decides pass or fail.
use crate::apps::normalize;
use serde::Deserialize;
use serde_json::Value;

/// Pass target: 18 of 20.
pub const TARGET_PASSED: usize = 18;
/// Median time target.
pub const TARGET_MEDIAN_MS: f64 = 15_000.0;
const MAX_TIMEOUT_S: u64 = 300;

fn default_timeout() -> u64 {
    150
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct EvalTask {
    pub id: String,
    pub app: String,
    /// Shell command (`sh -c`) that puts the Mac in the starting state.
    pub setup: String,
    /// What the user says after "Robin, ".
    pub goal: String,
    /// Shell command whose exit status 0 means the task passed.
    pub check: String,
    /// Shell command run after the check (undo what the task changed).
    #[serde(default)]
    pub cleanup: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
}

#[derive(Deserialize)]
struct File {
    tasks: Vec<EvalTask>,
}

/// Parses and checks the task file: unique ids, every command present, and every goal routed to Hands.
pub fn load(json: &str) -> Result<Vec<EvalTask>, String> {
    let f: File = serde_json::from_str(json).map_err(|e| format!("tasks file: {e}"))?;
    if f.tasks.is_empty() {
        return Err("no tasks".into());
    }
    let mut ids = std::collections::HashSet::new();
    for t in &f.tasks {
        if !ids.insert(t.id.as_str()) {
            return Err(format!("{}: duplicate id", t.id));
        }
        if [&t.setup, &t.goal, &t.check, &t.app].iter().any(|s| s.trim().is_empty()) {
            return Err(format!("{}: empty field", t.id));
        }
        if t.timeout_s == 0 || t.timeout_s > MAX_TIMEOUT_S {
            return Err(format!("{}: timeout_s must be 1..={MAX_TIMEOUT_S}", t.id));
        }
        if crate::hands::task_goal(&normalize(&t.goal), true).is_none() {
            return Err(format!("{}: the goal does not start with a task verb, so it would not reach Hands", t.id));
        }
    }
    Ok(f.tasks)
}

/// What the eval says.
pub fn utterance(goal: &str) -> String {
    format!("Robin, {goal}")
}

/// The end of a task, from its audit record.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskEnd {
    pub id: String,
    pub ended: String,
    pub why: String,
    pub steps: u64,
    pub ms_total: Option<f64>,
    /// Times user input paused the task or made its look stale: above 0, someone used the Mac during the run.
    pub pauses: u64,
}

/// A `task` record written at or after `since` (epoch ms) for a task that was not replaced.
pub fn task_end(line: &str, since: f64) -> Option<TaskEnd> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["kind"] != "task" || v["t"].as_f64()? < since || v["why"] == "replaced" {
        return None;
    }
    Some(TaskEnd {
        id: v["id"].as_str()?.to_string(),
        ended: v["ended"].as_str().unwrap_or("").to_string(),
        why: v["why"].as_str().unwrap_or("").to_string(),
        steps: v["steps"].as_u64().unwrap_or(0),
        ms_total: v["ms"]["total"].as_f64(),
        pauses: v["pauses"].as_u64().unwrap_or(0) + v["relooks"].as_u64().unwrap_or(0),
    })
}

/// Runs `cmd` in /bin/sh and returns its exit status. None when it could not run, was killed, or took longer than
/// `limit`: then it is stopped with everything it started, so one stuck command does not hang the run.
pub fn shell(cmd: &str, limit: std::time::Duration) -> Option<i32> {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sh").arg("-c").arg(cmd).process_group(0).spawn().ok()?;
    let t0 = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.code(),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => break,
        }
    }
    // SAFETY: killpg only sends a signal to the group this command created (process_group(0)).
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    let _ = child.wait();
    None
}

/// The check command decides: exit status 0 passes. A check that could not run, or was killed, fails.
pub fn passed(check_status: Option<i32>) -> bool {
    check_status == Some(0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub passed: usize,
    pub total: usize,
    pub median_ms: Option<f64>,
    pub target_met: bool,
}

/// `results`: pass or fail, and the time from speaking to the task's end (None when it never ended: counted as
/// its timeout by the caller, or left out when unknown).
pub fn summarize(results: &[(bool, Option<f64>)]) -> Summary {
    let passed = results.iter().filter(|r| r.0).count();
    let mut ms: Vec<f64> = results.iter().filter_map(|r| r.1).collect();
    ms.sort_by(f64::total_cmp);
    let median_ms = match ms.len() {
        0 => None,
        n if n % 2 == 1 => Some(ms[n / 2]),
        n => Some((ms[n / 2 - 1] + ms[n / 2]) / 2.0),
    };
    let target_met = passed >= TARGET_PASSED.min(results.len()) && median_ms.is_some_and(|m| m < TARGET_MEDIAN_MS);
    Summary { passed, total: results.len(), median_ms, target_met }
}

/// One length-prefixed frame (docs/PROTOCOL.md framing) asking robind to hear `text`.
pub fn inject_frame(text: &str) -> Vec<u8> {
    let body = serde_json::json!({"type": "inject_transcript", "text": text}).to_string().into_bytes();
    let mut f = (body.len() as u32).to_be_bytes().to_vec();
    f.extend(body);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_task_file_is_valid() {
        let tasks = load(include_str!("../../../evals/hands/tasks.json")).unwrap();
        assert_eq!(tasks.len(), 20);
        let apps: std::collections::HashSet<_> = tasks.iter().map(|t| t.app.as_str()).collect();
        for a in ["TextEdit", "Notes", "Calculator", "Finder", "System Settings"] {
            assert!(apps.contains(a), "{a}");
        }
        assert!(apps.contains("Safari") || apps.contains("Reminders"));
        // every goal said to Robin starts a task, not a question or a command
        for t in &tasks {
            let mut e = crate::engine::Engine::new(crate::apps::AppIndex::from_entries(vec![]));
            let o = e.on_injected(0.0, &utterance(&t.goal));
            assert!(o.iter().any(|x| matches!(x, crate::engine::Out::Hands(crate::hands::Hook::Start { .. }))), "{}", t.id);
        }
    }

    #[test]
    fn bad_task_files_are_refused() {
        let one = |extra: &str| format!(r#"{{"tasks":[{{"id":"a","app":"X","setup":"true","goal":"type hi","check":"true"{extra}}}]}}"#);
        assert_eq!(load(&one("")).unwrap()[0].timeout_s, 150);
        assert!(load(&one(r#","timeout_s":0"#)).is_err());
        assert!(load(r#"{"tasks":[]}"#).is_err());
        assert!(load("not json").is_err());
        let q = r#"{"tasks":[{"id":"a","app":"X","setup":"true","goal":"where is the save button","check":"true"}]}"#;
        assert!(load(q).unwrap_err().contains("task verb"));
        let dup = r#"{"tasks":[{"id":"a","app":"X","setup":"true","goal":"type hi","check":"true"},{"id":"a","app":"X","setup":"true","goal":"type hi","check":"true"}]}"#;
        assert!(load(dup).unwrap_err().contains("duplicate"));
        let empty = r#"{"tasks":[{"id":"a","app":"X","setup":" ","goal":"type hi","check":"true"}]}"#;
        assert!(load(empty).is_err());
    }

    #[test]
    fn task_records_and_checks() {
        let rec = r#"{"t":5000.0,"kind":"task","id":"h3","steps":4,"ended":"done","why":"done","tier_max":"fast","approvals":0,"pauses":2,"relooks":1,"ms":{"total":8200.0,"first_action":900.0}}"#;
        assert_eq!(task_end(rec, 4000.0), Some(TaskEnd { id: "h3".into(), ended: "done".into(), why: "done".into(), steps: 4, ms_total: Some(8200.0), pauses: 3 }));
        assert_eq!(task_end(rec, 6000.0), None, "older than the injection");
        assert_eq!(task_end(r#"{"t":5000.0,"kind":"act","task":"h3"}"#, 0.0), None);
        assert_eq!(task_end(r#"{"t":5000.0,"kind":"task","id":"h2","why":"replaced"}"#, 0.0), None);
        assert_eq!(task_end("garbage", 0.0), None);
        assert!(passed(Some(0)));
        assert!(!passed(Some(1)) && !passed(None));
    }

    #[test]
    fn summary() {
        let mut r = vec![(true, Some(10_000.0)); 18];
        r.extend([(false, Some(150_000.0)), (false, None)]);
        let s = summarize(&r);
        assert_eq!((s.passed, s.total, s.median_ms), (18, 20, Some(10_000.0)));
        assert!(s.target_met);
        let s = summarize(&[(true, Some(10_000.0)), (true, Some(30_000.0))]);
        assert_eq!(s.median_ms, Some(20_000.0));
        assert!(!s.target_met, "median too slow");
        assert!(!summarize(&[(false, Some(1.0)), (true, Some(1.0))]).target_met);
        assert_eq!(summarize(&[]).median_ms, None);
    }

    #[test]
    fn inject_frame_is_length_prefixed() {
        let f = inject_frame("Robin, type hi");
        let n = u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize;
        let v: Value = serde_json::from_slice(&f[4..]).unwrap();
        assert_eq!((n, v["type"].as_str(), v["text"].as_str()), (f.len() - 4, Some("inject_transcript"), Some("Robin, type hi")));
        let m: crate::ipc::Incoming = serde_json::from_slice(&f[4..]).unwrap();
        assert_eq!(m, crate::ipc::Incoming::InjectTranscript { text: "Robin, type hi".into() });
    }

    #[test]
    fn a_stuck_command_is_stopped() {
        let limit = std::time::Duration::from_millis(300);
        assert_eq!(shell("exit 3", limit * 20), Some(3));
        let t0 = std::time::Instant::now();
        assert_eq!(shell("sleep 20; true", limit), None);
        assert!(t0.elapsed().as_secs() < 5);
    }
}
