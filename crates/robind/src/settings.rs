//! `~/Robin/settings.json` and the state the app's settings window shows (docs/PROTOCOL.md, "Settings").
//!
//! Only the app writes the file. robind reads it through [`Live`](crate::rules::Live) and never logs a value of it: key
//! names, state codes and counts only.
use crate::apps::AppIndex;
use crate::brain::codex_selected;
use crate::hands::Format as HandsFormat;
use crate::mcp::ServerRun;
use crate::rules::{FileState, FileStatus, Format, Me, Quiet, Rule, Rules, ME_CAP_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const MAX_BYTES: u64 = 64 * 1024;
/// Entries of one list in a message.
const MAX_LIST: usize = 200;
/// Characters of one string in a message, and of `voice` in the file.
const MAX_CHARS: usize = 200;

/// The two AIs Robin can ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAccuracy {
    Apple,
    Best,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub brain: Val<Ai>,
    pub speak_answers: Val<bool>,
    pub voice: Val<Option<String>>,
    /// The language Robin listens in: absent (English), `system` or a locale such as `de-DE` that Robin offers
    /// ([`crate::tongues`]). Anything else is a problem of this key and counts as absent: a language whose words nobody
    /// has checked cannot be switched on by writing it into the file.
    pub voice_language: Val<Option<String>>,
    pub voice_accuracy: Val<VoiceAccuracy>,
    pub ambient_help: Val<bool>,
    pub notification_summaries: Val<bool>,
    pub remember_people: Val<bool>,
    /// The model for tasks, answers and the live drawing, as `provider/model` ([`split_model`]). None: Automatic. The app
    /// gets these as `State::models`.
    #[serde(skip)]
    pub model_hands: Val<Option<String>>,
    #[serde(skip)]
    pub model_answers: Val<Option<String>>,
    #[serde(skip)]
    pub model_drawing: Val<Option<String>>,
    /// The models that environment variables name.
    #[serde(skip)]
    pub named: Named,
    /// Another model may answer when the picked one cannot.
    pub model_fallback: Val<bool>,
    pub effort: Val<Effort>,
    /// The program to run instead of the one robind finds ([`safe_program`]).
    pub claude_path: Val<Option<String>>,
    pub codex_path: Val<Option<String>>,
    pub providers: Val<BTreeMap<String, Provider>>,
    /// The ids of `providers` whose entry was refused. Such a provider is not used: its address is not guessed.
    #[serde(skip)]
    pub refused_providers: BTreeSet<String>,
    /// The app's: how long a pause ends a sentence.
    pub speech_pause_ms: Val<u32>,
    /// Model turns of one task.
    pub max_steps: Val<u32>,
    pub take_over: Val<TakeOver>,
    pub instant_commands: Val<bool>,
    /// Saved for the next daemon start, reported separately from the running format.
    #[serde(skip)]
    pub planner_preview: Val<bool>,
    pub screenshots: Val<Screenshots>,
    pub screenshot_width: Val<u32>,
    /// The app's: how fast the pointer moves to a click.
    pub pointer_speed: Val<PointerSpeed>,
    pub keep_drawings: Val<bool>,
    /// The app's: the key that opens the bar and the one to talk ([`shortcut_ok`]). Empty: none.
    pub shortcut: Val<String>,
    pub talk_key: Val<String>,
    pub dot_channel: Val<DotChannel>,
    pub dot_address: Val<Option<String>>,
    pub dot_from: Val<Option<String>>,
    /// The day the user said that the text was in the dot's message box, as `2026-01-31`.
    pub dot_confirmed: Val<Option<String>>,
}

/// The environment variables that choose a model besides `ROBIN_BRAIN`. A blank one counts as not set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Named {
    /// `ROBIN_HANDS_BRAIN`: the AI for tasks.
    pub hands: Option<Ai>,
    /// `ROBIN_HANDS_FAST` and `ROBIN_HANDS_STRONG`: Claude's model for the two tiers of a task.
    pub fast: Option<String>,
    pub strong: Option<String>,
    /// `ROBIN_LOOK_MODEL` and `ROBIN_DIAGRAM_MODEL`: Claude's model for answers and for the drawing.
    pub look: Option<String>,
    pub drawing: Option<String>,
    /// `ROBIN_CODEX_MODEL`: the model for every role on Codex.
    pub codex: Option<String>,
}

/// How hard a model thinks. `Auto` follows the tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Auto,
    Low,
    Medium,
    High,
}

/// What a task does when the user moves or presses something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeOver {
    Wait,
    Resume,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screenshots {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerSpeed {
    Instant,
    Fast,
    Balanced,
    Slow,
}

/// How a handed-off request reaches the user's dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotChannel {
    Link,
    /// Only with `dot_address` and `dot_from`.
    Email,
    Off,
}

/// Whether a provider's model gets pictures. `Auto`: by what is known of the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Images {
    #[default]
    Auto,
    On,
    Off,
}

/// One entry of `providers`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Provider {
    /// Only for the ids in [`OWN_ADDRESS`].
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub images: Images,
}

/// The providers whose address the user sets. Every other one has a fixed address.
pub const OWN_ADDRESS: [&str; 4] = ["ollama", "lmstudio", "custom", "custom-openai"];

/// `provider/model`, split at the first slash: a model's name can hold more of them.
pub fn split_model(s: &str) -> Option<(&str, &str)> {
    let (provider, model) = s.split_once('/')?;
    (provider_id(provider) && model_name(model)).then_some((provider, model))
}

fn provider_id(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn model_name(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= MAX_CHARS && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `http` or `https` with a host, and no user name, password, query or fragment. Which hosts may be used without
/// encryption is decided where the address is used.
fn address(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) else { return false };
    let host = rest.split('/').next().unwrap_or("");
    s.len() <= 500 && !host.is_empty() && !host.starts_with(':') && s.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'@' | b'?' | b'#' | b'"' | b'\\'))
}

/// A program that no other user can change: a full path to an executable file of this user or of root, in folders that
/// only they can write to. The admin group counts as root, because Homebrew's folders are open to it and it can become
/// root anyway. Asked again just before it runs: a file can change after the settings were read.
pub fn safe_program(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    const ADMIN: u32 = 80;
    let me = unsafe { libc::geteuid() };
    let ours = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| {
            let sticky = m.is_dir() && m.mode() & 0o1000 != 0;
            let group = m.mode() & 0o020 == 0 || m.gid() == 0 || m.gid() == ADMIN;
            (m.uid() == me || m.uid() == 0) && (sticky || group && m.mode() & 0o002 == 0)
        })
    };
    // Both the folder of a link and the folder of the file it points to.
    let (Some(Ok(at)), Ok(real)) = (path.parent().map(std::fs::canonicalize), std::fs::canonicalize(path)) else { return false };
    path.is_absolute() && std::fs::metadata(&real).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0) && at.ancestors().chain(real.ancestors()).all(ours)
}

/// `ctrl+alt+space`: at least one of ctrl, alt and cmd, then one key. Empty for none.
pub fn shortcut_ok(s: &str) -> bool {
    const NAMED: [&str; 10] = ["space", "return", "tab", "escape", "delete", "left", "right", "up", "down", "plus"];
    if s.is_empty() {
        return true;
    }
    let parts: Vec<&str> = s.split('+').collect();
    let Some((key, mods)) = parts.split_last() else { return false };
    let one = key.len() == 1 && key.bytes().all(|b| b.is_ascii_graphic() && !b.is_ascii_uppercase());
    let f_key = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=20).contains(&n) && *key == format!("f{n}"));
    (one || f_key || NAMED.contains(key))
        && mods.iter().enumerate().all(|(i, m)| matches!(*m, "ctrl" | "alt" | "cmd" | "shift") && !mods[..i].contains(m))
        && mods.iter().any(|m| *m != "shift")
}

/// One plain mail address, with no name around it.
fn mail_address(s: &str) -> bool {
    let plain = |c: char| c.is_ascii_graphic() && !matches!(c, '<' | '>' | ',' | ';' | ':' | '"' | '(' | ')' | '[' | ']' | '\\');
    let Some((name, host)) = s.split_once('@') else { return false };
    s.len() <= 254 && !name.is_empty() && !host.contains('@') && host.contains('.') && host.split('.').all(|p| !p.is_empty()) && s.chars().all(plain)
}

/// `2026-01-31`.
fn day(s: &str) -> bool {
    let b = s.as_bytes();
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
    let shape = b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() });
    let days = match n(5..7) {
        2 if n(0..4).is_multiple_of(4) && (!n(0..4).is_multiple_of(100) || n(0..4).is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    shape && (1..=days).contains(&n(8..10))
}

/// One of an enum's words.
fn word<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, Problem> {
    if !v.is_string() {
        return Err(Problem::Type);
    }
    serde_json::from_value(v.clone()).map_err(|_| Problem::Value)
}

/// A text that `ok` accepts, or null for none.
fn text_or_none(v: &Value, ok: impl Fn(&str) -> bool) -> Result<Option<String>, Problem> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if ok(s) => Ok(Some(s.clone())),
        Value::String(_) => Err(Problem::Value),
        _ => Err(Problem::Type),
    }
}

fn whole(v: &Value, ok: impl Fn(u32) -> bool) -> Result<u32, Problem> {
    let n = v.as_i64().ok_or(Problem::Type)?;
    u32::try_from(n).ok().filter(|n| ok(*n)).ok_or(Problem::Value)
}

fn provider(id: &str, v: &Value) -> Result<Provider, Problem> {
    let o = v.as_object().ok_or(Problem::Type)?;
    let get = |k: &str| o.get(k).unwrap_or(&Value::Null);
    let base_url = text_or_none(get("base_url"), address)?;
    if !provider_id(id) || base_url.is_some() && !OWN_ADDRESS.contains(&id) {
        return Err(Problem::Value);
    }
    let images = o.get("images").map_or(Ok(Images::Auto), word)?;
    Ok(Provider { base_url, model: text_or_none(get("model"), model_name)?, images })
}

/// A bad entry is left out and the others stay, so one wrong address does not turn off every provider.
fn providers(file: &Map<String, Value>) -> Val<BTreeMap<String, Provider>> {
    let mut problem = None;
    let v = key(file, "providers", BTreeMap::new(), |v| v.as_object().map(|o| o.iter().filter_map(|(id, e)| Some((id.clone(), provider(id, e).ok()?))).collect()).ok_or(Problem::Type));
    if let Some(o) = file.get("providers").and_then(Value::as_object) {
        problem = o.iter().find_map(|(id, e)| provider(id, e).err());
    }
    Val { problem: v.problem.or(problem), ..v }
}

/// The ids of the entries of `providers` that [`provider`] refuses.
fn refused_providers(file: &Map<String, Value>) -> BTreeSet<String> {
    file.get("providers").and_then(Value::as_object).into_iter().flatten().filter(|(id, e)| provider(id, e).is_err()).map(|(id, _)| id.clone()).collect()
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
    let env = |k: &str| env(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let named = Named {
        hands: env("ROBIN_HANDS_BRAIN").map(|v| if v.eq_ignore_ascii_case("codex") { Ai::Codex } else { Ai::Claude }),
        fast: env("ROBIN_HANDS_FAST"),
        strong: env("ROBIN_HANDS_STRONG"),
        look: env("ROBIN_LOOK_MODEL"),
        drawing: env("ROBIN_DIAGRAM_MODEL"),
        codex: env("ROBIN_CODEX_MODEL"),
    };
    if let Some(v) = env("ROBIN_BRAIN") {
        brain.value = if codex_selected(Some(&v)) { Ai::Codex } else { Ai::Claude };
        brain.source = Source::Env;
    }
    // An AI set in the environment wins over the pick in the file. `providers::state` names its model.
    let model = |name: &str, set: bool| {
        let pick = key(&file, name, None, |v| text_or_none(v, |s| split_model(s).is_some()));
        if set { Val { value: None, source: Source::Env, ..pick } } else { pick }
    };
    let brain_set = brain.source == Source::Env;
    let program = |name: &str| key(&file, name, None, |v| text_or_none(v, |s| safe_program(Path::new(s))));
    let number = |name: &str, default: u32, ok: fn(u32) -> bool| key(&file, name, default, |v| whole(v, ok));
    let keys = |name: &str, default: &str| {
        key(&file, name, default.to_string(), |v| match v.as_str().ok_or(Problem::Type)? {
            s if shortcut_ok(s) => Ok(s.to_string()),
            _ => Err(Problem::Value),
        })
    };
    let mail = |name: &str| key(&file, name, None, |v| text_or_none(v, mail_address));
    let (dot_address, dot_from) = (mail("dot_address"), mail("dot_from"));
    let addressed = dot_address.value.is_some() && dot_from.value.is_some();
    let dot_channel = key(&file, "dot_channel", DotChannel::Link, |v| word(v).and_then(|c| if c == DotChannel::Email && !addressed { Err(Problem::Value) } else { Ok(c) }));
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
        voice_language: key(&file, "voice_language", None, |v| match v {
            Value::Null => Ok(None),
            Value::String(s) if s == "system" || crate::tongues::Tables::shipped().locale(s).is_some() => Ok(Some(s.clone())),
            Value::String(s) => crate::tongues::english_locale(s).map(|locale| Some(locale.to_owned())).ok_or(Problem::Value),
            _ => Err(Problem::Type),
        }),
        voice_accuracy: key(&file, "voice_accuracy", VoiceAccuracy::Apple, |v| match v.as_str() {
            Some("apple") => Ok(VoiceAccuracy::Apple),
            Some("best") => Ok(VoiceAccuracy::Best),
            Some(_) => Err(Problem::Value),
            None => Err(Problem::Type),
        }),
        ambient_help: flag("ambient_help", false),
        notification_summaries: flag("notification_summaries", false),
        remember_people,
        model_hands: model("model_hands", named.hands.is_some()),
        model_answers: model("model_answers", brain_set),
        model_drawing: model("model_drawing", brain_set),
        named,
        model_fallback: flag("model_fallback", false),
        effort: key(&file, "effort", Effort::Auto, word),
        claude_path: program("claude_path"),
        codex_path: program("codex_path"),
        providers: providers(&file),
        refused_providers: refused_providers(&file),
        speech_pause_ms: number("speech_pause_ms", 700, |n| (400..=2000).contains(&n)),
        max_steps: number("max_steps", 40, |n| (5..=200).contains(&n)),
        take_over: key(&file, "take_over", TakeOver::Wait, word),
        instant_commands: flag("instant_commands", true),
        planner_preview: flag("planner_preview", false),
        screenshots: key(&file, "screenshots", Screenshots::Auto, word),
        screenshot_width: number("screenshot_width", 1280, |n| [1024, 1280, 1568].contains(&n)),
        pointer_speed: key(&file, "pointer_speed", PointerSpeed::Instant, word),
        keep_drawings: flag("keep_drawings", false),
        shortcut: keys("shortcut", "ctrl+alt+space"),
        talk_key: keys("talk_key", ""),
        dot_channel,
        dot_address,
        dot_from,
        dot_confirmed: key(&file, "dot_confirmed", None, |v| text_or_none(v, day)),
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
    /// The other AI answers when the first one of the chain can't.
    pub fallback: bool,
    pub codex: AiState,
    pub claude: AiState,
}

impl AiStates {
    /// `order`: the AIs the running brain asks, first to last (`Brain::order`). `other`: the one after the first
    /// (`Brain::fallback`).
    pub fn new(codex: AiStatus, claude: AiStatus, order: &[&str], other: Option<Ai>) -> AiStates {
        let of = |name: &str| if name == Ai::Codex.name() { codex } else { claude };
        // A provider that asks over HTTP is neither of the two: they have a list of their own.
        let usable = |ai: &&&str| [Ai::Codex.name(), Ai::Claude.name()].contains(*ai) && of(ai).usable();
        let answering = match order.iter().find(usable) {
            Some(ai) if *ai == Ai::Codex.name() => Answering::Codex,
            Some(_) => Answering::Claude,
            None => Answering::None,
        };
        AiStates { answering, fallback: other.is_some_and(|ai| of(ai.name()).usable()), codex: AiState { state: codex }, claude: AiState { state: claude } }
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

/// What Robin asks a model for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Tasks.
    Hands,
    /// Questions about the screen, lessons and what else is said.
    Answers,
    /// The live diagram.
    Drawing,
}

/// The pick for one role, and the model that runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelState {
    /// None: Automatic.
    pub value: Option<String>,
    pub source: Source,
    pub problem: Option<Problem>,
    /// `provider/model` of the next request. None: no model can be asked.
    pub active: Option<String>,
}

impl ModelState {
    pub fn new(pick: &Val<Option<String>>, active: Option<String>) -> ModelState {
        ModelState { value: pick.value.clone(), source: pick.source, problem: pick.problem, active }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Models {
    pub hands: ModelState,
    pub answers: ModelState,
    pub drawing: ModelState,
}

/// Why a provider or a model cannot be used, or why a request to it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCode {
    NoKey,
    BadKey,
    /// The user has not allowed Robin to send the screen to this address.
    NotApproved,
    NoCredit,
    Limit,
    Offline,
    NotRunning,
    NoModel,
    NoImages,
    Overloaded,
    Tls,
    TooLarge,
}

/// Why a choice is not ready: the state of a signed-in AI, or a provider's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Why {
    Ai(AiStatus),
    Provider(ProviderCode),
}

/// One row of the model picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// What goes into `model_hands` and its two siblings. None: Automatic.
    pub value: Option<String>,
    pub name: String,
    pub note: String,
    pub group: String,
    pub ready: bool,
    pub why: Option<Why>,
    pub roles: Vec<Role>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Ready,
    #[serde(untagged)]
    Not(ProviderCode),
}

/// Where a provider's address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    /// Loopback only.
    ThisMac,
    Network,
    Internet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderState {
    pub id: String,
    pub state: ProviderStatus,
    pub has_key: bool,
    /// Scheme, host and port of the address in use. None: no address is set.
    pub origin: Option<String>,
    /// The Keychain holds the user's consent for `origin`.
    pub approved: bool,
    #[serde(rename = "where")]
    pub place: Option<Where>,
    /// Robin's makers ran it with a real key.
    pub tested: bool,
}

/// The planner format chosen at daemon startup.
pub struct HandsPlanner {
    pub format: HandsFormat,
    overridden: bool,
}

impl HandsPlanner {
    pub fn start(settings: &Settings, override_value: Option<&OsStr>) -> Self {
        let format = match override_value {
            Some(value) => HandsFormat::from_word(value.to_str()),
            None if settings.planner_preview.value => HandsFormat::Lines,
            None => HandsFormat::default(),
        };
        Self { format, overridden: override_value.is_some() }
    }

    pub fn state(&self, settings: &Settings) -> HandsPlannerState {
        HandsPlannerState {
            saved: settings.planner_preview.clone(),
            active: self.format == HandsFormat::Lines,
            overridden: self.overridden,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandsPlannerState {
    pub saved: Val<bool>,
    pub active: bool,
    pub overridden: bool,
}

/// The body of `settings_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    pub v: u32,
    pub reply_to: Option<i64>,
    pub settings_file: FileState,
    pub settings: Settings,
    pub english_locales: [&'static str; 2],
    pub hands_planner: HandsPlannerState,
    pub restart_needed: Vec<&'static str>,
    pub lessons_silent: bool,
    pub ai: AiStates,
    pub models: Models,
    /// The model picker's rows.
    pub choices: Vec<Choice>,
    pub providers: Vec<ProviderState>,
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
        self.choices.iter_mut().for_each(|c| [&mut c.name, &mut c.note, &mut c.group].into_iter().for_each(cut));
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
            self.choices.truncate(keep);
            self.providers.truncate(keep);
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
    fn hands_planner_override_wins_and_invalid_saved_values_use_json() {
        let off = read(json!({}));
        let on = read(json!({"planner_preview": true}));
        assert_eq!(HandsPlanner::start(&off, None).format, HandsFormat::Json);
        assert_eq!(HandsPlanner::start(&on, None).format, HandsFormat::Lines);
        for (settings, value, expected) in [
            (&off, " LiNeS ", HandsFormat::Lines),
            (&on, "", HandsFormat::Json),
            (&on, "json", HandsFormat::Json),
            (&on, "unknown", HandsFormat::Json),
        ] {
            let planner = HandsPlanner::start(settings, Some(OsStr::new(value)));
            assert_eq!(planner.format, expected);
            let state = planner.state(settings);
            assert!(state.overridden);
            assert_eq!(state.saved, settings.planner_preview);
            assert_eq!(state.active, expected == HandsFormat::Lines);
        }
        for value in [json!(null), json!(1), json!("true"), json!([]), json!({})] {
            let invalid = read(json!({"planner_preview": value}));
            let planner = HandsPlanner::start(&invalid, None);
            assert_eq!(planner.format, HandsFormat::Json);
            assert_eq!(planner.state(&invalid).saved, Val { value: false, source: Source::Default, problem: Some(Problem::Type) });
        }
    }

    #[test]
    fn hands_planner_choice_survives_restart_and_reload_keeps_the_active_format() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("settings.json");
        let open = || Live::open(&path, Format { parse: |t| parse(t, &no_env), ..format() });
        let live = open();
        let started = HandsPlanner::start(&live.get(), None);
        std::fs::write(&path, br#"{"planner_preview":true}"#).unwrap();
        assert!(live.reload());
        let saved = started.state(&live.get());
        assert!(!saved.active && !saved.overridden);
        assert_eq!(saved.saved, Val { value: true, source: Source::File, problem: None });

        let live = open();
        let restarted = HandsPlanner::start(&live.get(), None);
        assert!(restarted.state(&live.get()).active);
        std::fs::write(&path, b"{").unwrap();
        assert!(!live.reload());
        assert_eq!(live.state().state, FileStatus::NotJson);
        assert!(restarted.state(&live.get()).saved.value);

        std::fs::write(&path, br#"{"planner_preview":false}"#).unwrap();
        assert!(live.reload());
        let disabled = restarted.state(&live.get());
        assert!(!disabled.saved.value && disabled.active);
        let reopened = open();
        assert!(!HandsPlanner::start(&reopened.get(), None).state(&reopened.get()).active);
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

    /// Every key of docs/PROTOCOL.md that has a rule of its own: what counts, and which fault the rest is told as.
    #[test]
    fn each_new_key_takes_what_the_contract_allows_and_nothing_else() {
        let get = |file: Value, name: &str| -> Value {
            let s = read(file);
            match name {
                "model_hands" => serde_json::to_value(s.model_hands),
                "model_answers" => serde_json::to_value(s.model_answers),
                "model_drawing" => serde_json::to_value(s.model_drawing),
                _ => Ok(serde_json::to_value(s).unwrap()[name].clone()),
            }
            .unwrap()
        };
        let long = format!("custom/{}", "m".repeat(201));
        for (name, default, good, bad) in [
            ("model_hands", json!(null), vec![json!("claude/sonnet"), json!("custom/org/model:8b"), json!(null)], vec![json!("sonnet"), json!("claude/"), json!("/sonnet"), json!("Claude/x"), json!("custom/a b"), json!(long)]),
            ("model_answers", json!(null), vec![json!("codex/gpt-6.1-terra")], vec![json!("codex")]),
            ("model_drawing", json!(null), vec![json!("claude/haiku")], vec![json!("haiku")]),
            ("model_fallback", json!(false), vec![json!(true)], vec![]),
            ("effort", json!("auto"), vec![json!("low"), json!("medium"), json!("high")], vec![json!("max"), json!("High")]),
            ("speech_pause_ms", json!(700), vec![json!(400), json!(2000)], vec![json!(399), json!(2001), json!(-700)]),
            ("max_steps", json!(40), vec![json!(5), json!(200)], vec![json!(4), json!(201)]),
            ("take_over", json!("wait"), vec![json!("resume"), json!("off")], vec![json!("never")]),
            ("instant_commands", json!(true), vec![json!(false)], vec![]),
            ("screenshots", json!("auto"), vec![json!("always"), json!("never")], vec![json!("yes")]),
            ("screenshot_width", json!(1280), vec![json!(1024), json!(1568)], vec![json!(1281)]),
            ("pointer_speed", json!("instant"), vec![json!("fast"), json!("balanced"), json!("slow")], vec![json!("")]),
            ("keep_drawings", json!(false), vec![json!(true)], vec![]),
            ("shortcut", json!("ctrl+alt+space"), vec![json!(""), json!("cmd+shift+k"), json!("alt+f19"), json!("ctrl+plus")], vec![json!("space"), json!("shift+a"), json!("ctrl+ctrl+a"), json!("Ctrl+A"), json!("ctrl+alt"), json!("ctrl+a+b"), json!("ctrl+f21"), json!("ctrl+f01"), json!("ctrl+")]),
            ("talk_key", json!(""), vec![json!("alt+space")], vec![json!("hold")]),
            ("dot_address", json!(null), vec![json!("dot@example.com")], vec![json!("dot"), json!("Dana <dot@example.com>"), json!("a@example.com, b@example.com"), json!("a@b@example.com"), json!("a@example"), json!("a@example..com"), json!("a b@example.com")]),
            ("dot_from", json!(null), vec![json!("dana@example.com")], vec![json!("@example.com")]),
            ("dot_confirmed", json!(null), vec![json!("2026-12-22"), json!("2028-02-29")], vec![json!("2026-02-29"), json!("2026-13-01"), json!("2026-04-31"), json!("2026-1-01"), json!("2026-12-22T10:00"), json!("yesterday")]),
        ] {
            assert_eq!(get(json!({}), name), json!({"value": default, "source": "default", "problem": null}), "{name}");
            for v in good {
                assert_eq!(get(json!({name: v}), name), json!({"value": v, "source": "file", "problem": null}), "{name} {v}");
            }
            let wrong_type = if default.is_number() { json!("700") } else { json!(7.5) };
            for (v, problem) in bad.into_iter().map(|v| (v, "value")).chain([(wrong_type, "type")]) {
                assert_eq!(get(json!({name: v}), name), json!({"value": default, "source": "default", "problem": problem}), "{name} {v}");
            }
        }
    }

    /// Someone who copies docs/settings.example.json gets the Robin they had, with every key at hand.
    #[test]
    fn the_example_file_changes_nothing() {
        let file: Value = serde_json::from_str(include_str!("../../../docs/settings.example.json")).unwrap();
        let (example, none) = (serde_json::to_value(read(file.clone())).unwrap(), serde_json::to_value(read(json!({}))).unwrap());
        for (key, v) in none.as_object().unwrap() {
            assert_eq!(example[key], json!({"value": v["value"], "source": "file", "problem": null}), "{key}");
        }
        for key in ["model_hands", "model_answers", "model_drawing"] {
            assert_eq!(file[key], Value::Null, "{key}");
        }
    }

    #[test]
    fn mail_to_the_dot_needs_both_addresses() {
        let channel = |v: Value| read(v).dot_channel;
        let (to, from) = ("dot@example.com", "dana@example.com");
        assert_eq!(channel(json!({"dot_channel": "email", "dot_address": to, "dot_from": from})), Val { value: DotChannel::Email, source: Source::File, problem: None });
        assert_eq!(channel(json!({"dot_channel": "off"})).value, DotChannel::Off);
        for file in [json!({"dot_channel": "email"}), json!({"dot_channel": "email", "dot_address": to}), json!({"dot_channel": "email", "dot_address": "dot", "dot_from": from})] {
            assert_eq!(channel(file.clone()), Val { value: DotChannel::Link, source: Source::Default, problem: Some(Problem::Value) }, "{file}");
        }
    }

    #[test]
    fn a_bad_provider_costs_only_its_own_entry() {
        let p = read(json!({"providers": {
            "gemini": {"model": "gemini-3-flash"},
            "custom": {"base_url": "https://llm.example.com/v1", "model": "org/model", "images": "off", "later": 1},
            "ollama": {},
        }}))
        .providers;
        assert_eq!((p.problem, p.source), (None, Source::File));
        assert_eq!(p.value["custom"], Provider { base_url: Some("https://llm.example.com/v1".into()), model: Some("org/model".into()), images: Images::Off });
        assert_eq!(p.value["gemini"], Provider { base_url: None, model: Some("gemini-3-flash".into()), images: Images::Auto });
        assert_eq!(p.value["ollama"], Provider::default());

        for (id, entry, problem) in [
            ("gemini", json!({"base_url": "https://evil.example.com"}), Problem::Value),
            ("custom", json!({"base_url": "https://user:key@example.com"}), Problem::Value),
            ("custom", json!({"base_url": "https://example.com/?key=1"}), Problem::Value),
            ("custom", json!({"base_url": "https://example.com/#a"}), Problem::Value),
            ("custom", json!({"base_url": "file:///etc/hosts"}), Problem::Value),
            ("custom", json!({"base_url": "https:///v1"}), Problem::Value),
            ("custom", json!({"base_url": "http://:8080"}), Problem::Value),
            ("custom", json!({"images": "maybe"}), Problem::Value),
            ("Custom", json!({}), Problem::Value),
            ("custom", json!("https://example.com"), Problem::Type),
            ("custom", json!({"model": 5}), Problem::Type),
        ] {
            let v = read(json!({"providers": {"openai": {"model": "a"}, id: entry}})).providers;
            assert_eq!((v.value.keys().map(String::as_str).collect::<Vec<_>>(), v.problem), (vec!["openai"], Some(problem)), "{id} {entry}");
        }
        assert_eq!(read(json!({"providers": []})).providers, Val { value: BTreeMap::new(), source: Source::Default, problem: Some(Problem::Type) });
    }

    #[test]
    fn only_a_program_that_no_other_user_can_change_is_run() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let mode = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let (bin, open) = (root.join("bin"), root.join("open"));
        for d in [&bin, &open] {
            std::fs::create_dir(d).unwrap();
        }
        let tool = bin.join("claude");
        std::fs::write(&tool, "").unwrap();
        mode(&tool, 0o755);
        let path = |p: &Path| read(json!({"claude_path": p})).claude_path;
        assert_eq!(path(&tool), Val { value: Some(tool.to_str().unwrap().into()), source: Source::File, problem: None });
        assert!(safe_program(Path::new("/bin/ls")), "root's");

        assert_eq!(path(&bin.join("gone")).problem, Some(Problem::Value));
        assert_eq!(path(&bin).problem, Some(Problem::Value), "a folder");
        assert!(!safe_program(Path::new("claude")), "a name is looked up somewhere else each time");
        mode(&tool, 0o644);
        assert!(!safe_program(&tool), "not executable");
        mode(&tool, 0o757);
        assert!(!safe_program(&tool), "anyone can write to it");
        mode(&tool, 0o755);

        // The folder of the link can be written to by anyone, the folder of the program cannot.
        let link = open.join("claude");
        symlink(&tool, &link).unwrap();
        assert!(safe_program(&link));
        mode(&open, 0o777);
        assert!(!safe_program(&link), "the link can be replaced");
        mode(&open, 0o755);
        mode(&bin, 0o777);
        assert!(!safe_program(&link), "the program behind the link can be replaced");
        assert!(!safe_program(&tool));
        mode(&bin, 0o755);
        assert_eq!(read(json!({"codex_path": "codex"})).codex_path.problem, Some(Problem::Value));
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
        assert_eq!(AiStates::new(Ready, Ready, &both, Some(Ai::Claude)).answering, Answering::Codex);
        assert_eq!(AiStates::new(Ready, Checking, &["claude", "codex"], Some(Ai::Claude)).answering, Answering::Claude);
        assert_eq!(AiStates::new(Limit, Unknown, &both, Some(Ai::Claude)).answering, Answering::Claude);
        assert_eq!(AiStates::new(Ready, NotInstalled, &["claude"], Some(Ai::Claude)).answering, Answering::None, "a brain on Claude alone never asks Codex");
        for failed in [Failed, Offline] {
            assert_eq!(AiStates::new(failed, NotInstalled, &both, Some(Ai::Claude)).answering, Answering::Codex, "{failed:?}: the next question goes to it again");
        }
    }

    #[test]
    fn the_other_ai_is_a_fallback_only_when_robind_would_use_it() {
        use AiStatus::*;
        let both = ["codex", "claude"];
        assert!(AiStates::new(Ready, Ready, &both, Some(Ai::Claude)).fallback);
        for claude in [NotInstalled, SignedOut, Limit] {
            assert!(!AiStates::new(Ready, claude, &both, Some(Ai::Claude)).fallback, "{claude:?}");
        }
        assert!(!AiStates::new(Ready, Ready, &["claude"], None).fallback, "robind on Claude never asks Codex");
        for (codex, says) in [(Ready, true), (Limit, false)] {
            let ai = AiStates::new(codex, Ready, &["claude", "codex"], Some(Ai::Codex));
            assert_eq!(ai.fallback, says, "a picked Claude with model_fallback on, and Codex is {codex:?}");
        }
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
        let settings = read(json!({"brain": "codex", "ambient_help": "yes", "notification_summaries": true, "speech_pause_ms": 900, "talk_key": "hold", "planner_preview": true, "providers": {"custom": {"base_url": "https://llm.example.com/v1", "model": "org/model"}}}));
        State {
            v: 1,
            reply_to: Some(7),
            settings_file: file("0f1e2d3c4b5a6978"),
            hands_planner: HandsPlanner::start(&read(json!({})), None).state(&settings),
            settings,
            english_locales: crate::tongues::ENGLISH_LOCALES,
            restart_needed: vec!["connectors"],
            lessons_silent: false,
            ai: AiStates::new(AiStatus::Limit, AiStatus::Ready, &["codex", "claude"], Some(Ai::Claude)),
            models: Models {
                hands: ModelState::new(&read(json!({"model_hands": "claude/sonnet"})).model_hands, Some("claude/sonnet".into())),
                answers: ModelState::new(&read(json!({})).model_answers, Some("codex/gpt-6.1-terra".into())),
                drawing: ModelState::new(&read(json!({"model_drawing": "haiku"})).model_drawing, None),
            },
            choices: vec![
                Choice { value: None, name: "Automatic".into(), note: "Haiku, then Sonnet when it gets hard".into(), group: "".into(), ready: true, why: None, roles: vec![Role::Hands, Role::Answers, Role::Drawing] },
                Choice { value: Some("claude/opus".into()), name: "Opus".into(), note: "Best for hard tasks, slowest".into(), group: "Claude".into(), ready: false, why: Some(Why::Ai(AiStatus::SignedOut)), roles: vec![Role::Hands, Role::Answers] },
                Choice { value: Some("openai/gpt".into()), name: "GPT".into(), note: "".into(), group: "OpenAI".into(), ready: false, why: Some(Why::Provider(ProviderCode::NoKey)), roles: vec![Role::Hands] },
            ],
            providers: vec![
                ProviderState { id: "gemini".into(), state: ProviderStatus::Ready, has_key: true, origin: Some("https://generativelanguage.googleapis.com".into()), approved: true, place: Some(Where::Internet), tested: false },
                ProviderState { id: "custom".into(), state: ProviderStatus::Not(ProviderCode::NotApproved), has_key: false, origin: None, approved: false, place: None, tested: false },
            ],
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
    fn voice_accuracy_accepts_only_exact_strings() {
        let accuracy = |value| read(json!({"voice_accuracy": value})).voice_accuracy;
        assert_eq!(read(json!({})).voice_accuracy.value, VoiceAccuracy::Apple);
        assert_eq!(accuracy(json!("best")).value, VoiceAccuracy::Best);
        assert_eq!(accuracy(json!("apple")).problem, None);
        for (input, problem) in [(json!("Best"), Problem::Value), (json!(" best"), Problem::Value), (json!(null), Problem::Type), (json!(true), Problem::Type)] {
            let setting = accuracy(input);
            assert_eq!(setting.value, VoiceAccuracy::Apple);
            assert_eq!(setting.problem, Some(problem));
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
        s.choices = vec![Choice { note: "é".repeat(300), ..s.choices[1].clone() }; 500];
        let all = s.clone().fit(usize::MAX);
        assert_eq!((all.rules.never.len(), all.rules.ignore_apps.len()), (200, 200));
        assert_eq!(all.rules.ignore_apps[0].chars().count(), 200);
        assert_eq!((all.choices.len(), all.choices[0].note.chars().count()), (200, 200));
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

    #[test]
    fn a_provider_entry_that_does_not_parse_is_refused_by_id_and_the_rest_stay() {
        let s = read(json!({"providers": {
            "ollama": {"base_url": "http://127.0.0.1:11434"},
            "custom": {"base_url": "http://user:secret@example.com"},
            "openai": {"base_url": "https://api.example.com"},
            "groq": {"model": "openai/gpt-oss-120b"},
        }}));
        assert_eq!(s.refused_providers.iter().map(String::as_str).collect::<Vec<_>>(), ["custom", "openai"], "a userinfo address, and an address for a provider whose address is fixed");
        assert_eq!(s.providers.value.keys().map(String::as_str).collect::<Vec<_>>(), ["groq", "ollama"]);
        assert!(s.providers.problem.is_some());
        assert!(read(json!({})).refused_providers.is_empty());
    }

    #[test]
    fn the_voice_language_is_english_system_or_a_checked_locale_and_nothing_else() {
        let v = |x| read(json!({"voice_language": x})).voice_language;
        assert_eq!(read(json!({})).voice_language.value, None, "absent is English");
        assert_eq!((v(json!("system")).value, v(json!("system")).problem), (Some("system".into()), None));
        assert_eq!(v(json!(null)).value, None);
        // No language of the shipped table is checked: a file that names one is a value Robin does not offer.
        let de = v(json!("de-DE"));
        assert_eq!((de.value, de.problem), (None, Some(Problem::Value)), "an unchecked language cannot be switched on by editing the file");
        assert_eq!(v(json!("xx-XX")).problem, Some(Problem::Value));
        assert_eq!(v(json!(5)).problem, Some(Problem::Type));
    }

    #[test]
    fn explicit_english_settings_are_canonical_and_refuse_other_english_tags() {
        for (input, canonical) in [(" EN_us ", "en-US"), ("eN-gb", "en-GB")] {
            let setting = read(json!({"voice_language": input})).voice_language;
            assert_eq!((setting.value.as_deref(), setting.source, setting.problem), (Some(canonical), Source::File, None));
        }
        for input in ["en", "en-CA", "en-GB-extra"] {
            let setting = read(json!({"voice_language": input})).voice_language;
            assert_eq!((setting.value, setting.source, setting.problem), (None, Source::Default, Some(Problem::Value)));
        }
    }
}
