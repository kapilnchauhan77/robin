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
    "drawing mode", "start drawing mode", "enter drawing mode", "go to drawing mode", "go into drawing mode",
    "switch to drawing mode", "turn on drawing mode", "drawing mode on", "start a drawing", "start the drawing",
    "draw", "draw something", "draw along", "draw what i say", "draw what im saying", "draw what i explain",
    "draw what im explaining", "draw as i talk", "draw while i talk", "draw as i explain", "draw while i explain",
    "open the board", "open a board", "open the drawing board", "open the whiteboard", "open a whiteboard",
    "start the board", "start a board", "start a whiteboard", "start the whiteboard", "bring up the board",
    "bring up the whiteboard", "show the board", "show the whiteboard", "sketch this", "sketch this out", "sketch it",
    "map this out", "map it out",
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

/// `lets`: "let's" and "you can" are fillers too. Not for words that may be said to the room: there "let's finish the
/// diagram" means complete it, and "you can stop drawing" is said to a person.
fn strip_fillers(norm: &str, lets: bool) -> Vec<&str> {
    let mut w: Vec<&str> = norm.split_whitespace().collect();
    loop {
        let before = w.len();
        for pre in [&["lets"][..], &["let", "us"], &["please"], &["can", "you"], &["could", "you"], &["would", "you"], &["you", "can"], &["now"], &["ok"], &["okay"]] {
            if w.starts_with(pre) && (lets || !pre[0].starts_with("let") && *pre != ["you", "can"]) {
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
    let named = |rest: &[&str], prep: &str| {
        // "Make a diagram for the team": who it is for.
        const WHOM: &[&str] = &["us", "me", "everyone", "everybody", "the team", "the room", "the class"];
        let t = rest.join(" ");
        if prep == "for" && WHOM.contains(&t.as_str()) {
            return Some(None);
        }
        Some((!NO_TOPIC.contains(&t.as_str())).then_some(t))
    };
    for p in START_TOPIC {
        let Some(rest) = p.split(' ').try_fold(w, |words, word| words.strip_prefix(&[word])) else {
            continue;
        };
        let Some(first) = rest.first() else {
            continue;
        };
        let rest = if TOPIC_PREP.contains(first) {
            &rest[1..]
        } else if START_TOPIC_BARE.contains(p) {
            rest
        } else {
            continue;
        };
        if !rest.is_empty() {
            return named(rest, first);
        }
    }
    // "diagram our onboarding flow"
    if w.len() >= 2 && w[0] == "diagram" && !["this", "that", "it"].contains(&w[1]) {
        return named(&w[1..], "");
    }
    None
}

pub fn parse(norm: &str) -> Option<DiagramCmd> {
    let mut w = strip_fillers(norm, true);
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
    } else if exit_phrase(&s) {
        Some(DiagramCmd::Stop)
    } else if misheard {
        None
    } else {
        topic(&w).map(|topic| DiagramCmd::Start { topic })
    }
}

/// A start phrase that can mean nothing else, whatever follows it. "Draw this" and "open the board" may go on as another
/// command ("draw this box bigger", "open the board meeting notes").
pub fn is_full_start(norm: &str) -> bool {
    let s = strip_fillers(norm, true).join(" ");
    let named = s.contains(" diagram") || s.contains("drawing mode") || s.starts_with("start drawing");
    let talk = ["started ", "starts ", "starting ", "starter "].iter().any(|p| s.starts_with(p));
    named && !talk && matches!(parse(norm), Some(DiagramCmd::Start { .. }))
}

/// Outside drawing mode, "Robin, draw the checkout flow": what to draw at once when the board opens.
pub fn first_order(norm: &str) -> Option<String> {
    let w = strip_fillers(norm, true);
    // "Draw up a contract", "draw on the budget": not a picture. "Draw this box bigger" is about a board.
    let ok = matches!(w.first(), Some(&"draw" | &"sketch"))
        && w.get(1).is_some_and(|x| !["up", "on", "upon", "from", "down", "back", "near", "this", "that", "it"].contains(x));
    // "Draw a conclusion", "draw the line": figures of speech.
    let saying = w.iter().skip(1).find(|x| !["a", "an", "the", "some", "any", "your"].contains(x)).is_some_and(|x| SAYINGS.contains(x))
        || w.starts_with(&["draw", "the", "line"]);
    (ok && !saying && screen_mark(norm).is_none()).then(|| w.join(" "))
}

/// Things people draw that are not pictures.
const SAYINGS: &[&str] = &[
    "attention", "conclusion", "conclusions", "blank", "inspiration", "comparison", "comparisons", "parallel", "parallels", "distinction",
    "distinctions", "lots", "breath", "blood",
];

/// Outside drawing mode, a mark asked for on the screen ("draw a circle around the save button", "draw attention to the
/// deadline"), as the request Look knows ("circle the save button").
pub fn screen_mark(norm: &str) -> Option<String> {
    // What is drawn, the words that put it on a thing, and Look's verb for it.
    const MARKS: &[(&[&str], &[&str], &str)] = &[
        (&["circle", "ring"], &["around"], "circle"), (&["box", "square", "rectangle"], &["around"], "highlight"),
        (&["arrow"], &["at", "to", "pointing at", "pointing to"], "highlight"), (&["line"], &["under", "around"], "highlight"),
        (&["attention"], &["to"], "highlight"),
    ];
    let s = strip_fillers(norm, true).join(" ");
    let c = s.strip_prefix("draw ")?;
    let c = ["a ", "an ", "the "].iter().find_map(|p| c.strip_prefix(p)).unwrap_or(c);
    MARKS.iter().find_map(|(marks, places, verb)| {
        let c = marks.iter().find_map(|m| c.strip_prefix(m)?.strip_prefix(' '))?;
        let what = places.iter().find_map(|p| c.strip_prefix(p)?.strip_prefix(' '))?;
        Some(format!("{verb} {what}"))
    })
}

/// Ways out of drawing mode besides STOP: "get out of drawing mode", "exit drawing", "turn off drawing mode", "we're
/// done with the diagram". The whole text must be the phrase, so talk that only mentions drawing does not end it.
pub fn is_exit(norm: &str) -> bool {
    exit_phrase(&strip_fillers(norm, false).join(" "))
}

// parse has already stripped fillers and joined the words before checking for a stop.
fn exit_phrase(s: &str) -> bool {
    const VERBS: &[&str] = &[
        "get out of", "get me out of", "take me out of", "exit", "exit out of", "leave", "quit", "stop", "end", "close",
        "finish", "turn off", "switch off", "cancel", "done with", "done", "im done with", "im done", "were done with",
        "were done", "we are done with", "i am done with",
    ];
    const THINGS: &[&str] = &[
        "drawing", "drawing mode", "the drawing", "the drawing mode", "a drawing mode", "draw mode", "the draw mode",
        "diagram", "the diagram", "diagram mode", "the diagram mode", "diagramming", "the board", "board",
    ];
    if STOP.contains(&s) || matches!(s, "drawing mode off" | "drawing off" | "no more drawing") {
        return true;
    }
    VERBS.iter().any(|v| s.strip_prefix(v).and_then(|r| r.strip_prefix(' ')).is_some_and(|r| THINGS.contains(&r)))
}

/// Words on -s that begin something said to Robin: "that's enough", "let's stop", "notes", "coins at the gateway".
pub fn is_known_s(w: &str) -> bool {
    const KNOWN: &[&str] = &[
        "lets", "thats", "whats", "wheres", "heres", "theres", "whos", "hows", "this", "always", "thanks", "perhaps", "coins", "starts", "stops", "boxes", "arrows",
        "lines", "labels", "notes", "shapes", "nodes", "messages", "settings", "photos", "maps", "slides", "sometimes",
    ];
    KNOWN.contains(&w)
}

/// While drawing: words that clear the board ("Robin, clear the board", "Robin, clear it", "Robin, clear").
pub fn is_board_clear(norm: &str) -> bool {
    let s = strip_fillers(norm, true).join(" ");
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
    fn phrase_cost_diagram_preserves_topics_and_addressed_exits() {
        assert_eq!(parse("please\tstart drawing about\u{2003}café   orders for us"), start(Some("café orders")));
        assert_eq!(parse("start drawing of"), None);
        let exit = "please lets get me out of\u{2003}drawing mode now";
        assert_eq!(parse(exit), Some(DiagramCmd::Stop));
        assert!(!is_exit(exit));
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
        for t in ["start drawing mode", "start drawing on the board", "draw a flowchart", "draw a diagram of this", "make a map for us", "make a diagram for the team", "draw a flowchart for everyone"] {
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
    fn starts_the_way_people_ask() {
        for t in ["Robin, drawing mode.", "Robin, let's draw", "Robin, can you draw something for me?", "Robin, open the whiteboard", "Robin, draw what I'm saying", "Robin, map this out please"] {
            assert_eq!(cmd(t), start(None), "{t}");
        }
        assert_eq!(first_order("draw the checkout flow please"), Some("draw the checkout flow".into()));
        assert_eq!(first_order("lets sketch a login page"), Some("sketch a login page".into()));
        for t in ["draw up a contract", "draw this box bigger", "draw", "the draw is on friday"] {
            assert_eq!(first_order(t), None, "{t}");
        }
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
