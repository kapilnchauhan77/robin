//! A command-line stand-in for the Robin phone app.
//!
//!   robin-phone pair "<robin://pair?...>" [--state FILE]
//!   robin-phone run "<goal>" [--state FILE] [--task ID] [--timeout SECS]
//!
//! `pair` scans the QR payload (pasted as text), pairs through the relay and saves the keys to the state file (mode 0600).
//! `run` starts a task on the Mac and prints its progress. If the connection drops it reconnects and resumes from the last step it saw.
//! Output lines: `paired`, `task ID`, `linked`, `unlinked`, `step N text`, `waiting approval|question|paused` (the task
//! needs someone at the Mac), `done N`, `failed reason`, `lost`.
//! `run` waits 200 s unless `--timeout` says otherwise. The Mac does not stop when it gives up: run the same goal
//! again with `--task ID` to see how it went.
//! The relay address comes from the QR payload: `tls://host:port#sha256=<hex>`, `tls://host:port` or loopback `tcp://`
//! (`reach::transport`). A pin mismatch ends `pair` with `pairing failed: TlsPin` and is printed once during `run`.
use robind::eprintln;
use robind::reach::endpoint::{phone_pair, run_forever, Inbound};
use robind::reach::{Msg, Outcome, PairingOffer, PhoneEvent, PhoneTasks, Peer};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::OpenOptionsExt;
use std::io::Write;
use std::time::Duration;

/// Longest goal sent. It must fit in one frame even after JSON escaping (up to six bytes a byte).
const MAX_GOAL: usize = 10_000;
/// Above the Mac's 120 s of running time plus a 60 s wait for an OK.
const DEFAULT_TIMEOUT_S: u64 = 200;

#[derive(Serialize, Deserialize)]
struct State {
    relay: String,
    peer: String,
}

fn die(msg: &str) -> ! {
    eprintln!("robin-phone: {msg}");
    std::process::exit(2)
}

fn state_path(args: &[String]) -> std::path::PathBuf {
    match args.iter().position(|a| a == "--state") {
        Some(i) => args.get(i + 1).map(Into::into).unwrap_or_else(|| die("--state needs a file")),
        None => std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".robin-phone.json"),
    }
}

/// A fresh id per run. A pid repeats, and a repeated id would replay an old task's result.
fn random_task_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("system random");
    format!("t{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

/// Writes the keys file. Mode 0600 is set after opening so an existing 0644 file is tightened before any key goes in.
fn write_state(path: &std::path::Path, json: &str) -> Result<(), &'static str> {
    use std::os::unix::fs::PermissionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).map_err(|_| "cannot write the state file")?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(|_| "cannot restrict the state file")?;
    f.write_all(json.as_bytes()).map_err(|_| "cannot write the state file")
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn say(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state_file = state_path(&args);
    match args.first().map(String::as_str) {
        Some("pair") => {
            let qr = args.get(1).unwrap_or_else(|| die("pair needs the QR payload"));
            let offer = PairingOffer::parse(qr).unwrap_or_else(|_| die("that is not a Robin pairing code"));
            let peer = match phone_pair(&offer, Duration::from_secs(60)).await {
                Ok(p) => p,
                Err(e) => die(&format!("pairing failed: {e}")),
            };
            let json = serde_json::to_string(&State { relay: offer.relay.clone(), peer: peer.to_json() }).unwrap();
            write_state(&state_file, &json).unwrap_or_else(|e| die(e));
            say("paired");
        }
        Some("run") => {
            let goal = args.get(1).unwrap_or_else(|| die("run needs a goal"));
            if goal.len() > MAX_GOAL {
                die("goal too long");
            }
            let st: State = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap_or_else(|_| die("not paired: run `robin-phone pair` first")))
                .unwrap_or_else(|_| die("state file is damaged"));
            let peer = Peer::from_json(&st.peer).unwrap_or_else(|_| die("state file is damaged"));
            let task = opt(&args, "--task").unwrap_or_else(random_task_id);
            let limit = Duration::from_secs(opt(&args, "--timeout").and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_TIMEOUT_S));
            say(&format!("task {task}"));
            let mut tasks = PhoneTasks::default();
            tasks.begin(&task, goal);
            let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<Inbound>();
            let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
            tokio::spawn(run_forever(st.relay, peer, in_tx, out_rx));
            let deadline = tokio::time::sleep(limit);
            tokio::pin!(deadline);
            let mut linked = false;
            loop {
                tokio::select! {
                    _ = &mut deadline => {
                        if linked {
                            eprintln!("robin-phone: timed out; the task may still be running on the Mac, check with: run \"<same goal>\" --task {task}");
                        } else {
                            eprintln!("robin-phone: timed out, never linked");
                        }
                        std::process::exit(1);
                    }
                    ev = in_rx.recv() => {
                        let Some(ev) = ev else { std::process::exit(1) };
                        let step = match ev {
                            Inbound::Linked => {
                                linked = true;
                                say("linked");
                                for m in tasks.on_link() { let _ = out_tx.send(m); }
                                continue;
                            }
                            Inbound::Unlinked => { say("unlinked"); continue; }
                            Inbound::Msg(m) => tasks.on_msg(&m),
                        };
                        for m in step.replies { let _ = out_tx.send(m); }
                        for e in step.events {
                            match e {
                                PhoneEvent::Progress { step, say: text, .. } => say(&format!("step {step} {text}")),
                                PhoneEvent::Waiting { why, .. } => say(&format!("waiting {why}")),
                                PhoneEvent::Finished { outcome: Outcome::Done(n), .. } => { say(&format!("done {n}")); return; }
                                PhoneEvent::Finished { outcome: Outcome::Failed(r), .. } => { say(&format!("failed {r}")); std::process::exit(1); }
                                PhoneEvent::Finished { outcome: Outcome::Lost, .. } => { say("lost"); std::process::exit(1); }
                            }
                        }
                    }
                }
            }
        }
        _ => die("usage: robin-phone pair <qr> | run <goal> [--state FILE] [--task ID] [--timeout SECS]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_state_file_is_tightened_to_0600() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_state(&p, "{\"k\":1}").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"k\":1}");
    }

    #[test]
    fn task_ids_do_not_repeat() {
        let a: std::collections::HashSet<String> = (0..50).map(|_| random_task_id()).collect();
        assert_eq!(a.len(), 50);
        assert!(a.iter().all(|i| i.len() == 17 && i.starts_with('t')));
    }
}
