//! End to end on localhost: the real `robin-relay` and `robin-phone` binaries and a Mac-side peer built on the library.
//! The phone starts a task. Mid-task the Mac's connection is dropped and re-opened (a Wi-Fi to VPN switch).
//! The task must finish once, every step must run once on the Mac, and the phone must see every step once, in order.
//! It runs twice: over plain TCP on loopback, and over TLS pinned to the relay's self-signed certificate.
use robind::reach::endpoint::{mac_pair, run_connection, Inbound};
use robind::reach::{MacPairing, MacTasks, Msg, TaskState};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Notify};

const STEPS: u32 = 10;

async fn start_relay(extra: &[&str]) -> (tokio::process::Child, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_robin-relay"))
        .args(["--bind", "127.0.0.1:0"])
        .args(extra)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap().unwrap();
    let addr = line.strip_prefix("listening ").expect("relay announces its address").to_string();
    assert!(addr.starts_with("127.0.0.1:"), "{addr}");
    // keep the pipe drained so later lines never block the relay
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    (child, addr)
}

#[test]
fn relay_refuses_a_plain_public_bind() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_robin-relay")).args(["--bind", "0.0.0.0:0"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--tls-cert"));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_robin-relay")).args(["--bind", "0.0.0.0:0", "--allow-public"]).output().unwrap();
    assert!(!out.status.success(), "--allow-public no longer opens a plain relay to the network");
    assert!(String::from_utf8_lossy(&out.stderr).contains("plain public relays were removed; use --tls-cert/--tls-key (see --gen-cert)"));
}

#[tokio::test]
async fn task_started_on_the_phone_finishes_once_across_a_mac_reconnect() {
    let (_relay, addr) = start_relay(&[]).await;
    handover(addr).await;
}

#[tokio::test]
async fn the_same_handover_over_pinned_tls() {
    let certs = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_robin-relay")).arg("--gen-cert").arg(certs.path()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let fp = stdout.lines().find_map(|l| l.strip_prefix("sha256=")).expect("gen-cert prints the fingerprint").to_string();
    let (cert, key) = (certs.path().join("cert.pem"), certs.path().join("key.pem"));
    let (_relay, addr) = start_relay(&["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]).await;
    handover(format!("tls://{addr}#sha256={fp}")).await;
}

/// Pairs through the relay at `addr`, starts a task from the phone, drops the Mac's connection after step 4 and checks the
/// task finishes once.
async fn handover(addr: String) {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("phone.json");

    // Pair: the Mac shows an offer, the phone CLI consumes it.
    let mut pairing = MacPairing::new(&addr);
    let qr = pairing.offer().to_qr();
    let phone_pair = Command::new(env!("CARGO_BIN_EXE_robin-phone")).args(["pair", &qr, "--state"]).arg(&state).output();
    let (peer, phone_out) = tokio::join!(mac_pair(&mut pairing, Duration::from_secs(15)), phone_pair);
    let peer = peer.expect("mac side paired");
    let phone_out = phone_out.unwrap();
    assert!(phone_out.status.success(), "{}", String::from_utf8_lossy(&phone_out.stderr));
    assert_eq!(String::from_utf8_lossy(&phone_out.stdout).trim(), "paired");
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&state).unwrap().permissions()) & 0o777, 0o600);

    // Mac side: a connection loop that can be dropped on demand, and a task runner that does not depend on the connection.
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<Inbound>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Msg>();
    let kill = Arc::new(Notify::new());
    let reconnects = Arc::new(Mutex::new(0u32));
    {
        let (kill, reconnects, peer, addr) = (kill.clone(), reconnects.clone(), peer.clone(), addr.clone());
        tokio::spawn(async move {
            loop {
                *reconnects.lock().unwrap() += 1;
                tokio::select! {
                    _ = run_connection(&addr, &peer, &in_tx, &mut out_rx) => {}
                    _ = kill.notified() => {}
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        });
    }
    let tasks = Arc::new(Mutex::new(MacTasks::default()));
    let executed: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let at_step_4 = Arc::new(Notify::new());
    {
        let (tasks, executed, at_step_4, out_tx) = (tasks.clone(), executed.clone(), at_step_4.clone(), out_tx.clone());
        tokio::spawn(async move {
            while let Some(ev) = in_rx.recv().await {
                let Inbound::Msg(m) = ev else { continue };
                match m {
                    Msg::Start { task, goal } => {
                        let is_new = tasks.lock().unwrap().start(&task, &goal).unwrap_or(false);
                        if !is_new {
                            for r in tasks.lock().unwrap().on_resume(&task, 0) {
                                let _ = out_tx.send(r);
                            }
                            continue;
                        }
                        let (tasks, executed, at_step_4, out_tx) = (tasks.clone(), executed.clone(), at_step_4.clone(), out_tx.clone());
                        tokio::spawn(async move {
                            loop {
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                let mut t = tasks.lock().unwrap();
                                let next = t.last_step(&task).unwrap() + 1;
                                if next > STEPS {
                                    let _ = out_tx.send(t.finish(&task).unwrap());
                                    return;
                                }
                                executed.lock().unwrap().push(next);
                                let _ = out_tx.send(t.step_done(&task, &format!("did {next}")).unwrap());
                                if next == 4 {
                                    at_step_4.notify_one();
                                }
                            }
                        });
                    }
                    Msg::Resume { task, last_step } => {
                        for r in tasks.lock().unwrap().on_resume(&task, last_step) {
                            let _ = out_tx.send(r);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    // Phone: start the task. Output lines come through a channel.
    let mut phone = Command::new(env!("CARGO_BIN_EXE_robin-phone"))
        .args(["run", "tidy my desktop", "--task", "t-1", "--timeout", "40", "--state"])
        .arg(&state)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    let mut phone_lines = BufReader::new(phone.stdout.take().unwrap()).lines();
    tokio::spawn(async move {
        while let Ok(Some(l)) = phone_lines.next_line().await {
            let _ = line_tx.send(l);
        }
    });

    // Drop the Mac's connection after step 4 and let it come back 300 ms later. Steps 5 and 6 run while it is gone.
    tokio::time::timeout(Duration::from_secs(20), at_step_4.notified()).await.expect("task reached step 4");
    kill.notify_one();

    let status = tokio::time::timeout(Duration::from_secs(30), phone.wait()).await.expect("phone finished").unwrap();
    let mut lines = Vec::new();
    // Up to the end of its output: the last lines may still be on their way.
    while let Some(l) = line_rx.recv().await {
        lines.push(l);
    }
    assert!(status.success(), "phone exit {status:?}, output {lines:?}");

    let seen: Vec<u32> = lines.iter().filter_map(|l| l.strip_prefix("step ")).map(|r| r.split(' ').next().unwrap().parse().unwrap()).collect();
    assert_eq!(seen, (1..=STEPS).collect::<Vec<_>>(), "phone saw each step once, in order: {lines:?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("done")).count(), 1, "{lines:?}");
    assert_eq!(lines.last().unwrap(), &format!("done {STEPS}"));
    assert!(lines.iter().filter(|l| *l == "linked").count() >= 2, "the phone re-linked after the Mac came back: {lines:?}");
    assert!(lines.iter().any(|l| l == "unlinked"), "{lines:?}");
    assert!(*reconnects.lock().unwrap() >= 2, "the Mac connection was re-opened");

    assert_eq!(*executed.lock().unwrap(), (1..=STEPS).collect::<Vec<_>>(), "every step ran once on the Mac");
    assert_eq!(tasks.lock().unwrap().state("t-1"), Some(&TaskState::Done));
}

/// A goal too long to send is refused at once, and a timeout names the task so it is not started twice.
#[tokio::test]
async fn robin_phone_refuses_a_huge_goal_and_names_its_task() {
    let d = tempfile::tempdir().unwrap();
    let state = d.path().join("phone.json");
    let mut mac = robind::reach::MacPairing::new("tcp://127.0.0.1:1");
    let (st, pair) = robind::reach::PhonePairing::start(mac.offer()).unwrap();
    let (_, _, ack) = mac.accept(&pair).unwrap();
    let peer = st.finish(&ack).unwrap().0;
    std::fs::write(&state, serde_json::json!({"relay": "tcp://127.0.0.1:1", "peer": peer.to_json()}).to_string()).unwrap();
    let run = |goal: String| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_robin-phone"));
        c.args(["run", &goal, "--timeout", "1", "--task", "t42", "--state"]).arg(&state).kill_on_drop(true);
        async move { tokio::time::timeout(Duration::from_secs(10), c.output()).await.unwrap().unwrap() }
    };
    let out = run("x".repeat(20_000)).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("goal too long"), "{out:?}");
    let out = run("make a note".into()).await;
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().next(), Some("task t42"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("timed out, never linked"), "{out:?}");
}
