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
    Transcript(Transcript),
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
    #[serde(other)]
    Unknown,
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
    },
    /// The task no longer waits for `act{id}`: what the app has not done of it yet, it leaves undone.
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
    /// Take down the choice card `id` without an answer (the daemon has one already). Another card stays.
    DismissChoice {
        id: String,
    },
    /// Say `text` aloud (C4). Never contains the word "Robin". The app answers with `spoke`.
    Speak {
        id: String,
        text: String,
    },
    /// Stop speaking now (C4).
    SpeakStop,
    /// What the settings window shows. Holds the user's rules: never logged or audited.
    SettingsState(Box<crate::settings::State>),
    /// A voice command changed a setting. The app writes it to settings.json.
    SettingsSet {
        key: &'static str,
        value: bool,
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
            Incoming::Transcript(t) => {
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
        assert_eq!(m, Incoming::ActResult { id: "h1.2".into(), ok: false, error: Some("no_element".into()), t_done: 5.0, data: None });
        let m: Incoming = serde_json::from_str(r#"{"type":"user_input","kind":"click","t":1.0}"#).unwrap();
        assert!(matches!(m, Incoming::UserInput { kind, key: None, .. } if kind == "click"));
        let m: Incoming = serde_json::from_str(r#"{"type":"choice","id":"c1","ok":true}"#).unwrap();
        assert_eq!(m, Incoming::Choice { id: "c1".into(), ok: true, option: None, text: None, why: None });
        // capture_screen carries ax only when asked
        let v = serde_json::to_value(Outgoing::CaptureScreen { id: "l1".into(), ax: false }).unwrap();
        assert!(v.get("ax").is_none());
        let v = serde_json::to_value(Outgoing::CaptureScreen { id: "h1.c1".into(), ax: true }).unwrap();
        assert_eq!(v["ax"], true);
        let v = serde_json::to_value(Outgoing::Act { id: "h1.1".into(), task: "h1".into(), step: 1, snapshot: Some("s9".into()), action: serde_json::json!({"kind":"press","el":"e3"}) }).unwrap();
        assert_eq!((v["type"].as_str(), v["action"]["kind"].as_str(), v["snapshot"].as_str()), (Some("act"), Some("press"), Some("s9")));
        let v = serde_json::to_value(Outgoing::ChoiceCard { id: "c1".into(), text: "Press Send?".into(), yes: "Send".into(), no: "Cancel".into(), ttl_ms: 60_000, options: vec![] }).unwrap();
        assert_eq!((v["type"].as_str(), v["yes"].as_str(), v["ttl_ms"].as_u64()), (Some("choice_card"), Some("Send"), Some(60_000)));
        assert!(v.get("options").is_none(), "an approval card has no options");
        // a task's question: options as buttons, answered with the option's index
        let v = serde_json::to_value(Outgoing::ChoiceCard { id: "c2".into(), text: "Which repo?".into(), yes: String::new(), no: "Cancel".into(), ttl_ms: 62_000, options: vec!["robin".into(), "notchling".into()] }).unwrap();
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
        assert!(matches!(m, Incoming::Transcript(t) if t.speaking));
        let m: Incoming = serde_json::from_str(r#"{"type":"transcript","utterance":4,"text":"hi","final":true}"#).unwrap();
        assert!(matches!(m, Incoming::Transcript(t) if !t.speaking), "speaking defaults to false");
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
        assert_eq!(write(Outgoing::SettingsSet { key: "speak_answers", value: false }), serde_json::json!({"type": "settings_set", "key": "speak_answers", "value": false}));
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
}
