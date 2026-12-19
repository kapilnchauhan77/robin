//! "Robin, start a diagram" / "Robin, stop drawing". Input is the normalised text after the wake word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagramCmd {
    Start,
    Stop,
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

pub fn parse(norm: &str) -> Option<DiagramCmd> {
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
    let s = w.join(" ");
    if START.contains(&s.as_str()) {
        Some(DiagramCmd::Start)
    } else if STOP.contains(&s.as_str()) {
        Some(DiagramCmd::Stop)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::normalize;
    use crate::attention::find_wake;

    fn cmd(utterance: &str) -> Option<DiagramCmd> {
        find_wake(utterance).and_then(|rest| parse(&normalize(&rest)))
    }

    #[test]
    fn start_and_stop() {
        assert_eq!(cmd("Robin, start a diagram."), Some(DiagramCmd::Start));
        assert_eq!(cmd("Robin, draw this."), Some(DiagramCmd::Start));
        assert_eq!(cmd("Hey Robin, diagram this please"), Some(DiagramCmd::Start));
        assert_eq!(cmd("Robin, can you draw this for us?"), Some(DiagramCmd::Start));
        assert_eq!(cmd("Robin, stop drawing."), Some(DiagramCmd::Stop));
        assert_eq!(cmd("OK Robin, stop the diagram now."), Some(DiagramCmd::Stop));
    }

    #[test]
    fn needs_wake_word_and_whole_phrase() {
        assert_eq!(cmd("Start a diagram."), None);
        assert_eq!(cmd("Let's draw this on the whiteboard, Robin."), None);
        assert_eq!(cmd("Robin, draw this box bigger"), None);
        assert_eq!(cmd("Robin, open Calculator"), None);
        assert_eq!(cmd("Robin, stop"), None);
        assert_eq!(parse(""), None);
    }
}
