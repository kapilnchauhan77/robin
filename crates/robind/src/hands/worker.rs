//! The model side of lines mode: one kept conversation for each task (K1 to K7). The turn of a batch streams its text,
//! every complete line goes to Hands as it is written, and what the daemon does with a turn that nobody waits for any
//! more is decided here.
//!
//! - K1. A task takes one conversation at its start and keeps it.
//! - K2. It is replaced after 20 turns, 50,000 input tokens (75% of a smaller context), 15 minutes, a change of tier or
//!   model, a turn that ran out of time, or an interrupt that did not finish within a second.
//! - K3. The kept conversation is a speed-up. Losing it costs one longer turn, never the task.
//! - K6. A dropped turn is interrupted: its late text is read and thrown away before the next turn starts, and no line
//!   of it reaches Hands.
//!
//! Nothing a model wrote goes to a log.
use super::{Job, Tier, MODEL_WAIT_MS};
use crate::brain::{Pool, Session, TurnEv, INTERRUPT_WAIT};
use crate::lang::{Feed, Line};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Turns, input tokens and age after which a conversation is replaced (K2).
pub const MAX_TURNS: u32 = 20;
pub const MAX_INPUT_TOKENS: u64 = 50_000;
pub const MAX_AGE: Duration = Duration::from_secs(15 * 60);

/// How many input tokens a conversation may reach: 50,000, or 75% of what its model can hold when that is less.
pub fn token_limit(context: u32) -> u64 {
    MAX_INPUT_TOKENS.min(u64::from(context) * 3 / 4)
}

/// The conversation of a task, as it was left after a turn.
pub struct Kept {
    session: Session,
    tier: Tier,
    /// The backend and model it runs on: a change of either replaces it.
    key: (String, String),
    opened: Instant,
    turns: u32,
    /// The number of the last message it was given (`Job::list`), also one whose answer was dropped.
    heard: u32,
}

impl Kept {
    pub fn new(session: Session, tier: Tier, key: (String, String), opened: Instant, turns: u32, heard: u32) -> Self {
        Kept { session, tier, key, opened, turns, heard }
    }

    /// Whether it can take the next batch (K2).
    pub fn fits(&self, tier: Tier, key: &(String, String)) -> bool {
        self.tier == tier
            && self.key == *key
            && self.session.alive()
            && self.turns < MAX_TURNS
            && self.opened.elapsed() < MAX_AGE
            && self.session.tokens().is_none_or(|t| t.input < token_limit(self.session.context()))
    }
}

/// The turn of a job is wanted no more. A turn that is cancelled is interrupted and its conversation kept; one that is
/// aborted is dropped with its conversation.
#[derive(Clone, Default)]
pub struct Cancel(Rc<CancelInner>);

#[derive(Default)]
struct CancelInner {
    note: Notify,
    asked: Cell<bool>,
    done: Cell<bool>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the job to stop. False when it has ended already (nothing is left to drain).
    pub fn cancel(&self) -> bool {
        if self.0.done.get() {
            return false;
        }
        self.0.asked.set(true);
        self.0.note.notify_one();
        true
    }

    pub fn asked(&self) -> bool {
        self.0.asked.get()
    }

    async fn cancelled(&self) {
        if !self.0.asked.get() {
            self.0.note.notified().await;
        }
    }

    fn finish(&self) {
        self.0.done.set(true);
    }
}

/// The conversations of all tasks, and the turns that are still being interrupted.
#[derive(Clone, Default)]
pub struct Keep(Rc<RefCell<Held>>);

#[derive(Default)]
struct Held {
    kept: HashMap<String, Kept>,
    /// A cancelled turn of this task still interrupts its conversation. The next turn waits for that (K6).
    draining: HashMap<String, Rc<Notify>>,
}

impl Keep {
    /// Conversations of tasks that are over are dropped.
    pub fn retain_tasks(&self, mut is_task: impl FnMut(&str) -> bool) {
        self.0.borrow_mut().kept.retain(|id, _| is_task(id));
    }

    pub fn has(&self, id: &str) -> bool {
        self.0.borrow().kept.contains_key(id)
    }

    pub fn draining(&self, id: &str) -> bool {
        self.0.borrow().draining.contains_key(id)
    }

    pub fn drop_task(&self, id: &str) {
        self.0.borrow_mut().kept.remove(id);
    }

    /// The turn `cancel` of task `id` is cancelled now: its conversation is interrupted before another turn may use it.
    pub fn stop(&self, id: &str, cancel: &Cancel) {
        if cancel.cancel() {
            self.0.borrow_mut().draining.entry(id.to_string()).or_default();
        }
    }

    /// Keeps the conversation after its turn. A turn that was cancelled interrupts for up to a second after later turns
    /// began, so its conversation can arrive when a newer one of the task is kept already. The one that heard more stays.
    fn put(&self, id: &str, k: Kept) {
        let mut held = self.0.borrow_mut();
        if held.kept.get(id).is_some_and(|old| old.heard > k.heard) {
            return;
        }
        held.kept.insert(id.to_string(), k);
    }

    /// The conversation of task `id`, when it can take a message that goes on from message `after`. One that did not hear
    /// that message (its turn was dropped before it began) would get changes to a list it never saw: it is replaced.
    fn take(&self, id: &str, tier: Tier, key: &(String, String), after: Option<u32>) -> Option<Kept> {
        let k = self.0.borrow_mut().kept.remove(id)?;
        (k.fits(tier, key) && after == Some(k.heard)).then_some(k)
    }

    fn drained(&self, id: &str) {
        if let Some(n) = self.0.borrow_mut().draining.remove(id) {
            n.notify_one();
        }
    }

    /// Waits for the interrupt of an earlier turn of the task, at most a little longer than that interrupt may take.
    async fn wait_drained(&self, id: &str) {
        let Some(n) = self.0.borrow().draining.get(id).cloned() else { return };
        let _ = tokio::time::timeout(INTERRUPT_WAIT + Duration::from_millis(500), n.notified()).await;
        self.0.borrow_mut().draining.remove(id);
    }
}

/// How a turn ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The turn ended, or broke off. The lines it wrote are with Hands already.
    Ended(Result<(), String>),
    /// Nobody waited for it any more. No line of it was given to Hands after the cancel.
    Cancelled,
}

/// A message without its pictures, for a model that cannot see them.
pub fn without_images(content: serde_json::Value) -> serde_json::Value {
    match content {
        serde_json::Value::Array(parts) => serde_json::Value::Array(parts.into_iter().filter(|p| p["type"] != "image").collect()),
        other => other,
    }
}

/// Runs the turn of `job`: on the kept conversation of the task when it fits, else on a new one that hears the whole
/// first message again. Each complete line goes to `emit` as the model writes it.
pub async fn run_turn(keep: &Keep, pool: &Pool, job: Job, cancel: &Cancel, now: impl Fn() -> f64, emit: impl Fn(Line)) -> Outcome {
    let out = turn(keep, pool, job.clone(), cancel, &now, &emit).await;
    cancel.finish();
    // A cancel that came too late to matter still leaves nothing waiting for this job.
    keep.drained(&job.id);
    out
}

async fn turn(keep: &Keep, pool: &Pool, job: Job, cancel: &Cancel, now: &impl Fn() -> f64, emit: &impl Fn(Line)) -> Outcome {
    let id = job.id.clone();
    // K6: an earlier turn of this task may still be interrupting its conversation.
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Outcome::Cancelled,
        _ = keep.wait_drained(&id) => {}
    }
    let key = {
        let (backend, model) = pool.active();
        (backend.to_string(), model)
    };
    let held = keep.take(&id, job.tier, &key, job.after);
    let Job { tier, content, fresh, list, .. } = job;
    let (mut session, turns, opened, content) = match held {
        Some(k) => (k.session, k.turns, k.opened, content),
        None => {
            let open = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Outcome::Cancelled,
                s = pool.take(now()) => s,
            };
            match open {
                Ok(s) => (s, 0, Instant::now(), fresh.unwrap_or(content)),
                Err(e) => return Outcome::Ended(Err(e)),
            }
        }
    };
    let content = if session.sees_images() { content } else { without_images(content) };
    let mut feed = Feed::new();
    let result = {
        let turn = session.turn(content, |e| {
            if let TurnEv::Text(t) = e {
                for l in feed.push(t) {
                    emit(l);
                }
            }
        });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            r = tokio::time::timeout(Duration::from_secs_f64(MODEL_WAIT_MS / 1000.0), turn) => Some(r.unwrap_or_else(|_| Err("model_timeout".to_string()))),
        }
    };
    match result {
        // K6: the turn was dropped while it streamed. What it still says is read and thrown away before another turn
        // starts. A conversation that does not end its turn within a second is not used again.
        None => {
            if session.interrupt().await {
                keep.put(&id, Kept { session, tier, key, opened, turns: turns + 1, heard: list });
            }
            Outcome::Cancelled
        }
        Some(Ok(_)) => {
            // The turn ended whole: what is left of the text is the last line.
            for l in feed.end(true) {
                emit(l);
            }
            keep.put(&id, Kept { session, tier, key, opened, turns: turns + 1, heard: list });
            Outcome::Ended(Ok(()))
        }
        // A turn that broke off or ran out of time: a line that is whole counts, the rest does not. Its conversation may
        // still be writing, so it is not kept (K2).
        Some(Err(e)) => {
            for l in feed.end(false) {
                emit(l);
            }
            Outcome::Ended(Err(e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{Ais, Backend, Conversation, LocalFut, Step, Tokens, TurnEv};
    use serde_json::{json, Value};
    use std::collections::VecDeque;
    use tokio::task::LocalSet;

    /// What a fake conversation does with its next turn.
    enum Act {
        /// Writes these pieces and ends. Each is the whole text so far, as the backends give it.
        Write(Vec<&'static str>),
        /// Writes these pieces and never ends.
        WriteThenHang(Vec<&'static str>),
    }

    /// Shared by the fake backend and every conversation it opens.
    #[derive(Default)]
    struct Script {
        opened: Cell<u32>,
        /// What happened, in order: `turn:<first text of the message>`, `interrupt:start`, `interrupt:end`.
        events: RefCell<Vec<String>>,
        acts: RefCell<VecDeque<Act>>,
        /// An interrupt takes this long, or never ends.
        interrupt_ms: Cell<u64>,
        interrupt_hangs: Cell<bool>,
        alive: Cell<bool>,
        /// Input tokens and the context of the model.
        tokens: Cell<Option<(u64, u32)>>,
    }

    struct Fake(Rc<Script>);
    struct Conv(Rc<Script>);

    impl Backend for Fake {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn model(&self, asked: &str) -> String {
            asked.into()
        }
        fn open(&self, _m: &str, _s: &str, _e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
            self.0.opened.set(self.0.opened.get() + 1);
            let s = self.0.clone();
            Box::pin(async move { Ok(Box::new(Conv(s)) as Box<dyn Conversation>) })
        }
    }

    impl Conversation for Conv {
        fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
            let s = self.0.clone();
            Box::pin(async move {
                let first = content.as_array().and_then(|p| p.iter().find(|x| x["type"] == "text")).and_then(|x| x["text"].as_str()).unwrap_or("").to_string();
                s.events.borrow_mut().push(format!("turn:{first}"));
                let act = s.acts.borrow_mut().pop_front().expect("a scripted turn");
                let (pieces, hangs) = match act {
                    Act::Write(p) => (p, false),
                    Act::WriteThenHang(p) => (p, true),
                };
                for p in pieces {
                    on(TurnEv::Text(p));
                    tokio::task::yield_now().await;
                }
                if hangs {
                    std::future::pending::<()>().await;
                }
                Ok(String::new())
            })
        }
        fn alive(&self) -> bool {
            self.0.alive.get()
        }
        fn interrupt(&mut self) -> LocalFut<'_, bool> {
            let s = self.0.clone();
            Box::pin(async move {
                s.events.borrow_mut().push("interrupt:start".into());
                if s.interrupt_hangs.get() {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(Duration::from_millis(s.interrupt_ms.get())).await;
                s.events.borrow_mut().push("interrupt:end".into());
                true
            })
        }
        fn tokens(&self) -> Option<Tokens> {
            self.0.tokens.get().map(|(input, _)| Tokens { input, cached: 0, output: 0 })
        }
        fn context(&self) -> Option<u32> {
            self.0.tokens.get().map(|(_, c)| c)
        }
    }

    fn setup() -> (Rc<Script>, Pool, Keep) {
        let script = Rc::new(Script { alive: Cell::new(true), ..Default::default() });
        let ais = Ais::default();
        ais.add(Rc::new(Fake(script.clone())));
        let pool = Pool::with_brain(ais.brain(vec![Step::new("claude", "", "")]), "haiku", "sys", 0, 0.0);
        (script, pool, Keep::default())
    }

    /// Message number `list` of task h1. The first has no `after`, a later one goes on from the one before it.
    fn job(list: u32, tier: Tier, text: &str, fresh: Option<&str>) -> Job {
        let after = list.checked_sub(1).filter(|n| *n > 0);
        Job { id: "h1".into(), attempt: 1, tier, content: json!([{"type": "text", "text": text}]), fresh: fresh.map(|f| json!([{"type": "text", "text": f}])), list, after }
    }

    /// Runs a turn on the local set and gives back the lines it emitted so far through `lines`.
    fn spawn(keep: &Keep, pool: &Pool, j: Job, cancel: &Cancel, lines: &Rc<RefCell<Vec<String>>>) -> tokio::task::JoinHandle<Outcome> {
        let (keep, pool, cancel, lines) = (keep.clone(), pool.clone(), cancel.clone(), lines.clone());
        tokio::task::spawn_local(async move {
            run_turn(&keep, &pool, j, &cancel, || 0.0, |l| {
                if let Line::Do(_, c) = l {
                    lines.borrow_mut().push(c.name().to_string());
                }
            })
            .await
        })
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_keeps_its_conversation_and_a_replaced_one_hears_the_whole_first_message_again() {
        LocalSet::new()
            .run_until(async {
                let (s, pool, keep) = setup();
                let lines = Rc::new(RefCell::new(vec![]));
                s.acts.borrow_mut().extend([Act::Write(vec!["click e4\n"]), Act::Write(vec!["look\n"]), Act::Write(vec!["done\n"])]);
                let out = spawn(&keep, &pool, job(1, Tier::Fast, "first", None), &Cancel::new(), &lines).await.unwrap();
                assert_eq!((out, s.opened.get(), keep.has("h1")), (Outcome::Ended(Ok(())), 1, true));
                // The next batch goes to the same conversation with only what changed.
                spawn(&keep, &pool, job(2, Tier::Fast, "changes", Some("whole")), &Cancel::new(), &lines).await.unwrap();
                assert_eq!(s.opened.get(), 1, "kept: no second conversation");
                // A change of tier is a new conversation, and it has not heard the goal: it gets the whole message.
                spawn(&keep, &pool, job(3, Tier::Strong, "changes", Some("whole")), &Cancel::new(), &lines).await.unwrap();
                assert_eq!(s.opened.get(), 2);
                assert_eq!(*s.events.borrow(), ["turn:first", "turn:changes", "turn:whole"]);
                assert_eq!(*lines.borrow(), ["click", "look", "done"]);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_turn_is_interrupted_before_the_next_one_starts_and_its_late_text_never_reaches_hands() {
        LocalSet::new()
            .run_until(async {
                let (s, pool, keep) = setup();
                s.interrupt_ms.set(400);
                let lines = Rc::new(RefCell::new(vec![]));
                s.acts.borrow_mut().extend([Act::WriteThenHang(vec!["click e4\n", "click e4\nclick e9\ncl"]), Act::Write(vec!["done\n"])]);
                let cancel = Cancel::new();
                let a = spawn(&keep, &pool, job(1, Tier::Fast, "A", None), &cancel, &lines);
                while lines.borrow().len() < 2 {
                    tokio::task::yield_now().await;
                }
                // The user took over while the model still wrote. The cancel is not an abort: the conversation is kept.
                keep.stop("h1", &cancel);
                assert!(keep.draining("h1"));
                let seen = lines.borrow().len();
                let b = spawn(&keep, &pool, job(2, Tier::Fast, "B", None), &Cancel::new(), &lines);
                assert_eq!(a.await.unwrap(), Outcome::Cancelled);
                assert_eq!(b.await.unwrap(), Outcome::Ended(Ok(())));
                assert_eq!(*s.events.borrow(), ["turn:A", "interrupt:start", "interrupt:end", "turn:B"], "the next turn waits for the interrupt");
                assert_eq!((s.opened.get(), seen), (1, 2), "the same conversation went on");
                assert_eq!(*lines.borrow(), ["click", "click", "done"], "nothing of A after the cancel, and the half line `cl` is gone");
                assert!(!keep.draining("h1"));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_interrupt_that_does_not_finish_in_a_second_replaces_the_conversation() {
        LocalSet::new()
            .run_until(async {
                let (s, pool, keep) = setup();
                s.interrupt_hangs.set(true);
                let lines = Rc::new(RefCell::new(vec![]));
                s.acts.borrow_mut().extend([Act::WriteThenHang(vec!["click e4\n"]), Act::Write(vec!["done\n"])]);
                let cancel = Cancel::new();
                let a = spawn(&keep, &pool, job(1, Tier::Fast, "A", None), &cancel, &lines);
                while lines.borrow().is_empty() {
                    tokio::task::yield_now().await;
                }
                keep.stop("h1", &cancel);
                assert_eq!(a.await.unwrap(), Outcome::Cancelled);
                assert!(!keep.has("h1"), "a conversation that is still writing is not used again");
                spawn(&keep, &pool, job(2, Tier::Fast, "B", Some("B whole")), &Cancel::new(), &lines).await.unwrap();
                assert_eq!(s.opened.get(), 2);
                assert_eq!(s.events.borrow().last().map(String::as_str), Some("turn:B whole"), "the replacement hears the whole message");
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn changes_go_only_to_a_conversation_that_heard_the_message_before() {
        LocalSet::new()
            .run_until(async {
                let (s, pool, keep) = setup();
                let lines = Rc::new(RefCell::new(vec![]));
                s.acts.borrow_mut().extend([Act::Write(vec!["look\n"]), Act::Write(vec!["look\n"]), Act::Write(vec!["done\n"])]);
                spawn(&keep, &pool, job(1, Tier::Fast, "first", None), &Cancel::new(), &lines).await.unwrap();
                // Message 2 was built, and its turn was dropped before the conversation got it. Message 3 holds only what
                // changed since message 2's list, which this conversation never saw: it is replaced and hears everything.
                spawn(&keep, &pool, job(3, Tier::Fast, "changes", Some("whole")), &Cancel::new(), &lines).await.unwrap();
                assert_eq!((s.opened.get(), s.events.borrow().last().cloned()), (2, Some("turn:whole".to_string())));
                // The new conversation heard message 3, so message 4 goes on in it.
                spawn(&keep, &pool, job(4, Tier::Fast, "more changes", Some("whole again")), &Cancel::new(), &lines).await.unwrap();
                assert_eq!((s.opened.get(), s.events.borrow().last().cloned()), (2, Some("turn:more changes".to_string())));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_conversation_that_heard_less_never_replaces_one_that_heard_more() {
        LocalSet::new()
            .run_until(async {
                let (_, pool, keep) = setup();
                let key = {
                    let (b, m) = pool.active();
                    (b.to_string(), m)
                };
                // A cancelled turn finishes its interrupt after the next turn of the task was kept already.
                keep.put("h1", Kept::new(pool.take(0.0).await.unwrap(), Tier::Fast, key.clone(), Instant::now(), 2, 3));
                keep.put("h1", Kept::new(pool.take(0.0).await.unwrap(), Tier::Fast, key.clone(), Instant::now(), 1, 2));
                assert_eq!(keep.0.borrow().kept["h1"].heard, 3);
                keep.put("h1", Kept::new(pool.take(0.0).await.unwrap(), Tier::Fast, key.clone(), Instant::now(), 3, 4));
                assert_eq!(keep.0.borrow().kept["h1"].heard, 4);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_that_runs_out_of_time_gives_its_whole_lines_and_is_not_kept() {
        LocalSet::new()
            .run_until(async {
                let (s, pool, keep) = setup();
                let lines = Rc::new(RefCell::new(vec![]));
                s.acts.borrow_mut().push_back(Act::WriteThenHang(vec!["click e4\nclick e9\nscr"]));
                let out = spawn(&keep, &pool, job(1, Tier::Fast, "A", None), &Cancel::new(), &lines).await.unwrap();
                assert_eq!(out, Outcome::Ended(Err("model_timeout".into())));
                assert_eq!(*lines.borrow(), ["click", "click"]);
                assert!(!keep.has("h1"));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_conversation_is_replaced_by_its_turns_tokens_model_and_life() {
        assert_eq!((token_limit(200_000), token_limit(32_000), token_limit(1_000_000)), (50_000, 24_000, 50_000));
        LocalSet::new()
            .run_until(async {
                let (s, pool, _) = setup();
                let key = {
                    let (b, m) = pool.active();
                    (b.to_string(), m)
                };
                let kept = |turns: u32| {
                    let (pool, key) = (pool.clone(), key.clone());
                    async move { Kept::new(pool.take(0.0).await.unwrap(), Tier::Fast, key, Instant::now(), turns, 1) }
                };
                let k = kept(3).await;
                assert!(k.fits(Tier::Fast, &key));
                assert!(!k.fits(Tier::Strong, &key), "another tier");
                assert!(!k.fits(Tier::Fast, &("codex".into(), key.1.clone())), "another backend");
                assert!(!kept(MAX_TURNS).await.fits(Tier::Fast, &key), "20 turns");
                // 75% of a small context is less than 50,000.
                s.tokens.set(Some((30_000, 32_000)));
                assert!(!k.fits(Tier::Fast, &key));
                s.tokens.set(Some((20_000, 32_000)));
                assert!(k.fits(Tier::Fast, &key));
                s.tokens.set(Some((50_000, 200_000)));
                assert!(!k.fits(Tier::Fast, &key), "50,000 input tokens");
                s.tokens.set(None);
                s.alive.set(false);
                assert!(!k.fits(Tier::Fast, &key), "its process ended");
                s.alive.set(true);
                let old = Instant::now().checked_sub(MAX_AGE + Duration::from_secs(1)).expect("the clock has run for 15 minutes");
                assert!(!Kept::new(pool.take(0.0).await.unwrap(), Tier::Fast, key.clone(), old, 0, 1).fits(Tier::Fast, &key), "15 minutes");
            })
            .await;
    }
}
