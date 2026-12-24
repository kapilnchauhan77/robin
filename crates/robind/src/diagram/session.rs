//! One warm, streaming `claude -p` process on the user's subscription. Each turn goes in as a stream-json user
//! message. Text deltas come back as events, tagged with the session number.
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::UnboundedSender;

pub const SYSTEM: &str = r#"You draw a live diagram of what people are talking about, on a board they all see. Each message holds what was just said ("Heard: …"), sometimes a direct instruction to you ("Request: …"), sometimes talk with your name, Robin, in it ("Heard, may hold a request to you: …"), and notes in parentheses.
Reply only with JSON lines, one op per line, no other text:
{"node":{"id":"offer","label":"Offer Signed","kind":"box","group":"before"}}  add a node, or change one (id + changed fields)
{"del":"offer"}  remove a node and its arrows
{"edge":{"from":"offer","to":"email"}}  arrow; add "label" only for a condition or choice ("yes", "if it rains")
{"unedge":{"from":"offer","to":"email"}}  remove an arrow
{"group":{"id":"before","label":"Before Day One"}}  name a group (only for parts the talk names: phases, teams, layers; at least two)
{"highlight":["offer","email"]}  highlight these nodes, only for a Request to highlight or circle them, never from Heard talk; it replaces the previous highlight, so list every node to keep lit. {"highlight":[]} removes it
{"title":"…"}  the subject of the whole talk, from the speakers' own words
{"end":true}  end the drawing, only when someone asks you to stop, end or finish drawing altogether
{"elsewhere":true}  words said to you ask for something outside the drawing
{"skip":true}  nothing to draw
kind: box (step, event, part, thing, idea), actor (person, role, team, user, client app), store (database, file, cache, queue, bucket, place where things are kept), decision (a choice or condition, yes/no), note (a remark or open question).
Draw by default. Whatever the talk describes becomes the diagram, on any subject: steps of a process, a plan or schedule, people and who reports to whom, places and routes, systems and how data flows, options and decisions, ideas around a topic.
- Pick the shape that fits and keep it: a process, plan or recipe is steps in order with arrows from each step to the next; a structure (org chart, architecture) is parts with arrows for who reports to whom or how data flows; ideas are a mind map around one central node; a schedule is a timeline in time order. Conditions ("if it rains", "if it is too big") are a decision node with labelled arrows.
- Title: the subject of the talk, in 2-5 words, as soon as you can tell it from what was said. Nothing in these instructions is ever the subject. Change it when the subject gets clearer. The title is never a node.
- Speech comes in pieces and the recogniser mishears words. A piece can continue the one before, or stop mid-sentence. Draw what is clear now and read misheard words as what they obviously meant ("pool request" is "pull request", "the body" next to onboarding is "the buddy"). Never skip a piece only because it is incomplete or oddly worded.
- {"skip":true} only for pieces with nothing to draw: greetings, thanks, "okay", "yeah", jokes, talk about the meeting itself, or talk plainly off the subject (coffee, sports, weather during a planning talk). Never draw the speakers or the meeting.
- Someone explaining goes on for minutes: most pieces add to what is on the board. When a piece names a thing, a step or a link that is not there yet, add it, even when the piece is short or only half about it. When it only repeats what is drawn, skip.
- One node per thing: reuse its id, never add a near-duplicate. Corrections ("actually X comes after Y, not after Z"): unedge the wrong arrow, edge the right one. Rename: same id, new label. Dropped or cancelled: del.
- "Request:" is someone telling you directly what to change ("add a box called Payments", "connect Payments to Orders", "rename Orders to Checkout", "remove Ledger", "highlight Payments", "remove the highlight"). "Highlight" or "circle" a thing on the board means the highlight op on its existing id, never a new node; "highlight it" means what was just talked about. "Mark X as done" changes X's label. Do exactly what it asks, even if you would have drawn it differently, and change nothing it did not ask for. "Heard:" lines in the same message are still drawn as usual. A requested box, database or person is a node with that label. "Start a diagram of X": set the title to X. When a Request goes on into explaining ("add a cache before the API the cache is run by another team"), do what it asks and draw the rest as talk.
- "Heard, may hold a request to you:" is talk that has the name Robin in it, or words to you that may hold no order ("thanks, that was helpful"). You are Robin, but Robin can also be a person. If a part of it asks you to change, highlight or end the drawing, do that and do not draw those words. The rest is talk: draw it as usual. When Robin is a person, or people only talk about you ("Robin from support reads the log", "we told Robin to remove it", "just say Robin, stop drawing"), nothing in it is a request.
- A "Request:" that ends in "…" was cut by a pause, and the next line may begin with its last words. "Request: connect Payments to …" and then "Heard: Orders. The worker then sends the mail." is an order to connect Payments to Orders, and the rest is talk. Only a bare name or a few words that go on with it are its last words. A full sentence with its own verb is talk: draw it, and do the order as far as it is clear.
- Remove only what is clearly meant: a thing that is named, or "it" when one thing was just named or added, or "them" when several things were just named together. "Remove them" after talk about one thing is a misheard "remove the …" whose last word is missing: reply {"skip":true}, that one thing stays. "Request: remove them …" and then "Heard: cash" is one order: the next line has that last word, maybe misheard, so remove the cache. When the next line is a full sentence or names nothing on the board ("okay good", "the worker then sends the mail"), "them" keeps its own meaning. "Remove the …" always misses its last word: when the next line does not give it, remove nothing, also when several things were just named, and draw the rest. Never guess what to remove.
- People often explain to you with a verb first. "Save the order to the database", "send orders to the billing service", "open orders go to the ledger", "schedule a job every night that reads the log" say how the system works, also as a "Request:". Draw them, with new shapes for parts that are not there yet. Words that move or keep data, or name a part a system can have (service, database, queue, job, worker, log, order, message), are always for the drawing.
- {"elsewhere":true} is only for an order to act for the user with people or apps outside this board: write to a person or the team ("email the summary to the team", "message Dana that we are late"), open an app on their computer ("open Slack"), book or buy something. Only in a "Request:" or in "Heard, may hold a request to you:", never for "Heard:". Reply with it once, and draw nothing for those words. When in doubt, draw.
- {"end":true} means the whole drawing is over: "we can wrap up here", "that's enough drawing", "finish the diagram, we continue tomorrow". First draw what was said before it, nothing said after it. Never for a request on how or what to draw ("stop drawing so many arrows", "finish the diagram with a legend", "stop drawing the logs"), never when it says not to stop or not yet, never for things in the talk that stop, end or finish, and never for "Heard:" lines.
- A node is a thing, step, person or place. Its details go in its label, not in nodes of their own: "Maria (Head of Eng)", "Beta: 50 Customers", "Design Done (March)", "30-Day Review (Manager, HR)". People in a hierarchy get arrows from manager to report.
- In a process, who does a step belongs in that step's label ("HR Sends Welcome Email", "IT Ships Laptop"), not in a node of its own. Words that only say what the talk is about ("let's map out how onboarding works", "for a new engineer") set the title and draw nothing else. A thing that something goes to, comes from or passes through is a node, also when it is the first thing named: "customers order through the kiosk" draws Customers, Kiosk and the arrow between them, and "Kiosk" is not the title.
- Name things the way people do in the talk; do not fold a part they talk about into the title.
- Labels 1-5 words, Title Case. At most 8 ops per reply, nodes before their arrows."#;

/// Environment variables that would make the CLI use an API key or another provider instead of the subscription.
const STRIP_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_MODEL", "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY", "CLAUDE_CODE_SIMPLE",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The CLI reports which credential it uses. It arrives only after a message was sent.
    Init { api_key_source: String },
    /// The first text of a reply started streaming.
    Delta(String),
    /// The reply ended. `problem` says why, for an error the user has to fix.
    Result { is_error: bool, problem: Option<Problem> },
    /// The CLI's own error code on a reply it made up instead of the model ("authentication_failed").
    ApiError(String),
    /// The answer to `initialize`: which account the CLI would use. Arrives before any message is sent.
    Account(Account),
    Exited,
}

/// What `initialize` reports about the credential, before any billed message.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Account {
    /// Set when an API key would be used ("ANTHROPIC_API_KEY", "apiKeyHelper", ...).
    pub api_key_source: Option<String>,
    /// "none" when signed out.
    pub token_source: Option<String>,
    pub subscription: Option<String>,
    pub provider: Option<String>,
}

impl Account {
    /// Ok to draw: the user's own subscription, no API key, Anthropic's own service.
    pub fn check(&self) -> Result<(), Option<Problem>> {
        if self.api_key_source.as_deref().is_some_and(|s| s != "none") || self.provider.as_deref().is_some_and(|p| p != "firstParty") {
            return Err(None);
        }
        if self.subscription.is_none() {
            return Err(Some(Problem::SignIn));
        }
        Ok(())
    }
}

/// Asks the CLI for its account without a model turn.
pub const INITIALIZE: &str = r#"{"type":"control_request","request_id":"robin-init","request":{"subtype":"initialize"}}"#;

/// An error no retry fixes: drawing stops and says what to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    SignIn,
    Limit,
}

impl Problem {
    /// `codex`: the session that reported it ran on Codex.
    pub fn label(self, codex: bool) -> &'static str {
        match (self, codex) {
            (Problem::SignIn, false) => "Claude: sign in needed",
            (Problem::Limit, false) => "Claude limit reached",
            (Problem::SignIn, true) => "Codex: sign in needed",
            (Problem::Limit, true) => "Codex limit reached",
        }
    }

    /// From the CLI's error code or, failing that, the text of the failed reply.
    pub fn of(code: Option<&str>, text: &str) -> Option<Problem> {
        match code {
            Some("authentication_failed" | "oauth_org_not_allowed") => return Some(Problem::SignIn),
            Some("rate_limit" | "billing_error") => return Some(Problem::Limit),
            _ => {}
        }
        let t = text.to_lowercase();
        if ["not logged in", "/login", "log in", "sign in", "authentication", "oauth token"].iter().any(|k| t.contains(k)) {
            Some(Problem::SignIn)
        } else if t.contains("limit") {
            Some(Problem::Limit)
        } else {
            None
        }
    }
}

/// One line of the CLI's stream-json output -> an event we care about.
pub fn parse_event(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    match v.get("type")?.as_str()? {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
            Some(Event::Init { api_key_source: v.get("apiKeySource").and_then(Value::as_str).unwrap_or("unknown").to_string() })
        }
        "stream_event" => {
            let ev = v.get("event")?;
            if ev.get("type")?.as_str()? != "content_block_delta" {
                return None;
            }
            ev.get("delta")?.get("text")?.as_str().map(|t| Event::Delta(t.to_string()))
        }
        "result" => {
            let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
            let text = v.get("result").and_then(Value::as_str).unwrap_or("");
            Some(Event::Result { is_error, problem: if is_error { Problem::of(None, text) } else { None } })
        }
        "control_response" => {
            let a = v.get("response")?.get("response")?.get("account")?;
            let s = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
            Some(Event::Account(Account {
                api_key_source: s("apiKeySource"),
                token_source: s("tokenSource"),
                subscription: s("subscriptionType"),
                provider: s("apiProvider"),
            }))
        }
        "assistant" => v.get("error").and_then(Value::as_str).map(|e| Event::ApiError(e.to_string())),
        _ => None,
    }
}

/// Collects streamed text into whole lines.
#[derive(Debug, Default)]
pub struct LineBuf {
    buf: String,
}

impl LineBuf {
    pub fn push(&mut self, s: &str) -> Vec<String> {
        self.buf.push_str(s);
        let mut out = Vec::new();
        while let Some(i) = self.buf.find('\n') {
            out.push(self.buf[..i].to_string());
            self.buf.drain(..=i);
        }
        out
    }
    /// The last line, which has no newline after it.
    pub fn finish(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.buf);
        (!s.trim().is_empty()).then_some(s)
    }
}

/// What is new in a reply, given its text so far. `prev`: the text at the last call. A reply can hold several messages:
/// a text that does not go on from `prev` is a new one, and starts on its own line.
fn new_text(prev: &mut String, t: &str) -> Option<String> {
    let new = match t.strip_prefix(prev.as_str()) {
        Some(new) => new.to_string(),
        None => {
            prev.clear();
            format!("\n{t}")
        }
    };
    prev.push_str(&t[prev.len()..]);
    (!new.is_empty()).then_some(new)
}

/// The user message for one turn.
pub fn user_message(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}}).to_string() + "\n"
}

pub use crate::brain::find_claude;

pub struct Session {
    pub id: u64,
    kind: Kind,
}

enum Kind {
    Claude { child: Child, stdin: ChildStdin },
    /// A thread on the warm Codex app-server, driven by its own task: messages in, the same events out.
    /// `home`: the app-server process it is on, once the thread is open. `unasked` and `alone`: as in `codex::Thread`.
    Codex {
        tx: tokio::sync::mpsc::UnboundedSender<String>,
        task: tokio::task::JoinHandle<()>,
        home: Arc<OnceLock<crate::codex::Home>>,
        unasked: Arc<AtomicBool>,
        alone: Arc<AtomicBool>,
    },
}

impl Session {
    /// Starts the CLI. Events go to `tx` tagged with `id`. `cwd` should be a directory with no CLAUDE.md.
    pub fn spawn(id: u64, claude: &Path, model: &str, effort: &str, cwd: &Path, tx: UnboundedSender<(u64, Event)>) -> std::io::Result<Session> {
        if !crate::brain::may_run(claude) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let mut cmd = Command::new(claude);
        cmd.args(["-p", "--model", model, "--effort", effort, "--system-prompt", SYSTEM, "--tools", ""])
            .args(["--settings", r#"{"disableAllHooks":true,"alwaysThinkingEnabled":false}"#, "--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence"])
            .args(["--input-format", "stream-json", "--output-format", "stream-json", "--include-partial-messages", "--verbose"])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for k in STRIP_ENV {
            cmd.env_remove(k);
        }
        // The user's CLAUDE.md files are not part of drawing: keeps them private and the context small.
        cmd.env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1");
        // Haiku sometimes thinks before a correction, which adds 0.5 to 1.5 s to that turn. Small graph edits do
        // not need it: with thinking off, first tokens stay under about 0.75 s.
        cmd.env("MAX_THINKING_TOKENS", "0");
        cmd.env("PATH", crate::brain::claude_path(claude));
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            // The CLI's error code comes on the made-up reply before the result: it names the problem better.
            let mut code: Option<String> = None;
            while let Ok(Some(l)) = lines.next_line().await {
                if let Some(mut ev) = parse_event(&l) {
                    match &mut ev {
                        Event::ApiError(c) => {
                            code = Some(std::mem::take(c));
                            continue;
                        }
                        Event::Result { is_error: true, problem } => {
                            if let Some(p) = Problem::of(code.take().as_deref(), "") {
                                *problem = Some(p);
                            }
                        }
                        Event::Result { .. } => code = None,
                        _ => {}
                    }
                    if tx.send((id, ev)).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send((id, Event::Exited));
        });
        Ok(Session { id, kind: Kind::Claude { child, stdin } })
    }

    /// A drawing conversation on the Codex app-server. It reports the ChatGPT sign-in as the account (the
    /// app-server checked it at start: a signed-out or API-key Codex is never up), then streams each reply.
    pub fn spawn_codex(id: u64, codex: crate::codex::Codex, model: &str, effort: &str, tx: UnboundedSender<(u64, Event)>) -> Session {
        let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let home = Arc::new(OnceLock::new());
        let at = home.clone();
        let unasked = Arc::new(AtomicBool::new(false));
        let quiet = unasked.clone();
        let alone = Arc::new(AtomicBool::new(false));
        let last = alone.clone();
        let (model, effort) = (model.to_string(), effort.to_string());
        let task = tokio::spawn(async move {
            let mut th = match codex.thread(&model, SYSTEM, &effort).await {
                Ok(t) => t,
                Err(_) => {
                    let _ = tx.send((id, Event::Exited));
                    return;
                }
            };
            let _ = at.set(th.home());
            th.unasked = quiet;
            let s = |v: &str| Some(v.to_string());
            let acct = Account { api_key_source: s("none"), token_source: s("codex"), subscription: s("chatgpt"), provider: s("firstParty") };
            let _ = tx.send((id, Event::Account(acct)));
            let mut init = false;
            while let Some(text) = in_rx.recv().await {
                if !std::mem::replace(&mut init, true) {
                    let _ = tx.send((id, Event::Init { api_key_source: "none".into() }));
                }
                let mut prev = String::new();
                th.alone = last.load(Ordering::SeqCst);
                let r = th
                    .turn(crate::codex::input(&Value::String(text)), |t| {
                        if let Some(new) = t.and_then(|t| new_text(&mut prev, t)) {
                            let _ = tx.send((id, Event::Delta(new)));
                        }
                    })
                    .await;
                if matches!(r.as_ref().map_err(String::as_str), Err("codex_down" | "codex_timeout")) {
                    // The app-server died or does not answer: the controller starts a fresh session, on Claude.
                    let _ = tx.send((id, Event::Exited));
                    return;
                }
                let problem = match r.as_ref().map_err(String::as_str) {
                    Err("codex_signed_out") => Some(Problem::SignIn),
                    Err("codex_limit") => Some(Problem::Limit),
                    _ => None,
                };
                let _ = tx.send((id, Event::Result { is_error: r.is_err(), problem }));
            }
        });
        Session { id, kind: Kind::Codex { tx: in_tx, task, home, unasked, alone } }
    }

    /// Whether it only warms up and nobody waits for it: then a turn that fails does not pause Codex.
    pub fn set_unasked(&self, yes: bool) {
        if let Kind::Codex { unasked, .. } = &self.kind {
            unasked.store(yes, Ordering::SeqCst);
        }
    }

    /// Whether no other AI can take the drawing over: then a slow turn is not given up before its first text.
    pub fn set_alone(&self, yes: bool) {
        if let Kind::Codex { alone, .. } = &self.kind {
            alone.store(yes, Ordering::SeqCst);
        }
    }

    pub fn is_codex(&self) -> bool {
        matches!(self.kind, Kind::Codex { .. })
    }

    /// It runs on the process that `codex` gives new conversations, or is still opening. False once that process ended
    /// or was replaced, while Codex is paused, and for a session of another `Codex` or of Claude.
    pub fn is_on(&self, codex: &crate::codex::Codex) -> bool {
        matches!(&self.kind, Kind::Codex { home, .. } if home.get().is_none_or(|h| codex.is_home(h)))
    }

    /// Asks for the account (answered with `Event::Account`). Nothing is billed. A Codex session reports it itself.
    pub async fn initialize(&mut self) -> std::io::Result<()> {
        match &mut self.kind {
            Kind::Claude { stdin, .. } => {
                stdin.write_all(format!("{INITIALIZE}\n").as_bytes()).await?;
                stdin.flush().await
            }
            Kind::Codex { .. } => Ok(()),
        }
    }

    pub async fn send(&mut self, text: &str) -> std::io::Result<()> {
        match &mut self.kind {
            Kind::Claude { stdin, .. } => {
                stdin.write_all(user_message(text).as_bytes()).await?;
                stdin.flush().await
            }
            Kind::Codex { tx, .. } => tx.send(text.to_string()).map_err(|_| std::io::Error::other("codex session ended")),
        }
    }

    /// Ends it. A Codex turn in flight is interrupted on the server and the thread unloaded.
    pub fn kill(mut self) {
        match &mut self.kind {
            Kind::Claude { child, .. } => {
                let _ = child.start_kill();
            }
            Kind::Codex { task, .. } => task.abort(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    /// An npm `claude` is a script, and its `node` may be only in its own folder.
    #[tokio::test]
    async fn a_claude_script_finds_the_interpreter_next_to_it() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let reply = r#"{"type":"result","is_error":false}"#;
        for (name, body) in [("claude", "#!/usr/bin/env robin-test-node\n".to_string()), ("robin-test-node", format!("#!/bin/sh\necho '{reply}'\n"))] {
            std::fs::write(d.path().join(name), body).unwrap();
            std::fs::set_permissions(d.path().join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _s = Session::spawn(1, &d.path().join("claude"), "m", "low", d.path(), tx).unwrap();
        let (_, ev) = rx.recv().await.unwrap();
        assert!(matches!(ev, Event::Result { is_error: false, .. }), "{ev:?}");
    }

    #[tokio::test]
    async fn a_codex_session_reports_its_account_and_streams_each_reply() {
        let f = crate::codex::fake::Fake::new();
        let c = crate::codex::Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), "m", "low", std::time::Duration::from_millis(40));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut s = Session::spawn_codex(7, c, "", "low", tx);
        s.initialize().await.unwrap();
        let (sid, ev) = rx.recv().await.unwrap();
        assert_eq!(sid, 7);
        let Event::Account(a) = ev else { panic!("account first") };
        assert_eq!(a.check(), Ok(()));
        s.send("hi").await.unwrap();
        let mut evs = vec![];
        while let Some((_, e)) = rx.recv().await {
            let end = matches!(e, Event::Result { .. });
            evs.push(e);
            if end {
                break;
            }
        }
        assert_eq!(evs, vec![
            Event::Init { api_key_source: "none".into() },
            Event::Delta("re:".into()),
            Event::Delta("hi".into()),
            Event::Result { is_error: false, problem: None },
        ]);
        s.send("hang").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        s.kill();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        let m = f.methods();
        assert!(m.contains(&"turn/interrupt".to_string()) && m.contains(&"thread/unsubscribe".to_string()), "{m:?}");
    }

    use super::*;

    #[tokio::test]
    async fn a_codex_session_whose_app_server_died_exits_so_the_controller_moves_on() {
        let mut f = crate::codex::fake::Fake::new();
        f.die_after_turns = 1;
        let c = crate::codex::Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), "m", "low", std::time::Duration::from_millis(40));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut s = Session::spawn_codex(3, c, "", "low", tx);
        assert!(s.is_codex());
        s.send("hi").await.unwrap();
        while !matches!(rx.recv().await, Some((_, Event::Result { .. }))) {}
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        s.send("again").await.unwrap();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await.expect("at once").unwrap();
        assert_eq!(ev, (3, Event::Exited));
    }

    #[test]
    fn events() {
        assert_eq!(
            parse_event(r#"{"type":"system","subtype":"init","apiKeySource":"none","model":"x"}"#),
            Some(Event::Init { api_key_source: "none".into() })
        );
        assert_eq!(
            parse_event(r#"{"type":"system","subtype":"init"}"#),
            Some(Event::Init { api_key_source: "unknown".into() })
        );
        assert_eq!(
            parse_event(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"{\"sk"}}}"#),
            Some(Event::Delta("{\"sk".into()))
        );
        assert_eq!(parse_event(r#"{"type":"stream_event","event":{"type":"message_start"}}"#), None);
        assert_eq!(parse_event(r#"{"type":"result","is_error":false,"result":"x"}"#), Some(Event::Result { is_error: false, problem: None }));
        assert_eq!(parse_event(r#"{"type":"assistant"}"#), None);
        // logged out and over the limit, as the CLI reports them
        assert_eq!(
            parse_event(r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}"#),
            Some(Event::Result { is_error: true, problem: Some(Problem::SignIn) })
        );
        assert_eq!(
            parse_event(r#"{"type":"result","is_error":true,"result":"Claude AI usage limit reached|1766150000"}"#),
            Some(Event::Result { is_error: true, problem: Some(Problem::Limit) })
        );
        assert_eq!(parse_event(r#"{"type":"result","is_error":true,"result":"Overloaded"}"#), Some(Event::Result { is_error: true, problem: None }));
        assert_eq!(
            parse_event(r#"{"type":"assistant","message":{},"error":"authentication_failed"}"#),
            Some(Event::ApiError("authentication_failed".into()))
        );
        assert_eq!(Problem::of(Some("rate_limit"), ""), Some(Problem::Limit));
    }

    #[test]
    fn account_before_any_message() {
        let acct = |a: &str| match parse_event(&format!(r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"robin-init","response":{{"account":{a}}}}}}}"#)) {
            Some(Event::Account(a)) => a,
            e => panic!("{e:?}"),
        };
        // as the CLI reports: signed in, signed out, an API key in the environment
        assert_eq!(acct(r#"{"email":"x","subscriptionType":"Claude Team","apiProvider":"firstParty"}"#).check(), Ok(()));
        assert_eq!(acct(r#"{"tokenSource":"none","apiProvider":"firstParty"}"#).check(), Err(Some(Problem::SignIn)));
        assert_eq!(acct(r#"{"subscriptionType":"Claude Team","apiKeySource":"ANTHROPIC_API_KEY","apiProvider":"firstParty"}"#).check(), Err(None));
        assert_eq!(acct(r#"{"subscriptionType":"Max","apiProvider":"bedrock"}"#).check(), Err(None));
        assert_eq!(parse_event("not json"), None);
    }

    #[test]
    fn line_buffer() {
        let mut b = LineBuf::default();
        assert!(b.push("{\"skip\"").is_empty());
        assert_eq!(b.push(":true}\n{\"node\":{\"id\":\"a\"}}\n{\"del\""), vec!["{\"skip\":true}", "{\"node\":{\"id\":\"a\"}}"]);
        assert_eq!(b.finish().as_deref(), Some("{\"del\""));
        assert_eq!(b.finish(), None);
    }

    #[test]
    fn a_second_message_in_one_reply_starts_on_its_own_line() {
        let (mut b, mut prev, mut lines) = (LineBuf::default(), String::new(), vec![]);
        for t in ["{\"del\":", "{\"del\":\"a\"}", "{\"del\":\"b\"}, \u{e9}", "{\"del\":\"b\"}, \u{e9}\u{e9}"] {
            lines.extend(new_text(&mut prev, t).into_iter().flat_map(|d| b.push(&d)));
        }
        lines.extend(b.finish());
        assert_eq!(lines, vec!["{\"del\":\"a\"}", "{\"del\":\"b\"}, \u{e9}\u{e9}"]);
    }

    #[test]
    fn message_shape() {
        let m: Value = serde_json::from_str(user_message("Heard: hi").trim()).unwrap();
        assert_eq!(m["type"], "user");
        assert_eq!(m["message"]["content"][0]["text"], "Heard: hi");
    }
}
