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

pub const TIMELINE_DAYS: i64 = 7;
pub const KEYCHAIN_SERVICE: &str = "Robin memory";

pub fn default_db_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Application Support/Robin/memory.db")
}

/// Where the database key comes from. The real one is the Keychain, tests use a fixed key.
pub trait KeyProvider {
    fn key(&self) -> Result<String, String>;
}

pub struct FixedKey(pub String);

impl KeyProvider for FixedKey {
    fn key(&self) -> Result<String, String> {
        Ok(self.0.clone())
    }
}

/// Fetches the key with `security find-generic-password`, creating a random one with
/// `add-generic-password` on first use. The key is passed to `security` as an argument, which is how the CLI works.
pub struct KeychainKey {
    pub service: String,
    pub account: String,
}

impl Default for KeychainKey {
    fn default() -> Self {
        KeychainKey { service: KEYCHAIN_SERVICE.into(), account: "Robin".into() }
    }
}

impl KeyProvider for KeychainKey {
    fn key(&self) -> Result<String, String> {
        let find = Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", &self.service, "-a", &self.account, "-w"])
            .output()
            .map_err(|_| "security_missing".to_string())?;
        if find.status.success() {
            let k = String::from_utf8_lossy(&find.stdout).trim().to_string();
            if !k.is_empty() {
                return Ok(k);
            }
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|_| "random".to_string())?;
        let key: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let add = Command::new("/usr/bin/security")
            .args(["add-generic-password", "-s", &self.service, "-a", &self.account, "-w", &key, "-U"])
            .output()
            .map_err(|_| "security_missing".to_string())?;
        if add.status.success() {
            Ok(key)
        } else {
            Err("keychain_denied".into())
        }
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
    pub facts: i64,
    pub suggestions: i64,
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
";

impl Memory {
    /// Opens (creating if needed) the database at `path`, keyed with `keys`. The file and its folder are private to the user.
    pub fn open(path: &Path, keys: &dyn KeyProvider) -> Result<Memory, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|_| "mkdir".to_string())?;
        }
        let key = keys.key()?;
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

    /// Row counts only, for the audit log.
    pub fn counts(&self) -> Result<Counts, String> {
        let n = |t: &str| self.conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string());
        Ok(Counts { timeline: n("timeline")?, facts: n("facts")?, suggestions: n("suggestions")? })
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

    fn open(dir: &Path) -> Memory {
        Memory::open(&dir.join("memory.db"), &FixedKey("k".repeat(64))).unwrap()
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
        assert_eq!(m.counts().unwrap(), Counts { timeline: 0, facts: 0, suggestions: 1 });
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
