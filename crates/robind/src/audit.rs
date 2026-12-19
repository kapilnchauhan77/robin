//! Append-only JSONL audit. Never contains transcript text.
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub struct Audit {
    file: File,
}

impl Audit {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
        Ok(Self { file })
    }
    pub fn write(&mut self, rec: &Value) {
        let mut line = rec.to_string();
        line.push('\n');
        if let Err(e) = self.file.write_all(line.as_bytes()) {
            eprintln!("robind: audit write failed: {e}");
        }
    }
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

pub fn diff(a: Option<f64>, b: Option<f64>) -> Value {
    match (a, b) {
        (Some(a), Some(b)) => json!(r1(b - a)),
        _ => Value::Null,
    }
}

/// Why an utterance came to nothing. Flags only, never words.
pub struct Why {
    pub reason: &'static str,
    pub woke: bool,
    pub follow: bool,
    pub drawing: bool,
}

pub fn ignored(t: f64, words: usize, why: &Why) -> Value {
    json!({"t": t, "kind": "ignored", "words": words, "reason": why.reason, "woke": why.woke, "follow": why.follow, "drawing": why.drawing})
}

pub struct Timing {
    pub speech_end: Option<f64>,
    pub heard: Option<f64>,
    pub dispatch: Option<f64>,
    pub done: Option<f64>,
}

pub fn action(t: f64, kind: &str, target: &str, ok: bool, error: Option<&str>, tm: &Timing) -> Value {
    json!({
        "t": t, "kind": kind, "target": target, "ok": ok, "error": error,
        "ms": {
            "speech_end_to_heard": diff(tm.speech_end, tm.heard),
            "speech_end_to_dispatch": diff(tm.speech_end, tm.dispatch),
            "speech_end_to_done": diff(tm.speech_end, tm.done),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shape() {
        let v = action(
            5.0, "open_app", "Calculator", true, None,
            &Timing { speech_end: Some(100.0), heard: Some(130.04), dispatch: Some(330.0), done: None },
        );
        assert_eq!(v["ms"]["speech_end_to_heard"], 30.0);
        assert!(v["ms"]["speech_end_to_done"].is_null());
        assert!(v["error"].is_null());
        let i = ignored(1.0, 3, &Why { reason: "no_app", woke: true, follow: false, drawing: false });
        assert_eq!(i["words"], 3);
        assert_eq!(i["reason"], "no_app");
        assert_eq!(i["woke"], true);
    }
}
