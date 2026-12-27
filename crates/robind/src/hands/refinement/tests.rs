use super::*;
use crate::diagram::split::Splitter;
use crate::engine::Engine;
use crate::ipc::{self, Incoming};
use crate::lang::{Cmd, Line};

const FIRST: &str = "Robin, write to Dana that the colur looks good";
const BETTER: &str = "Robin, write to Dana that the colour looks good";
const ORIGINAL: &str = "the colur looks good";
const CORRECTED: &str = "the colour looks good";

fn act_text(out: &[Out]) -> Option<&str> {
    out.iter().find_map(|o| match o {
        Out::Send(Outgoing::Act { action, .. }) => action["text"].as_str(),
        _ => None,
    })
}

fn start(now: f64, format: Format, speech_end: Option<f64>, lang: &str) -> (Hands, Job, u64) {
    let mut hands = Hands::new(AppIndex::from_entries(vec![]));
    hands.set_format(format);
    let mut engine = Engine::new(AppIndex::from_entries(vec![]));
    engine.on_speech("en-IN", "en-IN");
    let connection = 7;
    let frame: Incoming = serde_json::from_value(json!({
        "type": "transcript", "utterance": 47, "text": FIRST, "final": true,
        "t_heard": 1150.0, "t_speech_end": speech_end, "refining": lang
    }))
    .unwrap();
    let Incoming::Transcript(frame) = frame else {
        panic!("transcript")
    };
    let mut splitter = Splitter::default();
    let parts = splitter.on_transcript(now, &frame.transcript, engine.view(now));
    let (out, heard) = engine.hear(now, &parts[0]);
    let source = frame.refining.as_ref()
        .and_then(serde_json::Value::as_str)
        .filter(|locale| engine.refining_locale(locale) && splitter.refining_part(&frame.transcript, &parts))
        .filter(|_| heard.as_ref().is_some_and(|(t, _)| t == &parts[0].t))
        .and_then(|locale| RefiningFinal::new(now, connection, &frame.transcript, locale));
    let target = source.and_then(|source| hands.refinement_target(source, &parts[0].t, &out));
    let hook = out
        .iter()
        .find_map(|o| match o {
            Out::Hands(h @ Hook::Start { .. }) => Some(h),
            _ => None,
        })
        .expect("first text starts immediately");
    let out = hands.on_hook(now, hook);
    if let Some(target) = target {
        hands.begin_refinement(target);
    }
    let capture = out
        .iter()
        .find_map(|o| match o {
            Out::Send(Outgoing::CaptureScreen { id, .. }) => Some(id),
            _ => None,
        })
        .expect("capture");
    let screen: Screen = serde_json::from_value(json!({
        "id": capture, "width": 800, "height": 600, "front_app": "Notes", "t_captured": now + 20.0,
        "image_b64":"QUJDRA==", "display":{"x":0,"y":0,"w":800,"h":600},
        "snapshot":"notes", "task":"h1",
        "elements": [
            {"id":"e1","role":"AXTextArea","label":"Body","enabled":true,"focused":true,
             "frame":{"x":1.0,"y":1.0,"w":100.0,"h":100.0}}
        ]
    }))
    .unwrap();
    hands.on_screen(now + 20.0, &screen);
    let job = hands.take_jobs().pop().expect("first plan starts immediately");
    (hands, job, connection)
}

fn plan(hands: &mut Hands, job: &Job, at: f64, format: Format, text: &str, src: Src) -> Vec<Out> {
    match format {
        Format::Json => hands.on_model_done(
            at,
            &job.id,
            job.attempt,
            Ok(json!({
                "action": {"kind":"type", "text":text, "src": if src == Src::User { "user" } else { "robin" }}
            })
            .to_string()),
        ),
        Format::Lines => hands.on_line(
            at,
            &job.id,
            job.attempt,
            Line::Do(1, Cmd::Type { src, text: text.into() }),
        ),
    }
}

fn better(
    hands: &mut Hands,
    now: f64,
    connection: u64,
    text: &str,
    utterance: i64,
    lang: &str,
    heard: f64,
) -> Vec<Out> {
    let frame: ipc::Incoming = serde_json::from_value(json!({
        "type":"transcript_better", "utterance":utterance, "lang":lang, "t_heard":heard, "text":text
    }))
    .unwrap();
    let Incoming::TranscriptBetter(frame) = frame else {
        panic!("transcript_better")
    };
    hands.on_transcript_better(now, connection, frame, std::iter::empty())
}

#[test]
fn voice_accuracy_dispatch_and_deadline() {
    for format in [Format::Json, Format::Lines] {
        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        assert!(act_text(&plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User)).is_none());
        let out = better(&mut hands, 1300.0, connection, BETTER, 47, "en-IN", 1150.0);
        assert_eq!(act_text(&out), Some(CORRECTED));
        assert!(better(&mut hands, 1350.0, connection, BETTER, 47, "en-IN", 1150.0).is_empty());
        assert!(act_text(&hands.tick(1900.0)).is_none());

        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        assert!(act_text(&plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User)).is_none());
        assert!(act_text(&hands.tick(1799.0)).is_none());
        assert_eq!(act_text(&hands.tick(1800.0)), Some(ORIGINAL));
        assert!(better(&mut hands, 1900.0, connection, BETTER, 47, "en-IN", 1150.0).is_empty());

        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        assert!(act_text(&plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User)).is_none());
        assert!(better(&mut hands, 1900.0, connection, BETTER, 47, "en-IN", 1150.0).is_empty());
        assert_eq!(act_text(&hands.tick(1900.0)), Some(ORIGINAL));
    }
}

#[test]
fn voice_accuracy_refusals_and_invalidation() {
    for format in [Format::Json, Format::Lines] {
        for (end, locale, src, text) in [
            (None, "en-IN", Src::User, ORIGINAL),
            (Some(1000.0), "en-US", Src::User, ORIGINAL),
            (Some(1000.0), "en-IN", Src::Robin, "a fresh model draft"),
        ] {
            let (mut hands, job, _) = start(1150.0, format, end, locale);
            assert_eq!(act_text(&plan(&mut hands, &job, 1220.0, format, text, src)), Some(text));
        }
        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        assert!(act_text(&plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User)).is_none());
        for (client, raw, locale, heard) in [
            (connection + 1, 47, "en-IN", 1150.0),
            (connection, 1, "en-IN", 1150.0),
            (connection, 47, "en-US", 1150.0),
            (connection, 47, "en-IN", 1151.0),
        ] {
            assert!(better(&mut hands, 1300.0, client, BETTER, raw, locale, heard).is_empty());
        }
        let out = better(&mut hands, 1310.0, connection, "Robin, yes", 47, "en-IN", 1150.0);
        assert_eq!(act_text(&out), Some(ORIGINAL));

        for change in ["input", "steer", "stop", "language"] {
            let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
            assert!(act_text(&plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User)).is_none());
            let out = match change {
                "input" => hands.on_user_input(1260.0, "click", None),
                "steer" => hands.on_hook(
                    1260.0,
                    &Hook::Steer {
                        text: "use the other document".into(),
                        trust: Trust::User,
                    },
                ),
                "stop" => better(
                    &mut hands,
                    1260.0,
                    connection,
                    "Robin, don't send it",
                    47,
                    "en-IN",
                    1150.0,
                ),
                _ => hands.clear_refinement(1260.0),
            };
            if change == "stop" {
                assert_eq!(hands.mode(), Mode::Idle);
            }
            assert_eq!(act_text(&out), (change == "language").then_some(ORIGINAL));
            assert!(better(&mut hands, 1300.0, connection, BETTER, 47, "en-IN", 1150.0).is_empty());
            assert!(act_text(&hands.tick(1900.0)).is_none());
        }
    }
}

#[test]
fn voice_accuracy_set_order_and_approval() {
    for format in [Format::Json, Format::Lines] {
        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        let out = match format {
            Format::Json => hands.on_model_done(
                1220.0,
                &job.id,
                job.attempt,
                Ok(json!({
                    "action":{"kind":"set_value","el":"e1","src":"user","text":ORIGINAL}
                })
                .to_string()),
            ),
            Format::Lines => hands.on_line(
                1220.0,
                &job.id,
                job.attempt,
                Line::Do(
                    1,
                    Cmd::Set {
                        at: crate::lang::At::El("e1".into()),
                        src: Src::User,
                        text: ORIGINAL.into(),
                    },
                ),
            ),
        };
        assert!(act_text(&out).is_none());
        if format == Format::Lines {
            let out = hands.on_line(
                1230.0,
                &job.id,
                job.attempt,
                Line::Do(
                    2,
                    Cmd::Type {
                        src: Src::Robin,
                        text: "a later line".into(),
                    },
                ),
            );
            assert!(!out.iter().any(|o| matches!(o, Out::Send(Outgoing::Act { .. }))));
            assert!(hands.on_stream_end(1240.0, &job.id, job.attempt, Ok(())).is_empty());
        }
        let out = better(&mut hands, 1300.0, connection, BETTER, 47, "en-IN", 1150.0);
        let action = out
            .iter()
            .find_map(|o| match o {
                Out::Send(Outgoing::Act { action, .. }) => Some(action),
                _ => None,
            })
            .expect("one set action");
        assert_eq!(action, &json!({"kind":"set_value","el":"e1","text":CORRECTED}));

        let (mut hands, job, connection) = start(1150.0, format, Some(1000.0), "en-IN");
        hands.set_context(Arc::new(Rules::parse("## Ask first\n- type colur\n")), Arc::default());
        let out = plan(&mut hands, &job, 1220.0, format, ORIGINAL, Src::User);
        assert!(out.iter().any(|o| matches!(o, Out::Send(Outgoing::ChoiceCard { .. }))));
        assert_eq!(hands.mode(), Mode::Waiting);
        let out = better(&mut hands, 1300.0, connection, "Robin, yes", 47, "en-IN", 1150.0);
        assert!(out.is_empty());
        assert_eq!(hands.mode(), Mode::Waiting);
    }
}

#[test]
fn voice_accuracy_keeps_names_and_requires_the_same_literal() {
    for candidate in [
        "",
        "Robin, write to Dena that the colour looks good",
        "Robin, write to Dana that the colour colour good",
        BETTER,
    ] {
        let (mut hands, job, connection) = start(1150.0, Format::Json, Some(1000.0), "en-IN");
        assert!(plan(&mut hands, &job, 1220.0, Format::Json, ORIGINAL, Src::User).is_empty());
        let out = hands.on_transcript_better(
            1300.0,
            connection,
            TranscriptBetter {
                utterance: 47,
                text: candidate.into(),
                lang: "en-IN".into(),
                t_heard: 1150.0,
            },
            std::iter::once("Colur"),
        );
        assert_eq!(act_text(&out), Some(ORIGINAL));
    }
}
