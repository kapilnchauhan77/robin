use robind::apps::{default_roots, AppIndex};
use robind::audit::Audit;
use robind::brain::{Pool, TurnEv};
use robind::look::{self, Look};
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

/// With no app connected for this long, robind exits: it never outlives its app.
const ALONE_EXIT_MS: f64 = 5000.0;
/// How often robind checks that the app that said hello is still running.
const PID_CHECK_MS: f64 = 1000.0;

/// The process `pid` is gone (not merely someone else's).
fn pid_gone(pid: i32) -> bool {
    // SAFETY: kill with signal 0 only checks that the process exists; it sends nothing.
    unsafe { libc::kill(pid, 0) != 0 && *libc::__error() == libc::ESRCH }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

enum Ev {
    Connected { id: u64, tx: mpsc::UnboundedSender<Vec<u8>>, reader: JoinHandle<()>, writer: JoinHandle<()> },
    Msg(u64, Incoming),
    Closed(u64),
    /// From a Look model task: first token time, the marks array (complete), or the whole answer.
    LookFirst(String, u32, f64),
    LookMarks(String, u32, String),
    LookDone(String, u32, Result<String, String>),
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
    // Look's model sessions live on this thread (spawn_local).
    let local = tokio::task::LocalSet::new();
    if let Err(e) = local.run_until(run()).await {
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
    // The app reads this to stop a daemon it did not start (an older one still holding the lock).
    {
        use std::io::Write;
        lock.set_len(0)?;
        (&lock).write_all(format!("{}\n", std::process::id()).as_bytes())?;
    }

    let mut audit = Audit::open(&audit_path)?;
    let mut engine = Engine::new(AppIndex::scan(default_roots()));
    eprintln!("robind: indexed {} apps", engine.app_count());
    let look_model = std::env::var("ROBIN_LOOK_MODEL").ok().filter(|m| !m.is_empty()).unwrap_or_else(|| "haiku".into());
    let spares = std::env::var("ROBIN_LOOK_SPARES").ok().and_then(|s| s.parse().ok()).unwrap_or(2usize);
    let pool = Pool::new(&look_model, look::SYSTEM, spares, now_ms());
    let mut look = Look::new(&look_model);
    if pool.has_claude() {
        pool.fill();
        eprintln!("robind: look model {look_model}, warming {spares} session(s)");
    } else {
        eprintln!("robind: claude CLI not found, questions about the screen will fail");
    }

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
    // Since when no app is connected (after one was), and the pid the connected app gave in its hello.
    let mut alone_since: Option<f64> = None;
    let mut app_pid: Option<i32> = None;
    let mut pid_check_at: Option<f64> = None;

    // P0: the diagram controller runs as its own task. Its presence, actions and audit records come back here.
    let (dg_out_tx, mut dg_out_rx) = mpsc::unbounded_channel::<Out>();
    let dg = diagram::spawn(diagram::Config::from_env(), dg_out_tx);

    /// Runs each model job Look asked for: a warmed session, the answer streamed back as events.
    fn spawn_jobs(look: &mut Look, pool: &Pool, ev_tx: &mpsc::UnboundedSender<Ev>) {
        for job in look.take_jobs() {
            let (pool, tx) = (pool.clone(), ev_tx.clone());
            tokio::task::spawn_local(async move {
                let (id, n) = (job.id.clone(), job.attempt);
                let mut marks_sent = false;
                let res = async {
                    let mut s = pool.take(now_ms()).await?;
                    let turn = s.turn(job.content, |e| match e {
                        TurnEv::FirstToken => {
                            let _ = tx.send(Ev::LookFirst(id.clone(), n, now_ms()));
                        }
                        TurnEv::Text(t) => {
                            if !marks_sent {
                                if let Some(m) = look::early_marks(t) {
                                    marks_sent = true;
                                    let _ = tx.send(Ev::LookMarks(id.clone(), n, m.to_string()));
                                }
                            }
                        }
                    });
                    tokio::time::timeout(Duration::from_secs_f64(look::MODEL_WAIT_MS / 1000.0), turn)
                        .await
                        .map_err(|_| "model_timeout".to_string())?
                }
                .await;
                let _ = tx.send(Ev::LookDone(id, n, res));
            });
        }
    }

    fn flush(outs: Vec<Out>, client: &Option<Client>, audit: &mut Audit, look: &mut Look, pool: &Pool, dg: &diagram::Handle) {
        let mut queue: std::collections::VecDeque<Out> = outs.into();
        while let Some(o) = queue.pop_front() {
            match o {
                Out::Audit(v) => audit.write(&v),
                Out::Diagram(c) => {
                    if matches!(c, diagram::DiagramCmd::Start { .. }) {
                        // Drawing from now: a request said while the account is checked is queued, not refused.
                        dg.active.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = dg.tx.send(DgIn::Cmd(c));
                }
                Out::DiagramRequest { text, speech_end } => {
                    eprintln!("robind: diagram request words={}", text.split_whitespace().count());
                    let _ = dg.tx.send(DgIn::Request { text, speech_end });
                }
                Out::Send(m) => {
                    if let Some(kind) = look_kind(&m) {
                        eprintln!("robind: {kind}");
                    }
                    // While drawing, the mark rests on its drawing label instead of disappearing.
                    let m = match m {
                        robind::ipc::Outgoing::Presence { state: robind::ipc::PresenceState::Idle, .. }
                            if dg.active.load(std::sync::atomic::Ordering::SeqCst) =>
                        {
                            robind::ipc::Outgoing::Presence {
                                state: robind::ipc::PresenceState::Drawing,
                                label: Some(dg.resting_label()),
                            }
                        }
                        m => m,
                    };
                    if let (Some(c), Ok(buf)) = (client, serde_json::to_vec(&m)) {
                        let _ = c.tx.send(buf);
                    }
                }
                Out::Look(look::Hook::Woke) => {
                    if pool.idle_deadline().is_none() {
                        eprintln!("robind: look model waking up");
                    }
                    pool.wake(now_ms());
                }
                Out::Look(h) => queue.extend(look.on_hook(now_ms(), &h)),
            }
        }
    }

    /// Log line for Look messages: kind, id and mark count only.
    fn look_kind(m: &robind::ipc::Outgoing) -> Option<String> {
        use robind::ipc::Outgoing as O;
        match m {
            O::CaptureScreen { id } => Some(format!("capture_screen {id}")),
            O::Ink { id, marks, .. } => Some(format!("ink {id} marks={}", marks.len())),
            O::Card { error, .. } => Some(format!("card error={error}")),
            O::ClearInk => Some("clear_ink".into()),
            _ => None,
        }
    }

    loop {
        spawn_jobs(&mut look, &pool, &ev_tx);
        let answered = look.take_answered();
        engine.set_look_busy(now_ms(), look.busy(), answered);
        let alone_at = alone_since.map(|t| t + ALONE_EXIT_MS);
        let deadline = [engine.next_deadline(), look.next_deadline(), pool.idle_deadline(), alone_at, pid_check_at].into_iter().flatten().reduce(f64::min);
        let sleep = match deadline {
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
                flush(vec![o], &client, &mut audit, &mut look, &pool, &dg);
            }
            _ = tokio::time::sleep(sleep) => {
                let now = now_ms();
                if alone_at.is_some_and(|t| now + 0.5 >= t) {
                    eprintln!("robind: no app for {} s, exiting", ALONE_EXIT_MS / 1000.0);
                    break;
                }
                if pid_check_at.is_some_and(|t| now + 0.5 >= t) {
                    if app_pid.is_some_and(pid_gone) {
                        eprintln!("robind: the app (pid {}) is gone, exiting", app_pid.unwrap_or(0));
                        break;
                    }
                    pid_check_at = Some(now + PID_CHECK_MS);
                }
                if pool.sleep_if_idle(now_ms()) {
                    eprintln!("robind: look model idle, warm processes stopped");
                }
                let mut outs = engine.tick(now_ms());
                outs.extend(look.tick(now_ms()));
                flush(outs, &client, &mut audit, &mut look, &pool, &dg);
            }
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    Ev::Connected { id, tx, reader, writer } => {
                        if let Some(old) = client.take() {
                            eprintln!("robind: connection {} replaced by {id}", old.id);
                            old.kill();
                            let mut outs = engine.on_disconnect(now_ms());
                            outs.extend(look.on_disconnect(now_ms()));
                            flush(outs, &None, &mut audit, &mut look, &pool, &dg);
                        } else {
                            eprintln!("robind: connection {id}");
                        }
                        client = Some(Client { id, tx, reader, writer });
                        alone_since = None;
                        app_pid = None;
                        pid_check_at = None;
                        // A new app numbers its utterances from the start: what the drawing heard so far goes now.
                        let _ = dg.tx.send(DgIn::Reset);
                        // The app forgot the mark when it went away: while drawing, show its drawing label again.
                        if dg.active.load(std::sync::atomic::Ordering::SeqCst) {
                            let p = robind::ipc::Outgoing::Presence {
                                state: robind::ipc::PresenceState::Drawing,
                                label: Some(dg.resting_label()),
                            };
                            flush(vec![Out::Send(p)], &client, &mut audit, &mut look, &pool, &dg);
                        }
                    }
                    Ev::Closed(id) => {
                        if client.as_ref().is_some_and(|c| c.id == id) {
                            eprintln!("robind: connection {id} closed");
                            if let Some(c) = client.take() { c.kill(); }
                            // The app's pid stays watched: if it died, there is no need to wait the 5 s.
                            alone_since = Some(now_ms());
                            let _ = dg.tx.send(DgIn::Reset);
                            let mut outs = engine.on_disconnect(now_ms());
                            outs.extend(look.on_disconnect(now_ms()));
                            flush(outs, &None, &mut audit, &mut look, &pool, &dg);
                        }
                    }
                    Ev::LookFirst(id, n, t) => look.on_first_token(t, &id, n),
                    Ev::LookMarks(id, n, m) => {
                        let outs = look.on_marks(now_ms(), &id, n, &m);
                        flush(outs, &client, &mut audit, &mut look, &pool, &dg);
                    }
                    Ev::LookDone(id, n, res) => {
                        eprintln!("robind: look {id}.{n} model {}", if res.is_ok() { "ok" } else { "failed" });
                        let outs = look.on_model_done(now_ms(), &id, n, res);
                        flush(outs, &client, &mut audit, &mut look, &pool, &dg);
                    }
                    Ev::Msg(id, msg) => {
                        if client.as_ref().is_none_or(|c| c.id != id) { continue; }
                        let now = now_ms();
                        let outs = match msg {
                            Incoming::Hello { version, pid } => {
                                eprintln!("robind: hello version={version} pid={pid}");
                                if let Ok(p) = i32::try_from(pid) {
                                    if p > 0 && p as u32 != std::process::id() {
                                        app_pid = Some(p);
                                        pid_check_at = Some(now + PID_CHECK_MS);
                                    }
                                }
                                vec![]
                            }
                            Incoming::Transcript(t) => {
                                eprintln!("robind: transcript utt={} words={} final={}", t.utterance, t.text.split_whitespace().count(), t.is_final);
                                engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
                                engine.set_board_labels(&dg.board_labels());
                                // An answer that just went out opens the conversation before this text is judged.
                                let answered = look.take_answered();
                                engine.set_look_busy(now, look.busy(), answered);
                                let outs = engine.on_transcript(now, &t);
                                let robin = engine.addressed(t.utterance);
                                let _ = dg.tx.send(DgIn::Transcript { t, robin });
                                outs
                            }
                            Incoming::Voice { t } => {
                                let _ = dg.tx.send(DgIn::Voice { t });
                                vec![]
                            }
                            Incoming::FrontApp { .. } => {
                                eprintln!("robind: front_app");
                                vec![]
                            }
                            Incoming::ActionResult { id, ok, error, t_done } => {
                                eprintln!("robind: action_result {id} ok={ok}");
                                engine.on_action_result(now, &id, ok, error.as_deref(), t_done)
                            }
                            Incoming::Screen(sc) => {
                                eprintln!("robind: screen {} image={} error={}", sc.id, sc.image_b64.as_ref().map_or(0, String::len), sc.error.is_some());
                                look.on_screen(now, &sc)
                            }
                            Incoming::InkShown { id, t_shown, snapped } => {
                                eprintln!("robind: ink_shown {id} snapped={snapped}");
                                look.on_ink_shown(now, &id, t_shown, snapped)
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
                        flush(outs, &client, &mut audit, &mut look, &pool, &dg);
                    }
                }
            }
        }
    }

    eprintln!("robind: shutting down");
    let mut outs = engine.on_shutdown(now_ms());
    outs.extend(look.on_disconnect(now_ms()));
    flush(outs, &None, &mut audit, &mut look, &pool, &dg);
    // Let the diagram controller save the board and write its last records.
    let _ = dg.tx.send(DgIn::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                o = dg_out_rx.recv() => match o {
                    Some(o) => flush(vec![o], &None, &mut audit, &mut look, &pool, &dg),
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_millis(50)) => if dg.task.is_finished() { break },
            }
        }
    })
    .await;
    while let Ok(o) = dg_out_rx.try_recv() {
        flush(vec![o], &None, &mut audit, &mut look, &pool, &dg);
    }
    accept.abort();
    if let Some(c) = client.take() {
        c.kill();
    }
    let _ = std::fs::remove_file(&socket_path);
    drop(lock);
    Ok(())
}
