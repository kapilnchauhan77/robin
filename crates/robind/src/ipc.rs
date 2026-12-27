//! Length-prefixed JSON framing and typed messages (docs/PROTOCOL.md).
use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 1 << 20;

pub fn encode_frame(payload: &[u8]) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    let mut v = Vec::with_capacity(4 + payload.len());
    v.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    v.extend_from_slice(payload);
    Ok(v)
}

/// Reads one frame. `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    let f = encode_frame(payload)?;
    w.write_all(&f).await?;
    w.flush().await
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Transcript {
    pub utterance: i64,
    pub text: String,
    #[serde(rename = "final", default)]
    pub is_final: bool,
    #[serde(default)]
    pub t_speech_end: Option<f64>,
    #[serde(default)]
    pub t_heard: f64,
    /// Heard while Robin itself was speaking (C4): only wake-word control phrases count.
    #[serde(default)]
    pub speaking: bool,
    /// The language the recogniser really ran in when it wrote this text (`de-DE`). Missing: English. The daemon never
    /// guesses a language from the words (docs/PROTOCOL.md, "Voice language").
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct TranscriptFrame {
    #[serde(flatten)]
    pub transcript: Transcript,
    /// A malformed optional signal must not discard the original transcript.
    pub refining: Option<serde_json::Value>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct TranscriptBetter {
    pub utterance: i64,
    pub text: String,
    pub lang: String,
    pub t_heard: f64,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Incoming {
    Hello {
        #[serde(default)]
        version: String,
        #[serde(default)]
        pid: i64,
    },
    Transcript(TranscriptFrame),
    TranscriptBetter(TranscriptBetter),
    HeldTranscript(Transcript),
    /// Which language the recogniser listens in and which one is wanted (docs/PROTOCOL.md, "Voice language"). Sent when
    /// the recogniser is ready and on each connection. `lang` empty: no recogniser runs. Unequal values forbid a spoken yes.
    Speech {
        #[serde(default)]
        lang: String,
        #[serde(default)]
        wanted: String,
    },
    /// `names`: every name the app has ("iTerm" is its file, "iTerm2" what runs), as in `screen` and `notification`.
    FrontApp {
        #[serde(default)]
        name: String,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        bundle_id: Option<String>,
    },
    ActionResult {
        id: String,
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        t_done: f64,
    },
    /// The screen for a `capture_screen` request (or the reason there is none).
    Screen(Box<crate::look::Screen>),
    /// The speaker started talking again (from audio energy), before any words are recognised. Lets the drawing
    /// wait for the rest of a sentence instead of sending half of it.
    Voice {
        #[serde(default)]
        t: f64,
    },
    /// The overlay drew the marks of `ink{id}`.
    InkShown {
        id: String,
        #[serde(default)]
        t_shown: f64,
        #[serde(default)]
        snapped: usize,
    },
    /// A task action (`act{id}`) finished. `data`: a skill's result, for the model only, never logged.
    ActResult {
        id: String,
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        t_done: f64,
        #[serde(default)]
        data: Option<serde_json::Value>,
        /// The app can take this action back (`act` kind `undo`).
        #[serde(default)]
        undo: bool,
        /// What was in front right after the action. Missing: the app could not tell in time.
        #[serde(default)]
        after: Option<Box<After>>,
        /// With `error: "interrupted"`: how many characters were typed before it stopped.
        #[serde(default)]
        typed: Option<u32>,
    },
    /// The user moved the pointer (30 points or more), clicked, scrolled or pressed a key, not through Robin.
    /// `kind`: `pointer`, `click`, `scroll`, `key`, or `esc` (Esc pressed; also `kind:"key", key:"esc"`). Cmd-Z is
    /// `kind:"key", key:"undo"`.
    UserInput {
        #[serde(default)]
        kind: String,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        t: f64,
    },
    /// The answer to a `choice_card`: a button, Enter (`ok: true`) or Esc (`ok: false`). `option`: the index of the
    /// option button clicked on a card that had `options`.
    Choice {
        id: String,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        option: Option<usize>,
        /// A lesson card's typed answer (docs/TEACH.md). The learner's own words: never logged.
        #[serde(default)]
        text: Option<String>,
        /// Why the card answered no without a click: `timeout` (its `ttl_ms` ran out) or `replaced` (a newer card).
        #[serde(default)]
        why: Option<String>,
    },
    /// The user closed (Esc) answer `id` (from `card_text`, `card` or `ink`), whole or still arriving. The app says no
    /// more of it. Ink that is not an answer's comes with its id too.
    CardClosed {
        id: String,
    },
    /// Files or text dropped on the presence mark (P6): the subject of the next request. Never logged.
    Dropped {
        #[serde(default)]
        kind: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        t: f64,
    },
    /// P5 ambient help: the menu toggle, sent at connect and on change. Off clears what was heard and read at once.
    Ambient {
        #[serde(default)]
        on: bool,
    },
    /// Eval only (`ROBIN_EVAL=1`, on the eval socket): a final transcript, as if spoken.
    InjectTranscript {
        text: String,
    },
    /// A Notification Center banner the app read (P5 notification summary). Content: never logged.
    Notification {
        #[serde(default)]
        app: String,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        t: f64,
    },
    /// Speech `id` finished (`ok: false`: it could not be spoken or was cut off) (C4).
    Spoke {
        id: String,
        #[serde(default)]
        ok: bool,
    },
    /// The settings window opened or closed (docs/PROTOCOL.md, "Settings").
    SettingsWatch {
        id: i64,
        #[serde(default)]
        on: bool,
    },
    /// The app wrote one of the files in `~/Robin`: read them now.
    SettingsReload {
        id: i64,
    },
    /// What robind makes of one rule line. The user's own words: never logged.
    RuleCheck {
        id: i64,
        #[serde(default)]
        text: String,
    },
    AiSignIn {
        id: i64,
        ai: crate::settings::Ai,
    },
    AiSignInCancel {
        id: i64,
    },
    PeopleList {
        id: i64,
    },
    /// A person's name: never logged.
    PeopleForget {
        id: i64,
        #[serde(default)]
        name: String,
    },
    PeopleClear {
        id: i64,
    },
    ActivityErase {
        id: i64,
    },
    /// Words typed to Robin in the bar, answered with `typed_ok{id}`. The user's own words: never logged.
    Typed {
        id: String,
        text: String,
        /// `[start, end)` ranges of `text`, in Unicode scalar values (`char`), that came from the clipboard or a drop.
        #[serde(default)]
        pasted: Vec<(usize, usize)>,
        #[serde(default)]
        t: f64,
    },
    /// The microphone button: after `true` the next sentence needs no "Robin".
    Listen {
        #[serde(default)]
        on: bool,
    },
    /// A button of the bar for the running or the last task.
    Task {
        #[serde(rename = "do")]
        what: TaskDo,
    },
    /// The bar has (true) or lost the keyboard.
    Bar {
        #[serde(default)]
        focus: bool,
    },
    /// The user stopped typing in the bar for a moment: a request is about to come.
    Prepare,
    /// The app wrote or removed this provider's Keychain item.
    ProviderKeyChanged {
        provider: String,
    },
    /// Ask this model one small question, answered with `provider_done{id}`.
    ProviderTest {
        id: i64,
        provider: String,
        model: String,
    },
    /// List the provider's models, answered with `provider_done{id}`.
    ProviderModels {
        id: i64,
        provider: String,
    },
    /// The answer to `dot_draft{ref}`. `ok`: macOS opened the link, nothing more.
    DotDrafted {
        #[serde(rename = "ref")]
        reference: String,
        #[serde(default)]
        ok: bool,
        /// `no_app`, `not_openai`, `refused` or `typing`.
        #[serde(default)]
        code: Option<String>,
    },
    /// "Send a test email" in the settings window, after the user's click. With the email channel set up robind shows the
    /// card of an email to the dot, which waits for its own click. Otherwise nothing leaves and a card says so.
    DotTest,
    #[serde(other)]
    Unknown,
}

/// Characters of `typed` that are read.
pub const MAX_TYPED: usize = 4000;

/// What a button of the bar does with a task.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskDo {
    Stop,
    GoOn,
    Again,
    /// A button of a newer app: nothing happens.
    #[serde(other)]
    Unknown,
}

/// `act_result.after`: a few accessibility calls made right after the action. Screen text: never logged.
#[derive(Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct After {
    pub pid: Option<i64>,
    pub app: Option<String>,
    pub window: Option<i64>,
    pub title: Option<String>,
    pub layer: Layer,
    /// The text of the dialog or sheet on top.
    pub dialog: Option<String>,
    pub focus: Option<AfterFocus>,
    /// The label of the default button.
    pub default: Option<String>,
}

#[derive(Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct AfterFocus {
    /// Missing when the task's last look did not list this element.
    pub id: Option<String>,
    pub role: String,
    pub label: Option<String>,
    pub secure: bool,
    /// Text can be typed into it.
    pub text: bool,
}

/// What an element, or what is on top after an action, belongs to.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Menu,
    Sheet,
    Dialog,
    Popover,
    Menubar,
    /// Also any word this robind does not know.
    #[default]
    #[serde(other)]
    Window,
}

/// The part of Robin that sent an `act`, by the letters before the number in its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActOwner {
    Hands,
    Dot,
}

/// The answer of a question about the screen (`an.l12`, `an.l12.2`) said in `lang` (the locale the user speaks, `de-DE`):
/// the model was told to write it in that language. Everything else Robin says keeps English, a fixed sentence of its own
/// (`an.model…`), a history answer (`an.h…`) and a job's news (`jb.…`) included. None: nothing changes, not a byte.
pub fn with_language(m: Outgoing, lang: Option<&str>) -> Outgoing {
    match (m, lang) {
        (Outgoing::Speak { id, text }, Some(l)) if id.strip_prefix("an.l").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) => {
            Outgoing::SpeakIn { id, text, lang: l.to_string() }
        }
        (m, _) => m,
    }
}

pub fn act_owner(id: &str) -> Option<ActOwner> {
    let n = id.find(|c: char| c.is_ascii_digit())?;
    match &id[..n] {
        "h" => Some(ActOwner::Hands),
        "dot" => Some(ActOwner::Dot),
        _ => None,
    }
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Idle,
    Listening,
    Heard,
    Acting,
    Done,
    Error,
    /// Diagram mode is on: a calm mark with the label "Drawing… (say “stop drawing” to end)".
    Drawing,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    OpenApp { path: String },
    QuitApp { bundle_id: String },
    OpenUrl { url: String },
    /// Relaunch Robin.app (and with it robind): "Robin, restart", after granting Screen Recording.
    RestartApp,
}

/// The fields a task adds to `capture_screen`. All None: a look as every other part asks for it, answered at once and
/// with a picture.
#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct TaskLook {
    /// Element ids stay the same between the looks of this task and are never reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// The picture's width in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settle: Option<Settle>,
    /// Request only a fresh front process and window for the checked new-tab shortcut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub front_window: Option<bool>,
}

/// Reserved snapshot id for a front-window reply, which contains no element references.
pub(crate) const FRONT_WINDOW_SNAPSHOT: &str = "front_window";

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Picture {
    No,
    Yes,
    /// The app decides.
    Auto,
}

/// Answer when the screen has changed, not at once.
#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Settle {
    /// The `hash` of the look before the action. None: any change counts.
    pub base: Option<String>,
    /// Also wait until two looks in a row are the same.
    pub stable: bool,
    /// The element Robin just typed into: its text alone is no change.
    pub own: Option<String>,
    pub max_ms: u32,
}

/// What the daemon judged. The app compares it with the live screen just before the first event of the action.
#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Expect {
    pub pid: Option<i64>,
    pub window: Option<i64>,
    pub role: Option<String>,
    pub label: Option<String>,
    /// For `key` and `type`: what has the keyboard.
    pub focus: Option<ExpectFocus>,
    /// For `key` and `type`: the label of the default button.
    pub default: Option<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct ExpectFocus {
    pub role: String,
    pub label: String,
}

/// What `typed` was taken for.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TypedAs {
    Command,
    Task,
    Steer,
    Question,
    Answer,
    Handoff,
    Setting,
    Refused,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    Working,
    /// It goes on by itself after a rest.
    PausedShort,
    Paused,
    /// For an OK.
    Waiting,
    /// A question to the user.
    Asking,
    /// `max_steps` was reached.
    Limit,
    Done,
    Stopped,
    Failed,
}

/// What a click on Settings would repair.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskFix {
    SignIn,
    Permission,
    Provider,
    Screenshots,
}

/// The body of `task_state`. `label` and `say` can hold screen text: never logged.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct TaskState {
    pub id: String,
    pub phase: TaskPhase,
    pub label: String,
    /// Model turns, as `max_steps` counts them.
    pub step: u32,
    pub max: u32,
    /// Actions done (`act.step` counts these).
    pub actions: u32,
    /// Run time without pauses. The app counts on from here while `phase` is `working`.
    pub ms: u64,
    /// From the request to the first action.
    pub first_ms: Option<u64>,
    /// The model's name as the user reads it.
    pub model: Option<String>,
    /// What Robin says about the task: its question, or how it ended.
    pub say: Option<String>,
    /// Why it ended: the `why` of the task's audit record.
    pub end: Option<String>,
    pub fix: Option<TaskFix>,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeardStage {
    /// Still changing.
    Live,
    /// Robin acts on it.
    Sent,
    /// Taken as more words for the sentence before it.
    Joined,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outgoing {
    Presence {
        state: PresenceState,
        label: Option<String>,
    },
    Action {
        id: String,
        #[serde(flatten)]
        action: Action,
    },
    /// Capture the display the pointer is on (with `ax`, the one holding the front app's window) and answer with `screen{id}`.
    CaptureScreen {
        id: String,
        /// Also list the front window's accessibility elements (`elements`, `snapshot` in the answer).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        ax: bool,
        #[serde(flatten)]
        look: TaskLook,
    },
    /// P5 ambient help: a `capture_screen` with no image, only the front window's elements (`ax_only`). The app takes
    /// no screenshot and keeps no snapshot for it.
    #[serde(rename = "capture_screen")]
    Glance {
        id: String,
        ax: bool,
        ax_only: bool,
    },
    /// Do one task step (docs/HANDS.md 1.6). `action`: one row of the action table, `el` an element id of
    /// `snapshot`, `x, y` in global screen points, `under` the element a click by point was judged by. The frame also names
    /// the ignored apps (`look::frame`).
    Act {
        id: String,
        task: String,
        step: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
        action: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        expect: Option<Box<Expect>>,
    },
    /// Stop the unfinished part of `act{id}`. The app answers an interrupted action with `interrupted`.
    ActCancel {
        id: String,
    },
    /// A card with two buttons. Enter presses `yes`, Esc presses `no`. Answered with `choice{id, ok}`; no answer
    /// before `ttl_ms` counts as no.
    ChoiceCard {
        id: String,
        text: String,
        yes: String,
        no: String,
        ttl_ms: u64,
        /// A task's question (HANDS.md 1.3): up to 4 answers as buttons instead of `yes`. Answered with
        /// `choice{id, ok: true, option}`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
        /// Only a click answers it: no key and no spoken yes.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        click_only: bool,
    },
    /// A `choice_card` that was not asked for (P5 ambient help, a suggestion). `keys: false`: Enter and Esc stay with
    /// the user's app; only a click on a button answers it.
    #[serde(rename = "choice_card")]
    AmbientCard {
        id: String,
        text: String,
        yes: String,
        no: String,
        ttl_ms: u64,
        keys: bool,
    },
    /// A lesson's question card (docs/TEACH.md): `keys: false`, a text field for a typed answer (`input: true`), up
    /// to 4 option buttons and a Stop button. Answered with `choice{id, ok, option?, text?, why?}`.
    #[serde(rename = "choice_card")]
    LessonCard {
        id: String,
        text: String,
        yes: String,
        no: String,
        ttl_ms: u64,
        keys: bool,
        input: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
    },
    /// Draw these marks (global screen points, top-left origin) on top of the screen.
    Ink {
        id: String,
        marks: Vec<crate::look::Mark>,
        ttl_ms: u64,
        /// Keep the marks that are already up.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        add: bool,
    },
    /// Show this text under the presence mark.
    Card {
        text: String,
        ttl_ms: u64,
        error: bool,
    },
    /// The whole answer `id`, said aloud as `an.<id>`, or the card that ends its growing text (`CardText`): the app
    /// drops it when the user closed that answer. An app from before `card_text` ignores the id and shows it.
    #[serde(rename = "card")]
    AnswerCard {
        id: String,
        text: String,
        ttl_ms: u64,
        error: bool,
    },
    /// The answer to screen question `id` so far, always all of it, shown on the card while the rest arrives. Empty:
    /// take that text down. An app that does not know it shows the whole answer from `Card` alone.
    CardText {
        id: String,
        text: String,
    },
    /// Remove all ink and the card. A choice card stays.
    ClearInk,
    /// Remove only the newest mark of this kind. Other marks and the card stay.
    #[serde(rename = "clear_ink")]
    ClearMark {
        only: crate::look::MarkKind,
    },
    /// Take down the choice card `id` without an answer (the daemon has one already). Another card stays.
    DismissChoice {
        id: String,
    },
    /// Say `text` aloud (C4). Never contains the word "Robin". The app answers with `spoke`.
    Speak {
        id: String,
        text: String,
    },
    /// [`Outgoing::Speak`] in a language other than English, as `{"type":"speak","id","text","lang"}`. Built only by
    /// [`with_language`] at the wire: English `speak` messages keep their bytes.
    #[serde(rename = "speak")]
    SpeakIn {
        id: String,
        text: String,
        lang: String,
    },
    /// Stop speaking now (C4).
    SpeakStop,
    /// What the settings window shows. Holds the user's rules: never logged or audited.
    SettingsState(Box<crate::settings::State>),
    /// A voice command changed a setting. The app writes it to settings.json.
    SettingsSet {
        key: &'static str,
        value: serde_json::Value,
    },
    /// Empty `words`: the rule can never match.
    RuleChecked {
        id: i64,
        words: Vec<String>,
        app: Option<String>,
    },
    /// Never logged or audited.
    PeopleNames {
        id: i64,
        names: Vec<String>,
        more: usize,
    },
    SettingsDone {
        id: i64,
        ok: bool,
        code: Option<&'static str>,
    },
    /// What `typed{id}` was taken for.
    TypedOk {
        id: String,
        #[serde(rename = "as")]
        taken: TypedAs,
    },
    /// A task changed. Never logged.
    TaskState(Box<TaskState>),
    /// The words of one sentence to Robin, for the bar. Never logged.
    Heard {
        utt: i64,
        text: String,
        stage: HeardStage,
    },
    /// The answer to `provider_test` and `provider_models`.
    ProviderDone {
        id: i64,
        ok: bool,
        code: Option<crate::settings::ProviderCode>,
        /// `provider_test`: from the question to the first word.
        first_ms: Option<u64>,
        /// `provider_models`: the names, as `provider_test` takes them.
        models: Vec<String>,
    },
    /// Put this text in the message box of the user's dot. One `ref` opens the link at most once. An empty
    /// text opens no link: ChatGPT only comes to the front. Never logged.
    DotDraft {
        #[serde(rename = "ref")]
        reference: String,
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, b"{\"type\":\"hello\"}").await.unwrap();
        let got = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(got, b"{\"type\":\"hello\"}");
    }

    #[test]
    fn length_is_big_endian() {
        let f = encode_frame(b"abc").unwrap();
        assert_eq!(&f[..4], &[0, 0, 0, 3]);
        assert_eq!(&f[4..], b"abc");
    }

    #[tokio::test]
    async fn clean_eof_is_none() {
        let (a, mut b) = tokio::io::duplex(64);
        drop(a);
        assert!(read_frame(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversize_rejected() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&((MAX_FRAME as u32 + 1).to_be_bytes())).await.unwrap();
        assert!(read_frame(&mut b).await.is_err());
        assert!(encode_frame(&vec![0u8; MAX_FRAME + 1]).is_err());
        assert!(encode_frame(&vec![0u8; MAX_FRAME]).is_ok());
    }

    #[tokio::test]
    async fn truncated_body_is_error() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0, 0, 10, 1, 2]).await.unwrap();
        drop(a);
        assert!(read_frame(&mut b).await.is_err());
    }

    #[test]
    fn parses_known_and_unknown() {
        let m: Incoming = serde_json::from_str(
            r#"{"type":"transcript","utterance":3,"text":"hi","final":true,"t_speech_end":null,"t_heard":1.5,"extra":1}"#,
        )
        .unwrap();
        match m {
            Incoming::Transcript(TranscriptFrame { transcript: t, .. }) => {
                assert_eq!(t.utterance, 3);
                assert!(t.is_final);
                assert_eq!(t.t_speech_end, None);
            }
            _ => panic!(),
        }
        let u: Incoming = serde_json::from_str(r#"{"type":"future_thing","x":1}"#).unwrap();
        assert_eq!(u, Incoming::Unknown);
    }

    #[test]
    fn hands_messages() {
        let m: Incoming = serde_json::from_str(r#"{"type":"act_result","id":"h1.2","ok":false,"error":"no_element","t_done":5.0}"#).unwrap();
        assert_eq!(m, Incoming::ActResult { id: "h1.2".into(), ok: false, error: Some("no_element".into()), t_done: 5.0, data: None, undo: false, after: None, typed: None });
        let m: Incoming = serde_json::from_str(r#"{"type":"user_input","kind":"click","t":1.0}"#).unwrap();
        assert!(matches!(m, Incoming::UserInput { kind, key: None, .. } if kind == "click"));
        let m: Incoming = serde_json::from_str(r#"{"type":"choice","id":"c1","ok":true}"#).unwrap();
        assert_eq!(m, Incoming::Choice { id: "c1".into(), ok: true, option: None, text: None, why: None });
        // capture_screen carries ax only when asked
        let v = serde_json::to_value(Outgoing::CaptureScreen { id: "l1".into(), ax: false, look: Default::default() }).unwrap();
        assert!(v.get("ax").is_none());
        let v = serde_json::to_value(Outgoing::CaptureScreen { id: "h1.c1".into(), ax: true, look: Default::default() }).unwrap();
        assert_eq!(v["ax"], true);
        let v = serde_json::to_value(Outgoing::Act { id: "h1.1".into(), task: "h1".into(), step: 1, snapshot: Some("s9".into()), action: serde_json::json!({"kind":"press","el":"e3"}), expect: None }).unwrap();
        assert_eq!((v["type"].as_str(), v["action"]["kind"].as_str(), v["snapshot"].as_str()), (Some("act"), Some("press"), Some("s9")));
        let v = serde_json::to_value(Outgoing::ChoiceCard { id: "c1".into(), text: "Press Send?".into(), yes: "Send".into(), no: "Cancel".into(), ttl_ms: 60_000, options: vec![], click_only: false }).unwrap();
        assert_eq!((v["type"].as_str(), v["yes"].as_str(), v["ttl_ms"].as_u64()), (Some("choice_card"), Some("Send"), Some(60_000)));
        assert!(v.get("options").is_none(), "an approval card has no options");
        // a task's question: options as buttons, answered with the option's index
        let v = serde_json::to_value(Outgoing::ChoiceCard { id: "c2".into(), text: "Which repo?".into(), yes: String::new(), no: "Cancel".into(), ttl_ms: 62_000, options: vec!["robin".into(), "notchling".into()], click_only: false }).unwrap();
        assert_eq!(v["options"], serde_json::json!(["robin", "notchling"]));
        let m: Incoming = serde_json::from_str(r#"{"type":"choice","id":"c2","ok":true,"option":1}"#).unwrap();
        assert_eq!(m, Incoming::Choice { id: "c2".into(), ok: true, option: Some(1), text: None, why: None });
    }

    #[test]
    fn speech_messages() {
        let v = serde_json::to_value(Outgoing::Speak { id: "l1.s3".into(), text: "I read the code.".into() }).unwrap();
        assert_eq!(v, serde_json::json!({"type": "speak", "id": "l1.s3", "text": "I read the code."}));
        assert_eq!(serde_json::to_value(Outgoing::SpeakStop).unwrap(), serde_json::json!({"type": "speak_stop"}));
        let m: Incoming = serde_json::from_str(r#"{"type":"spoke","id":"l1.s3","ok":true}"#).unwrap();
        assert_eq!(m, Incoming::Spoke { id: "l1.s3".into(), ok: true });
        let m: Incoming = serde_json::from_str(r#"{"type":"transcript","utterance":4,"text":"Robin, quiet","final":true,"speaking":true}"#).unwrap();
        assert!(matches!(m, Incoming::Transcript(TranscriptFrame { transcript: t, .. }) if t.speaking));
        let m: Incoming = serde_json::from_str(r#"{"type":"transcript","utterance":4,"text":"hi","final":true}"#).unwrap();
        assert!(matches!(m, Incoming::Transcript(TranscriptFrame { transcript: t, .. }) if !t.speaking), "speaking defaults to false");
    }

    #[test]
    fn lesson_card_messages() {
        let v = serde_json::to_value(Outgoing::LessonCard { id: "l1.q2".into(), text: "Who frees it?".into(), yes: String::new(), no: "Stop".into(), ttl_ms: 600_000, keys: false, input: true, options: vec![] }).unwrap();
        assert_eq!((v["type"].as_str(), v["keys"].as_bool(), v["input"].as_bool(), v["no"].as_str()), (Some("choice_card"), Some(false), Some(true), Some("Stop")));
        assert!(v.get("options").is_none());
        let m: Incoming = serde_json::from_str(r#"{"type":"choice","id":"l1.q2","ok":true,"text":"the owner"}"#).unwrap();
        assert_eq!(m, Incoming::Choice { id: "l1.q2".into(), ok: true, option: None, text: Some("the owner".into()), why: None });
        let m: Incoming = serde_json::from_str(r#"{"type":"choice","id":"l1.q2","ok":false,"why":"timeout"}"#).unwrap();
        assert_eq!(m, Incoming::Choice { id: "l1.q2".into(), ok: false, option: None, text: None, why: Some("timeout".into()) });
    }

    #[test]
    fn settings_messages() {
        let read = |s: &str| serde_json::from_str::<Incoming>(s).unwrap();
        assert_eq!(read(r#"{"type":"settings_watch","id":1,"on":true}"#), Incoming::SettingsWatch { id: 1, on: true });
        assert_eq!(read(r#"{"type":"settings_reload","id":2}"#), Incoming::SettingsReload { id: 2 });
        assert_eq!(read(r#"{"type":"rule_check","id":3,"text":"send money"}"#), Incoming::RuleCheck { id: 3, text: "send money".into() });
        assert_eq!(read(r#"{"type":"ai_sign_in","id":4,"ai":"claude"}"#), Incoming::AiSignIn { id: 4, ai: crate::settings::Ai::Claude });
        assert_eq!(read(r#"{"type":"ai_sign_in_cancel","id":5}"#), Incoming::AiSignInCancel { id: 5 });
        assert_eq!(read(r#"{"type":"people_list","id":6}"#), Incoming::PeopleList { id: 6 });
        assert_eq!(read(r#"{"type":"people_forget","id":7,"name":"Jonas"}"#), Incoming::PeopleForget { id: 7, name: "Jonas".into() });
        assert_eq!(read(r#"{"type":"people_clear","id":8}"#), Incoming::PeopleClear { id: 8 });
        assert_eq!(read(r#"{"type":"activity_erase","id":9}"#), Incoming::ActivityErase { id: 9 });

        let write = |m: Outgoing| serde_json::to_value(m).unwrap();
        assert_eq!(write(Outgoing::SettingsSet { key: "speak_answers", value: false.into() }), serde_json::json!({"type": "settings_set", "key": "speak_answers", "value": false}));
        assert_eq!(write(Outgoing::RuleChecked { id: 3, words: vec!["send".into()], app: None }), serde_json::json!({"type": "rule_checked", "id": 3, "words": ["send"], "app": null}));
        assert_eq!(write(Outgoing::PeopleNames { id: 6, names: vec!["Jonas".into()], more: 0 }), serde_json::json!({"type": "people_names", "id": 6, "names": ["Jonas"], "more": 0}));
        assert_eq!(write(Outgoing::SettingsDone { id: 7, ok: false, code: Some("not_found") }), serde_json::json!({"type": "settings_done", "id": 7, "ok": false, "code": "not_found"}));
    }

    #[test]
    fn ambient_messages() {
        let m: Incoming = serde_json::from_str(r#"{"type":"ambient","on":true}"#).unwrap();
        assert_eq!(m, Incoming::Ambient { on: true });
        let v = serde_json::to_value(Outgoing::Glance { id: "amb1".into(), ax: true, ax_only: true }).unwrap();
        assert_eq!((v["type"].as_str(), v["ax_only"].as_bool()), (Some("capture_screen"), Some(true)));
        let v = serde_json::to_value(Outgoing::DismissChoice { id: "c3".into() }).unwrap();
        assert_eq!(v, serde_json::json!({"type": "dismiss_choice", "id": "c3"}));
        let v = serde_json::to_value(Outgoing::AmbientCard { id: "amb2".into(), text: "t".into(), yes: "Thanks".into(), no: "Dismiss".into(), ttl_ms: 1, keys: false }).unwrap();
        assert_eq!((v["type"].as_str(), v["keys"].as_bool()), (Some("choice_card"), Some(false)));
    }

    #[test]
    fn growing_answer_messages() {
        let v = serde_json::to_value(Outgoing::CardText { id: "l3".into(), text: "It is".into() }).unwrap();
        assert_eq!(v, serde_json::json!({"type": "card_text", "id": "l3", "text": "It is"}));
        // An app from before `card_text` must still read this one as a plain card.
        let v = serde_json::to_value(Outgoing::AnswerCard { id: "l3".into(), text: "It is here.".into(), ttl_ms: 8000, error: false }).unwrap();
        assert_eq!(v, serde_json::json!({"type": "card", "id": "l3", "text": "It is here.", "ttl_ms": 8000, "error": false}));
        let m: Incoming = serde_json::from_str(r#"{"type":"card_closed","id":"l3"}"#).unwrap();
        assert_eq!(m, Incoming::CardClosed { id: "l3".into() });
    }

    #[test]
    fn action_serializes_flat() {
        let m = Outgoing::Action {
            id: "a1".into(),
            action: Action::OpenApp { path: "/x.app".into() },
        };
        let v: serde_json::Value = serde_json::to_value(&m).unwrap();
        assert_eq!(v["type"], "action");
        assert_eq!(v["kind"], "open_app");
        assert_eq!(v["path"], "/x.app");
        let p = serde_json::to_value(Outgoing::Presence {
            state: PresenceState::Heard,
            label: Some("Open X".into()),
        })
        .unwrap();
        assert_eq!(p["state"], "heard");
    }

    /// tests/fixtures/contracts.json, which the app's tests read too: one wrong name and the two sides do not talk.
    fn fixtures(side: &str) -> std::collections::BTreeMap<String, serde_json::Value> {
        let all: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/contracts.json")).unwrap();
        serde_json::from_value(all[side].clone()).unwrap()
    }

    #[test]
    fn the_app_gets_every_new_message_as_the_contract_says() {
        use crate::look::{Mark, MarkKind, Pt, Rect};
        use serde_json::json;
        let act = |id: &str, step, snapshot: Option<&str>, action, expect| Outgoing::Act { id: id.into(), task: "h3".into(), step, snapshot: snapshot.map(Into::into), action, expect: Some(Box::new(expect)) };
        let place = Expect { pid: Some(812), window: Some(4411), ..Default::default() };
        let models = |id, ok, code, first_ms, models: &[&str]| Outgoing::ProviderDone { id, ok, code, first_ms, models: models.iter().map(|m| m.to_string()).collect() };
        let state = TaskState { id: "h3".into(), phase: TaskPhase::Working, label: "Pressing Save…".into(), step: 3, max: 40, actions: 9, ms: 12_100, first_ms: Some(1400), model: Some("Haiku".into()), say: None, end: None, fix: None };
        let failed = TaskState { phase: TaskPhase::Failed, label: "Stopped".into(), step: 4, ms: 13_000, first_ms: None, model: None, say: Some("Claude is signed out.".into()), end: Some("model".into()), fix: Some(TaskFix::SignIn), ..state.clone() };
        let sent = [
            ("capture_screen", Outgoing::CaptureScreen {
                id: "h3.c2".into(),
                ax: true,
                look: TaskLook { task: Some("h3".into()), picture: Some(Picture::Auto), width: Some(1280), settle: Some(Settle { base: Some("9f3a0c12".into()), stable: true, own: Some("e9".into()), max_ms: 1500 }), front_window: None },
            }),
            ("act", act("h3.7", 7, Some("s12"), json!({"kind": "click", "el": "e12", "button": "left", "count": 1, "mods": []}), Expect { role: Some("AXButton".into()), label: Some("Send".into()), ..place.clone() })),
            ("act_key", act("h3.8", 8, None, json!({"kind": "key", "keys": ["down", "down"]}), Expect { focus: Some(ExpectFocus { role: "AXTextArea".into(), label: "Body".into() }), default: Some("Send".into()), ..place })),
            ("act_cancel", Outgoing::ActCancel { id: "h3.7".into() }),
            ("ink", Outgoing::Ink {
                id: "h3.i1".into(),
                marks: vec![Mark { el: Some("e12".into()), color: Some("#C04040".into()), n: Some(2), points: vec![Pt { x: 10.0, y: 20.0 }, Pt { x: 40.0, y: 25.0 }], ..Mark::new(MarkKind::Path, Rect { x: 10.0, y: 20.0, w: 30.0, h: 5.0 }, Some("Drag here".into())) }],
                ttl_ms: 8000,
                add: true,
            }),
            ("clear_mark", Outgoing::ClearMark { only: MarkKind::Note }),
            ("choice_card", Outgoing::ChoiceCard { id: "dot1".into(), text: "Open this in ChatGPT?".into(), yes: "Open in ChatGPT".into(), no: "Do it here".into(), ttl_ms: 60_000, options: vec![], click_only: true }),
            ("typed_ok", Outgoing::TypedOk { id: "t1".into(), taken: TypedAs::Task }),
            ("task_state", Outgoing::TaskState(Box::new(state))),
            ("task_state_failed", Outgoing::TaskState(Box::new(failed))),
            ("heard", Outgoing::Heard { utt: 12, text: "Robin, open Notes".into(), stage: HeardStage::Live }),
            ("provider_done", models(4, true, None, Some(820), &[])),
            ("provider_done_models", models(5, true, None, None, &["qwen3-vl:8b", "gemma4"])),
            ("provider_done_failed", models(6, false, Some(crate::settings::ProviderCode::NotRunning), None, &[])),
            ("dot_draft", Outgoing::DotDraft { reference: "d7".into(), text: "Plan a dinner with Dana for eight".into() }),
            ("settings_set_text", Outgoing::SettingsSet { key: "model_hands", value: "claude/sonnet".into() }),
            ("settings_set_number", Outgoing::SettingsSet { key: "max_steps", value: 1.into() }),
            ("settings_set_object", Outgoing::SettingsSet { key: "providers", value: json!({"gemini": {"model": "gemini-3-flash"}}) }),
            ("speak_in", with_language(Outgoing::Speak { id: "an.l12".into(), text: "Auf dem Bildschirm ist eine Tabelle.".into() }, Some("de-DE"))),
        ];
        let sent = sent.into_iter().map(|(name, m)| (name.to_string(), serde_json::to_value(m).unwrap())).collect();
        assert_eq!(fixtures("to_app"), sent);
    }

    #[test]
    fn the_app_s_new_messages_are_read_as_the_contract_says() {
        use crate::look::{Element, Rect, Screen, Settled};
        let mut sent = fixtures("to_daemon");
        let mut read = |name: &str| serde_json::from_value::<Incoming>(sent.remove(name).unwrap()).unwrap();
        let result = |id: &str, ok, error: Option<&str>, t_done, undo, after, typed| Incoming::ActResult { id: id.into(), ok, error: error.map(Into::into), t_done, data: None, undo, after, typed };
        let Incoming::Screen(screen) = read("screen") else { panic!() };
        assert_eq!(*screen, Screen {
            id: "h3.c2".into(),
            task: Some("h3".into()),
            pid: Some(812),
            bundle_id: Some("com.apple.mail".into()),
            window: Some(4411),
            hash: Some("9f3a0c12".into()),
            cut: true,
            settled: Some(Settled::Changed),
            waited_ms: 96.0,
            walk_ms: 31.0,
            alert: true,
            menus: vec!["File".into(), "Edit".into()],
            running: vec!["Mail".into(), "Safari".into()],
            crop: Some(Rect { x: 100.0, y: 40.0, w: 1100.0, h: 760.0 }),
            elements: vec![Element { id: "e12".into(), role: "AXCheckBox".into(), label: "All".into(), state: Some("on".into()), layer: Layer::Dialog, dialog: Some("Delete this note?".into()), value_len: 412, enabled: true, ..Default::default() }],
            ..Default::default()
        });
        assert_eq!(read("act_result"), result("h3.7", true, None, 81234.5, true, Some(Box::new(After {
            pid: Some(812),
            app: Some("Mail".into()),
            window: Some(4411),
            title: Some("New Message".into()),
            layer: Layer::Sheet,
            dialog: Some("Save this draft?".into()),
            focus: Some(AfterFocus { id: Some("e9".into()), role: "AXTextArea".into(), label: Some("Body".into()), secure: false, text: true }),
            default: Some("Send".into()),
        })), None));
        assert_eq!(read("act_interrupted"), result("h3.8", false, Some("interrupted"), 81300.5, false, None, Some(14)));
        assert_eq!(read("typed"), Incoming::Typed { id: "t1".into(), text: "send this to Dana".into(), pasted: vec![(5, 9)], t: 1000.5 });
        assert_eq!(read("listen"), Incoming::Listen { on: true });
        assert_eq!(read("task"), Incoming::Task { what: TaskDo::GoOn });
        assert_eq!(read("bar"), Incoming::Bar { focus: true });
        assert_eq!(read("prepare"), Incoming::Prepare);
        assert_eq!(read("provider_key_changed"), Incoming::ProviderKeyChanged { provider: "gemini".into() });
        assert_eq!(read("provider_test"), Incoming::ProviderTest { id: 4, provider: "gemini".into(), model: "gemini-3-flash".into() });
        assert_eq!(read("provider_models"), Incoming::ProviderModels { id: 5, provider: "ollama".into() });
        assert_eq!(read("dot_drafted"), Incoming::DotDrafted { reference: "d7".into(), ok: false, code: Some("typing".into()) });
        assert_eq!(read("speech"), Incoming::Speech { lang: "de-DE".into(), wanted: "de-DE".into() });
        let Incoming::Transcript(TranscriptFrame { transcript: t, .. }) = read("transcript_in") else { panic!() };
        assert_eq!((t.utterance, t.text.as_str(), t.is_final, t.lang.as_deref()), (5, "Robin, ja", true, Some("de-DE")));
        assert_eq!(read("dot_test"), Incoming::DotTest);
        assert!(sent.is_empty(), "not read: {:?}", sent.keys());
    }

    #[test]
    fn only_the_answers_to_a_screen_question_carry_the_language_they_are_said_in() {
        let speak = |id: &str| Outgoing::Speak { id: id.into(), text: "Hallo".into() };
        let wire = |m: Outgoing| serde_json::to_value(m).unwrap();
        for id in ["an.l1", "an.l12.2"] {
            assert_eq!(wire(with_language(speak(id), Some("de-DE")))["lang"], "de-DE", "{id}");
        }
        // Robin's own fixed sentences, a history answer and a job's news stay as they were.
        for id in ["an.model", "an.h3", "jb.2", "an.l", "an.lx"] {
            assert!(wire(with_language(speak(id), Some("de-DE"))).get("lang").is_none(), "{id}");
        }
        // English: the same bytes as before the field existed.
        assert_eq!(wire(with_language(speak("an.l1"), None)), wire(speak("an.l1")));
        assert_eq!(wire(speak("an.l1")), serde_json::json!({"type": "speak", "id": "an.l1", "text": "Hallo"}));
        // A message that is no speech passes through.
        assert_eq!(wire(with_language(Outgoing::SpeakStop, Some("de-DE"))), wire(Outgoing::SpeakStop));
    }

    /// A newer app can send a word this robind does not know. The message must still count.
    #[test]
    fn a_word_of_a_newer_app_does_not_cost_the_message() {
        let read = |s: &str| serde_json::from_str::<Incoming>(s).unwrap();
        assert!(matches!(read(r#"{"type":"act_result","id":"h1.1","ok":true,"after":{"layer":"palette","app":"Mail"}}"#), Incoming::ActResult { after: Some(a), .. } if a.layer == Layer::Window && a.app.as_deref() == Some("Mail")));
        assert!(matches!(read(r#"{"type":"screen","id":"h1.c1","settled":"later","elements":[{"id":"e1","layer":"palette"}]}"#), Incoming::Screen(s) if s.settled == Some(crate::look::Settled::Cap) && s.elements[0].layer == Layer::Window));
        assert_eq!(read(r#"{"type":"task","do":"rewind"}"#), Incoming::Task { what: TaskDo::Unknown });
    }

    /// Hands counts tasks in `h3`, the dot in `dot3`. A result that reached the wrong one would pass for its action.
    #[test]
    fn a_result_goes_to_the_part_that_sent_the_action() {
        assert_eq!(act_owner("h3.7"), Some(ActOwner::Hands));
        assert_eq!(act_owner("dot12.1"), Some(ActOwner::Dot));
        for id in ["hx3.7", "dot", "d3", "3.7", "", "H3.1"] {
            assert_eq!(act_owner(id), None, "{id}");
        }
    }
}
