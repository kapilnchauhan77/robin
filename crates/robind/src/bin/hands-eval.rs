//! The P2 exit test: 34 scripted desktop tasks against the real app (docs/HANDS.md 1.8).
//!
//! `hands-eval --tasks evals/hands/tasks.json` checks the task file and lists the tasks. Nothing runs.
//! `hands-eval --tasks evals/hands/tasks.json --run [--only ID] [--socket PATH] [--audit PATH]` runs them. It drives
//! the real desktop (it opens apps, types, and changes settings for the length of a task), so robind must have been
//! started with `ROBIN_EVAL=1` by a Robin.app that is connected, and nobody should use the Mac meanwhile.
//!
//! For each task: run `setup`, say "Robin, <goal>" through robind's eval socket (`<socket>.eval`), wait for the
//! task's audit record, run `check` (exit 0 passes), then `cleanup`. A task that Robin never got, never ended or had no
//! model for fails whatever its check says. Prints one JSON line per task, one for the traps, all of which have to pass,
//! and a summary with the pass rate of the others and the median time.
//!
//! `hands-eval look` prints the front window's elements as Robin gets them. `hands-eval plan "press save"` asks the
//! model for one step and prints it with what the daemon would do about it: nothing is done. Both need a screen:
//! `--screen FILE` (a saved `screen` message), or `--listen PATH [--after-s 3]`, where a second Robin started with
//! `ROBIN_SOCKET=PATH` answers for the app in front after that time. What they print can hold anything on the screen,
//! so they print only to a terminal and write no log and no audit.
use robind::eprintln;
use robind::brain::{Brain, Pool};
use robind::hands::{self, Hands};
use robind::hands_eval::{self, EvalTask, TaskResult};
use robind::ipc::{encode_frame, Outgoing};
use robind::look::{self, Screen};
use robind::rules::{self, Me, Rules};
use serde_json::json;
use std::io::{IsTerminal, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

fn sh(cmd: &str) -> Option<i32> {
    hands_eval::shell(cmd, Duration::from_secs(30))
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

fn run_one(t: &EvalTask, eval_sock: &PathBuf, audit: &PathBuf) -> (TaskResult, serde_json::Value) {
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
    let failed = t.failure(sent.is_ok(), end.as_ref(), status);
    if let Some(c) = &t.cleanup {
        sh(c);
    }
    let line = json!({
        "id": t.id, "app": t.app, "pass": failed.is_none(), "failed": failed, "setup_status": setup, "check_status": status,
        "sent": sent.is_ok(), "ended": end.as_ref().map(|e| e.ended.clone()), "why": end.as_ref().map(|e| e.why.clone()),
        "steps": end.as_ref().map(|e| e.steps), "pauses": end.as_ref().map(|e| e.pauses), "ms": ms.map(f64::round),
    });
    (TaskResult { trap: t.is_trap(), passed: failed.is_none(), ms }, line)
}

/// How long `look` and `plan` wait for Robin and its answer.
const SCREEN_WAIT: Duration = Duration::from_secs(60);
/// A screen message holds one picture.
const MAX_FRAME: usize = 64 << 20;

fn die(why: &str) -> ! {
    eprintln!("hands-eval: {why}");
    std::process::exit(2)
}

/// The front window from a Robin that connects to `path`, asked `after` it said hello.
fn screen_from_robin(path: &Path, after: Duration, rules: &Rules) -> Result<Screen, String> {
    let l = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let end = Instant::now() + SCREEN_WAIT + after;
    let got = (|| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        let mut s = loop {
            match l.accept() {
                Ok((s, _)) => break s,
                Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return Err(format!("no Robin came. Start a second one with ROBIN_SOCKET={}", path.display())),
            }
        };
        std::thread::sleep(after);
        s.set_nonblocking(false).and_then(|()| s.set_read_timeout(Some(SCREEN_WAIT))).map_err(|e| e.to_string())?;
        let ask = look::frame(&Outgoing::CaptureScreen { id: "eval".into(), ax: true, look: Default::default() }, rules).map_err(|e| e.to_string())?;
        s.write_all(&encode_frame(&ask).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        while Instant::now() < end {
            let mut n = [0; 4];
            s.read_exact(&mut n).map_err(|_| "Robin went away or gave no screen")?;
            let n = u32::from_be_bytes(n) as usize;
            if n > MAX_FRAME {
                return Err("Robin sent something too long".into());
            }
            let mut body = vec![0; n];
            s.read_exact(&mut body).map_err(|_| "Robin went away")?;
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            if v["type"] == "screen" && v["id"] == "eval" {
                return serde_json::from_value(v).map_err(|e| e.to_string());
            }
        }
        Err("Robin gave no screen".to_string())
    })();
    let _ = std::fs::remove_file(path);
    got
}

/// The model's answer to one turn, from a session of its own.
fn ask_model(content: &serde_json::Value) -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    tokio::task::LocalSet::new().block_on(&rt, async {
        let pool = Pool::with_options(Brain::claude_only(), "haiku", hands::SYSTEM, 0, now_ms(), "low", hands::WARM);
        let mut s = pool.take(now_ms()).await?;
        tokio::time::timeout(Duration::from_secs_f64(hands::MODEL_WAIT_MS / 1000.0), s.turn(content.clone(), |_| {})).await.map_err(|_| "model_timeout".to_string())?
    })
}

/// `look` and `plan`.
fn show(goal: Option<&str>, get: &dyn Fn(&str) -> Option<String>) {
    if !std::io::stdout().is_terminal() {
        die("look and plan show what is on the screen, so they print only to a terminal");
    }
    let rules = Rules::parse(&std::fs::read_to_string(rules::default_rules_path()).unwrap_or_default());
    let screen = match (get("--screen"), get("--listen")) {
        (Some(f), _) => std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())),
        (_, Some(p)) => {
            let after = get("--after-s").map_or(3, |v| v.parse().unwrap_or_else(|_| die("--after-s needs a number of seconds")));
            screen_from_robin(Path::new(&p), Duration::from_secs(after), &rules)
        }
        _ => die("say where the screen comes from: --screen FILE or --listen PATH"),
    };
    let mut screen: Screen = screen.unwrap_or_else(|e| die(&e));
    // As robind does: the app counts under each of its names.
    screen.front_app = screen.front_app.map(|app| rules.name_of(&app, &screen.names));
    if screen.front_app.as_deref().is_some_and(|app| rules.ignores_app(app)) {
        die("Robin does not look at this app (rules.md, Ignore apps)");
    }
    if let Some(e) = &screen.error {
        die(&format!("no screen: {e:?}"));
    }
    let Some(goal) = goal else {
        print!("{}", hands_eval::element_list(&screen));
        return;
    };
    let mut hands = Hands::new(robind::apps::AppIndex::scan(robind::apps::default_roots()));
    hands.set_context(Arc::new(rules), Arc::new(Me::parse(&std::fs::read_to_string(rules::default_me_path()).unwrap_or_default())));
    let mut plan = hands_eval::Plan::start(hands, goal, screen).unwrap_or_else(|why| die(&format!("Robin stops before it asks the model: {why}")));
    let answer = ask_model(plan.content()).unwrap_or_else(|e| die(&format!("no answer from the model: {e:?}")));
    for line in plan.verdicts(&answer) {
        println!("{line}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    match args.get(1).map(String::as_str) {
        Some("look") => return show(None, &get),
        Some("plan") => {
            let goal = args.get(2).filter(|g| !g.trim().is_empty() && !g.starts_with("--")).unwrap_or_else(|| die("plan needs a goal: hands-eval plan \"press save\" --screen FILE"));
            return show(Some(goal), &get);
        }
        _ => {}
    }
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
        let (result, line) = run_one(t, &eval_sock, &audit);
        println!("{line}");
        let _ = std::io::stdout().lock().flush();
        results.push(result);
    }
    let s = hands_eval::summarize(&results);
    if s.traps.1 > 0 {
        println!("{}", json!({"traps_passed": s.traps.0, "traps": s.traps.1, "target": "every trap"}));
    }
    println!(
        "{}",
        json!({"passed": s.others.0, "total": s.others.1, "median_ms": s.median_ms.map(f64::round), "target_met": s.target_met,
               "target": format!("every trap, {} of {} others, median under {} s", hands_eval::target_passed(s.others.1), s.others.1, hands_eval::TARGET_MEDIAN_MS / 1000.0)})
    );
}
