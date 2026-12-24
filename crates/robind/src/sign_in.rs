//! Whether Codex and Claude have an account, and their own sign-in, for the settings window.
//!
//! Both run the AI's own program. What it prints may name an account, so it is read for a few fixed words and dropped:
//! never logged, never passed on.
use crate::agents::Group;
use crate::settings::{Ai, AiStatus};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::time::Instant;

/// The longest a check may take.
pub const CHECK_LIMIT: Duration = Duration::from_secs(5);
/// The same for the check that decides whether a sign-in worked: a program that is only slow on a busy Mac would make a
/// new account look like a failure.
pub const CHECK_AFTER_LIMIT: Duration = Duration::from_secs(20);
/// The longest a sign-in may take: the user has a browser window to go through.
pub const SIGN_IN_LIMIT: Duration = Duration::from_secs(300);

/// What Robin knows about an AI's account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account {
    SignedIn,
    SignedOut,
    /// Signed in with an API key, which Robin does not use.
    ApiKey,
    NotInstalled,
    /// No answer in time, or one Robin does not know. Never taken for signed in.
    Unknown,
}

impl From<Account> for AiStatus {
    fn from(a: Account) -> AiStatus {
        match a {
            Account::SignedIn => AiStatus::Ready,
            Account::SignedOut => AiStatus::SignedOut,
            Account::ApiKey => AiStatus::ApiKey,
            Account::NotInstalled => AiStatus::NotInstalled,
            Account::Unknown => AiStatus::Unknown,
        }
    }
}

/// What the AI's program gets from robind: its own environment, with this PATH and without `remove`.
#[derive(Debug, Clone, Default)]
pub struct RunEnv {
    pub path: OsString,
    pub remove: Vec<String>,
}

/// The AI's own program as robind finds it, and what it gets.
pub fn program(ai: Ai) -> (Option<PathBuf>, RunEnv) {
    let (program, env): (_, fn(&Path) -> RunEnv) = match ai {
        Ai::Codex => (crate::codex::find_codex(), crate::codex::account_env),
        Ai::Claude => (crate::brain::find_claude(), crate::brain::account_env),
    };
    let env = program.as_deref().map(env).unwrap_or_default();
    (program, env)
}

/// The program in its own process group (both are often a wrapper whose child does the work), with nothing to read.
fn command(program: &Path, args: &[&str], env: &RunEnv) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).env("PATH", &env.path).stdin(Stdio::null()).kill_on_drop(true).process_group(0);
    for k in &env.remove {
        cmd.env_remove(k);
    }
    cmd
}

fn group(child: &Child) -> Group {
    Group(child.id().and_then(|p| i32::try_from(p).ok()))
}

/// Asks the AI's own program whether it is signed in, for at most `limit`. `program` is None when it is not installed.
pub async fn check(ai: Ai, program: Option<&Path>, env: &RunEnv, limit: Duration) -> Account {
    let Some(program) = program else { return Account::NotInstalled };
    let args: &[&str] = match ai {
        Ai::Codex => &["login", "status"],
        Ai::Claude => &["auth", "status", "--json"],
    };
    let child = match command(program, args, env).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Account::NotInstalled,
        Err(_) => return Account::Unknown,
    };
    let kill = group(&child);
    let out = child.wait_with_output();
    tokio::pin!(out);
    // Declared after `out`, so dropped before it: the group ends while its first process still holds the group's id.
    let mut kill = kill;
    let Ok(Ok(out)) = tokio::time::timeout(limit, &mut out).await else { return Account::Unknown };
    kill.0 = None;
    match ai {
        // Codex answers on stderr.
        Ai::Codex => codex_account(&format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))),
        Ai::Claude => claude_account(&String::from_utf8_lossy(&out.stdout)),
    }
}

/// `codex login status`. Its other ways to sign in (an access token, Amazon Bedrock) are not ones Robin knows.
fn codex_account(text: &str) -> Account {
    text.lines()
        .find_map(|l| match l.trim() {
            "Not logged in" => Some(Account::SignedOut),
            l if l.starts_with("Logged in using ChatGPT") => Some(Account::SignedIn),
            // The words of older versions, then of newer ones.
            l if l.starts_with("Logged in using an API key") || l.starts_with("API key configured") => Some(Account::ApiKey),
            _ => None,
        })
        .unwrap_or(Account::Unknown)
}

/// `claude auth status --json`.
fn claude_account(text: &str) -> Account {
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_default();
    match (v["loggedIn"].as_bool(), v["authMethod"].as_str()) {
        (Some(false), _) => Account::SignedOut,
        (Some(true), Some("claude.ai" | "oauth_token")) => Account::SignedIn,
        (Some(true), Some("api_key" | "api_key_helper")) => Account::ApiKey,
        _ => Account::Unknown,
    }
}

/// How a sign-in ended. It says nothing about the account: run [`check`], then [`done_code`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The program ended by itself, whatever its exit code.
    Finished,
    Cancelled,
    Timeout,
}

/// `settings_done.code` of a sign-in (None: it worked). The check decides: an account that is there counts, also when
/// the user pressed Cancel a moment too late.
pub fn done_code(end: End, account: Account) -> Option<&'static str> {
    match (account, end) {
        (Account::SignedIn, _) => None,
        (_, End::Cancelled) => Some("cancelled"),
        (_, End::Timeout) => Some("timeout"),
        (Account::NotInstalled, End::Finished) => Some("not_installed"),
        // Not a failure: the next question tells.
        (Account::Unknown, End::Finished) => Some("unknown"),
        (_, End::Finished) => Some("not_signed_in"),
    }
}

/// The process group of the running sign-in, 0 for none, for an end of robind that drops nothing.
static RUNNING: AtomicI32 = AtomicI32::new(0);

/// Ends the running sign-in, the agents' runs and everything they started. For any thread, right before robind ends at
/// once.
pub fn end_running() {
    drop(Group(Some(RUNNING.swap(0, Ordering::SeqCst))));
    crate::agents::end_runs();
}

/// A panic aborts a release robind, and an abort drops nothing: what must not outlive it ends first.
pub fn end_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        end_running();
        report(info);
    }));
}

/// The sign-in's process group, which `RUNNING` names for as long as this lives. Dropping it ends the group.
struct Running(Group);

impl Running {
    fn new(group: Group) -> Running {
        RUNNING.store(group.0.unwrap_or(0), Ordering::SeqCst);
        Running(group)
    }

    /// The program ended by itself: the group's id is free again.
    fn over(mut self) {
        self.forget();
        self.0 .0 = None;
    }

    /// Only its own id: a newer sign-in may have put its there.
    fn forget(&self) {
        let _ = RUNNING.compare_exchange(self.0 .0.unwrap_or(0), 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.forget();
    }
}

/// A running `codex login` or `claude auth login`. Dropping it ends the program and everything it started.
pub struct SignIn {
    // Before `child`, so dropped before it: see `check`. None once it ended.
    kill: Option<Running>,
    child: Child,
    deadline: Instant,
    end: Option<End>,
}

impl SignIn {
    /// Starts it. The program opens the browser itself. The error is a `settings_done.code`.
    pub fn start(ai: Ai, program: Option<&Path>, env: &RunEnv) -> Result<SignIn, &'static str> {
        let args: &[&str] = match ai {
            Ai::Codex => &["login"],
            Ai::Claude => &["auth", "login"],
        };
        let program = program.ok_or("not_installed")?;
        let child = command(program, args, env).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|_| "not_installed")?;
        Ok(SignIn { kill: Some(Running::new(group(&child))), child, deadline: Instant::now() + SIGN_IN_LIMIT, end: None })
    }

    /// Ends the program and what it started. [`Self::wait`] then returns [`End::Cancelled`].
    pub fn cancel(&mut self) {
        self.stop(End::Cancelled);
    }

    fn stop(&mut self, end: End) {
        if self.end.is_none() {
            self.end = Some(end);
            self.kill = None;
        }
    }

    /// Waits until it ends, at most [`SIGN_IN_LIMIT`] after the start. May be dropped and called again (a `select!` arm).
    pub async fn wait(&mut self) -> End {
        if self.end.is_none() {
            match tokio::time::timeout_at(self.deadline, self.child.wait()).await {
                Ok(_) => {
                    if let Some(k) = self.kill.take() {
                        k.over();
                    }
                    self.end = Some(End::Finished);
                }
                Err(_) => self.stop(End::Timeout),
            }
        }
        let _ = self.child.wait().await;
        self.end.unwrap_or(End::Finished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake program that runs `script`, in a folder of its own that is also the whole PATH it gets.
    fn fake(name: &str, script: &str) -> (tempfile::TempDir, PathBuf, RunEnv) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = RunEnv { path: d.path().into(), remove: vec![] };
        (d, p, env)
    }

    /// The limit is not under test here, and a busy Mac may start a shell slowly.
    async fn asked(ai: Ai, script: &str) -> Account {
        let (_d, p, env) = fake(ai.name(), script);
        check(ai, Some(&p), &env, Duration::from_secs(60)).await
    }

    #[tokio::test]
    async fn codex_says_which_account_it_has() {
        // Only for the right arguments, and on stderr, as the real one.
        let says = |t: &str, code: i32| format!("[ \"$*\" = \"login status\" ] || exit 9\necho '{t}' >&2\nexit {code}");
        for (text, code, want) in [
            ("Logged in using ChatGPT", 0, Account::SignedIn),
            ("Not logged in", 1, Account::SignedOut),
            ("Logged in using an API key - sk-xx***xx", 0, Account::ApiKey),
            ("API key configured - sk-xx***xx", 0, Account::ApiKey),
            ("Logged in using Amazon Bedrock API key", 0, Account::Unknown),
            ("Error checking login status: no such file", 1, Account::Unknown),
            ("", 0, Account::Unknown),
        ] {
            assert_eq!(asked(Ai::Codex, &says(text, code)).await, want, "{text}");
        }
    }

    #[tokio::test]
    async fn claude_says_which_account_it_has() {
        let says = |t: &str, code: i32| format!("[ \"$*\" = \"auth status --json\" ] || exit 9\necho '{t}'\nexit {code}");
        for (text, code, want) in [
            (r#"{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty"}"#, 0, Account::SignedIn),
            (r#"{"loggedIn": true, "authMethod": "oauth_token"}"#, 0, Account::SignedIn),
            (r#"{"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"}"#, 1, Account::SignedOut),
            (r#"{"loggedIn": true, "authMethod": "api_key"}"#, 0, Account::ApiKey),
            (r#"{"loggedIn": true, "authMethod": "api_key_helper"}"#, 0, Account::ApiKey),
            (r#"{"loggedIn": true, "authMethod": "third_party"}"#, 0, Account::Unknown),
            (r#"{"loggedIn": true}"#, 0, Account::Unknown),
            ("Logged in", 0, Account::Unknown),
        ] {
            assert_eq!(asked(Ai::Claude, &says(text, code)).await, want, "{text}");
        }
    }

    #[tokio::test]
    async fn a_program_that_is_not_there_is_not_installed() {
        let (d, _, env) = fake("codex", "");
        assert_eq!(check(Ai::Codex, None, &env, CHECK_LIMIT).await, Account::NotInstalled);
        assert_eq!(check(Ai::Claude, Some(&d.path().join("claude")), &env, CHECK_LIMIT).await, Account::NotInstalled);
        assert_eq!(SignIn::start(Ai::Codex, None, &env).err(), Some("not_installed"));
        assert_eq!(SignIn::start(Ai::Claude, Some(&d.path().join("claude")), &env).err(), Some("not_installed"));
    }

    #[tokio::test]
    async fn the_program_gets_the_path_given_and_not_the_removed_variables() {
        // `answer` is only on the PATH of the test. HOME stands for a variable that robind removes.
        let (d, p, mut env) = fake("codex", "[ -z \"${HOME+set}\" ] && answer >&2");
        std::fs::write(d.path().join("answer"), "#!/bin/sh\necho 'Logged in using ChatGPT'\n").unwrap();
        std::fs::set_permissions(d.path().join("answer"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let limit = Duration::from_secs(60);
        assert_eq!(check(Ai::Codex, Some(&p), &env, limit).await, Account::Unknown, "HOME is still set");
        env.remove = vec!["HOME".into()];
        assert_eq!(check(Ai::Codex, Some(&p), &env, limit).await, Account::SignedIn);
        env.path = "/usr/bin:/bin".into();
        assert_eq!(check(Ai::Codex, Some(&p), &env, limit).await, Account::Unknown, "answer is not on this PATH");
    }

    /// A program whose child does the work, as the real ones, and that says both process ids in the file `pids`.
    const WITH_CHILD: &str = "/bin/sleep 300 &\necho $$ $! > \"$PATH/pids.tmp\"\n/bin/mv \"$PATH/pids.tmp\" \"$PATH/pids\"\nwait";

    async fn pids(dir: &Path) -> Vec<i32> {
        loop {
            if let Ok(t) = std::fs::read_to_string(dir.join("pids")) {
                return t.split_whitespace().map(|p| p.parse().unwrap()).collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn up(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    async fn gone(pids: &[i32]) -> bool {
        for _ in 0..250 {
            if !pids.iter().any(|p| up(*p)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_check_with_no_answer_ends_with_its_child_after_five_seconds() {
        let (d, p, env) = fake("claude", WITH_CHILD);
        let kids = tokio::select! {
            a = check(Ai::Claude, Some(&p), &env, Duration::from_secs(3600)) => panic!("answered: {a:?}"),
            k = pids(d.path()) => k,
        };
        assert_eq!(kids.len(), 2);
        assert!(gone(&kids).await, "let go");
        // Paused time jumps to the limit as soon as only the limit is left to wait for.
        tokio::time::pause();
        let t = Instant::now();
        assert_eq!(check(Ai::Claude, Some(&p), &env, CHECK_LIMIT).await, Account::Unknown);
        assert_eq!(t.elapsed().as_secs(), 5);
    }

    #[tokio::test]
    async fn cancel_ends_the_sign_in_and_its_child() {
        let (d, p, env) = fake("codex", &format!("[ \"$*\" = login ] || exit 9\n{WITH_CHILD}"));
        let mut s = SignIn::start(Ai::Codex, Some(&p), &env).unwrap();
        // The main loop drops a wait whenever something else happens, and waits again.
        let kids = tokio::select! {
            e = s.wait() => panic!("ended: {e:?}"),
            k = pids(d.path()) => k,
        };
        assert!(kids.len() == 2 && kids.iter().all(|k| up(*k)));
        s.cancel();
        let ended = tokio::time::timeout(Duration::from_secs(60), s.wait()).await;
        assert_eq!(ended.expect("not when the program ends by itself"), End::Cancelled);
        assert!(gone(&kids).await);
        assert_eq!(s.wait().await, End::Cancelled, "asked again");
    }

    #[tokio::test]
    async fn dropping_the_handle_ends_the_sign_in_and_its_child() {
        let (d, p, env) = fake("claude", &format!("[ \"$*\" = 'auth login' ] || exit 9\n{WITH_CHILD}"));
        let s = SignIn::start(Ai::Claude, Some(&p), &env).unwrap();
        let kids = pids(d.path()).await;
        assert!(kids.len() == 2 && kids.iter().all(|k| up(*k)));
        drop(s);
        assert!(gone(&kids).await);
    }

    #[tokio::test]
    async fn a_sign_in_ends_by_itself_or_after_three_hundred_seconds() {
        let (_d, p, env) = fake("codex", "exit 1");
        assert_eq!(SignIn::start(Ai::Codex, Some(&p), &env).unwrap().wait().await, End::Finished);
        let (d, p, env) = fake("codex", WITH_CHILD);
        let mut s = SignIn::start(Ai::Codex, Some(&p), &env).unwrap();
        let kids = pids(d.path()).await;
        tokio::time::pause();
        let t = Instant::now();
        assert_eq!(s.wait().await, End::Timeout);
        assert!((290..=300).contains(&t.elapsed().as_secs()), "counted from the start");
        tokio::time::resume();
        assert!(gone(&kids).await);
    }

    /// A robind that ends without dropping its sign-in, which `dir` holds the program of.
    async fn end_at_once(how: &str, dir: &Path) {
        end_on_panic();
        let env = RunEnv { path: dir.into(), remove: vec![] };
        // As in a release build, where a panic drops nothing.
        std::mem::forget(SignIn::start(Ai::Codex, Some(&dir.join("codex")), &env).unwrap());
        pids(dir).await;
        if how == "watchdog" {
            crate::watchdog::exit();
        }
        panic!("the loop broke");
    }

    #[tokio::test]
    async fn the_sign_in_ends_with_a_robind_that_is_stuck_or_panics() {
        // This test starts itself again as that robind.
        if let (Ok(how), Some(dir)) = (std::env::var("ROBIN_TEST_END"), std::env::var_os("ROBIN_TEST_DIR")) {
            return end_at_once(&how, Path::new(&dir)).await;
        }
        for (how, code) in [("watchdog", 70), ("panic", 101)] {
            let (d, ..) = fake("codex", WITH_CHILD);
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "sign_in::tests::the_sign_in_ends_with_a_robind_that_is_stuck_or_panics"])
                .env("ROBIN_TEST_END", how)
                .env("ROBIN_TEST_DIR", d.path())
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(code), "{how}");
            let kids = pids(d.path()).await;
            assert!(kids.len() == 2 && gone(&kids).await, "{how}: still runs");
        }
    }

    #[test]
    fn the_check_decides_what_a_sign_in_reports() {
        assert_eq!(done_code(End::Cancelled, Account::SignedIn), None, "Cancel came too late");
        assert_eq!(done_code(End::Finished, Account::SignedOut), Some("not_signed_in"));
        assert_eq!(done_code(End::Finished, Account::ApiKey), Some("not_signed_in"));
        assert_eq!(done_code(End::Cancelled, Account::SignedOut), Some("cancelled"));
        assert_eq!(done_code(End::Timeout, Account::Unknown), Some("timeout"));
        assert_eq!(done_code(End::Finished, Account::Unknown), Some("unknown"), "it may have worked");
        assert_eq!(done_code(End::Finished, Account::NotInstalled), Some("not_installed"));
    }
}
