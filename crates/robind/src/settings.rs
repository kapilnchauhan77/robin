//! `~/Robin/settings.json` and the state the app's settings window shows (docs/PROTOCOL.md, "Settings").
//!
//! Only the app writes the file. robind reads it through [`Live`](crate::rules::Live) and never logs a value of it: key
//! names, state codes and counts only.
use crate::apps::AppIndex;
use crate::brain::codex_selected;
use crate::mcp::ServerRun;
use crate::rules::{FileState, FileStatus, Format, Me, Quiet, Rule, Rules, ME_CAP_BYTES};
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const MAX_BYTES: u64 = 64 * 1024;
/// Entries of one list in a message.
const MAX_LIST: usize = 200;
/// Characters of one string in a message, and of `voice` in the file.
const MAX_CHARS: usize = 200;

/// The two AIs Robin can ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ai {
    Codex,
    Claude,
}

impl Ai {
    /// The name of its `brain::Backend`.
    pub fn name(self) -> &'static str {
        match self {
            Ai::Codex => "codex",
            Ai::Claude => "claude",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Env,
    File,
    Default,
}

/// What is wrong with a key in the file. The key then uses its default, and `remember_people` is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The wrong JSON type.
    Type,
    /// A value that is not allowed.
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Val<T> {
    pub value: T,
    pub source: Source,
    pub problem: Option<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub brain: Val<Ai>,
    pub speak_answers: Val<bool>,
    pub voice: Val<Option<String>>,
    pub ambient_help: Val<bool>,
    pub notification_summaries: Val<bool>,
    pub remember_people: Val<bool>,
}

/// One key of the file: its value, or the default when it is missing or `read` refuses it.
fn key<T>(file: &Map<String, Value>, name: &str, default: T, read: impl Fn(&Value) -> Result<T, Problem>) -> Val<T> {
    match file.get(name).map(read) {
        None => Val { value: default, source: Source::Default, problem: None },
        Some(Ok(value)) => Val { value, source: Source::File, problem: None },
        Some(Err(p)) => Val { value: default, source: Source::Default, problem: Some(p) },
    }
}

/// `Err` only when the whole text is not a JSON object.
pub fn parse(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Settings, FileStatus> {
    let file: Map<String, Value> = serde_json::from_str(text).map_err(|_| FileStatus::NotJson)?;
    let flag = |name: &str, default: bool| key(&file, name, default, |v| v.as_bool().ok_or(Problem::Type));
    let mut brain = key(&file, "brain", Ai::Codex, |v| match v.as_str().ok_or(Problem::Type)? {
        "codex" => Ok(Ai::Codex),
        "claude" => Ok(Ai::Claude),
        _ => Err(Problem::Value),
    });
    if let Some(v) = env("ROBIN_BRAIN").filter(|v| !v.trim().is_empty()) {
        brain.value = if codex_selected(Some(&v)) { Ai::Codex } else { Ai::Claude };
        brain.source = Source::Env;
    }
    let mut remember_people = flag("remember_people", true);
    if remember_people.problem.is_some() {
        // The user wrote something here, and it may have been "no".
        remember_people.value = false;
    }
    Ok(Settings {
        brain,
        speak_answers: flag("speak_answers", true),
        voice: key(&file, "voice", None, |v| match v {
            Value::Null => Ok(None),
            Value::String(s) if s.chars().count() > MAX_CHARS => Err(Problem::Value),
            Value::String(s) => Ok(Some(s.clone())),
            _ => Err(Problem::Type),
        }),
        ambient_help: flag("ambient_help", false),
        notification_summaries: flag("notification_summaries", false),
        remember_people,
    })
}

fn parse_env(text: &str) -> Result<Settings, FileStatus> {
    parse(text, &|k| std::env::var(k).ok())
}

/// The settings without a file, for the eval tools.
pub fn without_file() -> Settings {
    parse_env("{}").unwrap_or_else(|_| unreachable!("an empty object parses"))
}

/// settings.json for [`Live`](crate::rules::Live).
pub fn format() -> Format<Settings> {
    // The file may say that no names are to be saved.
    Format { parse: parse_env, empty: "{}", max_bytes: MAX_BYTES, unread: |s| s.remember_people.value = false }
}

/// The card for a settings.json that cannot be read, with no version from before to go on with.
pub const UNREAD: &str = "I can\u{2019}t read settings.json. Until you fix it, every setting is at its default and I save no names.";

/// `ROBIN_SETTINGS` (tests), else the user's file in the app's own daemon (`home_run`). Any other run gets a path that
/// names no file, so it never reads the user's settings.
pub fn path(home_run: bool) -> PathBuf {
    match std::env::var_os("ROBIN_SETTINGS").filter(|p| !p.is_empty()) {
        Some(p) => p.into(),
        None => robin_file(home_run, "settings.json"),
    }
}

/// `~/Robin/<name>` in the app's own daemon, else no file.
pub fn robin_file(home_run: bool, name: &str) -> PathBuf {
    std::env::var_os("HOME").filter(|_| home_run).map(|h| Path::new(&h).join("Robin").join(name)).unwrap_or_default()
}

/// mcp.json for [`Live`](crate::rules::Live): only how many entries have no `command`, never what an entry says.
pub fn connectors_format() -> Format<usize> {
    Format { parse: skipped_connectors, empty: "{}", max_bytes: u64::MAX, unread: |_| {} }
}

fn skipped_connectors(text: &str) -> Result<usize, FileStatus> {
    let file: Map<String, Value> = serde_json::from_str(text).map_err(|_| FileStatus::NotJson)?;
    let servers = file.get("mcpServers").and_then(Value::as_object);
    Ok(servers.map_or(0, |s| s.values().filter(|v| !v["command"].is_string()).count()))
}

/// The state of an AI, the first that fits: the order counts (`min` of two states is the one to show).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AiStatus {
    NotInstalled,
    SigningIn,
    /// No result yet.
    Checking,
    SignedOut,
    ApiKey,
    /// Robin's copy of the Codex sign-in is a real file (`codex::link_auth`).
    OutOfSync,
    Limit,
    Offline,
    Failed,
    /// The check timed out or gave text robind does not know.
    Unknown,
    Ready,
}

impl AiStatus {
    /// What a failed conversation's error code (brain.rs) says about the AI.
    pub fn of_error(code: &str) -> AiStatus {
        match code {
            "no_claude" | "codex_missing" => AiStatus::NotInstalled,
            "api_key" | "codex_api_key" => AiStatus::ApiKey,
            "codex_auth_split" => AiStatus::OutOfSync,
            c if c.ends_with("_signed_out") => AiStatus::SignedOut,
            c if c.ends_with("_limit") => AiStatus::Limit,
            c if c.ends_with("_offline") => AiStatus::Offline,
            _ => AiStatus::Failed,
        }
    }

    /// The next question goes to it, as far as robind knows. Also after a failure that says nothing about the next one:
    /// robind asks again.
    pub fn usable(self) -> bool {
        matches!(self, AiStatus::Ready | AiStatus::Checking | AiStatus::Unknown | AiStatus::Failed | AiStatus::Offline)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AiState {
    pub state: AiStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answering {
    Codex,
    Claude,
    None,
}

/// Both AIs, and which one the next question goes to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiStates {
    pub answering: Answering,
    /// The other AI answers when the picked one can't.
    pub fallback: bool,
    pub codex: AiState,
    pub claude: AiState,
}

impl AiStates {
    /// `order`: the AIs the running brain asks, first to last (`Brain::order`). `falls_back`: Claude is its second one
    /// (`Brain::falls_back`).
    pub fn new(codex: AiStatus, claude: AiStatus, order: &[&str], falls_back: bool) -> AiStates {
        let usable = |ai: &&&str| (if **ai == Ai::Codex.name() { codex } else { claude }).usable();
        let answering = match order.iter().find(usable) {
            Some(ai) if *ai == Ai::Codex.name() => Answering::Codex,
            Some(_) => Answering::Claude,
            None => Answering::None,
        };
        AiStates { answering, fallback: falls_back && claude.usable(), codex: AiState { state: codex }, claude: AiState { state: claude } }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    NotStarted,
    Ok,
    Failed,
}

impl From<ServerRun> for ServerState {
    fn from(r: ServerRun) -> ServerState {
        match r {
            ServerRun::NotStarted => ServerState::NotStarted,
            ServerRun::Ok => ServerState::Ok,
            ServerRun::Failed => ServerState::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Server {
    pub name: String,
    pub state: ServerState,
    pub tools: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connectors {
    pub state: FileStatus,
    pub skipped: usize,
    pub servers: Vec<Server>,
}

impl Connectors {
    /// The message has no `not_text` for this file: text that is not UTF-8 is not JSON either.
    pub fn new(state: FileStatus, skipped: usize, servers: Vec<Server>) -> Connectors {
        let state = if state == FileStatus::NotText { FileStatus::NotJson } else { state };
        Connectors { state, skipped, servers }
    }
}

/// A line under `## Never` or `## Ask first`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleState {
    #[serde(flatten)]
    pub rule: Rule,
    /// `text` is only the start of the line: the file has more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesState {
    pub file: FileState,
    pub never: Vec<RuleState>,
    pub ask_first: Vec<RuleState>,
    pub ignore_apps: Vec<String>,
    pub quiet: Vec<Quiet>,
    pub quiet_now: bool,
    pub unread_quiet: usize,
    pub unread_when: usize,
    /// The lists that are longer in the file than here: "never", "ask_first" and "ignore_apps".
    pub cut_lists: Vec<&'static str>,
}

impl RulesState {
    pub fn new(file: FileState, r: &Rules, installed: &AppIndex, quiet_now: bool) -> RulesState {
        let shown = |lines: &[Rule]| lines.iter().map(|l| RuleState { rule: l.shown(installed), cut: false }).collect();
        RulesState {
            file,
            never: shown(&r.never),
            ask_first: shown(&r.ask_first),
            ignore_apps: r.ignore_apps.clone(),
            quiet: r.quiet.clone(),
            quiet_now,
            unread_quiet: r.unread.0,
            unread_when: r.unread.1,
            cut_lists: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MeState {
    pub file: FileState,
    pub bytes: usize,
    pub limit: usize,
}

impl MeState {
    pub fn new(file: FileState, me: &Me) -> MeState {
        MeState { file, bytes: me.bytes, limit: ME_CAP_BYTES }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobState {
    pub label: String,
    pub started_ms: i64,
    pub eta_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Work {
    pub busy: bool,
    pub jobs: Vec<JobState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PeopleStatus {
    On,
    Off,
    /// `forgotten.json` or `interactions.jsonl` cannot be read.
    Damaged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct People {
    pub state: PeopleStatus,
    pub count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityStatus {
    On,
    /// The Keychain did not give the database's key.
    Keychain,
    Damaged,
    /// This robind keeps none.
    Off,
}

impl ActivityStatus {
    /// Why `Memory::open` failed.
    pub fn of_error(code: &str) -> ActivityStatus {
        if code.starts_with("keychain_") || code == "security_missing" { ActivityStatus::Keychain } else { ActivityStatus::Damaged }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Activity {
    pub state: ActivityStatus,
    pub app_switches: i64,
    pub facts: i64,
    pub lesson_concepts: i64,
}

/// The body of `settings_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    pub v: u32,
    pub reply_to: Option<i64>,
    pub settings_file: FileState,
    pub settings: Settings,
    pub restart_needed: Vec<&'static str>,
    pub lessons_silent: bool,
    pub ai: AiStates,
    pub connectors: Connectors,
    pub rules: RulesState,
    pub me: MeState,
    /// What a restart of robind would stop: "drawing", "task" and "job".
    pub busy: Vec<&'static str>,
    pub work: Work,
    pub people: People,
    pub activity: Activity,
}

/// At most [`MAX_CHARS`] characters.
pub fn cut(s: &mut String) {
    if let Some((i, _)) = s.char_indices().nth(MAX_CHARS) {
        s.truncate(i);
    }
}

impl State {
    /// Every string and list within its limit, and the whole within one frame of `max` bytes: a larger one would end the
    /// connection.
    pub fn fit(mut self, max: usize) -> State {
        for r in self.rules.never.iter_mut().chain(&mut self.rules.ask_first) {
            r.cut = r.rule.text.chars().nth(MAX_CHARS).is_some();
            cut(&mut r.rule.text);
            let rule = &mut r.rule;
            rule.words.iter_mut().chain(&mut rule.app).for_each(cut);
            rule.words.truncate(MAX_LIST);
        }
        self.rules.ignore_apps.iter_mut().for_each(cut);
        self.rules.quiet.iter_mut().for_each(|q| cut(&mut q.text));
        self.connectors.servers.iter_mut().for_each(|s| cut(&mut s.name));
        self.work.jobs.iter_mut().for_each(|j| cut(&mut j.label));
        let all = [("never", self.rules.never.len()), ("ask_first", self.rules.ask_first.len()), ("ignore_apps", self.rules.ignore_apps.len())];
        let mut keep = MAX_LIST;
        loop {
            self.rules.cut_lists = all.iter().filter(|(_, n)| *n > keep).map(|(name, _)| *name).collect();
            self.rules.never.truncate(keep);
            self.rules.ask_first.truncate(keep);
            self.rules.ignore_apps.truncate(keep);
            self.rules.quiet.truncate(keep);
            self.connectors.servers.truncate(keep);
            self.work.jobs.truncate(keep);
            if keep == 0 || serde_json::to_vec(&self).is_ok_and(|v| v.len() <= max) {
                return self;
            }
            keep /= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Outgoing;
    use crate::rules::{InUse, Live};
    use serde_json::json;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn read(v: Value) -> Settings {
        parse(&v.to_string(), &no_env).unwrap()
    }

    #[test]
    fn the_environment_wins_over_the_file_and_the_file_over_the_default() {
        let d = read(json!({}));
        assert_eq!(d.brain, Val { value: Ai::Codex, source: Source::Default, problem: None });
        assert_eq!((d.speak_answers.value, d.voice.value.clone(), d.ambient_help.value, d.notification_summaries.value, d.remember_people.value), (true, None, false, false, true));
        assert_eq!([d.speak_answers.source, d.voice.source, d.ambient_help.source, d.notification_summaries.source, d.remember_people.source], [Source::Default; 5]);

        let file = json!({"brain": "claude", "speak_answers": false, "voice": "com.example.voice", "ambient_help": true, "notification_summaries": true, "remember_people": false});
        let f = read(file.clone());
        assert_eq!(f.brain, Val { value: Ai::Claude, source: Source::File, problem: None });
        assert_eq!((f.speak_answers.value, f.voice.value.as_deref(), f.ambient_help.value, f.notification_summaries.value, f.remember_people.value), (false, Some("com.example.voice"), true, true, false));
        assert_eq!([f.speak_answers.source, f.voice.source, f.ambient_help.source, f.notification_summaries.source, f.remember_people.source], [Source::File; 5]);
        assert_eq!(read(json!({"voice": null})).voice, Val { value: None, source: Source::File, problem: None }, "null is the best installed voice");

        let brain = |file: &Value, env: &str| {
            let env = env.to_string();
            parse(&file.to_string(), &move |k| (k == "ROBIN_BRAIN").then(|| env.clone())).unwrap().brain
        };
        assert_eq!(brain(&file, "codex"), Val { value: Ai::Codex, source: Source::Env, problem: None });
        assert_eq!(brain(&json!({}), " CLAUDE ").value, Ai::Claude);
        assert_eq!(brain(&file, "something").value, Ai::Codex, "any other text is Codex");
        assert_eq!(brain(&file, "  "), Val { value: Ai::Claude, source: Source::File, problem: None }, "a blank variable does not count");
        assert_eq!(brain(&json!({"brain": 3}), "claude"), Val { value: Ai::Claude, source: Source::Env, problem: Some(Problem::Type) }, "the file's fault is still told");
    }

    #[test]
    fn a_bad_value_costs_only_its_own_key() {
        let good = json!({"brain": "claude", "speak_answers": false, "voice": "com.example.voice", "ambient_help": true, "notification_summaries": true, "remember_people": false});
        let (all, defaults) = (serde_json::to_value(read(good.clone())).unwrap(), serde_json::to_value(read(json!({}))).unwrap());
        let long = "v".repeat(201);
        for (name, bad, problem) in [
            ("brain", json!(true), "type"),
            ("brain", json!(null), "type"),
            ("brain", json!("gemini"), "value"),
            ("brain", json!("Claude"), "value"),
            ("speak_answers", json!("yes"), "type"),
            ("speak_answers", json!(null), "type"),
            ("voice", json!(5), "type"),
            ("voice", json!(long), "value"),
            ("ambient_help", json!(1), "type"),
            ("notification_summaries", json!([]), "type"),
            ("remember_people", json!("false"), "type"),
        ] {
            let mut file = good.clone();
            file[name] = bad;
            let mut want = all.clone();
            let value = if name == "remember_people" { json!(false) } else { defaults[name]["value"].clone() };
            want[name] = json!({"value": value, "source": "default", "problem": problem});
            assert_eq!(serde_json::to_value(read(file)).unwrap(), want, "{name}");
        }
        assert_eq!(read(json!({"voice": "é".repeat(200)})).voice.problem, None, "characters are counted, not bytes");
    }

    #[test]
    fn unknown_keys_are_ignored_and_only_a_json_object_counts() {
        assert!(!read(json!({"theme": "dark", "speak_answers": false})).speak_answers.value);
        assert_eq!(parse("[]", &no_env), Err(FileStatus::NotJson));
        assert_eq!(parse("{\"speak_answers\": fal", &no_env), Err(FileStatus::NotJson));
        assert_eq!(parse("", &no_env), Err(FileStatus::NotJson));

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let open = |bytes: &[u8]| {
            std::fs::write(&p, bytes).unwrap();
            Live::open(&p, Format { parse: |t| parse(t, &no_env), ..format() })
        };
        let of_size = |n: usize| format!("{{\"speak_answers\":false{}}}", " ".repeat(n - 23)).into_bytes();
        assert_eq!(open(&of_size(65 * 1024)).state().state, FileStatus::TooBig);
        let live = open(&of_size(64 * 1024));
        assert_eq!((live.state().state, live.get().speak_answers.value), (FileStatus::Ok, false), "64 KiB is allowed");
        let live = open(b"{\"voice\":\"\xff\"}");
        assert_eq!((live.state().state, live.state().in_use, live.get().speak_answers.value), (FileStatus::NotText, InUse::None, true));
    }

    #[test]
    fn an_error_code_becomes_a_state_and_the_first_state_that_fits_wins() {
        for (code, want) in [
            ("claude_limit", AiStatus::Limit),
            ("codex_offline", AiStatus::Offline),
            ("codex_auth_split", AiStatus::OutOfSync),
            ("codex_signed_out", AiStatus::SignedOut),
            ("api_key", AiStatus::ApiKey),
            ("no_claude", AiStatus::NotInstalled),
            ("tool_refused", AiStatus::Failed),
        ] {
            assert_eq!(AiStatus::of_error(code), want, "{code}");
        }
        use AiStatus::*;
        let order = [NotInstalled, SigningIn, Checking, SignedOut, ApiKey, OutOfSync, Limit, Offline, Failed, Unknown, Ready];
        assert!(order.is_sorted(), "the order of docs/PROTOCOL.md");
    }

    #[test]
    fn the_first_usable_ai_of_the_running_brain_answers() {
        use AiStatus::*;
        let both = ["codex", "claude"];
        assert_eq!(AiStates::new(Ready, Ready, &both, true).answering, Answering::Codex);
        assert_eq!(AiStates::new(Ready, Checking, &["claude", "codex"], true).answering, Answering::Claude);
        assert_eq!(AiStates::new(Limit, Unknown, &both, true).answering, Answering::Claude);
        assert_eq!(AiStates::new(Ready, NotInstalled, &["claude"], true).answering, Answering::None, "a brain on Claude alone never asks Codex");
        for failed in [Failed, Offline] {
            assert_eq!(AiStates::new(failed, NotInstalled, &both, true).answering, Answering::Codex, "{failed:?}: the next question goes to it again");
        }
    }

    #[test]
    fn the_other_ai_is_a_fallback_only_when_robind_would_use_it() {
        use AiStatus::*;
        let both = ["codex", "claude"];
        assert!(AiStates::new(Ready, Ready, &both, true).fallback);
        for claude in [NotInstalled, SignedOut, Limit] {
            assert!(!AiStates::new(Ready, claude, &both, true).fallback, "{claude:?}");
        }
        assert!(!AiStates::new(Ready, Ready, &["claude"], false).fallback, "robind on Claude never asks Codex");
    }

    #[test]
    fn a_keychain_failure_is_told_apart_from_a_damaged_database() {
        assert_eq!(ActivityStatus::of_error("keychain_timeout"), ActivityStatus::Keychain);
        assert_eq!(ActivityStatus::of_error("bad_key"), ActivityStatus::Damaged);
    }

    #[test]
    fn connector_entries_without_a_command_are_counted() {
        assert_eq!(skipped_connectors(r#"{"mcpServers":{"a":{"command":"x"},"b":{"url":"https://example.com"},"c":{"command":7}}}"#), Ok(2));
        assert_eq!(skipped_connectors("{}"), Ok(0));
        assert_eq!(skipped_connectors("[1"), Err(FileStatus::NotJson));
        assert_eq!(Connectors::new(FileStatus::NotText, 0, vec![]).state, FileStatus::NotJson);
    }

    fn file(rev: &str) -> FileState {
        FileState { state: FileStatus::Ok, in_use: InUse::File, rev: rev.into() }
    }

    /// The state of the contract's example.
    fn example() -> State {
        let rules = Rules::parse("## Never\n- send in `Mail`\n- send money\n## Ask first\n- post on Slack\n## Quiet hours\n- 22:00-07:00\n## Ignore apps\n- Passwords\n- Bankly\n## When\n- when a meeting starts, open the notes doc\n");
        let installed = AppIndex::from_entries(vec![crate::apps::AppEntry::new("/System/Applications/Mail.app".into(), None)]);
        let server = |name: &str, state, tools| Server { name: name.into(), state, tools };
        State {
            v: 1,
            reply_to: Some(7),
            settings_file: file("0f1e2d3c4b5a6978"),
            settings: read(json!({"brain": "codex", "ambient_help": "yes", "notification_summaries": true})),
            restart_needed: vec!["connectors"],
            lessons_silent: false,
            ai: AiStates::new(AiStatus::Limit, AiStatus::Ready, &["codex", "claude"], true),
            connectors: Connectors::new(FileStatus::Ok, 1, vec![server("calendar", ServerState::Ok, 6), server("tickets", ServerState::Failed, 0), server("wiki", ServerState::NotStarted, 0)]),
            rules: RulesState::new(file("8899aabbccddeeff"), &rules, &installed, false),
            me: MeState::new(FileState::default(), &Me::parse("")),
            busy: vec!["drawing", "job"],
            work: Work { busy: false, jobs: vec![JobState { label: "Code map of robin".into(), started_ms: 1_766_500_000_000, eta_ms: 1_766_500_240_000 }] },
            people: People { state: PeopleStatus::On, count: 38 },
            activity: Activity { state: ActivityStatus::On, app_switches: 412, facts: 9, lesson_concepts: 23 },
        }
    }

    #[test]
    fn settings_state_is_written_as_the_contract_says() {
        let want: Value = serde_json::from_str(include_str!("../tests/fixtures/settings_state.json")).unwrap();
        assert_eq!(serde_json::to_value(Outgoing::SettingsState(Box::new(example()))).unwrap(), want);
    }

    #[test]
    fn a_state_too_large_for_a_frame_loses_list_entries_not_the_connection() {
        let mut s = example();
        let long = RuleState { rule: crate::rules::check(&"\u{1}é".repeat(300), &AppIndex::from_entries(vec![])), cut: false };
        s.rules.never = vec![long; 500];
        s.rules.ignore_apps = vec!["é".repeat(300); 500];
        let all = s.clone().fit(usize::MAX);
        assert_eq!((all.rules.never.len(), all.rules.ignore_apps.len()), (200, 200));
        assert_eq!(all.rules.ignore_apps[0].chars().count(), 200);
        assert_eq!(all.rules.never[0].rule.text.chars().count(), 200);
        let sent = serde_json::to_value(&all.rules).unwrap();
        assert_eq!((&sent["never"][0]["cut"], &sent["ask_first"][0]["cut"]), (&json!(true), &Value::Null), "the window finds the whole line in the file");
        assert_eq!(all.rules.cut_lists, ["never", "ignore_apps"], "and says which lists are longer there");
        s.rules.ask_first = vec![s.rules.ask_first[0].clone(); 150];
        let small = s.fit(50_000);
        assert_eq!(small.rules.cut_lists, ["never", "ask_first", "ignore_apps"], "also one that is cut only for the size of the frame");
        assert!(serde_json::to_vec(&small).unwrap().len() <= 50_000);
        assert!(!small.rules.never.is_empty());
        assert_eq!(small.people.count, 38, "only lists are cut");
    }
}
