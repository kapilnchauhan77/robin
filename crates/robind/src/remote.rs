//! P6 Reach on the Mac: a task sent from the paired phone becomes a Hands task, and its progress goes back.
//!
//! Pairing state is `~/Robin/reach.json`: `{"relay": "host:port", "peer": {"role": "mac", "room": hex, "root": hex}}`
//! (mode 0600, written by whatever paired the phone). Without that file nothing runs. The connection itself is
//! `reach::endpoint::run_forever`, which only dials out to the relay.
//!
//! Progress comes from the Hands audit records of the bound task (`act` per step, `task` at the end), so the phone
//! gets the same facts the audit has: step kinds and the outcome code. Nothing here logs.
use crate::reach::{MacTasks, Msg, Peer, Role};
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

/// Phone tasks and the Hands task each one runs as.
#[derive(Default)]
pub struct Remote {
    tasks: MacTasks,
    /// (phone task id, Hands task id)
    bound: Option<(String, String)>,
}

impl Remote {
    /// A message from the phone. Gives a goal to start (the caller binds it with [`Remote::bind`] before starting it)
    /// and replies to send.
    pub fn on_msg(&mut self, m: &Msg) -> (Option<(String, String)>, Vec<Msg>) {
        match m {
            Msg::Start { task, goal } => match self.tasks.start(task, goal) {
                Ok(true) => (Some((task.clone(), goal.clone())), vec![]),
                // Already known with the same goal: never run twice, send what the phone missed.
                Ok(false) => (None, self.tasks.on_resume(task, 0)),
                // Same id, different goal: refuse. Nothing runs and nothing is replayed.
                Err(_) => (None, vec![Msg::Failed { task: task.clone(), steps: 0, reason: "task id already used for a different goal".into() }]),
            },
            Msg::Resume { task, last_step } => (None, self.tasks.on_resume(task, *last_step)),
            _ => (None, vec![]),
        }
    }

    /// The phone task `task` runs as the Hands task `hands_id`. A task still bound is replaced, and Hands reports it
    /// as stopped.
    pub fn bind(&mut self, task: &str, hands_id: &str) {
        self.bound = Some((task.to_string(), hands_id.to_string()));
    }

    /// An audit record went out: steps and the end of the bound task go to the phone.
    pub fn on_audit(&mut self, v: &Value) -> Vec<Msg> {
        let Some((phone, hands)) = self.bound.clone() else { return vec![] };
        match v["kind"].as_str() {
            Some("act") if v["task"].as_str() == Some(hands.as_str()) => {
                let ok = if v["ok"].as_bool() == Some(true) { "" } else { " (failed)" };
                let say = format!("{}{ok}", v["action"].as_str().unwrap_or("step"));
                self.tasks.step_done(&phone, &say).into_iter().collect()
            }
            Some("task") if v["id"].as_str() == Some(hands.as_str()) => {
                self.bound = None;
                let m = if v["ended"].as_str() == Some("done") {
                    self.tasks.finish(&phone)
                } else {
                    self.tasks.fail(&phone, v["why"].as_str().unwrap_or("failed"))
                };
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
        r.bind("t1", "h3");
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
        r.bind("t2", "h4");
        assert_eq!(r.on_audit(&json!({"kind": "task", "id": "h4", "ended": "stopped", "why": "denied"})), vec![Msg::Failed { task: "t2".into(), steps: 0, reason: "denied".into() }]);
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
