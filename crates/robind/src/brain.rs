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
        let mut cmd = Command::new(claude);
        cmd.args(["-p", "--model", model, "--effort", "low", "--system-prompt", system, "--tools", ""])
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
        let mut s = Self::spawn(claude, model, system).await?;
        s.turn(json!([{"type": "text", "text": "Warm-up, no screenshot yet. Reply {\"marks\":[],\"say\":\"ok\"}"}]), |_| {}).await?;
        Ok(s)
    }
}

/// Keeps `spares` warmed sessions ready. Single-threaded (robind runs a current-thread runtime).
#[derive(Clone)]
pub struct Pool {
    inner: Rc<RefCell<PoolInner>>,
}

struct PoolInner {
    claude: Option<PathBuf>,
    model: String,
    system: String,
    spares: usize,
    ready: VecDeque<Session>,
    warming: usize,
}

impl Pool {
    pub fn new(model: &str, system: &str, spares: usize) -> Self {
        let inner = PoolInner { claude: find_claude(), model: model.into(), system: system.into(), spares, ready: VecDeque::new(), warming: 0 };
        Pool { inner: Rc::new(RefCell::new(inner)) }
    }

    pub fn model(&self) -> String {
        self.inner.borrow().model.clone()
    }

    pub fn has_claude(&self) -> bool {
        self.inner.borrow().claude.is_some()
    }

    /// Starts warming sessions until `spares` are ready or warming. Needs a `LocalSet`.
    pub fn fill(&self) {
        let (claude, model, system, n) = {
            let i = self.inner.borrow();
            let Some(c) = i.claude.clone() else { return };
            (c, i.model.clone(), i.system.clone(), i.spares.saturating_sub(i.ready.len() + i.warming))
        };
        for _ in 0..n {
            self.inner.borrow_mut().warming += 1;
            let me = self.clone();
            let (c, m, s) = (claude.clone(), model.clone(), system.clone());
            tokio::task::spawn_local(async move {
                let r = Session::warm(&c, &m, &s).await;
                let mut i = me.inner.borrow_mut();
                i.warming -= 1;
                match r {
                    Ok(s) => i.ready.push_back(s),
                    Err(e) => eprintln!("robind: look model warm-up failed ({e})"),
                }
            });
        }
    }

    /// A warmed session if one is ready, otherwise a fresh one (slower). Refills in the background.
    pub async fn take(&self) -> Result<Session, String> {
        let ready = self.inner.borrow_mut().ready.pop_front();
        self.fill();
        if let Some(s) = ready {
            return Ok(s);
        }
        let (claude, model, system) = {
            let i = self.inner.borrow();
            (i.claude.clone().ok_or("no_claude")?, i.model.clone(), i.system.clone())
        };
        Session::spawn(&claude, &model, &system).await
    }
}
