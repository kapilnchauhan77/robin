use robind::apps::{default_roots, AppIndex};
use robind::audit::Audit;
use robind::diagram::{self, DgIn};
use robind::engine::{Engine, Out};
use robind::ipc::{read_frame, write_frame, Incoming};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::UnixListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

enum Ev {
    Connected { id: u64, tx: mpsc::UnboundedSender<Vec<u8>>, reader: JoinHandle<()>, writer: JoinHandle<()> },
    Msg(u64, Incoming),
    Closed(u64),
}

struct Client {
    id: u64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Client {
    fn kill(self) {
        self.reader.abort();
        self.writer.abort();
    }
}

fn parse_args() -> Result<(Option<PathBuf>, Option<PathBuf>), String> {
    let mut socket = None;
    let mut audit = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = Some(PathBuf::from(it.next().ok_or("--socket needs a path")?)),
            "--audit" => audit = Some(PathBuf::from(it.next().ok_or("--audit needs a path")?)),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok((socket, audit))
}

fn ensure_dir(dir: &std::path::Path, private: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if private {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("robind: fatal: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (socket_arg, audit_arg) = parse_args()?;
    let default_dir = PathBuf::from(std::env::var_os("HOME").ok_or("HOME not set")?).join("Library/Application Support/Robin");
    let socket_path = socket_arg.clone().unwrap_or_else(|| default_dir.join("robind.sock"));
    let audit_path = audit_arg.clone().unwrap_or_else(|| default_dir.join("audit.jsonl"));
    if socket_arg.is_none() || audit_arg.is_none() {
        ensure_dir(&default_dir, true)?;
    }
    for p in [&socket_path, &audit_path] {
        if let Some(parent) = p.parent() {
            if !parent.exists() {
                ensure_dir(parent, false)?;
            }
        }
    }

    // One daemon per directory. Only the holder of the lock may touch the socket.
    let lock_path = socket_path.parent().map(|d| d.join("robind.lock")).unwrap_or_else(|| PathBuf::from("robind.lock"));
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)?;
    // SAFETY: flock on a file descriptor we own and keep open for the life of the process.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        eprintln!("robind: another robind is already running (lock {} is held). Exiting.", lock_path.display());
        std::process::exit(2);
    }

    let mut audit = Audit::open(&audit_path)?;
    let mut engine = Engine::new(AppIndex::scan(default_roots()));
    eprintln!("robind: indexed {} apps", engine.app_count());

    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    eprintln!("robind: listening on {}", socket_path.display());

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Ev>();
    let accept_tx = ev_tx.clone();
    let accept = tokio::spawn(async move {
        let mut next = 0u64;
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            next += 1;
            let id = next;
            let (mut rd, mut wr) = stream.into_split();
            let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let writer = tokio::spawn(async move {
                while let Some(buf) = rx.recv().await {
                    if write_frame(&mut wr, &buf).await.is_err() {
                        break;
                    }
                }
            });
            let etx = accept_tx.clone();
            let reader = tokio::spawn(async move {
                loop {
                    match read_frame(&mut rd).await {
                        Ok(Some(buf)) => match serde_json::from_slice::<Incoming>(&buf) {
                            Ok(m) => {
                                let _ = etx.send(Ev::Msg(id, m));
                            }
                            Err(_) => eprintln!("robind: skipped malformed message ({} bytes)", buf.len()),
                        },
                        Ok(None) => break,
                        Err(e) => {
                            eprintln!("robind: read error: {e}");
                            break;
                        }
                    }
                }
                let _ = etx.send(Ev::Closed(id));
            });
            if accept_tx.send(Ev::Connected { id, tx, reader, writer }).is_err() {
                break;
            }
        }
    });

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut client: Option<Client> = None;

    // P0: the diagram controller runs as its own task. Its presence, actions and audit records come back here.
    let (dg_out_tx, mut dg_out_rx) = mpsc::unbounded_channel::<Out>();
    let dg = diagram::spawn(diagram::Config::from_env(), dg_out_tx);

    fn flush(outs: Vec<Out>, client: &Option<Client>, audit: &mut Audit, dg: &diagram::Handle) {
        for o in outs {
            match o {
                Out::Audit(v) => audit.write(&v),
                Out::Diagram(c) => {
                    let _ = dg.tx.send(DgIn::Cmd(c));
                }
                Out::Send(m) => {
                    // While drawing, the mark rests on "Drawing…" instead of disappearing.
                    let m = match m {
                        robind::ipc::Outgoing::Presence { state: robind::ipc::PresenceState::Idle, .. }
                            if dg.active.load(std::sync::atomic::Ordering::SeqCst) =>
                        {
                            robind::ipc::Outgoing::Presence {
                                state: robind::ipc::PresenceState::Drawing,
                                label: Some(diagram::DRAWING_LABEL.into()),
                            }
                        }
                        m => m,
                    };
                    if let (Some(c), Ok(buf)) = (client, serde_json::to_vec(&m)) {
                        let _ = c.tx.send(buf);
                    }
                }
            }
        }
    }

    loop {
        let sleep = match engine.next_deadline() {
            Some(d) => Duration::from_secs_f64(((d - now_ms()).max(0.0)) / 1000.0),
            None => Duration::from_secs(3600),
        };
        tokio::select! {
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
            Some(o) = dg_out_rx.recv() => {
                if let Out::Send(robind::ipc::Outgoing::Presence { state, .. }) = &o {
                    eprintln!("robind: presence {state:?} (diagram)");
                }
                flush(vec![o], &client, &mut audit, &dg);
            }
            _ = tokio::time::sleep(sleep) => {
                let outs = engine.tick(now_ms());
                flush(outs, &client, &mut audit, &dg);
            }
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    Ev::Connected { id, tx, reader, writer } => {
                        if let Some(old) = client.take() {
                            eprintln!("robind: connection {} replaced by {id}", old.id);
                            old.kill();
                            let outs = engine.on_disconnect(now_ms());
                            flush(outs, &None, &mut audit, &dg);
                        } else {
                            eprintln!("robind: connection {id}");
                        }
                        client = Some(Client { id, tx, reader, writer });
                    }
                    Ev::Closed(id) => {
                        if client.as_ref().is_some_and(|c| c.id == id) {
                            eprintln!("robind: connection {id} closed");
                            if let Some(c) = client.take() { c.kill(); }
                            let outs = engine.on_disconnect(now_ms());
                            flush(outs, &None, &mut audit, &dg);
                        }
                    }
                    Ev::Msg(id, msg) => {
                        if client.as_ref().is_none_or(|c| c.id != id) { continue; }
                        let now = now_ms();
                        let outs = match msg {
                            Incoming::Hello { version, pid } => {
                                eprintln!("robind: hello version={version} pid={pid}");
                                vec![]
                            }
                            Incoming::Transcript(t) => {
                                eprintln!("robind: transcript utt={} words={} final={}", t.utterance, t.text.split_whitespace().count(), t.is_final);
                                let outs = engine.on_transcript(now, &t);
                                let robin = engine.acted_on(t.utterance);
                                let _ = dg.tx.send(DgIn::Transcript { t, robin });
                                outs
                            }
                            Incoming::FrontApp { .. } => {
                                eprintln!("robind: front_app");
                                vec![]
                            }
                            Incoming::ActionResult { id, ok, error, t_done } => {
                                eprintln!("robind: action_result {id} ok={ok}");
                                engine.on_action_result(now, &id, ok, error.as_deref(), t_done)
                            }
                            Incoming::Unknown => vec![],
                        };
                        for o in &outs {
                            match o {
                                Out::Send(robind::ipc::Outgoing::Action { id, action }) => {
                                    eprintln!("robind: dispatch {id} {}", serde_json::to_value(action).ok().and_then(|v| v["kind"].as_str().map(String::from)).unwrap_or_default());
                                }
                                Out::Send(robind::ipc::Outgoing::Presence { state, .. }) => {
                                    eprintln!("robind: presence {state:?}");
                                }
                                _ => {}
                            }
                        }
                        flush(outs, &client, &mut audit, &dg);
                    }
                }
            }
        }
    }

    eprintln!("robind: shutting down");
    let outs = engine.on_shutdown(now_ms());
    flush(outs, &None, &mut audit, &dg);
    // Let the diagram controller save the board and write its last records.
    let _ = dg.tx.send(DgIn::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                o = dg_out_rx.recv() => match o {
                    Some(o) => flush(vec![o], &None, &mut audit, &dg),
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_millis(50)) => if dg.task.is_finished() { break },
            }
        }
    })
    .await;
    while let Ok(o) = dg_out_rx.try_recv() {
        flush(vec![o], &None, &mut audit, &dg);
    }
    accept.abort();
    if let Some(c) = client.take() {
        c.kill();
    }
    let _ = std::fs::remove_file(&socket_path);
    drop(lock);
    Ok(())
}
