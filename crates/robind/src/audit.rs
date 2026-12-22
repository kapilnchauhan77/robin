//! Append-only JSONL audit. Never contains transcript text. Past [`MAX_BYTES`] the file is moved to `audit.1.jsonl`
//! (replacing an older one) and a new one is started.
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 20_000_000;

pub struct Audit {
    file: File,
    path: PathBuf,
    size: u64,
    max: u64,
}

fn append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)
}

impl Audit {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = append(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, path: path.to_path_buf(), size, max: MAX_BYTES })
    }
    pub fn write(&mut self, rec: &Value) {
        let mut line = rec.to_string();
        line.push('\n');
        if self.size >= self.max {
            self.rotate();
        }
        self.size += line.len() as u64;
        if let Err(e) = self.file.write_all(line.as_bytes()) {
            eprintln!("robind: audit write failed: {e}");
        }
    }

    /// On any failure the records keep going to the file already open.
    fn rotate(&mut self) {
        // Only a plain file is moved: `--audit /dev/null` stays what it is.
        if !self.file.metadata().is_ok_and(|m| m.is_file()) {
            return;
        }
        match std::fs::rename(&self.path, self.path.with_extension("1.jsonl")) {
            // Already gone, for example moved by a rotation whose new file did not open: start a new one.
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => append(&self.path),
        }
        .map_or_else(
            |e| eprintln!("robind: audit rotate failed kind={:?}", e.kind()),
            |f| (self.file, self.size) = (f, 0),
        );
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
    fn a_full_audit_file_is_moved_aside_and_nothing_is_lost() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("audit.jsonl");
        std::fs::write(&p, "old\n").unwrap();
        let mut a = Audit::open(&p).unwrap();
        a.max = 4;
        a.write(&json!({"n": 1}));
        a.write(&json!({"n": 2}));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"n\":2}\n");
        assert_eq!(std::fs::read_to_string(d.path().join("audit.1.jsonl")).unwrap(), "{\"n\":1}\n");
    }

    #[test]
    fn a_missing_audit_file_is_created_again_at_rotation() {
        // The state a rotation leaves when the rename worked and opening the new file did not.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("audit.jsonl");
        std::fs::write(&p, "old\n").unwrap();
        let mut a = Audit::open(&p).unwrap();
        a.max = 4;
        std::fs::rename(&p, d.path().join("audit.1.jsonl")).unwrap();
        a.write(&json!({"n": 1}));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"n\":1}\n");
        assert_eq!(std::fs::read_to_string(d.path().join("audit.1.jsonl")).unwrap(), "old\n");
    }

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
