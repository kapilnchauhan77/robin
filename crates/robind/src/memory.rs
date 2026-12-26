//! P5 memory: a SQLite database (SQLCipher, key in the macOS Keychain) holding the activity timeline,
//! facts the user stated and suggestion outcomes.
//!
//! Timeline row kinds (the `kind` column), all without content:
//! - `app`: an app switch. `app` is the app name.
//! - `action`: a task action. `app` is the action kind (`press`, `open_url` ...), `detail_hash` hashes the target.
//! - `trigger`: a trigger event. `app` is the trigger's pattern key (see `proactive::Trigger::pattern_key`).
//! - `task`: a task outcome. `app` is `done`, `failed` or `stopped`.
//!
//! The timeline never stores what was said, typed or read. Rows older than 7 days are pruned by [`Memory::prune`].
use rusqlite::{params, Connection, OptionalExtension};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const TIMELINE_DAYS: i64 = 7;
pub const KEYCHAIN_SERVICE: &str = "Robin memory";

pub fn default_db_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Application Support/Robin/memory.db")
}

/// Where the database key comes from. The real one is the Keychain, tests use a fixed key.
pub trait KeyProvider {
    fn key(&self) -> Result<String, String>;
    /// Like `key`, told whether the database file already exists. A provider must not invent a new key for an
    /// existing database, because that would orphan its data.
    fn key_for(&self, _db_exists: bool) -> Result<String, String> {
        self.key()
    }
}

pub struct FixedKey(pub String);

impl KeyProvider for FixedKey {
    fn key(&self) -> Result<String, String> {
        Ok(self.0.clone())
    }
}

/// Exit code of `security` when the keychain item does not exist (errSecItemNotFound).
pub(crate) const SECURITY_NOT_FOUND: i32 = 44;

/// Runs `/usr/bin/security` with `args` and optional stdin. Returns `(exit code, stdout)`.
pub type SecurityRunner = fn(&[&str], Option<&str>) -> Result<(i32, String), String>;

/// The longest one `security` call may take. It runs before robind reads the app's messages, and it waits for as long as
/// a Keychain dialog is unanswered.
const KEYCHAIN_WAIT: Duration = Duration::from_secs(10);

pub(crate) fn run_security(args: &[&str], stdin: Option<&str>) -> Result<(i32, String), String> {
    // The socket tests put a fake in its place, so that they never ask the user's Keychain. Not in a release build:
    // there no variable can take the place of the program that reads the key.
    #[cfg(debug_assertions)]
    if let Ok(fake) = std::env::var("ROBIN_SECURITY") {
        return run_within(&fake, args, stdin, KEYCHAIN_WAIT);
    }
    run_within("/usr/bin/security", args, stdin, KEYCHAIN_WAIT)
}

/// Runs `program` for at most `limit`, then kills it: `keychain_timeout`. Its output is one short line, so the pipe
/// never fills.
fn run_within(program: &str, args: &[&str], stdin: Option<&str>, limit: Duration) -> Result<(i32, String), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "security_missing".to_string())?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let deadline = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("keychain_timeout".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().map_err(|_| "security_missing".to_string())?;
    Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

/// The card when memory could not open (`Memory::open`'s error), shown once when the app connects.
pub fn off_text(error: &str) -> String {
    let why = match error {
        "keychain_key_missing" => "its key is missing from the Keychain",
        "keychain_timeout" => "the Keychain did not answer in time",
        e if e.starts_with("keychain_") || e == "security_missing" => "the Keychain did not give its key",
        _ => "its database can\u{2019}t be opened",
    };
    format!("Memory is off: {why}. Suggestions and lesson progress are not kept.")
}

/// Fetches the key with `security find-generic-password`. A key is created only when the item does not exist
/// (exit 44) and no database exists yet. Any other failure (locked keychain, denied access prompt) is an error and
/// never replaces an existing key. The key is passed to `security -i` on stdin, so it is not in any process's argv.
pub struct KeychainKey {
    pub service: String,
    pub account: String,
    pub runner: SecurityRunner,
}

impl Default for KeychainKey {
    fn default() -> Self {
        KeychainKey { service: KEYCHAIN_SERVICE.into(), account: "Robin".into(), runner: run_security }
    }
}

impl KeychainKey {
    fn lookup_or_create(&self, db_exists: bool) -> Result<String, String> {
        let (code, out) = (self.runner)(&["find-generic-password", "-s", &self.service, "-a", &self.account, "-w"], None)?;
        if code == 0 {
            return if out.is_empty() { Err("keychain_empty_key".into()) } else { Ok(out) };
        }
        if code != SECURITY_NOT_FOUND {
            return Err(format!("keychain_unavailable_{code}"));
        }
        if db_exists {
            return Err("keychain_key_missing".into());
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|_| "random".to_string())?;
        let key: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        // No -U: an item created meanwhile is never overwritten (security then fails with a duplicate error).
        let cmd = format!("add-generic-password -s \"{}\" -a \"{}\" -w {}\n", self.service, self.account, key);
        let (code, _) = (self.runner)(&["-i"], Some(&cmd))?;
        if code == 0 {
            Ok(key)
        } else {
            Err("keychain_denied".into())
        }
    }
}

impl KeyProvider for KeychainKey {
    fn key(&self) -> Result<String, String> {
        self.lookup_or_create(false)
    }
    fn key_for(&self, db_exists: bool) -> Result<String, String> {
        self.lookup_or_create(db_exists)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRow {
    pub t: i64,
    pub kind: String,
    pub app: String,
    pub detail_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub id: i64,
    pub text: String,
    pub source: String,
    pub t: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    Dismissed,
    /// The card timed out with no answer.
    Expired,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Accepted => "accepted",
            Outcome::Dismissed => "dismissed",
            Outcome::Expired => "expired",
        }
    }
    fn parse(s: &str) -> Option<Outcome> {
        match s {
            "accepted" => Some(Outcome::Accepted),
            "dismissed" => Some(Outcome::Dismissed),
            "expired" => Some(Outcome::Expired),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionRec {
    pub id: i64,
    /// The trigger key the suggestion was made for.
    pub trigger: String,
    pub t: i64,
    /// `None` while the card is showing.
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub timeline: i64,
    /// The timeline rows that are app switches.
    pub app_switches: i64,
    pub facts: i64,
    pub suggestions: i64,
    /// Concepts in the lessons, over all topics.
    pub lesson_concepts: i64,
}

pub struct Memory {
    conn: Connection,
    /// True when the file is encrypted with SQLCipher.
    pub encrypted: bool,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS timeline(t INTEGER NOT NULL, kind TEXT NOT NULL, app TEXT NOT NULL, detail_hash TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS timeline_t ON timeline(t);
CREATE TABLE IF NOT EXISTS facts(id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL, source TEXT NOT NULL, t INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS suggestions(id INTEGER PRIMARY KEY AUTOINCREMENT, trigger TEXT NOT NULL, t INTEGER NOT NULL, outcome TEXT);
CREATE INDEX IF NOT EXISTS suggestions_trigger ON suggestions(trigger);
CREATE TABLE IF NOT EXISTS lessons(topic TEXT NOT NULL, shown TEXT NOT NULL, concept TEXT NOT NULL, status TEXT NOT NULL, right INTEGER NOT NULL DEFAULT 0, wrong INTEGER NOT NULL DEFAULT 0, stage INTEGER NOT NULL DEFAULT 0, seen INTEGER NOT NULL, due INTEGER, PRIMARY KEY(topic, concept));
";

/// Days to the next review after a concept is solid: 1, 3, 7, then every 14 (docs/TEACH.md).
pub const REVIEW_DAYS: [i64; 4] = [1, 3, 7, 14];

/// A concept's progress after a verdict: its new status, review stage and due time (epoch seconds).
/// Solid moves the review out one step. A correct answer that did not make it solid leaves it shaky, due tomorrow.
/// Anything else makes it due now and starts the steps again.
pub fn review_schedule(stage: i64, solid: bool, correct: bool, now: i64) -> (&'static str, i64, i64) {
    if solid {
        let s = stage.clamp(0, REVIEW_DAYS.len() as i64 - 1);
        ("solid", stage + 1, now + REVIEW_DAYS[s as usize] * 86_400)
    } else if correct {
        ("shaky", 0, now + 86_400)
    } else {
        ("shaky", 0, now)
    }
}

/// One concept of a topic the user learned (teaching mode). Concept names and statuses only.
#[derive(Debug, Clone, PartialEq)]
pub struct LessonRow {
    pub concept: String,
    pub status: String,
    pub due: Option<i64>,
}

impl Memory {
    /// Opens (creating if needed) the database at `path`, keyed with `keys`. The file and its folder are private to the user.
    pub fn open(path: &Path, keys: &dyn KeyProvider) -> Result<Memory, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|_| "mkdir".to_string())?;
        }
        let key = keys.key_for(path.exists())?;
        let conn = Connection::open(path).map_err(|e| format!("open: {e}"))?;
        conn.pragma_update(None, "key", &key).map_err(|e| format!("key: {e}"))?;
        // A wrong key surfaces here as "file is not a database".
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(|_| "bad_key".to_string())?;
        let encrypted = conn.query_row("PRAGMA cipher_version", [], |r| r.get::<_, String>(0)).optional().ok().flatten().is_some();
        conn.execute_batch(SCHEMA).map_err(|e| format!("schema: {e}"))?;
        // 0600 on the file even though it is encrypted.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(Memory { conn, encrypted })
    }

    pub fn record_event(&self, t: i64, kind: &str, app: &str, detail_hash: &str) -> Result<(), String> {
        self.conn
            .execute("INSERT INTO timeline(t, kind, app, detail_hash) VALUES (?1, ?2, ?3, ?4)", params![t, kind, app, detail_hash])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Inserts many rows in one transaction (used by the usage import).
    pub fn record_events(&self, rows: &[TimelineRow]) -> Result<(), String> {
        let tx = self.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut st = tx.prepare("INSERT INTO timeline(t, kind, app, detail_hash) VALUES (?1, ?2, ?3, ?4)").map_err(|e| e.to_string())?;
            for r in rows {
                st.execute(params![r.t, r.kind, r.app, r.detail_hash]).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    /// Rows with `t >= since`, oldest first.
    pub fn timeline_since(&self, since: i64) -> Result<Vec<TimelineRow>, String> {
        let mut st = self
            .conn
            .prepare("SELECT t, kind, app, detail_hash FROM timeline WHERE t >= ?1 ORDER BY t, rowid")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([since], |r| Ok(TimelineRow { t: r.get(0)?, kind: r.get(1)?, app: r.get(2)?, detail_hash: r.get(3)? }))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    /// Deletes timeline rows older than 7 days. Returns how many.
    pub fn prune(&self, now: i64) -> Result<usize, String> {
        self.conn.execute("DELETE FROM timeline WHERE t < ?1", [now - TIMELINE_DAYS * 86_400]).map_err(|e| e.to_string())
    }

    pub fn add_fact(&self, text: &str, source: &str, t: i64) -> Result<i64, String> {
        self.conn.execute("INSERT INTO facts(text, source, t) VALUES (?1, ?2, ?3)", params![text, source, t]).map_err(|e| e.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_facts(&self) -> Result<Vec<Fact>, String> {
        let mut st = self.conn.prepare("SELECT id, text, source, t FROM facts ORDER BY id").map_err(|e| e.to_string())?;
        let rows = st.query_map([], |r| Ok(Fact { id: r.get(0)?, text: r.get(1)?, source: r.get(2)?, t: r.get(3)? })).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn delete_fact(&self, id: i64) -> Result<bool, String> {
        self.conn.execute("DELETE FROM facts WHERE id = ?1", [id]).map(|n| n > 0).map_err(|e| e.to_string())
    }

    /// Records that a card was shown. The outcome is set later with [`Memory::set_outcome`].
    pub fn add_suggestion(&self, trigger: &str, t: i64) -> Result<i64, String> {
        self.conn.execute("INSERT INTO suggestions(trigger, t, outcome) VALUES (?1, ?2, NULL)", params![trigger, t]).map_err(|e| e.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_outcome(&self, id: i64, outcome: Outcome) -> Result<bool, String> {
        self.conn.execute("UPDATE suggestions SET outcome = ?1 WHERE id = ?2", params![outcome.as_str(), id]).map(|n| n > 0).map_err(|e| e.to_string())
    }

    /// Suggestions with `t >= since`, oldest first.
    pub fn suggestions_since(&self, since: i64) -> Result<Vec<SuggestionRec>, String> {
        let mut st = self
            .conn
            .prepare("SELECT id, trigger, t, outcome FROM suggestions WHERE t >= ?1 ORDER BY t, id")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([since], |r| {
                let o: Option<String> = r.get(3)?;
                Ok(SuggestionRec { id: r.get(0)?, trigger: r.get(1)?, t: r.get(2)?, outcome: o.as_deref().and_then(Outcome::parse) })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    /// Records a verdict on a concept of `topic` (the topic key; `shown` is how the user named it).
    pub fn lesson_record(&self, topic: &str, shown: &str, concept: &str, correct: bool, solid: bool, now: i64) -> Result<(), String> {
        let stage: i64 = self
            .conn
            .query_row("SELECT stage FROM lessons WHERE topic = ?1 AND concept = ?2", params![topic, concept], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        let (status, stage, due) = review_schedule(stage, solid, correct, now);
        self.conn
            .execute(
                "INSERT INTO lessons(topic, shown, concept, status, right, wrong, stage, seen, due) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(topic, concept) DO UPDATE SET shown = ?2, status = ?4, right = right + ?5, wrong = wrong + ?6, stage = ?7, seen = ?8, due = ?9",
                params![topic, shown, concept, status, correct as i64, !correct as i64, stage, now, due],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The concepts of `topic`, with their status and next review.
    pub fn lesson_concepts(&self, topic: &str) -> Result<Vec<LessonRow>, String> {
        let mut st = self.conn.prepare("SELECT concept, status, due FROM lessons WHERE topic = ?1 ORDER BY seen, rowid").map_err(|e| e.to_string())?;
        let rows = st.query_map([topic], |r| Ok(LessonRow { concept: r.get(0)?, status: r.get(1)?, due: r.get(2)? })).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    /// Concepts due for review now, oldest due first: (topic as the user named it, concept).
    pub fn lessons_due(&self, now: i64) -> Result<Vec<(String, String)>, String> {
        let mut st = self.conn.prepare("SELECT shown, concept FROM lessons WHERE due IS NOT NULL AND due <= ?1 ORDER BY due, rowid").map_err(|e| e.to_string())?;
        let rows = st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    /// Deletes everything kept about `topic`. Returns how many concepts.
    pub fn lesson_forget(&self, topic: &str) -> Result<usize, String> {
        self.conn.execute("DELETE FROM lessons WHERE topic = ?1", [topic]).map_err(|e| e.to_string())
    }

    /// Row counts only, for the audit log.
    pub fn counts(&self) -> Result<Counts, String> {
        let n = |t: &str| self.conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string());
        Ok(Counts { timeline: n("timeline")?, app_switches: n("timeline WHERE kind = 'app'")?, facts: n("facts")?, suggestions: n("suggestions")?, lesson_concepts: n("lessons")? })
    }

    /// Deletes everything kept: timeline, facts, suggestions and lessons. Then the file is written anew, because deleted
    /// rows stay readable in its free pages and its write-ahead log. Run again after an error: the rows may be gone and
    /// the old pages not.
    pub fn erase(&mut self) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        tx.execute_batch("DELETE FROM timeline; DELETE FROM facts; DELETE FROM suggestions; DELETE FROM lessons;").map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        self.conn.execute_batch("VACUUM").map_err(|e| e.to_string())?;
        let busy: i64 = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if busy == 0 { Ok(()) } else { Err("checkpoint_busy".into()) }
    }
}

/// A stable short hash for `detail_hash` so a target is comparable without being stored.
pub fn detail_hash(s: &str) -> String {
    // FNV-1a 64. Not a security boundary: it keeps content out of the table and groups equal targets.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    mod keychain {
        use super::super::*;
        use std::sync::Mutex;
        static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        static LOCK: Mutex<()> = Mutex::new(());

        fn kc(r: SecurityRunner) -> KeychainKey {
            KeychainKey { service: "s".into(), account: "a".into(), runner: r }
        }
        fn missing(args: &[&str], stdin: Option<&str>) -> Result<(i32, String), String> {
            LOG.lock().unwrap().push(format!("{} {}", args[0], stdin.unwrap_or("")));
            Ok(if args[0] == "find-generic-password" { (44, String::new()) } else { (0, String::new()) })
        }
        fn locked(args: &[&str], _: Option<&str>) -> Result<(i32, String), String> {
            LOG.lock().unwrap().push(args[0].to_string());
            Ok((36, String::new()))
        }
        fn found(args: &[&str], _: Option<&str>) -> Result<(i32, String), String> {
            LOG.lock().unwrap().push(args[0].to_string());
            Ok((0, "abc\n".trim().to_string()))
        }

        #[test]
        fn not_found_creates_key_via_stdin_without_overwrite() {
            let _g = LOCK.lock().unwrap();
            LOG.lock().unwrap().clear();
            let k = kc(missing).key_for(false).unwrap();
            assert_eq!(k.len(), 64);
            let log = LOG.lock().unwrap().clone();
            assert_eq!(log.len(), 2);
            assert!(log[1].starts_with("-i add-generic-password") && log[1].contains(&k) && !log[1].contains(" -U"));
        }

        #[test]
        fn other_error_is_error_and_creates_nothing() {
            let _g = LOCK.lock().unwrap();
            LOG.lock().unwrap().clear();
            assert_eq!(kc(locked).key_for(false), Err("keychain_unavailable_36".into()));
            assert_eq!(LOG.lock().unwrap().clone(), vec!["find-generic-password".to_string()]);
        }

        #[test]
        fn existing_db_with_missing_key_is_error() {
            let _g = LOCK.lock().unwrap();
            LOG.lock().unwrap().clear();
            assert_eq!(kc(missing).key_for(true), Err("keychain_key_missing".into()));
            assert_eq!(LOG.lock().unwrap().len(), 1);
        }

        #[test]
        fn open_refuses_to_replace_key_of_existing_db() {
            let _g = LOCK.lock().unwrap();
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("memory.db");
            Memory::open(&p, &FixedKey("k".repeat(64))).unwrap();
            assert_eq!(Memory::open(&p, &kc(missing)).err(), Some("keychain_key_missing".into()));
            assert_eq!(Memory::open(&p, &kc(found)).err(), Some("bad_key".into()));
        }
    }

    #[test]
    fn a_keychain_that_never_answers_is_given_up_on() {
        let t = Instant::now();
        assert_eq!(run_within("/bin/sleep", &["60"], None, Duration::from_millis(200)), Err("keychain_timeout".into()));
        assert!(t.elapsed() < Duration::from_secs(20));
        assert_eq!(run_within("/bin/cat", &[], Some("key\n"), Duration::from_secs(20)), Ok((0, "key".into())));
    }

    fn open(dir: &Path) -> Memory {
        Memory::open(&dir.join("memory.db"), &FixedKey("k".repeat(64))).unwrap()
    }

    #[test]
    fn review_schedule_steps_out_then_resets() {
        let now = 1_000_000;
        assert_eq!(review_schedule(0, true, true, now), ("solid", 1, now + 86_400));
        assert_eq!(review_schedule(1, true, true, now), ("solid", 2, now + 3 * 86_400));
        assert_eq!(review_schedule(2, true, true, now), ("solid", 3, now + 7 * 86_400));
        assert_eq!(review_schedule(3, true, true, now), ("solid", 4, now + 14 * 86_400));
        assert_eq!(review_schedule(9, true, true, now), ("solid", 10, now + 14 * 86_400));
        assert_eq!(review_schedule(3, false, false, now), ("shaky", 0, now));
        // Right, but not yet solid (no explain-back): shaky, due tomorrow, not now.
        assert_eq!(review_schedule(3, false, true, now), ("shaky", 0, now + 86_400));
    }

    #[test]
    fn lessons_keep_concepts_schedule_reviews_and_forget() {
        let d = tempfile::tempdir().unwrap();
        let m = open(d.path());
        let now = 2_000_000;
        m.lesson_record("rust ownership", "Rust ownership", "borrowing", true, true, now).unwrap();
        m.lesson_record("rust ownership", "Rust ownership", "lifetimes", false, false, now).unwrap();
        // Due: lifetimes now; borrowing after a day.
        assert_eq!(m.lessons_due(now).unwrap(), vec![("Rust ownership".to_string(), "lifetimes".to_string())]);
        assert_eq!(m.lessons_due(now + 86_400).unwrap().len(), 2);
        // A second solid review moves it to 3 days.
        m.lesson_record("rust ownership", "Rust ownership", "borrowing", true, true, now + 86_400).unwrap();
        let rows = m.lesson_concepts("rust ownership").unwrap();
        let b = rows.iter().find(|r| r.concept == "borrowing").unwrap();
        assert_eq!((b.status.as_str(), b.due), ("solid", Some(now + 86_400 + 3 * 86_400)));
        // Wrong on review: due again now, steps start over.
        m.lesson_record("rust ownership", "Rust ownership", "borrowing", false, false, now + 5 * 86_400).unwrap();
        let rows = m.lesson_concepts("rust ownership").unwrap();
        assert_eq!(rows.iter().find(|r| r.concept == "borrowing").unwrap().status, "shaky");
        assert_eq!(m.lesson_forget("rust ownership").unwrap(), 2);
        assert!(m.lesson_concepts("rust ownership").unwrap().is_empty());
    }

    #[test]
    fn timeline_prunes_after_seven_days() {
        let d = tempfile::tempdir().unwrap();
        let m = open(d.path());
        let now = 1_000_000_000;
        m.record_event(now - 8 * 86_400, "app", "Old", "").unwrap();
        m.record_event(now - 7 * 86_400, "app", "Edge", "").unwrap();
        m.record_event(now - 100, "app", "Fresh", "").unwrap();
        assert_eq!(m.prune(now).unwrap(), 1);
        let rows = m.timeline_since(0).unwrap();
        assert_eq!(rows.iter().map(|r| r.app.as_str()).collect::<Vec<_>>(), vec!["Edge", "Fresh"]);
        assert_eq!(m.timeline_since(now - 1000).unwrap().len(), 1);
    }

    #[test]
    fn facts_add_list_delete() {
        let d = tempfile::tempdir().unwrap();
        let m = open(d.path());
        let a = m.add_fact("Dana is my manager", "user", 10).unwrap();
        let b = m.add_fact("I prefer dark mode", "proposal", 20).unwrap();
        assert_eq!(m.list_facts().unwrap().len(), 2);
        assert!(m.delete_fact(a).unwrap());
        assert!(!m.delete_fact(a).unwrap());
        let left = m.list_facts().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, b);
        assert_eq!(left[0].source, "proposal");
    }

    #[test]
    fn suggestion_outcomes() {
        let d = tempfile::tempdir().unwrap();
        let m = open(d.path());
        let id = m.add_suggestion("app_opened:Zoom", 100).unwrap();
        assert_eq!(m.suggestions_since(0).unwrap()[0].outcome, None);
        assert!(m.set_outcome(id, Outcome::Dismissed).unwrap());
        let s = m.suggestions_since(0).unwrap();
        assert_eq!(s[0].outcome, Some(Outcome::Dismissed));
        assert_eq!(s[0].trigger, "app_opened:Zoom");
        assert!(!m.set_outcome(999, Outcome::Accepted).unwrap());
        assert_eq!(m.counts().unwrap(), Counts { timeline: 0, app_switches: 0, facts: 0, suggestions: 1, lesson_concepts: 0 });
    }

    #[test]
    fn erase_empties_every_table_and_leaves_no_old_text_on_disk() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("memory.db");
        // Not encrypted, so that the test can look for the text, and with a write-ahead log, where it could stay.
        let conn = Connection::open(&p).unwrap();
        assert_eq!(conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)).unwrap(), "wal");
        conn.execute_batch(&format!("PRAGMA secure_delete = OFF; {SCHEMA}")).unwrap();
        let mut m = Memory { conn, encrypted: false };
        const MARK: &str = "zebra-marker";
        let text = format!("{MARK} {}", "x".repeat(200));
        for t in 0..200 {
            m.record_event(t, if t % 2 == 0 { "app" } else { "command" }, &text, "").unwrap();
            m.add_fact(&text, "user", t).unwrap();
            m.add_suggestion(&format!("{text}{t}"), t).unwrap();
            m.lesson_record("rust", &text, &format!("{text}{t}"), true, true, t).unwrap();
        }
        assert_eq!(m.counts().unwrap(), Counts { timeline: 200, app_switches: 100, facts: 200, suggestions: 200, lesson_concepts: 200 });
        let found = || {
            ["memory.db", "memory.db-wal"].iter().any(|f| std::fs::read(d.path().join(f)).is_ok_and(|b| b.windows(MARK.len()).any(|w| w == MARK.as_bytes())))
        };
        assert!(found(), "it was on disk");
        m.erase().unwrap();
        assert_eq!(m.counts().unwrap(), Counts { timeline: 0, app_switches: 0, facts: 0, suggestions: 0, lesson_concepts: 0 });
        assert!(!found());
        // It still works afterwards.
        m.add_fact("new", "user", 1).unwrap();
        assert_eq!(m.list_facts().unwrap().len(), 1);
    }

    #[test]
    fn erase_works_on_the_encrypted_file_robin_keeps() {
        let d = tempfile::tempdir().unwrap();
        let mut m = open(d.path());
        m.add_fact("old", "user", 1).unwrap();
        m.erase().unwrap();
        m.add_fact("new", "user", 2).unwrap();
        drop(m);
        let left: Vec<String> = open(d.path()).list_facts().unwrap().into_iter().map(|f| f.text).collect();
        assert_eq!(left, vec!["new"]);
    }

    #[test]
    fn data_persists_and_is_encrypted_on_disk() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("memory.db");
        {
            let m = Memory::open(&p, &FixedKey("secret-key".into())).unwrap();
            assert!(m.encrypted, "SQLCipher is linked");
            m.add_fact("a very recognisable fact string", "user", 1).unwrap();
        }
        let raw = std::fs::read(&p).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"recognisab"), "plaintext must not be on disk");
        assert!(!raw.starts_with(b"SQLite format 3"));
        let m = Memory::open(&p, &FixedKey("secret-key".into())).unwrap();
        assert_eq!(m.list_facts().unwrap().len(), 1);
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(Memory::open(&p, &FixedKey("wrong".into())).is_err());
    }

    #[test]
    fn hash_is_stable_and_hides_content() {
        assert_eq!(detail_hash("Send"), detail_hash("Send"));
        assert_ne!(detail_hash("Send"), detail_hash("Cancel"));
        assert!(!detail_hash("Send").contains("Send"));
    }
}
