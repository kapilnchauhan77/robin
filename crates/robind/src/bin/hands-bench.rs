//! Measures how fast Hands is, on made-up apps, without touching the desktop (docs/HANDS.md, "Speed bench").
//!
//! `hands-bench --case C1 [--goals 1,3] [--path shipped|model] [--format json|lines] [--draw PROGRAM|none] [--idle-ms 3000] [--valid]`
//! prints one JSON line per turn, one per task and one summary. `shipped` says the goal to the engine first, with the app of
//! the start screen in front, as Robin does: what it does at once needs no model and no `claude` (records say `via`:
//! `direct`, or `quick` for a phrase that Hands runs and checks as a task of one action). `model` always asks the model, goes
//! straight to Hands and stays on `--model` and `--effort` where Robin would change to its strong model. C1 to C5 use the
//! real `Hands`, a real `Pool` and the signed-in `claude` (`--claude PATH`). C6 and C7 need no
//! model. `--valid` marks the records as ones that count. It is refused under load and without pictures, and a load that
//! rises during the run ends it with 3: its records then say `"valid":false`. They are printed at the end, all at once.
//! `--assume-load 1,1,60` is for tests: one number per reading in place of the real load, and the records say so. Records
//! hold numbers, case ids and fixed codes, never a goal, a label or an answer.
//!
//! `--format lines` runs the lines format of Hands (one command per line, each run as it is written) through the real worker
//! with a kept session for the task. The default is the JSON format, whose records are as they always were. Every record says
//! its `format`, and a table never mixes the two. The worker does not say which session a turn used, when its first token came or
//! what it cost: those fields are null in the lines format and named in `unavailable`. C6 measures the look schedule of the
//! JSON format and C7 needs no model: both refuse `--format`.
//!
//! C1 and C2 say each goal to the engine as typed (`Engine::on_typed`, the plain words) and their first turn also gives
//! `typed_dispatch_ms` and `typed_looks`: the time from the typed words to the first action dispatched to the made-up app
//! (before it does it), and the looks Hands asked for before it. Both are null when that turn dispatched nothing or the app
//! refused its command. Idle time, the warm-up, drawing pictures and the made-up app's own time are not in it.
//!
//! `hands-bench --world C1 --goal 1` is the made-up app for another runner: one JSON request per line on stdin
//! (`{"do":"look","picture":true}`, `{"do":"act","action":{…}}`, `{"do":"ask","text":"…"}`), one answer per line.
//!
//! `hands-bench --frames --offline` prints listing body bytes and display and window pixel areas for seven synthetic Mail looks.
//! This mode takes no other arguments and starts no provider, drawing program or desktop session.
//!
//! Token counts: this program is also the `claude` that `Pool` starts. It passes every line through to the real one and
//! notes the numbers of each result in a side file.
use robind::brain::{self, Brain, Pool, TurnEv};
use robind::engine::Out;
use robind::eprintln;
use robind::hands::{self, worker::Keep, Answer, Format, Hands, Hook, Tier, Trust};
use robind::hands_bench::{self as bench, Case, Did, First, World};
use robind::ipc::Outgoing;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod hands_bench_frames;

const REAL: &str = "HANDS_BENCH_CLAUDE";
const SIDE: &str = "HANDS_BENCH_SIDE";
const WARM_WAIT: Duration = Duration::from_secs(90);

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1e6).round() / 1000.0
}

fn die(code: i32, why: &str) -> ! {
    eprintln!("hands-bench: {why}");
    std::process::exit(code)
}

// MARK: the claude in between

/// Runs the real `claude` with the same arguments, copies both streams line by line and notes each result's numbers.
fn pass_through(real: &str, side: &str) -> ! {
    let spawned = Command::new(real).args(std::env::args_os().skip(1)).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
    let Ok(mut child) = spawned else { std::process::exit(127) };
    let (mut to, from) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"));
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    std::thread::spawn(move || {
        for line in BufReader::new(std::io::stdin()).split(b'\n').map_while(Result::ok) {
            let text = String::from_utf8_lossy(&line);
            if text.contains("\"type\":\"user\"") {
                let _ = tx.send(serde_json::to_string(hands::WARM).is_ok_and(|w| text.contains(&w)));
            }
            if to.write_all(&[&line[..], b"\n"].concat()).and_then(|()| to.flush()).is_err() {
                break;
            }
        }
    });
    let mut model = String::new();
    let mut out = std::io::stdout();
    for line in BufReader::new(from).split(b'\n').map_while(Result::ok) {
        // The deltas pass untouched. The keys of a line come in any order.
        let v: Value = if line.starts_with(b"{\"type\":\"stream_event\"") { Value::Null } else { serde_json::from_slice(&line).unwrap_or(Value::Null) };
        if v["type"] == "system" || v["type"] == "result" {
            if v["type"] == "system" && v["subtype"] == "init" {
                model = v["model"].as_str().unwrap_or("").to_string();
            }
            if v["type"] == "result" {
                let u = &v["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let rec = json!({"pid": std::process::id(), "warm": rx.try_recv().unwrap_or(false), "model": model, "input": n("input_tokens"),
                    "read": n("cache_read_input_tokens"), "write": n("cache_creation_input_tokens"), "output": n("output_tokens")});
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(side) {
                    let _ = f.write_all(format!("{rec}\n").as_bytes());
                }
            }
        }
        if out.write_all(&[&line[..], b"\n"].concat()).and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    let _ = child.kill();
    std::process::exit(child.wait().ok().and_then(|s| s.code()).unwrap_or(1))
}

#[derive(Default, Clone)]
struct Tokens {
    model: String,
    input: u64,
    read: u64,
    write: u64,
    output: u64,
    session: &'static str,
}

/// The side file as read so far.
struct Side {
    path: PathBuf,
    at: u64,
    rest: String,
    /// Process id: turns after its warm-up. A process that never warmed up starts at the first turn.
    procs: HashMap<u64, u32>,
    warm_tokens: u64,
    turns: Vec<Tokens>,
}

impl Side {
    fn read(&mut self) {
        let mut s = String::new();
        if let Ok(mut f) = std::fs::File::open(&self.path) {
            let _ = f.seek(SeekFrom::Start(self.at));
            self.at += f.read_to_string(&mut s).unwrap_or(0) as u64;
        }
        self.rest += &s;
        while let Some(i) = self.rest.find('\n') {
            let line: String = self.rest.drain(..=i).collect();
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            let (input, read, write, output) = (n("input"), n("read"), n("write"), n("output"));
            if v["warm"] == true {
                self.procs.insert(n("pid"), 0);
                self.warm_tokens += input + read + write + output;
                continue;
            }
            let session = match self.procs.get(&n("pid")) {
                None => "cold",
                Some(0) => "spare",
                Some(_) => "kept",
            };
            *self.procs.entry(n("pid")).or_insert(0) += 1;
            self.turns.push(Tokens { model: v["model"].as_str().unwrap_or("").into(), input, read, write, output, session });
        }
    }

    /// Warmed and not used yet.
    fn spares(&mut self) -> usize {
        self.read();
        self.procs.values().filter(|n| **n == 0).count()
    }
}

// MARK: the picture

/// Draws what the made-up app shows, so that the picture and the list agree. A process of its own
/// (evals/hands/bench/draw.swift): one screen as JSON in, one JPEG as base64 out.
struct Draw(Option<(std::process::Child, std::process::ChildStdin, BufReader<std::process::ChildStdout>)>);

impl Draw {
    fn start(program: &str) -> Draw {
        if program == "none" {
            return Draw(None);
        }
        let Ok(mut c) = Command::new(program).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() else { die(2, "the drawing program does not start") };
        let (i, o) = (c.stdin.take().expect("piped"), BufReader::new(c.stdout.take().expect("piped")));
        Draw(Some((c, i, o)))
    }

    /// The picture and how long it took: that time is the bench's, not the app's.
    fn picture(&mut self, screen: &Value) -> (String, f64) {
        let t0 = Instant::now();
        // Not a picture, but Hands wants something.
        let Some((_, i, o)) = &mut self.0 else { return ("aGk=".into(), 0.0) };
        let mut line = String::new();
        if writeln!(i, "{screen}").and_then(|()| i.flush()).is_err() || o.read_line(&mut line).unwrap_or(0) < 100 {
            die(2, "the drawing program gave no picture");
        }
        (line.trim().to_string(), ms(t0))
    }
}

impl Drop for Draw {
    fn drop(&mut self) {
        if let Some((mut c, i, _)) = self.0.take() {
            drop(i);
            let _ = c.wait();
        }
    }
}

// MARK: options

struct Opts {
    load: RefCell<bench::Load>,
    /// The load is made up (`--assume-load`).
    assumed: bool,
    /// The records of a run that counts, until its end shows that it does.
    held: Option<RefCell<Vec<Value>>>,
    mode: String,
    format: Format,
    round: u32,
    order: String,
    rev: String,
    model: String,
    effort: String,
    idle: Duration,
}

impl Opts {
    fn base(&self, kind: &str, case: &str) -> Value {
        let load = self.load.borrow();
        let mut b = json!({"kind": kind, "app": "robin", "format": word(self.format), "rev": self.rev, "case": case, "mode": self.mode, "round": self.round, "order": self.order,
            "load1": (load.last() * 100.0).round() / 100.0, "valid": load.counts()});
        if self.assumed {
            b["assumed_load"] = true.into();
        }
        b
    }

    /// Reads the load. False when the run has to end.
    fn quiet(&self) -> bool {
        self.load.borrow_mut().check()
    }

    fn emit(&self, base: Value, more: Value) -> Value {
        let rec = with(base, more);
        match &self.held {
            Some(h) => h.borrow_mut().push(rec.clone()),
            None => print(&rec),
        }
        rec
    }

    /// Prints what was held back. A run that the load ended does not count, from its first record on.
    fn finish(self) {
        let load = self.load.into_inner();
        for mut rec in self.held.into_iter().flat_map(RefCell::into_inner) {
            rec["valid"] = load.counts().into();
            print(&rec);
        }
        if load.over() {
            die(3, &format!("the load average went over {} or is not known, the run ended there and does not count", bench::LOAD_END));
        }
    }
}

/// How the format is written in a record and on the command line.
fn word(f: Format) -> &'static str {
    match f {
        Format::Json => "json",
        Format::Lines => "lines",
    }
}

fn with(mut base: Value, more: Value) -> Value {
    if let (Some(b), Value::Object(m)) = (base.as_object_mut(), more) {
        b.extend(m);
    }
    base
}

fn print(rec: &Value) {
    println!("{rec}");
    let _ = std::io::stdout().flush();
}

/// The commit this was built from, with `+` when the sources have changes.
fn revision() -> String {
    let git = |a: &[&str]| Command::new("git").arg("-C").arg(env!("CARGO_MANIFEST_DIR")).args(a).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let changed = git(&["status", "--porcelain", "--", "."]).is_some_and(|s| !s.is_empty());
    git(&["rev-parse", "--short=12", "HEAD"]).map_or("unknown".into(), |r| r + if changed { "+" } else { "" })
}

// MARK: one task

struct Pools {
    fast: Pool,
    strong: Option<Pool>,
    brain: Brain,
    /// The kept conversations of the tasks of the lines format.
    keep: Keep,
}

fn open_pool(brain: &Brain, model: &str, effort: &str, format: Format) -> Pool {
    let p = Pool::with_options(brain.clone(), model, hands::system(format), hands::spares(format), now_ms(), effort, hands::WARM);
    p.fill();
    p
}

#[derive(Default)]
struct Turn {
    n: u32,
    rec: Value,
    commands: u32,
    right: u32,
    wrong: u32,
    dropped: u32,
    /// The task ended with this turn, and whether that was the right place.
    end: Option<bool>,
    /// The engine's time for a first turn of C1 or C2, which then carries the typed fields, and its first dispatched action.
    typed_engine: Option<f64>,
    typed: Option<bench::Dispatched>,
}

impl Turn {
    fn did(&mut self, d: Did) {
        self.commands += 1;
        match d {
            Did::Right => self.right += 1,
            Did::Wrong => self.wrong += 1,
            Did::Refused(_) => self.dropped += 1,
        }
    }

    fn correct(&self) -> bool {
        self.wrong == 0 && self.end.unwrap_or(self.right > 0)
    }

    fn emit(&self, o: &Opts, base: Value) -> Value {
        let mut b = with(base, self.rec.clone());
        if let Some(engine) = self.typed_engine {
            b = with(b, bench::typed_fields(engine, self.typed));
        }
        b["turn"] = self.n.into();
        o.emit(b, json!({"commands": self.commands, "commands_ok": self.right, "dropped": self.dropped, "correct": self.correct()}))
    }
}

/// The records of a goal that Robin does without a model, as shipped: an action of its own, or a phrase that Hands runs as a task
/// of one action on a look and judges as it judges a model's line. None: it needs a model. `first_command_ms` is one interval,
/// the engine's own time and, for a phrase, Hands' time up to its command. `engine_ms` and `hands_ms` are its parts and are
/// never added to it again. The time of the made-up app and of the real one are not in it. In C1 and C2 the first turn also
/// says how long it took from the typed words to the first action dispatched, and how many looks came first.
fn instant_goal(o: &Opts, case: &Case, goal: usize, first: &First, first_ms: f64) -> Option<Vec<Value>> {
    let base = || {
        let mut b = o.base("turn", &case.case);
        b["goal"] = goal.into();
        b
    };
    let t = match first {
        First::Instant(a) => {
            let mut t = Turn { n: 1, rec: json!({"path": "instant", "via": "direct", "first_command_ms": first_ms, "turn_ms": first_ms}), ..Turn::default() };
            let did = World::new(case.clone(), goal).act(a);
            t.did(did);
            // The grammar's own action needs no look.
            t.typed = (!matches!(did, Did::Refused(_))).then_some(bench::Dispatched { ms: 0.0, looks: 0 });
            t
        }
        First::Quick(hook) => {
            let r = bench::run_quick(case, goal, hook).unwrap_or_else(|e| die(6, &e));
            let rec = json!({"path": "instant", "via": "quick", "engine_ms": first_ms, "hands_ms": r.hands_ms, "first_command_ms": r.first_command_ms.map(|ms| first_ms + ms),
                "turn_ms": first_ms + r.hands_ms, "ended": r.end.map(|e| e.0), "why": r.why, "model_jobs": r.jobs});
            // A phrase that asks for a model, or does not end, is not a phrase done at once.
            let end = Some(r.end.is_some_and(|e| e.1) && r.jobs == 0);
            Turn { n: 1, rec, commands: r.commands, right: r.right, wrong: r.wrong, dropped: r.dropped, end, typed: r.typed, ..Turn::default() }
        }
        _ => return None,
    };
    let t = Turn { typed_engine: bench::typed_case(&case.case).then_some(first_ms), ..t };
    Some(vec![t.emit(o, base())])
}

async fn enter_goal(case: &Case, goal: usize, idle: Duration) -> (First, f64) {
    if !idle.is_zero() {
        tokio::time::sleep(idle).await;
    }
    bench::entry(case, &case.goals[goal - 1].say).unwrap_or_else(|e| die(2, &e))
}

async fn run_goal(o: &Opts, side: &mut Side, pools: &mut Pools, draw: &mut Draw, case: &Case, goal: usize, entered: Option<(First, f64)>) -> Vec<Value> {
    let mut recs = vec![];
    let base = || {
        let mut b = o.base("turn", &case.case);
        b["goal"] = goal.into();
        b
    };
    let say = &case.goals[goal - 1].say;
    let mut w = World::new(case.clone(), goal);
    // Wait for a warmed session before starting Hands.
    let t0 = Instant::now();
    pools.fast.wake(now_ms());
    while side.spares() == 0 {
        if t0.elapsed() > WARM_WAIT {
            die(5, "no warmed session: is claude signed in?");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The model path can warm before entry. The shipped path has already rested and entered to find its route.
    let (first, first_ms) = match entered {
        Some(entry) => entry,
        None => enter_goal(case, goal, o.idle).await,
    };
    // The model path asks the model even for a phrase that Robin does at once.
    let hook = match first {
        First::Task(h) => h,
        _ => Hook::Start { utt: 0, goal: say.clone(), speech_end: None, trust: Trust::User },
    };
    if o.format == Format::Lines {
        return run_lines_goal(o, side, pools, draw, case, goal, &hook, first_ms).await;
    }

    let mut h = Hands::new(case.app_index());
    let started = Instant::now();
    let (mut drawn, mut settle, mut acted) = (0.0, vec![], None::<Instant>);
    let (mut cur, mut totals) = (None::<Turn>, (0u32, 0u32, 0u32));
    let mut bad_before = false;
    // Every model and effort that took a part, as "model effort".
    let mut models = BTreeSet::new();
    let mut end: Option<(&'static str, bool)> = None;
    let mut before = bench::Before::default();
    let mut out = before.time(|| h.on_hook(now_ms(), &hook));
    let close = |cur: &mut Option<Turn>, totals: &mut (u32, u32, u32), recs: &mut Vec<Value>| {
        if let Some(t) = cur.take() {
            *totals = (totals.0 + 1, totals.1 + t.commands, totals.2 + t.wrong);
            recs.push(t.emit(o, base()));
        }
    };
    loop {
        let mut next = vec![];
        for x in out.drain(..) {
            match x {
                Out::Send(Outgoing::CaptureScreen { id, .. } | Outgoing::Glance { id, .. }) => {
                    if let Some(a) = acted.take() {
                        settle.push(ms(a));
                    }
                    before.look();
                    let mut s = w.look(&id, "");
                    let (pic, took) = draw.picture(&s);
                    drawn += took;
                    s["image_b64"] = pic.into();
                    let s = serde_json::from_value(s).expect("the made-up app speaks the protocol");
                    next.extend(before.time(|| h.on_screen(now_ms(), &s)));
                }
                Out::Send(Outgoing::Act { id, action, .. }) => {
                    let d = w.act(&action);
                    if let Some(t) = &mut cur {
                        t.did(d);
                        // The app refused the first command: it was dropped, not dispatched.
                        if t.commands == 1 && matches!(d, Did::Refused(_)) {
                            t.typed = None;
                        }
                    }
                    // The words of the app for the same case (docs/PROTOCOL.md, `act_result`).
                    let error = match d {
                        Did::Refused("off") => Some("press not supported"),
                        Did::Refused("no_field") => Some("not a text field"),
                        Did::Refused(_) => Some("element is gone"),
                        _ => None,
                    };
                    acted = Some(Instant::now());
                    next.extend(h.on_act_result(now_ms(), &id, error.is_none(), error, None));
                }
                Out::Send(Outgoing::ChoiceCard { text, options, .. }) => {
                    end = Some(if options.is_empty() { ("asked_ok", w.may_ask(&text)) } else { ("asked", false) });
                }
                Out::Audit(a) if a["kind"] == "task" && end.is_none() => {
                    end = Some(if a["ended"] == "done" { ("done", w.ended()) } else { ("failed", false) });
                }
                _ => {}
            }
        }
        out = next;
        if let (Some((_, right)), Some(t)) = (&end, &mut cur) {
            t.end = Some(*right);
        }
        if !out.is_empty() && end.is_none() {
            continue;
        }
        let jobs = h.take_jobs();
        if cur.is_some() && (end.is_some() || case.single || !jobs.is_empty()) {
            let quiet = o.quiet();
            close(&mut cur, &mut totals, &mut recs);
            if !quiet && end.is_none() {
                break; // a goal that was cut off has no record of its own
            }
        }
        if end.is_none() && totals.0 >= bench::MAX_TURNS {
            end = Some(("limit", false));
        }
        if case.single && totals.0 > 0 {
            break;
        }
        if let Some((how, right)) = end {
            let mut b = o.base("task", &case.case);
            b["goal"] = goal.into();
            recs.push(o.emit(b, json!({"path": "model", "models": models, "turns": totals.0, "actions": totals.1, "wrong": totals.2, "task_ms": (ms(started) - drawn).round(),
                "settle_ms": bench::pct(&settle, 0.5), "end": how, "correct": right && totals.2 == 0})));
            break;
        }
        let Some(job) = jobs.into_iter().next_back() else {
            let Some(at) = h.next_deadline() else { die(6, "the task waits for nothing") };
            tokio::time::sleep(Duration::from_secs_f64(((at - now_ms()) / 1000.0).max(0.0))).await;
            out = h.tick(now_ms());
            continue;
        };

        before.turn_started();
        let strong = job.tier == Tier::Strong;
        let fast_cfg = (o.model.as_str(), o.effort.as_str());
        let strong_cfg = if o.mode == "shipped" { ("sonnet", "medium") } else { fast_cfg };
        let (model, effort) = if strong { strong_cfg } else { fast_cfg };
        let pool = bench::pool_for_job(&h, job.tier, |strong| {
            if strong {
                pools.strong.get_or_insert_with(|| open_pool(&pools.brain, strong_cfg.0, strong_cfg.1, o.format)).clone()
            } else {
                pools.fast.clone()
            }
        }, now_ms);
        let (image_bytes, text_chars) = bench::sizes(&job.content);
        let t0 = Instant::now();
        let (mut wait, mut first_token) = (None, None);
        let answer = async {
            let mut s = pool.take(now_ms()).await?;
            wait = Some(ms(t0));
            let turn = s.turn(job.content, |e| {
                if matches!(e, TurnEv::FirstToken) {
                    first_token = Some(ms(t0));
                }
            });
            tokio::time::timeout(Duration::from_secs_f64(hands::MODEL_WAIT_MS / 1000.0), turn).await.map_err(|_| "model_timeout".to_string())?
        }
        .await;
        let turn_ms = ms(t0);
        let parsed = answer.as_ref().ok().map(|a| hands::parse_answer(a));
        let failed = answer.is_err();
        out = h.on_model_done(now_ms(), &job.id, job.attempt, answer);
        let sent = out.iter().any(|x| matches!(x, Out::Send(Outgoing::Act { .. } | Outgoing::ChoiceCard { .. })));
        let at = ms(t0);
        let first_command = sent.then_some(at);
        // The first turn's first action, before the app does it. A card, a question and a wait (which sends nothing) are not one.
        let typed = (totals.0 == 0 && out.iter().any(|x| matches!(x, Out::Send(Outgoing::Act { .. })))).then(|| before.reached(at));
        side.read();
        let k = if failed { Tokens::default() } else { side.turns.pop().unwrap_or_default() };
        side.turns.clear();
        // A turn that failed names no model. On the strong one it still took its time.
        let ran = if strong && k.model.is_empty() { model } else { &k.model };
        if !ran.is_empty() {
            models.insert(format!("{ran} {effort}"));
        }
        let bad = matches!(parsed, Some(Err(_)));
        let mut t = Turn {
            n: totals.0 + 1,
            rec: json!({"path": "model", "backend": "claude", "model": k.model, "effort": effort, "session": k.session,
                "wait_session_ms": wait, "first_token_ms": first_token, "first_command_ms": first_command, "turn_ms": turn_ms, "bad_format": bad,
                "retries": u32::from(bad_before), "input_tokens": k.input, "cache_read_tokens": k.read, "cache_write_tokens": k.write,
                "output_tokens": k.output, "warm_tokens": std::mem::take(&mut side.warm_tokens), "image_bytes": image_bytes, "text_chars": text_chars}),
            typed_engine: (totals.0 == 0 && bench::typed_case(&case.case)).then_some(first_ms),
            typed,
            ..Turn::default()
        };
        // A wait is a command that nothing is sent for.
        if matches!(&parsed, Some(Ok(Answer::Act { action, .. })) if action.kind() == "wait") {
            t.did(Did::Right);
        }
        bad_before = bad;
        cur = Some(t);
    }
    recs
}

/// One goal in the lines format: the library runs it, and this turns what it measured into records. What the worker does not
/// give stays null. The model ids are those the `claude` in between saw in its init lines while the goal ran.
#[allow(clippy::too_many_arguments)]
async fn run_lines_goal(o: &Opts, side: &mut Side, pools: &mut Pools, draw: &mut Draw, case: &Case, goal: usize, hook: &Hook, engine_ms: f64) -> Vec<Value> {
    side.read();
    side.turns.clear();
    let strong_cfg = if o.mode == "shipped" { ("sonnet", "medium") } else { (o.model.as_str(), o.effort.as_str()) };
    let mut pool = |strong: bool| {
        if strong && pools.strong.is_none() {
            pools.strong = Some(open_pool(&pools.brain, strong_cfg.0, strong_cfg.1, o.format));
        }
        if strong { pools.strong.clone().expect("made above") } else { pools.fast.clone() }
    };
    let mut picture = |s: &Value| draw.picture(s);
    let mut acted = |_: &Value| {};
    let mut quiet = || o.quiet();
    let mut env = bench::Env { pool: &mut pool, picture: &mut picture, acted: &mut acted, quiet: &mut quiet };
    let run = bench::run_lines(case, goal, hook, &pools.keep, &mut env).await;
    if run.stuck {
        die(6, "the task waits for nothing");
    }
    side.read();
    let warm = std::mem::take(&mut side.warm_tokens);
    // "model effort", as the JSON format names them: the effort is that of the tier whose model the id names.
    let mut models = BTreeSet::new();
    for t in &side.turns {
        let strong = !t.model.is_empty() && t.model.contains(strong_cfg.0) && !t.model.contains(o.model.as_str());
        models.insert(format!("{} {}", t.model, if strong { strong_cfg.1 } else { o.effort.as_str() }));
    }
    side.turns.clear();
    let one = (models.len() == 1).then(|| models.iter().next().and_then(|m| m.rsplit_once(' ')).map(|(m, _)| m.to_string())).flatten();
    let mut recs = vec![];
    for (i, t) in run.turns.iter().enumerate() {
        let mut b = o.base("turn", &case.case);
        b["goal"] = goal.into();
        let mut f = t.fields();
        f["effort"] = if t.strong { strong_cfg.1 } else { o.effort.as_str() }.into();
        f["model"] = one.clone().into();
        f["warm_tokens"] = if i == 0 { warm.into() } else { 0.into() };
        if i == 0 && bench::typed_case(&case.case) {
            f = with(f, bench::typed_fields(engine_ms, run.typed));
        }
        recs.push(o.emit(b, f));
    }
    if let Some(t) = &run.task {
        let mut b = o.base("task", &case.case);
        b["goal"] = goal.into();
        let mut f = t.fields();
        f["models"] = json!(models);
        recs.push(o.emit(b, f));
    }
    recs
}

fn summary(o: &Opts, case: &str, recs: &[Value]) {
    for path in ["instant", "model"] {
        let of = |kind: &str| recs.iter().filter(|r| r["kind"] == kind && r["path"] == path).collect::<Vec<_>>();
        let (turns, tasks) = (of("turn"), of("task"));
        if turns.is_empty() {
            continue;
        }
        // A time counts only when the commands were right.
        let of = |v: &[&Value], k: &str| {
            let v: Vec<f64> = v.iter().filter(|r| r["correct"] == true).filter_map(|r| r[k].as_f64()).collect();
            json!({"n": v.len(), "p50": bench::pct(&v, 0.5), "p95": bench::pct(&v, 0.95)})
        };
        let share = |v: &[&Value]| (!v.is_empty()).then(|| v.iter().filter(|r| r["correct"] == true).count() as f64 / v.len() as f64);
        o.emit(o.base("summary", case), json!({"path": path, "turns": turns.len(), "turns_correct": share(&turns), "first_command_ms": of(&turns, "first_command_ms"),
            "turn_ms": of(&turns, "turn_ms"), "tasks": tasks.len(), "tasks_correct": share(&tasks), "task_ms": of(&tasks, "task_ms")}));
    }
}

// MARK: the made-up app for another runner

fn serve(case: Case, goal: usize, draw: &mut Draw) {
    let mut w = World::new(case, goal);
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let q: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let a = match q["do"].as_str() {
            Some("look") => {
                let mut s = w.look("w", "");
                if q["picture"] == true {
                    let (pic, took) = draw.picture(&s);
                    s["image_b64"] = pic.into();
                    s["drawn_ms"] = took.into();
                }
                s
            }
            Some("act") => {
                let (did, why) = match w.act(&q["action"]) {
                    Did::Right => ("right", ""),
                    Did::Wrong => ("wrong", ""),
                    Did::Refused(why) => ("refused", why),
                };
                json!({"did": did, "why": why, "ended": w.ended()})
            }
            Some("ask") => json!({"right": w.may_ask(q["text"].as_str().unwrap_or("")), "ended": w.ended()}),
            _ => json!({"error": "unknown request"}),
        };
        println!("{a}");
        let _ = std::io::stdout().flush();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let flags = &args[1..];
    if flags.iter().any(|arg| matches!(arg.split('=').next(), Some("--frames" | "--offline"))) {
        if flags != ["--frames", "--offline"] && flags != ["--offline", "--frames"] {
            die(2, "use hands-bench --frames --offline with no other arguments");
        }
        return hands_bench_frames::run();
    }
    if let (Ok(real), Ok(side), Some("-p")) = (std::env::var(REAL), std::env::var(SIDE), args.get(1).map(String::as_str)) {
        pass_through(&real, &side);
    }
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let num = |k: &str, d: f64| get(k).map_or(d, |v| v.parse().unwrap_or_else(|_| die(2, &format!("{k} needs a number"))));
    let dir = PathBuf::from(get("--fixtures").unwrap_or_else(|| "evals/hands/bench".into()));
    let read = |name: &str| std::fs::read_to_string(dir.join(format!("{}.json", name.to_lowercase()))).unwrap_or_else(|_| die(2, &format!("no case file for {name}")));
    let load_case = |name: &str| Case::parse(&read(name)).unwrap_or_else(|e| die(2, &format!("{name}: {e}")));
    let program = || get("--draw").unwrap_or_else(|| die(2, "--draw PROGRAM is needed for a picture, or --draw none"));

    if let Some(name) = get("--world") {
        let case = load_case(&name);
        let goal = num("--goal", 1.0) as usize;
        if goal == 0 || goal > case.goals.len() {
            die(2, "no such goal");
        }
        return serve(case, goal, &mut Draw::start(&program()));
    }

    let assumed = get("--assume-load").map(|v| v.split(',').map(|x| x.parse().unwrap_or_else(|_| die(2, "--assume-load needs numbers"))).collect::<Vec<f64>>());
    let is_assumed = assumed.is_some();
    let mut at = 0;
    let average = move || match &assumed {
        None => bench::load1(),
        Some(v) => {
            at += 1;
            v[(at - 1).min(v.len() - 1)]
        }
    };
    let format = match get("--format").as_deref() {
        None | Some("json") => Format::Json,
        Some("lines") => Format::Lines,
        Some(_) => die(2, "--format is json or lines"),
    };
    let o = Opts {
        load: RefCell::new(bench::Load::start(has("--valid"), average).unwrap_or_else(|e| die(3, &e))), assumed: is_assumed, held: has("--valid").then(RefCell::default), format, mode: get("--path").unwrap_or_else(|| "shipped".into()), round: num("--round", 1.0) as u32,
        order: get("--order").unwrap_or_default(), rev: revision(), model: get("--model").unwrap_or_else(|| "haiku".into()),
        effort: get("--effort").unwrap_or_else(|| "low".into()), idle: Duration::from_millis(num("--idle-ms", 3000.0) as u64),
    };
    if !matches!(o.mode.as_str(), "shipped" | "model") {
        die(2, "--path is shipped or model");
    }
    let name = get("--case").unwrap_or_else(|| die(2, "--case C1 to C7 is needed"));
    if format == Format::Lines && matches!(name.as_str(), "C6" | "C7") {
        die(2, "C6 measures the look schedule of the JSON format and C7 needs no format: run them without --format");
    }
    match name.as_str() {
        "C6" => {
            let s: bench::Settle = serde_json::from_str(&read(&name)).unwrap_or_else(|e| die(2, &e.to_string()));
            for &c in &s.change_ms {
                for &walk in &s.walk_ms {
                    let r = bench::settle(c, walk);
                    o.emit(o.base("settle", "C6"), json!({"change_ms": c, "walk_ms": walk, "delay_ms": r.delay_ms, "looks": r.looks, "correct": r.delay_ms.is_some()}));
                }
            }
        }
        "C7" => {
            let p: bench::Phrases = serde_json::from_str(&read(&name)).unwrap_or_else(|e| die(2, &e.to_string()));
            let all: Vec<bench::Heard> = p.phrases.iter().enumerate()
                .map(|(i, (say, want, front))| bench::hear(&p.apps, front, say, want).unwrap_or_else(|e| die(2, &format!("phrase {}: {e}", i + 1))))
                .collect();
            o.quiet();
            for (i, r) in all.iter().enumerate() {
                o.emit(o.base("phrase", "C7"), json!({"goal": i + 1, "path": if r.instant { "instant" } else { "model" }, "dispatch_ms": r.ms, "correct": r.correct,
                    "did": r.kind, "quick": r.quick, "missed": r.missed, "target": r.target}));
            }
            let t: Vec<f64> = all.iter().filter(|r| r.instant && r.correct).map(|r| r.ms).collect();
            let share = |f: fn(&bench::Heard) -> bool| all.iter().filter(|r| f(r)).count() as f64 / all.len() as f64;
            o.emit(o.base("summary", "C7"), json!({"n": all.len(), "instant": share(|r| r.instant && r.correct), "wrong": share(|r| !r.correct), "missed": share(|r| r.missed), "quick": share(|r| r.quick),
                "dispatch_ms": {"n": t.len(), "p50": bench::pct(&t, 0.5), "p95": bench::pct(&t, 0.95)}}));
        }
        _ => {
            let case = load_case(&name);
            let goals: Vec<usize> = match get("--goals") {
                None => (1..=case.goals.len()).collect(),
                Some(g) => g.split(',').map(|x| x.parse().ok().filter(|n| (1..=case.goals.len()).contains(n)).unwrap_or_else(|| die(2, "no such goal"))).collect(),
            };
            if has("--valid") && program() == "none" {
                die(2, "a run that counts needs pictures: --draw none is for tests");
            }
            let mut draw = Draw::start(&program());
            let real = get("--claude").map(PathBuf::from).or_else(brain::find_claude);
            let tmp = std::env::temp_dir().join(format!("hands-bench-{}.jsonl", std::process::id()));
            drive(&o, &case, &goals, &mut draw, real.as_deref(), &tmp);
            let _ = std::fs::remove_file(&tmp);
        }
    }
    o.finish();
}

fn drive(o: &Opts, case: &Case, goals: &[usize], draw: &mut Draw, real: Option<&Path>, side: &Path) {
    case.front().unwrap_or_else(|e| die(2, &e));
    // Before the runtime and its threads: `Pool` starts this program as its claude.
    if let Some(real) = real {
        std::env::set_var(REAL, real);
        std::env::set_var(SIDE, side);
        std::env::set_var("ROBIN_CLAUDE", std::env::current_exe().expect("this program has a path"));
    }
    let mut side = Side { path: side.into(), at: 0, rest: String::new(), procs: HashMap::new(), warm_tokens: 0, turns: vec![] };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    tokio::task::LocalSet::new().block_on(&rt, async {
        let mut pools = None;
        let mut recs = vec![];
        for &g in goals {
            let entered = if o.mode == "shipped" { Some(enter_goal(case, g, o.idle).await) } else { None };
            let instant = entered.as_ref().and_then(|(first, ms)| instant_goal(o, case, g, first, *ms));
            if let Some(records) = instant {
                recs.extend(records);
            } else {
                let pools = pools.get_or_insert_with(|| {
                    if real.is_none() {
                        die(2, "no claude");
                    }
                    let brain = Brain::claude_only();
                    Pools { fast: open_pool(&brain, &o.model, &o.effort, o.format), strong: None, brain, keep: Keep::default() }
                });
                recs.extend(run_goal(o, &mut side, pools, draw, case, g, entered).await);
            }
            if !o.quiet() {
                break;
            }
        }
        summary(o, &case.case, &recs);
    });
}
