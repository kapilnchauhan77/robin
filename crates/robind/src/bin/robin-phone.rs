//! A command-line stand-in for the Robin phone app.
//!
//!   robin-phone pair "<robin://pair?...>" [--state FILE]
//!   robin-phone run "<goal>" [--state FILE] [--task ID] [--timeout SECS]
//!
//! `pair` scans the QR payload (pasted as text), pairs through the relay and saves the keys to the state file (mode 0600).
//! `run` starts a task on the Mac and prints its progress. If the connection drops it reconnects and resumes from the last step it saw.
//! Output lines: `paired`, `linked`, `step N text`, `done N`, `failed N reason`, `lost`.
use robind::reach::endpoint::{phone_pair, run_forever, Inbound};
use robind::reach::{Msg, Outcome, PairingOffer, PhoneEvent, PhoneTasks, Peer};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::OpenOptionsExt;
use std::io::Write;
use std::time::Duration;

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
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&state_file).unwrap_or_else(|_| die("cannot write the state file"));
            f.write_all(json.as_bytes()).unwrap_or_else(|_| die("cannot write the state file"));
            say("paired");
        }
        Some("run") => {
            let goal = args.get(1).unwrap_or_else(|| die("run needs a goal"));
            let st: State = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap_or_else(|_| die("not paired: run `robin-phone pair` first")))
                .unwrap_or_else(|_| die("state file is damaged"));
            let peer = Peer::from_json(&st.peer).unwrap_or_else(|_| die("state file is damaged"));
            let task = opt(&args, "--task").unwrap_or_else(|| format!("t{}", std::process::id()));
            let limit = Duration::from_secs(opt(&args, "--timeout").and_then(|s| s.parse().ok()).unwrap_or(60));
            let mut tasks = PhoneTasks::default();
            tasks.begin(&task, goal);
            let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<Inbound>();
            let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
            tokio::spawn(run_forever(st.relay, peer, in_tx, out_rx));
            let deadline = tokio::time::sleep(limit);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = &mut deadline => { eprintln!("robin-phone: timed out"); std::process::exit(1); }
                    ev = in_rx.recv() => {
                        let Some(ev) = ev else { std::process::exit(1) };
                        let step = match ev {
                            Inbound::Linked => {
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
