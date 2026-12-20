//! Model sessions for Look: `claude -p` in streaming JSON mode on the user's Claude subscription.
//!
//! Each question gets its own process, so a screenshot is in exactly one conversation and gone when it ends.
//! Processes are started and warmed ahead of time (a tiny first message), so a question never waits for start-up.
//! The CLI must report `apiKeySource: "none"` (the subscription). Every API-key variable is removed from its env.
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::cell::RefCell;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const STRIP_ENV: &[&str] =
    &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX"];

/// `ROBIN_CLAUDE`, then `claude` on PATH, then the usual install places (a login item gets a bare PATH).
pub fn find_claude() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROBIN_CLAUDE").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    path_dirs
        .into_iter()
        .chain([home.join(".local/bin"), home.join(".claude/local"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
}

/// Streaming events of one turn.
pub enum TurnEv<'a> {
    FirstToken,
    Text(&'a str),
}

pub struct Session {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Session {
    pub async fn spawn(claude: &PathBuf, model: &str, system: &str) -> Result<Session, String> {
        Self::spawn_with(claude, model, system, "low").await
    }

    /// As `spawn`, with a reasoning effort (`low`, `medium`, `high`).
    pub async fn spawn_with(claude: &PathBuf, model: &str, system: &str, effort: &str) -> Result<Session, String> {
        let mut cmd = Command::new(claude);
        cmd.args(["-p", "--model", model, "--effort", effort, "--system-prompt", system, "--tools", ""])
            .args(["--settings", "{\"disableAllHooks\":true}", "--strict-mcp-config", "--disable-slash-commands"])
            .args(["--no-session-persistence", "--input-format", "stream-json", "--output-format", "stream-json"])
            .args(["--include-partial-messages", "--verbose"])
            // No CLAUDE.md or project context: only the system prompt, the image and the question.
            .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for k in STRIP_ENV {
            cmd.env_remove(k);
        }
        let mut child = cmd.spawn().map_err(|_| "no_claude".to_string())?;
        let stdin = child.stdin.take().ok_or("no_claude")?;
        let stdout = child.stdout.take().ok_or("no_claude")?;
        Ok(Session { _child: child, stdin, lines: BufReader::new(stdout).lines() })
    }

    /// Sends one user message and streams the reply. Returns the whole text.
    pub async fn turn(&mut self, content: Value, mut on: impl FnMut(TurnEv)) -> Result<String, String> {
        let mut msg = json!({"type": "user", "message": {"role": "user", "content": content}}).to_string();
        msg.push('\n');
        self.stdin.write_all(msg.as_bytes()).await.map_err(|_| "model")?;
        self.stdin.flush().await.map_err(|_| "model")?;
        let mut text = String::new();
        let mut first = true;
        while let Some(line) = self.lines.next_line().await.map_err(|_| "model")? {
            let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
            match ev["type"].as_str() {
                Some("system") if ev["subtype"] == "init" => {
                    if ev["apiKeySource"] != "none" {
                        return Err("api_key".into());
                    }
                }
                Some("stream_event") if ev["event"]["type"] == "content_block_delta" => {
                    if let Some(d) = ev["event"]["delta"]["text"].as_str() {
                        if first {
                            first = false;
                            on(TurnEv::FirstToken);
                        }
                        text.push_str(d);
                        on(TurnEv::Text(&text));
                    }
                }
                Some("result") => {
                    if ev["is_error"] == true {
                        return Err("model".into());
                    }
                    if text.is_empty() {
                        text = ev["result"].as_str().unwrap_or("").to_string();
                    }
                    return Ok(text);
                }
                _ => {}
            }
        }
        Err("model".into())
    }

    /// Starts a process and sends a tiny first message, so the next turn starts hot.
    pub async fn warm(claude: &PathBuf, model: &str, system: &str) -> Result<Session, String> {
        Self::warm_with(claude, model, system, "low", LOOK_WARM).await
    }

    pub async fn warm_with(claude: &PathBuf, model: &str, system: &str, effort: &str, text: &str) -> Result<Session, String> {
        let mut s = Self::spawn_with(claude, model, system, effort).await?;
        s.turn(json!([{"type": "text", "text": text}]), |_| {}).await?;
        Ok(s)
    }
}

const LOOK_WARM: &str = "Warm-up, no screenshot yet. Reply {\"marks\":[],\"say\":\"ok\"}";

/// After this long without a question or a wake word the warm processes are stopped (about 150 MB each).
pub const IDLE_SLEEP_MS: f64 = 600_000.0;

/// Keeps `spares` warmed sessions ready. Single-threaded (robind runs a current-thread runtime).
/// Sleeps (stops them) after IDLE_SLEEP_MS without use, and warms again on the wake word.
#[derive(Clone)]
pub struct Pool {
    inner: Rc<RefCell<PoolInner>>,
}

struct PoolInner {
    claude: Option<PathBuf>,
    model: String,
    system: String,
    effort: String,
    warm: String,
    spares: usize,
    ready: VecDeque<Session>,
    warming: usize,
    last_active: f64,
    asleep: bool,
    /// Bumped on sleep: a warm-up that finishes afterwards is dropped.
    gen: u64,
}

impl Pool {
    pub fn new(model: &str, system: &str, spares: usize, now: f64) -> Self {
        Self::with_claude(find_claude(), model, system, spares, now)
    }

    /// A pool with its own effort and warm-up message (Hands: low for the fast model, medium for the strong one).
    pub fn with_options(model: &str, system: &str, spares: usize, now: f64, effort: &str, warm: &str) -> Self {
        let p = Self::with_claude(find_claude(), model, system, spares, now);
        {
            let mut i = p.inner.borrow_mut();
            i.effort = effort.into();
            i.warm = warm.into();
        }
        p
    }

    fn with_claude(claude: Option<PathBuf>, model: &str, system: &str, spares: usize, now: f64) -> Self {
        let inner = PoolInner {
            claude, model: model.into(), system: system.into(), effort: "low".into(), warm: LOOK_WARM.into(), spares, ready: VecDeque::new(), warming: 0,
            last_active: now, asleep: false, gen: 0,
        };
        Pool { inner: Rc::new(RefCell::new(inner)) }
    }

    /// The wake word was heard: warm up again if asleep.
    pub fn wake(&self, now: f64) {
        {
            let mut i = self.inner.borrow_mut();
            i.last_active = now;
            i.asleep = false;
        }
        self.fill();
    }

    /// Stops the warm processes after IDLE_SLEEP_MS without use. True when it went to sleep now.
    pub fn sleep_if_idle(&self, now: f64) -> bool {
        let mut i = self.inner.borrow_mut();
        if i.asleep || now < i.last_active + IDLE_SLEEP_MS {
            return false;
        }
        i.asleep = true;
        i.gen += 1;
        i.ready.clear(); // kill_on_drop stops each process
        true
    }

    /// When `sleep_if_idle` has work to do.
    pub fn idle_deadline(&self) -> Option<f64> {
        let i = self.inner.borrow();
        (!i.asleep).then_some(i.last_active + IDLE_SLEEP_MS)
    }

    pub fn ready_or_warming(&self) -> usize {
        let i = self.inner.borrow();
        i.ready.len() + i.warming
    }

    pub fn model(&self) -> String {
        self.inner.borrow().model.clone()
    }

    pub fn has_claude(&self) -> bool {
        self.inner.borrow().claude.is_some()
    }

    /// Starts warming sessions until `spares` are ready or warming. Needs a `LocalSet`.
    pub fn fill(&self) {
        let (claude, model, system, effort, warm, n, gen) = {
            let i = self.inner.borrow();
            let Some(c) = i.claude.clone() else { return };
            if i.asleep {
                return;
            }
            let n = i.spares.saturating_sub(i.ready.len() + i.warming);
            (c, i.model.clone(), i.system.clone(), i.effort.clone(), i.warm.clone(), n, i.gen)
        };
        for _ in 0..n {
            self.inner.borrow_mut().warming += 1;
            let me = self.clone();
            let (c, m, s, e, w) = (claude.clone(), model.clone(), system.clone(), effort.clone(), warm.clone());
            tokio::task::spawn_local(async move {
                let r = Session::warm_with(&c, &m, &s, &e, &w).await;
                let mut i = me.inner.borrow_mut();
                i.warming -= 1;
                match r {
                    Ok(s) if i.gen == gen => i.ready.push_back(s),
                    Ok(_) => {} // went to sleep meanwhile: dropped, which stops it
                    Err(e) => eprintln!("robind: look model warm-up failed ({e})"),
                }
            });
        }
    }

    /// A warmed session if one is ready, otherwise a fresh one (slower). Refills in the background.
    pub async fn take(&self, now: f64) -> Result<Session, String> {
        let ready = {
            let mut i = self.inner.borrow_mut();
            i.last_active = now;
            i.asleep = false;
            i.ready.pop_front()
        };
        self.fill();
        if let Some(s) = ready {
            return Ok(s);
        }
        let (claude, model, system, effort) = {
            let i = self.inner.borrow();
            (i.claude.clone().ok_or("no_claude")?, i.model.clone(), i.system.clone(), i.effort.clone())
        };
        Session::spawn_with(&claude, &model, &system, &effort).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_sleeps_after_ten_idle_minutes_and_wakes_on_the_wake_word() {
        let p = Pool::with_claude(None, "haiku", "", 2, 1000.0);
        assert_eq!(p.idle_deadline(), Some(1000.0 + IDLE_SLEEP_MS));
        assert!(!p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS - 1.0));
        assert!(p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS));
        assert!(!p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS * 2.0), "once");
        assert_eq!(p.idle_deadline(), None);
        p.wake(2_000_000.0);
        assert_eq!(p.idle_deadline(), Some(2_000_000.0 + IDLE_SLEEP_MS));
        // without the claude CLI nothing is started
        assert_eq!(p.ready_or_warming(), 0);
    }
}
