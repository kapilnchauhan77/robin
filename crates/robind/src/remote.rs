//! P6 Reach on the Mac: a task sent from the paired phone becomes a Hands task, and its progress goes back.
//!
//! Pairing state is `~/Robin/reach.json`: `{"relay": "tls://host:port#sha256=<hex>", "peer": {"role": "mac", "room": hex, "root": hex}}`
//! (relay address forms: `reach::transport`; plain `tcp://` only to loopback)
//! (mode 0600, written by whatever paired the phone). Without that file nothing runs. The connection itself is
//! `reach::endpoint::run_forever`, which only dials out to the relay.
//!
//! Progress comes from the Hands audit records of the bound task (`act` per step, `task` at the end), so the phone
//! gets the same facts the audit has: step kinds and the outcome code. Nothing here logs.
use crate::hands::Mode;
use crate::reach::transport::RelayAddr;
use crate::reach::{MacTasks, Msg, Peer, ReachError, Role};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub fn default_pairing_path() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Robin").join("reach.json")
}

/// `Ok(None)` when there is no pairing file. `Err(code)` when it exists but cannot be used.
pub fn load_pairing(path: &Path) -> Result<Option<(String, Peer)>, &'static str> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("read"),
    };
    let v: Value = serde_json::from_str(&text).map_err(|_| "json")?;
    let relay = v["relay"].as_str().filter(|r| !r.is_empty()).ok_or("relay")?.to_string();
    match RelayAddr::parse(&relay) {
        Err(ReachError::Plain) => return Err("plain_relay"),
        Err(_) => return Err("relay"),
        Ok(_) => {}
    }
    let peer = match &v["peer"] {
        Value::String(s) => Peer::from_json(s),
        p @ Value::Object(_) => Peer::from_json(&p.to_string()),
        _ => return Err("peer"),
    }
    .map_err(|_| "peer")?;
    if peer.role != Role::Mac {
        return Err("role");
    }
    Ok(Some((relay, peer)))
}

/// What to do about a `load_pairing` code, printed once next to it.
pub fn pairing_hint(code: &str) -> Option<&'static str> {
    (code == "plain_relay").then_some("plain TCP is for loopback only; run robin-relay with --tls-cert/--tls-key and use tls://host:port#sha256=<hex>")
}

/// Why a phone task that was running when robind stopped ended.
pub const INTERRUPTED: &str = "interrupted";
/// Why a phone task ended when a newer phone task took its place.
pub const REPLACED: &str = "replaced";
/// Why a phone task was not started: the Mac could not record it.
pub const NOT_SAVED: &str = "not_saved";

/// Phone tasks and the Hands task each one runs as.
#[derive(Default)]
pub struct Remote {
    tasks: MacTasks,
    /// (phone task id, Hands task id)
    bound: Option<(String, String)>,
    /// What the bound task waits for at the Mac, as last sent to the phone.
    waiting: Option<&'static str>,
    /// The state file (task ids, a hash of each goal, the state and the steps sent; mode 0600). None: not kept.
    path: Option<PathBuf>,
}

impl Remote {
    /// Loads the saved phone tasks from `path` (a missing file is empty, an unreadable one is moved aside to
    /// `.json.bad`) and keeps them there from now on.
    /// A task that was still running when robind stopped is failed: it is never run again.
    pub fn open(path: PathBuf) -> Remote {
        let loaded = match std::fs::read_to_string(&path) {
            Ok(t) => MacTasks::from_json(&t).ok(),
            Err(e) => (e.kind() == std::io::ErrorKind::NotFound).then(MacTasks::default),
        };
        let mut tasks = loaded.unwrap_or_else(|| {
            // Kept, not overwritten: it is the record of what already ran.
            let _ = std::fs::rename(&path, path.with_extension("json.bad"));
            eprintln!("robind: phone tasks file unreadable, moved aside");
            MacTasks::default()
        });
        tasks.interrupt_running(INTERRUPTED);
        let r = Remote { tasks, path: Some(path), ..Remote::default() };
        r.save();
        r
    }

    /// Write, sync and rename, mode 0600 from the start. False when the state did not reach the disk.
    fn save(&self) -> bool {
        let Some(p) = &self.path else { return true };
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = p.with_extension("json.tmp");
        let res = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(self.tasks.to_json().as_bytes()).and_then(|_| f.sync_all()))
            .and_then(|_| std::fs::rename(&tmp, p));
        if res.is_err() {
            eprintln!("robind: phone tasks not saved");
        }
        res.is_ok()
    }

    /// A message from the phone. Gives a goal to start (the caller binds it with [`Remote::bind`] before starting it)
    /// and replies to send.
    pub fn on_msg(&mut self, m: &Msg) -> (Option<(String, String)>, Vec<Msg>) {
        match m {
            Msg::Start { task, goal } => match self.tasks.start(task, goal) {
                Ok(true) if self.save() => (Some((task.clone(), goal.clone())), vec![]),
                // A task that cannot be recorded could run again after a restart, so it does not run at all.
                Ok(true) => (None, self.tasks.fail(task, NOT_SAVED).into_iter().collect()),
                // Already known with the same goal: never run twice, send what the phone missed.
                Ok(false) => (None, self.replay(task, 0)),
                // Same id, different goal: refuse. Nothing runs and nothing is replayed.
                Err(_) => (None, vec![Msg::Failed { task: task.clone(), steps: 0, reason: "task id already used for a different goal".into() }]),
            },
            Msg::Resume { task, last_step } => (None, self.replay(task, *last_step)),
            _ => (None, vec![]),
        }
    }

    /// What the phone missed, and that the task still waits at the Mac if it does.
    fn replay(&self, task: &str, last_seen: u32) -> Vec<Msg> {
        let mut out = self.tasks.on_resume(task, last_seen);
        if let (Some(why), Some((phone, _))) = (self.waiting, &self.bound) {
            if phone == task {
                out.push(Msg::Waiting { task: phone.clone(), why: why.into() });
            }
        }
        out
    }

    /// The Hands mode after the latest events: tells the phone once that its task now needs someone at the Mac.
    /// Only a code goes out, never the question or the action, and the answer stays on the Mac.
    pub fn on_mode(&mut self, mode: Mode) -> Option<Msg> {
        let why = match mode {
            Mode::Waiting => Some("approval"),
            Mode::Asking => Some("question"),
            Mode::Paused => Some("paused"),
            Mode::Idle | Mode::Running => None,
        };
        let why = why.filter(|_| self.bound.is_some());
        if why == self.waiting {
            return None;
        }
        self.waiting = why;
        Some(Msg::Waiting { task: self.bound.as_ref()?.0.clone(), why: why?.into() })
    }

    /// The phone task `task` runs as the Hands task `hands_id`. A phone task still bound is replaced: it fails to the
    /// phone at once (`replaced`), since the records of its Hands task no longer reach it. Returns what to send.
    pub fn bind(&mut self, task: &str, hands_id: &str) -> Vec<Msg> {
        let old = self.bound.replace((task.to_string(), hands_id.to_string()));
        self.waiting = None;
        let out: Vec<Msg> = match old {
            Some((phone, _)) if phone != task => self.tasks.fail(&phone, REPLACED).into_iter().collect(),
            _ => vec![],
        };
        if !out.is_empty() {
            self.save();
        }
        out
    }

    /// A phone task that may not run now (a lesson owns the screen): it fails to the phone at once with `why`. A task
    /// still bound is left alone.
    pub fn refuse(&mut self, task: &str, why: &str) -> Vec<Msg> {
        let out: Vec<Msg> = self.tasks.fail(task, why).into_iter().collect();
        self.save();
        out
    }

    /// An audit record went out: steps and the end of the bound task go to the phone.
    pub fn on_audit(&mut self, v: &Value) -> Vec<Msg> {
        let Some((phone, hands)) = self.bound.clone() else { return vec![] };
        match v["kind"].as_str() {
            Some("act") if v["task"].as_str() == Some(hands.as_str()) => {
                let ok = if v["ok"].as_bool() == Some(true) {
                    ""
                } else if v["cancelled"].as_bool() == Some(true) {
                    " (cancelled)"
                } else if v["unknown"].as_bool() == Some(true) {
                    " (unknown)"
                } else {
                    " (failed)"
                };
                let say = format!("{}{ok}", v["action"].as_str().unwrap_or("step"));
                let m: Vec<Msg> = self.tasks.step_done(&phone, &say).into_iter().collect();
                self.save();
                m
            }
            Some("task") if v["id"].as_str() == Some(hands.as_str()) => {
                self.bound = None;
                self.waiting = None;
                let m = if v["ended"].as_str() == Some("done") {
                    self.tasks.finish(&phone)
                } else {
                    self.tasks.fail(&phone, v["why"].as_str().unwrap_or("failed"))
                };
                self.save();
                m.into_iter().collect()
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start(r: &mut Remote, task: &str) -> Option<String> {
        let (g, replies) = r.on_msg(&Msg::Start { task: task.into(), goal: "make a note".into() });
        assert!(replies.is_empty());
        g.map(|(_, goal)| goal)
    }

    #[test]
    fn a_phone_task_runs_once_and_reports_steps_and_the_end() {
        let mut r = Remote::default();
        assert_eq!(start(&mut r, "t1").as_deref(), Some("make a note"));
        assert!(r.bind("t1", "h3").is_empty());
        // another task's records are not the phone's
        assert!(r.on_audit(&json!({"kind": "act", "task": "h2", "step": 1, "action": "press", "ok": true})).is_empty());
        assert_eq!(r.on_audit(&json!({"kind": "act", "task": "h3", "step": 1, "action": "open_app", "ok": true})), vec![Msg::Step { task: "t1".into(), step: 1, say: "open_app".into() }]);
        assert_eq!(r.on_audit(&json!({"kind": "act", "task": "h3", "step": 2, "action": "type", "ok": false})), vec![Msg::Step { task: "t1".into(), step: 2, say: "type (failed)".into() }]);
        assert_eq!(r.on_audit(&json!({"kind": "task", "id": "h3", "ended": "done", "why": "done"})), vec![Msg::Done { task: "t1".into(), steps: 2 }]);
        assert!(r.on_audit(&json!({"kind": "act", "task": "h3", "step": 3, "action": "press", "ok": true})).is_empty(), "unbound after the end");
        // the phone asks again (it lost the link): the Mac does not run it twice and resends what it missed
        let (g, replies) = r.on_msg(&Msg::Start { task: "t1".into(), goal: "make a note".into() });
        assert!(g.is_none());
        assert_eq!(replies.len(), 3);
        // the same id with another goal is refused, not replayed
        let (g, replies) = r.on_msg(&Msg::Start { task: "t1".into(), goal: "delete everything".into() });
        assert!(g.is_none());
        assert_eq!(replies, vec![Msg::Failed { task: "t1".into(), steps: 0, reason: "task id already used for a different goal".into() }]);
        assert_eq!(r.on_msg(&Msg::Resume { task: "t1".into(), last_step: 2 }).1, vec![Msg::Done { task: "t1".into(), steps: 2 }]);
        // a stopped or failed task reports its code
        start(&mut r, "t2");
        assert!(r.bind("t2", "h4").is_empty());
        assert_eq!(r.on_audit(&json!({"kind": "task", "id": "h4", "ended": "stopped", "why": "denied"})), vec![Msg::Failed { task: "t2".into(), steps: 0, reason: "denied".into() }]);
    }

    #[test]
    fn a_phone_task_refused_during_a_lesson_fails_at_once_and_leaves_the_bound_one() {
        let mut r = Remote::default();
        start(&mut r, "t1");
        assert!(r.bind("t1", "h1").is_empty());
        start(&mut r, "t2");
        assert_eq!(r.refuse("t2", "lesson_running"), vec![Msg::Failed { task: "t2".into(), steps: 0, reason: "lesson_running".into() }]);
        // the bound task still reports its end
        assert_eq!(r.on_audit(&json!({"kind": "task", "id": "h1", "ended": "done", "why": "done"})), vec![Msg::Done { task: "t1".into(), steps: 0 }]);
    }

    #[test]
    fn a_second_phone_task_fails_the_first_instead_of_leaving_it_running() {
        let mut r = Remote::default();
        start(&mut r, "t1");
        assert!(r.bind("t1", "h1").is_empty());
        start(&mut r, "t2");
        assert_eq!(r.bind("t2", "h2"), vec![Msg::Failed { task: "t1".into(), steps: 0, reason: REPLACED.into() }]);
        // Hands then reports h1 as replaced: that record is no longer the phone's
        assert!(r.on_audit(&json!({"kind": "task", "id": "h1", "ended": "stopped", "why": "replaced"})).is_empty());
        assert_eq!(r.on_msg(&Msg::Resume { task: "t1".into(), last_step: 0 }).1, vec![Msg::Failed { task: "t1".into(), steps: 0, reason: REPLACED.into() }]);
        // binding the same task again replaces nothing
        assert!(r.bind("t2", "h2").is_empty());
    }

    #[test]
    fn phone_tasks_survive_a_restart_and_are_never_run_twice() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("reach-tasks.json");
        let goal = "email the quarterly numbers to Dana";
        let mut r = Remote::open(p.clone());
        let (g, _) = r.on_msg(&Msg::Start { task: "t1".into(), goal: goal.into() });
        assert!(g.is_some());
        r.bind("t1", "h1");
        r.on_audit(&json!({"kind": "act", "task": "h1", "step": 1, "action": "open_app", "ok": true}));
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        let saved = std::fs::read_to_string(&p).unwrap();
        assert!(!saved.contains("Dana") && !saved.contains("quarterly"), "never the goal text: {saved}");
        // robind restarts while t1 runs: the same Start is answered from the saved state, never run again
        let mut r = Remote::open(p.clone());
        let (g, replies) = r.on_msg(&Msg::Start { task: "t1".into(), goal: goal.into() });
        assert!(g.is_none(), "a known task id never runs again");
        assert_eq!(replies, vec![
            Msg::Step { task: "t1".into(), step: 1, say: "open_app".into() },
            Msg::Failed { task: "t1".into(), steps: 1, reason: INTERRUPTED.into() },
        ]);
        // a finished task stays finished across restarts
        let (g, _) = r.on_msg(&Msg::Start { task: "t2".into(), goal: "make a note".into() });
        assert!(g.is_some());
        r.bind("t2", "h2");
        r.on_audit(&json!({"kind": "task", "id": "h2", "ended": "done", "why": "done"}));
        let mut r = Remote::open(p);
        let (g, replies) = r.on_msg(&Msg::Start { task: "t2".into(), goal: "make a note".into() });
        assert!(g.is_none());
        assert_eq!(replies, vec![Msg::Done { task: "t2".into(), steps: 0 }]);
    }

    #[test]
    fn a_task_that_cannot_be_recorded_does_not_run_and_a_broken_file_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("reach-tasks.json");
        std::fs::write(&p, "not json").unwrap();
        let mut r = Remote::open(p.clone());
        assert_eq!(std::fs::read_to_string(p.with_extension("json.bad")).unwrap(), "not json");
        // the disk refuses the write: a folder sits where the temporary file goes
        std::fs::create_dir(p.with_extension("json.tmp")).unwrap();
        let start = Msg::Start { task: "t1".into(), goal: "make a note".into() };
        let failed = vec![Msg::Failed { task: "t1".into(), steps: 0, reason: NOT_SAVED.into() }];
        assert_eq!(r.on_msg(&start), (None, failed.clone()));
        assert_eq!(r.on_msg(&start), (None, failed), "a resend is answered, not run");
    }

    #[test]
    fn the_phone_is_told_once_that_its_task_waits_at_the_mac() {
        let mut r = Remote::default();
        assert_eq!(r.on_mode(Mode::Waiting), None, "no phone task");
        start(&mut r, "t1");
        r.bind("t1", "h1");
        assert_eq!(r.on_mode(Mode::Running), None);
        let waiting = |why: &str| Msg::Waiting { task: "t1".into(), why: why.into() };
        assert_eq!(r.on_mode(Mode::Waiting), Some(waiting("approval")));
        assert_eq!(r.on_mode(Mode::Waiting), None, "said once");
        // the link drops and comes back: it is said again, after the replay
        assert_eq!(r.on_msg(&Msg::Resume { task: "t1".into(), last_step: 0 }).1, vec![waiting("approval")]);
        assert_eq!(r.on_mode(Mode::Running), None);
        assert_eq!(r.on_mode(Mode::Asking), Some(waiting("question")));
        assert_eq!(r.on_mode(Mode::Paused), Some(waiting("paused")));
        r.on_audit(&json!({"kind": "task", "id": "h1", "ended": "stopped", "why": "paused_too_long"}));
        assert_eq!(r.on_mode(Mode::Waiting), None, "the task is over");
        assert_eq!(r.on_msg(&Msg::Resume { task: "t1".into(), last_step: 0 }).1.len(), 1, "only the outcome");
    }

    #[test]
    fn a_pairing_file_never_names_a_plain_relay_beyond_this_machine() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("reach.json");
        let peer = json!({"role": "mac", "room": "00".repeat(16), "root": "11".repeat(32)});
        let write = |relay: &str| std::fs::write(&p, json!({"relay": relay, "peer": peer}).to_string()).unwrap();
        write("relay.example.com:7878");
        assert_eq!(load_pairing(&p), Err("plain_relay"));
        write("tcp://203.0.113.7:7878");
        assert_eq!(load_pairing(&p), Err("plain_relay"));
        assert!(pairing_hint("plain_relay").is_some_and(|h| h.contains("tls://")));
        assert_eq!(pairing_hint("json"), None);
        write("tls://203.0.113.7:7878#sha256=abc");
        assert_eq!(load_pairing(&p), Err("relay"));
        let pinned = format!("tls://203.0.113.7:7878#sha256={}", "ab".repeat(32));
        write(&pinned);
        assert_eq!(load_pairing(&p).unwrap().unwrap().0, pinned);
    }

    #[test]
    fn pairing_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("reach.json");
        assert_eq!(load_pairing(&p), Ok(None));
        let room = "00".repeat(16);
        let root = "11".repeat(32);
        std::fs::write(&p, json!({"relay": "127.0.0.1:7000", "peer": {"role": "mac", "room": room, "root": root}}).to_string()).unwrap();
        let (relay, peer) = load_pairing(&p).unwrap().unwrap();
        assert_eq!((relay.as_str(), peer.role), ("127.0.0.1:7000", Role::Mac));
        std::fs::write(&p, json!({"relay": "127.0.0.1:7000", "peer": {"role": "phone", "room": room, "root": root}}).to_string()).unwrap();
        assert_eq!(load_pairing(&p), Err("role"));
        std::fs::write(&p, "{").unwrap();
        assert_eq!(load_pairing(&p), Err("json"));
    }
}
