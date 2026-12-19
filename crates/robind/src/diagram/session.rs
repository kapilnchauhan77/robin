//! One warm, streaming `claude -p` process on the user's subscription. Each turn goes in as a stream-json user
//! message. Text deltas come back as events, tagged with the session number.
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::UnboundedSender;

pub const SYSTEM: &str = r#"You draw a live diagram of a conversation. "Heard:" is what was just said. A piece starting with "…" continues the one before.
Reply only with JSON lines, one op per line, no other text:
{"node":{"id":"api","label":"API Gateway","kind":"box","group":"backend"}}  add a node, or change one (id + changed fields)
{"del":"api"}  remove a node and its arrows
{"edge":{"from":"web","to":"api"}}  arrow the way requests or data flow; add "label" only if not obvious
{"unedge":{"from":"web","to":"api"}}  remove an arrow
{"group":{"id":"backend","label":"Backend"}}  name a group; nodes join with "group"
{"title":"Photo Sharing App"}  the whole system being designed
{"skip":true}  nothing to draw
kind: box (service, step), actor (person, client app), store (database, cache, queue, bucket), decision (yes/no), note.
Rules:
- Small talk or anything off the subject: {"skip":true} only.
- Draw the parts and how they connect. The whole system is the title, never a node. Never draw the meeting or the speakers.
- One node per thing: reuse its id, never add a near-duplicate.
- Corrections: unedge the wrong arrow, edge the right one. Rename: same id, new label. Dropped: del.
- Draw at once what a piece makes clear, even if the sentence is unfinished. Skip only a cut-off last word.
- Labels 1-3 words, Title Case. At most 6 ops, nodes before their arrows.
- "Complete: ..." repeats a sentence whose start you heard: fix what you drew from it and add the rest. Never draw anything twice."#;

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
    pub fn label(self) -> &'static str {
        match self {
            Problem::SignIn => "Claude: sign in needed",
            Problem::Limit => "Claude limit reached",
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

/// The user message for one turn.
pub fn user_message(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}}).to_string() + "\n"
}

/// Finds the `claude` CLI: $ROBIN_CLAUDE, the usual install places, then PATH.
pub fn find_claude() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROBIN_CLAUDE") {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut cands = vec![
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        cands.extend(std::env::split_paths(&path).map(|d| d.join("claude")));
    }
    cands.into_iter().find(|p| p.is_file())
}

pub struct Session {
    pub id: u64,
    child: Child,
    stdin: ChildStdin,
}

impl Session {
    /// Starts the CLI. Events go to `tx` tagged with `id`. `cwd` should be a directory with no CLAUDE.md.
    pub fn spawn(id: u64, claude: &Path, model: &str, cwd: &Path, tx: UnboundedSender<(u64, Event)>) -> std::io::Result<Session> {
        let mut cmd = Command::new(claude);
        cmd.args(["-p", "--model", model, "--effort", "low", "--system-prompt", SYSTEM, "--tools", ""])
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
        let home = std::env::var("HOME").unwrap_or_default();
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{path}:{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"));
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
        Ok(Session { id, child, stdin })
    }

    /// Asks for the account (answered with `Event::Account`). Nothing is billed.
    pub async fn initialize(&mut self) -> std::io::Result<()> {
        self.stdin.write_all(format!("{INITIALIZE}\n").as_bytes()).await?;
        self.stdin.flush().await
    }

    pub async fn send(&mut self, text: &str) -> std::io::Result<()> {
        self.stdin.write_all(user_message(text).as_bytes()).await?;
        self.stdin.flush().await
    }

    pub fn kill(mut self) {
        let _ = self.child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn message_shape() {
        let m: Value = serde_json::from_str(user_message("Heard: hi").trim()).unwrap();
        assert_eq!(m["type"], "user");
        assert_eq!(m["message"]["content"][0]["text"], "Heard: hi");
    }
}
