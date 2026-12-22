//! "Robin, start a diagram (of our onboarding flow)" / "Robin, stop drawing". Input is the normalised text after the
//! wake word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagramCmd {
    /// `topic`: what to draw, when the command named it ("start a diagram of our onboarding flow").
    Start { topic: Option<String> },
    Stop,
    /// While drawing: "Robin, clear the board". Everything Robin drew is removed.
    Clear,
}

const START: &[&str] = &[
    "start a diagram", "start the diagram", "start diagram", "start a new diagram", "start drawing",
    "draw this", "draw that", "draw it", "draw a diagram", "draw this out",
    "diagram this", "diagram that", "diagram it",
    "make a diagram", "make a diagram of this",
];
const STOP: &[&str] = &[
    "stop drawing", "stop the diagram", "stop diagram", "stop diagramming", "end the diagram", "end diagram",
    "finish the diagram", "finish drawing", "done drawing", "close the diagram",
];
/// Start phrases that may name a topic after "of / about / for / on": "draw a diagram of the hiring process".
const START_TOPIC: &[&str] = &[
    "start a diagram", "start the diagram", "start diagram", "start a new diagram", "draw a diagram", "make a diagram",
    "start drawing", "draw a map", "make a map", "draw a flowchart", "make a flowchart", "start a flowchart",
];
/// Words after a start phrase that name no topic: "draw a flowchart of this", "start drawing on the board".
const NO_TOPIC: &[&str] = &["this", "that", "it", "mode", "the board", "board"];
/// These also take a topic straight after them: "start drawing our onboarding flow", "diagram the trip".
const START_TOPIC_BARE: &[&str] = &["start drawing", "diagram"];
const TOPIC_PREP: &[&str] = &["of", "about", "for", "on"];

fn strip_fillers(norm: &str) -> Vec<&str> {
    let mut w: Vec<&str> = norm.split_whitespace().collect();
    loop {
        let before = w.len();
        for pre in [&["please"][..], &["can", "you"], &["could", "you"], &["would", "you"], &["now"], &["ok"], &["okay"]] {
            if w.starts_with(pre) {
                w.drain(..pre.len());
            }
        }
        while matches!(w.last(), Some(&"please" | &"now" | &"for" | &"us" | &"me")) {
            // "draw this for us please"
            w.pop();
        }
        if w.len() == before {
            break;
        }
    }
    w
}

/// What a start phrase says to draw. `Some(None)`: a start phrase that names no topic.
fn topic(w: &[&str]) -> Option<Option<String>> {
    let named = |rest: &[&str]| {
        let t = rest.join(" ");
        Some((!NO_TOPIC.contains(&t.as_str())).then_some(t))
    };
    for p in START_TOPIC {
        let pw: Vec<&str> = p.split(' ').collect();
        if w.len() <= pw.len() || w[..pw.len()] != pw[..] {
            continue;
        }
        let rest = &w[pw.len()..];
        let rest = match rest.first() {
            Some(x) if TOPIC_PREP.contains(x) => &rest[1..],
            _ if START_TOPIC_BARE.contains(p) => rest,
            _ => continue,
        };
        if !rest.is_empty() {
            return named(rest);
        }
    }
    // "diagram our onboarding flow"
    if w.len() >= 2 && w[0] == "diagram" && !["this", "that", "it"].contains(&w[1]) {
        return named(&w[1..]);
    }
    None
}

pub fn parse(norm: &str) -> Option<DiagramCmd> {
    let mut w = strip_fillers(norm);
    // The recogniser often writes "Robin, start a diagram" as "Robin started a diagram" (and "stopped drawing").
    // Only the exact phrases count: a past-tense verb never carries a topic ("Robin started drawing the new flow
    // yesterday" is talk about Robin).
    let misheard = match w.first_mut() {
        Some(first) => match *first {
            "started" | "starts" | "starting" | "starter" => {
                *first = "start";
                true
            }
            "stopped" | "stops" | "stopping" => {
                *first = "stop";
                true
            }
            _ => false,
        },
        None => false,
    };
    let s = w.join(" ");
    if START.contains(&s.as_str()) || START_TOPIC.contains(&s.as_str()) {
        Some(DiagramCmd::Start { topic: None })
    } else if STOP.contains(&s.as_str()) || is_exit(&s) {
        Some(DiagramCmd::Stop)
    } else if misheard {
        None
    } else {
        topic(&w).map(|topic| DiagramCmd::Start { topic })
    }
}

/// Ways out of drawing mode besides STOP: "get out of drawing mode", "exit drawing", "turn off drawing mode", "we're
/// done with the diagram". The whole text must be the phrase, so talk that only mentions drawing does not end it.
pub fn is_exit(norm: &str) -> bool {
    const VERBS: &[&str] = &[
        "get out of", "get me out of", "take me out of", "exit", "exit out of", "leave", "quit", "stop", "end", "close",
        "finish", "turn off", "switch off", "cancel", "done with", "done", "im done with", "im done", "were done with",
        "were done", "we are done with", "i am done with",
    ];
    const THINGS: &[&str] = &[
        "drawing", "drawing mode", "the drawing", "the drawing mode", "a drawing mode", "draw mode", "the draw mode",
        "diagram", "the diagram", "diagram mode", "the diagram mode", "diagramming", "the board", "board",
    ];
    let s = strip_fillers(norm).join(" ");
    if STOP.contains(&s.as_str()) || matches!(s.as_str(), "drawing mode off" | "drawing off" | "no more drawing") {
        return true;
    }
    VERBS.iter().any(|v| s.strip_prefix(v).and_then(|r| r.strip_prefix(' ')).is_some_and(|r| THINGS.contains(&r)))
}

/// While drawing: words that clear the board ("Robin, clear the board", "Robin, clear it", "Robin, clear").
pub fn is_board_clear(norm: &str) -> bool {
    let s = strip_fillers(norm).join(" ");
    matches!(
        s.as_str(),
        "clear" | "clear it" | "clear the board" | "clear board" | "clear the diagram" | "clear everything" | "clear all"
            | "clear it all" | "erase the board" | "erase everything" | "wipe the board" | "start over"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::normalize;
    use crate::attention::find_wake;

    fn cmd(utterance: &str) -> Option<DiagramCmd> {
        find_wake(utterance).and_then(|rest| parse(&normalize(&rest)))
    }
    fn start(t: Option<&str>) -> Option<DiagramCmd> {
        Some(DiagramCmd::Start { topic: t.map(str::to_string) })
    }

    #[test]
    fn ways_out_of_drawing_mode() {
        for t in [
            "Robin, get out of drawing mode.", "Robin, exit drawing mode", "Robin, exit drawing", "Robin, leave drawing mode",
            "Robin, turn off drawing mode", "Robin, I'm done with the diagram", "Robin, we're done drawing",
            "Robin, quit drawing", "Robin, close the board", "Robin, end drawing mode please",
        ] {
            assert_eq!(cmd(t), Some(DiagramCmd::Stop), "{t}");
        }
        for t in ["get out of drawing mode", "exit drawing", "stop drawing now"] {
            assert!(is_exit(&normalize(t)), "{t}");
        }
        // talk that only mentions drawing
        for t in ["the drawing mode is stuck", "get out of the car", "exit the app", "we are done with the drawing of the plan", "stop"] {
            assert!(!is_exit(&normalize(t)), "{t}");
        }
    }

    #[test]
    fn start_and_stop() {
        assert_eq!(cmd("Robin, start a diagram."), start(None));
        assert_eq!(cmd("Robin, draw this."), start(None));
        assert_eq!(cmd("Hey Robin, diagram this please"), start(None));
        assert_eq!(cmd("Robin, can you draw this for us?"), start(None));
        assert_eq!(cmd("Robin, stop drawing."), Some(DiagramCmd::Stop));
        assert_eq!(cmd("OK Robin, stop the diagram now."), Some(DiagramCmd::Stop));
    }

    #[test]
    fn misheard_start_still_starts() {
        assert_eq!(parse("started a diagram"), Some(DiagramCmd::Start { topic: None }));
        assert_eq!(parse("starts drawing"), Some(DiagramCmd::Start { topic: None }));
        // a past-tense verb never carries a topic
        assert_eq!(parse("started a diagram of the trip"), None);
        assert_eq!(parse("started drawing the new flow yesterday"), None);
        assert_eq!(cmd("Robin started drawing the new flow yesterday."), None);
        assert_eq!(parse("stopped drawing the boxes"), None);
        assert_eq!(parse("started"), None);
        assert_eq!(parse("starter diagram"), Some(DiagramCmd::Start { topic: None }));
        assert_eq!(parse("stopped drawing"), Some(DiagramCmd::Stop));
    }

    #[test]
    fn start_with_a_topic() {
        assert_eq!(cmd("Robin, start a diagram of our onboarding flow."), start(Some("our onboarding flow")));
        assert_eq!(cmd("Robin, draw a diagram about the weekend trip"), start(Some("the weekend trip")));
        assert_eq!(cmd("Robin, start drawing the checkout architecture"), start(Some("the checkout architecture")));
        assert_eq!(cmd("Robin, make a flowchart for hiring, please"), start(Some("hiring")));
        assert_eq!(cmd("Robin, diagram our release process"), start(Some("our release process")));
        assert_eq!(cmd("Robin, make a diagram of this"), start(None));
        // words that name no topic
        for t in ["start drawing mode", "start drawing on the board", "draw a flowchart", "draw a diagram of this", "make a map for us"] {
            assert_eq!(parse(t), start(None), "{t}");
        }
        assert_eq!(parse("started drawing it"), None, "talk about Robin");
    }

    #[test]
    fn needs_wake_word_and_whole_phrase() {
        assert_eq!(cmd("Start a diagram."), None);
        assert_eq!(cmd("Let's draw this on the whiteboard, Robin."), None);
        assert_eq!(cmd("Robin, draw this box bigger"), None);
        assert_eq!(cmd("Robin, open Calculator"), None);
        assert_eq!(cmd("Robin, stop"), None);
        assert_eq!(cmd("Robin, start a diagram box"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn board_clear_phrases() {
        assert!(is_board_clear("clear the board"));
        assert!(is_board_clear("clear it"));
        assert!(is_board_clear("please clear"));
        assert!(!is_board_clear("clear the payments box"));
        assert!(!is_board_clear("never mind"));
    }
}
