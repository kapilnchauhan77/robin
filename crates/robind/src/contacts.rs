//! Whom the user talks with, and when (G2). When a glance or a task's look shows a conversation in Slack, Teams,
//! WhatsApp or Messages, the conversation's name is recorded: the person, channel or group, the app, when it was
//! first and last seen and on how many days. Never message text, never anything else from the screen.
//!
//! Stored in `~/Robin/history/` (folder 0700, files 0600) as an Ontology Anything `property_graph`:
//! `interactions.jsonl` is append-only, one line the first time a name is seen in an app on a day;
//! `contacts.json` is the compacted graph (Person, Channel and App entities, TALKED_WITH relations), rewritten
//! through a temporary file and a rename at most once a minute. The people in the history graph (history.rs) are
//! known here too (`set_known`). Logs and audit records hold counts only.
use crate::apps::normalize;
use crate::look::Screen;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// `contacts.json` is rewritten at most this often (ms).
pub const WRITE_EVERY_MS: f64 = 60_000.0;
/// The planner sees at most this many matching names.
pub const MAX_LOOKUP: usize = 20;
const MAX_NAME: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Person,
    Channel,
    Group,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Channel => "channel",
            Kind::Group => "group",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        match s {
            "person" => Some(Kind::Person),
            "channel" => Some(Kind::Channel),
            "group" => Some(Kind::Group),
            _ => None,
        }
    }
    fn entity(self) -> &'static str {
        match self {
            Kind::Person => "Person",
            Kind::Channel | Kind::Group => "Channel",
        }
    }
}

/// A conversation on screen: its name, what it is and the app.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub name: String,
    pub kind: Kind,
    pub app: String,
}

/// Slack's own views, not conversations.
const NOT_NAMES: &[&str] = &[
    "activity", "threads", "home", "dms", "direct messages", "later", "search", "huddles", "mentions", "saved", "files", "more",
    "drafts", "drafts sent", "channels", "people", "apps", "chat", "chats", "teams", "calendar", "calls", "whatsapp", "messages",
    "new message", "archived", "settings", "unread", "all",
];

/// A plain name: short, a few words, no digits run (a time, a count), no sentence punctuation (a message preview).
fn plain(name: &str) -> Option<String> {
    let n = name.trim().trim_start_matches(['#', '@']).trim();
    let words = n.split_whitespace().count();
    let digits = n.chars().filter(char::is_ascii_digit).count();
    let ok = !n.is_empty()
        && n.chars().count() <= MAX_NAME
        && (1..=5).contains(&words)
        && digits <= 2
        && !n.contains([':', '?', '!', '\n', '"', '/', '\\'])
        && !NOT_NAMES.contains(&normalize(n).as_str());
    ok.then(|| n.to_string())
}

/// The conversation a screen shows, from the front app and the window title, or the selected sidebar row (its first
/// part, before a comma: rows often add the last message and a time after it). Mail is never read: its titles and
/// rows hold subjects.
pub fn from_screen(sc: &Screen) -> Option<Seen> {
    let app = sc.front_app.as_deref()?.trim();
    let title = sc.window_title.as_deref().map(str::trim).filter(|t| !t.is_empty()).or_else(|| {
        sc.elements.iter().find(|e| e.role == "AXWindow").map(|e| e.label.trim()).filter(|t| !t.is_empty())
    });
    // The open chat: a selected row inside the sidebar, the left 40% of the window (a selected message in the chat
    // area is never a name).
    let win = sc.window_frame;
    let selected = || {
        let w = win.filter(|w| w.w > 0.0)?;
        sc.elements
            .iter()
            .filter(|e| e.frame.x + e.frame.w / 2.0 < w.x + 0.4 * w.w && e.frame.x >= w.x)
            .find(|e| e.selected && matches!(e.role.as_str(), "AXRow" | "AXCell"))
            .and_then(|e| e.label.split([',', '\n']).next())
            .and_then(plain)
    };
    let seen = |name: String, kind: Kind| Some(Seen { name, kind, app: app.to_string() });
    match app {
        "Slack" => {
            let t = title?;
            // "Siddarth (DM) - Acme - Slack", "general (Channel) - Acme - Slack", "Slack | #general | Acme".
            let head = match t.strip_prefix("Slack | ") {
                Some(rest) => rest.split(" | ").next()?,
                None => t.split(" - ").next()?,
            };
            let (name, kind) = if let Some(n) = head.strip_suffix(" (DM)") {
                (n, if n.contains(',') { Kind::Group } else { Kind::Person })
            } else if let Some(n) = head.strip_suffix(" (Group DM)") {
                (n, Kind::Group)
            } else if let Some(n) = head.strip_suffix(" (Channel)").or_else(|| head.strip_suffix(" (Private Channel)")) {
                (n, Kind::Channel)
            } else if head.starts_with('#') {
                (head, Kind::Channel)
            } else {
                return None;
            };
            seen(plain(name)?, kind)
        }
        "Microsoft Teams" | "Microsoft Teams (work or school)" | "Microsoft Teams classic" => {
            // "Chat | Siddarth | Microsoft Teams", "Chat | Siddarth | Acme | Microsoft Teams".
            let parts: Vec<&str> = title?.split(" | ").collect();
            match parts.as_slice() {
                ["Chat", name, .., last] if last.starts_with("Microsoft Teams") => seen(plain(name)?, Kind::Person),
                _ => None,
            }
        }
        "WhatsApp" | "Messages" => {
            // The title is the app's own name; the open chat is the selected row.
            let name = title.filter(|t| !NOT_NAMES.contains(&normalize(t).as_str())).and_then(plain).or_else(selected)?;
            seen(name, Kind::Person)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    name: String,
    kind: Kind,
    app: String,
    /// Unix seconds.
    first_seen: i64,
    last_seen: i64,
    days: u32,
}

/// Local time, for `day` and `date`: a chat at 02:00 in India is on that day, not the day before in UTC.
fn local(t: i64) -> i64 {
    t + i64::from(crate::proactive::local_offset_secs(t))
}

fn day(t: i64) -> i64 {
    t.div_euclid(86_400)
}

fn key(name: &str, app: &str) -> (String, String) {
    (normalize(name), app.to_string())
}

pub(crate) fn date(t: i64) -> String {
    // Days since 1970-01-01 to a civil date (of `t` as given), Howard Hinnant's algorithm.
    let z = day(t) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn id(prefix: &str, s: &str) -> String {
    let h = fnv48(s);
    format!("{prefix}_{h:012x}")
}

/// A stable 48-bit FNV-1a hash for entity ids (no crypto needed: the ids only join entities and relations).
fn fnv48(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h & 0xffff_ffff_ffff
}

pub struct Contacts {
    dir: PathBuf,
    rows: BTreeMap<(String, String), Row>,
    /// Person names from the history graph, normalised.
    known: Vec<String>,
    /// Names the user told Robin to forget (normalised, `forgotten.json`): never recorded or taken from the graph again.
    /// None while that file or `interactions.jsonl` cannot be read: nothing is loaded, recorded or written then, and
    /// `ready` tries again.
    forgotten: Option<Vec<String>>,
    dirty: bool,
    /// `interactions.jsonl` may still name someone forgotten: the next write removes those lines too.
    sweep: bool,
    last_write: Option<f64>,
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn open_private(path: &Path, append: bool) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = fs::OpenOptions::new();
    o.create(true).mode(0o600);
    if append {
        o.append(true);
    } else {
        o.write(true).truncate(true);
    }
    o.open(path)
}

/// The forgotten names, for the conversations: here a name that is only a chat's counts like any other.
fn names_only(forgotten: Vec<String>) -> Vec<String> {
    forgotten.into_iter().map(|f| f.strip_prefix(crate::history::CHAT_ONLY).map(String::from).unwrap_or(f)).collect()
}

/// Whether the forgotten names have `name` (normalised).
fn is_in(forgotten: &Option<Vec<String>>, name: &str) -> bool {
    forgotten.iter().flatten().any(|f| f == name)
}

impl Contacts {
    /// `~/Robin/history`.
    pub fn default_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Robin").join("history"))
    }

    /// The store for this run: none in an eval (`ROBIN_EVAL=1`) or a run outside the app's own folder, so those
    /// record nothing.
    pub fn start(record: bool, dir: Option<PathBuf>) -> Option<Self> {
        dir.filter(|_| record).map(Contacts::open)
    }

    /// Reads what is stored (`load`). Nothing while `forgotten.json` or `interactions.jsonl` cannot be read.
    pub fn open(dir: PathBuf) -> Self {
        let mut c = Contacts { dir, rows: BTreeMap::new(), known: vec![], forgotten: None, dirty: false, sweep: false, last_write: None };
        if let Err(e) = c.ready() {
            eprintln!("robind: names not readable: {}", e.kind());
        }
        c
    }

    /// Loads the store once its files can be read.
    pub fn ready(&mut self) -> std::io::Result<()> {
        if self.forgotten.is_none() {
            let forgotten = names_only(crate::history::read_forgotten(&self.dir)?);
            self.load(&forgotten)?;
            self.forgotten = Some(forgotten);
            self.known.retain(|n| !is_in(&self.forgotten, n));
            // A forgotten name is still on disk (a forget that could not finish, or an older version): it goes now.
            if self.sweep {
                if let Err(e) = self.write() {
                    eprintln!("robind: contacts clean-up failed: {}", e.kind());
                }
            }
        }
        Ok(())
    }

    /// Reads the interactions (the source, without forgotten names), then `contacts.json` for later `last_seen` times.
    /// Missing interactions are none, and a broken line is skipped. Interactions that cannot be read are an error, never
    /// an empty list: `contacts.json` would be written without them, and a forget would find nobody.
    fn load(&mut self, forgotten: &[String]) -> std::io::Result<()> {
        let bytes = match fs::read(self.dir.join("interactions.jsonl")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            r => r.unwrap_or_default(),
        };
        for v in String::from_utf8_lossy(&bytes).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            if v["name"].as_str().is_some_and(|n| forgotten.contains(&normalize(n))) {
                self.sweep = true;
                continue;
            }
            let (Some(name), Some(kind), Some(app), Some(t)) =
                (v["name"].as_str(), v["kind"].as_str().and_then(Kind::parse), v["app"].as_str(), v["t"].as_i64())
            else {
                continue;
            };
            self.apply(&Seen { name: name.into(), kind, app: app.into() }, t);
        }
        if let Ok(g) = fs::read_to_string(self.dir.join("contacts.json")).map(|t| serde_json::from_str::<Value>(&t).unwrap_or_default()) {
            for r in g["relations"].as_array().into_iter().flatten() {
                let p = &r["properties"];
                let (Some(name), Some(app), Some(last)) = (p["name"].as_str(), p["app"].as_str(), p["last_seen_unix"].as_i64()) else { continue };
                self.sweep |= forgotten.contains(&normalize(name));
                if let Some(row) = self.rows.get_mut(&key(name, app)) {
                    row.last_seen = row.last_seen.max(last);
                }
            }
        }
        Ok(())
    }

    /// Whether the store was read: until then its names are unknown, not none.
    pub fn loaded(&self) -> bool {
        self.forgotten.is_some()
    }

    /// Tries to read the store. What to tell the user when it still can't be read.
    pub fn damaged(&mut self) -> Option<String> {
        self.ready().err()?;
        let interactions = || "Robin can\u{2019}t read the names it saved, so it can\u{2019}t forget one. Check ~/Robin/history/interactions.jsonl.".to_string();
        Some(crate::history::forgotten_damaged(&self.dir).unwrap_or_else(interactions))
    }

    /// The people in the history graph (normalised), when it was loaded or changed.
    pub fn set_known(&mut self, people: Vec<String>) {
        let _ = self.ready();
        self.known = people;
        self.known.retain(|n| !is_in(&self.forgotten, n));
    }

    /// Updates the row; true when this is the first sighting of the name in the app today (a line to append).
    fn apply(&mut self, s: &Seen, t: i64) -> bool {
        match self.rows.get_mut(&key(&s.name, &s.app)) {
            Some(r) => {
                let new_day = day(local(t)) > day(local(r.last_seen));
                if new_day {
                    r.days += 1;
                }
                r.last_seen = r.last_seen.max(t);
                r.first_seen = r.first_seen.min(t);
                new_day
            }
            None => {
                self.rows.insert(key(&s.name, &s.app), Row { name: s.name.clone(), kind: s.kind, app: s.app.clone(), first_seen: t, last_seen: t, days: 1 });
                true
            }
        }
    }

    /// A conversation was on screen at `now` (unix ms). Appends the day's first sighting, and rewrites
    /// `contacts.json` when a minute has passed since the last write. A forgotten name is never recorded again,
    /// and nothing is while the store cannot be read.
    pub fn record(&mut self, now: f64, s: &Seen) -> std::io::Result<()> {
        if self.ready().is_err() {
            return Ok(());
        }
        if is_in(&self.forgotten, &normalize(&s.name)) {
            return self.flush(now, false);
        }
        let t = (now / 1000.0) as i64;
        if self.apply(s, t) {
            private_dir(&self.dir)?;
            let line = json!({"t": t, "name": s.name, "kind": s.kind.as_str(), "app": s.app});
            let mut f = open_private(&self.dir.join("interactions.jsonl"), true)?;
            writeln!(f, "{line}")?;
        }
        self.dirty = true;
        self.flush(now, false)
    }

    /// Writes `contacts.json` (temporary file, then rename) if something changed and, unless `force`, a minute has
    /// passed since the last write.
    pub fn flush(&mut self, now: f64, force: bool) -> std::io::Result<()> {
        if !(self.dirty || self.sweep) || (!force && self.last_write.is_some_and(|w| now - w < WRITE_EVERY_MS)) {
            return Ok(());
        }
        self.write()?;
        self.last_write = Some(now);
        Ok(())
    }

    /// Writes `contacts.json` and, after a forget, `interactions.jsonl` without the forgotten names. Their rows leave
    /// memory only once both files are written, so a forget that failed finds them again.
    fn write(&mut self) -> std::io::Result<()> {
        private_dir(&self.dir)?;
        if self.sweep {
            let path = self.dir.join("interactions.jsonl");
            match fs::read(&path) {
                Ok(bytes) => {
                    // A broken line goes too: it may name anyone.
                    let named = |l: &str| serde_json::from_str::<Value>(l).ok().and_then(|v| v["name"].as_str().map(normalize));
                    let keep: String = String::from_utf8_lossy(&bytes)
                        .lines()
                        .filter(|l| named(l).is_some_and(|n| !is_in(&self.forgotten, &n)))
                        .map(|l| format!("{l}\n"))
                        .collect();
                    crate::history::write_private(&path, keep.as_bytes())?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let tmp = self.dir.join(".contacts.json.tmp");
        {
            let mut f = open_private(&tmp, false)?;
            f.write_all(serde_json::to_string_pretty(&self.graph()).unwrap_or_default().as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, self.dir.join("contacts.json"))?;
        self.rows.retain(|(n, _), _| !is_in(&self.forgotten, n));
        self.dirty = false;
        self.sweep = false;
        Ok(())
    }

    /// The `property_graph` view: the user, Person/Channel and App entities, TALKED_WITH relations.
    fn graph(&self) -> Value {
        let mut entities = vec![json!({"id": "person_me", "type": "Person", "properties": {"name": "me"}})];
        let mut relations = vec![];
        let mut seen_ids = std::collections::BTreeSet::new();
        for r in self.rows.iter().filter(|((n, _), _)| !is_in(&self.forgotten, n)).map(|(_, r)| r) {
            let other = id(&r.kind.entity().to_lowercase(), &normalize(&r.name));
            let app = id("app", &r.app);
            if seen_ids.insert(other.clone()) {
                entities.push(json!({"id": other, "type": r.kind.entity(), "properties": {"name": r.name, "kind": r.kind.as_str()}}));
            }
            if seen_ids.insert(app.clone()) {
                entities.push(json!({"id": app, "type": "App", "properties": {"name": r.app}}));
            }
            let mut p = json!({
                "name": r.name, "app": r.app, "first_seen": date(local(r.first_seen)), "last_seen": date(local(r.last_seen)),
                "first_seen_unix": r.first_seen, "last_seen_unix": r.last_seen, "days": r.days,
            });
            if r.kind != Kind::Person {
                p["channel"] = json!(r.name);
            }
            relations.push(json!({
                "id": id("rel", &format!("{}|{}", normalize(&r.name), r.app)), "type": "TALKED_WITH",
                "source_id": "person_me", "target_id": other, "properties": p,
            }));
        }
        json!({
            "meta": {"contract": "ontology-anything-property-graph", "contract_version": "1.5", "producer": "robin", "source": "screen names"},
            "entities": entities,
            "relations": relations,
        })
    }

    /// Every remembered name and the graph's people, normalised (for the engine: "open Siddarth" is a chat, not an app).
    pub fn known_names(&self) -> Vec<String> {
        let mut n: Vec<String> = self.rows.keys().map(|(n, _)| n.clone()).chain(self.known.iter().cloned()).collect();
        n.sort();
        n.dedup();
        n
    }

    /// The names seen on screen, as stored, sorted, each once also when seen in two apps. Not the graph's people: the
    /// settings window lists these, and [`Self::clear`] removes them.
    pub fn names(&self) -> Vec<String> {
        let mut names: BTreeMap<&str, String> = BTreeMap::new();
        for ((n, _), r) in &self.rows {
            names.entry(n).or_insert_with(|| r.name.clone());
        }
        names.into_values().collect()
    }

    /// How many [`Self::names`] there are.
    pub fn count(&self) -> usize {
        self.rows.keys().map(|(n, _)| n).collect::<std::collections::BTreeSet<_>>().len()
    }

    /// `~/Robin/history`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Names that match words of `spoken` (a task goal), with their app and when, most recent and frequent first. At
    /// most `MAX_LOOKUP` lines, for the planner (as content, not instructions).
    pub fn lookup(&self, spoken: &str) -> Vec<String> {
        const SKIP: &[&str] = &["open", "the", "a", "an", "chat", "with", "to", "in", "on", "my", "his", "her", "message", "dm", "channel", "group", "and", "for"];
        let words: Vec<String> = normalize(spoken).split_whitespace().filter(|w| w.len() >= 3 && !SKIP.contains(w)).map(String::from).collect();
        let hit = |n: &str| n.split_whitespace().any(|w| words.iter().any(|x| x == w));
        let mut rows: Vec<&Row> = self.rows.values().filter(|r| hit(&normalize(&r.name))).collect();
        rows.sort_by_key(|r| std::cmp::Reverse((day(local(r.last_seen)), r.days)));
        let mut out: Vec<String> = rows
            .iter()
            .take(MAX_LOOKUP)
            .map(|r| format!("{} ({}) in {}, last seen {}, on {} day{}", r.name, r.kind.as_str(), r.app, date(local(r.last_seen)), r.days, if r.days == 1 { "" } else { "s" }))
            .collect();
        for k in self.known.iter().filter(|k| hit(k) && !self.rows.keys().any(|(n, _)| n == *k)) {
            if out.len() >= MAX_LOOKUP {
                break;
            }
            out.push(format!("{k} (person) from the user's notes, app unknown"));
        }
        out
    }

    /// The conversations with one of `names` (normalised).
    fn rows_of<'a>(&'a self, names: &'a [String]) -> impl Iterator<Item = &'a Row> {
        self.rows.iter().filter(|((n, _), _)| names.contains(n)).map(|(_, r)| r)
    }

    /// When the user last talked with one of `names` (normalised), for the history card about `shown`: "Last talked
    /// 2026-12-21 in Slack.", with the conversation's own name when it is another ("Last talked with Nikhil ...").
    pub fn last_talked(&self, names: &[String], shown: &str) -> Option<String> {
        let r = self.rows_of(names).max_by_key(|r| r.last_seen)?;
        let with = if normalize(&r.name) == normalize(shown) { String::new() } else { format!(" with {}", crate::history::one_line(&r.name, MAX_NAME)) };
        Some(format!("Last talked{with} {} in {}.", date(local(r.last_seen)), r.app))
    }

    /// The stored spelling of the first of `names` (normalised) with a conversation.
    pub fn stored(&self, names: &[String]) -> Option<String> {
        self.rows_of(names).next().map(|r| r.name.clone())
    }

    /// Where `names` (normalised) were seen, for the forget card of `shown`: "seen in Slack as Nikhil and WhatsApp".
    pub fn seen_in(&self, names: &[String], shown: &str) -> Option<String> {
        let at: Vec<String> = self
            .rows_of(names)
            .map(|r| if normalize(&r.name) == normalize(shown) { r.app.clone() } else { format!("{} as {}", r.app, crate::history::one_line(&r.name, MAX_NAME)) })
            .collect();
        (!at.is_empty()).then(|| format!("seen in {}", at.join(" and ")))
    }

    /// The conversations' names of several words that start with `word` (normalised), each once, as stored.
    pub fn starting_with(&self, word: &str) -> Vec<String> {
        let mut out: BTreeMap<&str, String> = BTreeMap::new();
        for ((n, _), r) in &self.rows {
            if n.contains(' ') && n.split_whitespace().next() == Some(word) {
                out.entry(n).or_insert_with(|| r.name.clone());
            }
        }
        out.into_values().collect()
    }

    /// Removes `names` (normalised) from `interactions.jsonl` and `contacts.json` (both rewritten) and adds them to
    /// `forgotten.json`. Returns the rows removed. On an error the rows stay in memory, so the name can be found and
    /// forgotten again, and the next write tries again too.
    pub fn forget(&mut self, now: f64, names: &[String]) -> std::io::Result<usize> {
        self.ready()?;
        self.forgotten = Some(names_only(crate::history::add_forgotten(&self.dir, names)?));
        self.known.retain(|k| !is_in(&self.forgotten, k));
        let before = self.rows.len();
        self.sweep = true;
        self.flush(now, true)?;
        Ok(before - self.rows.len())
    }

    /// Removes every name seen on screen from memory, `contacts.json` and `interactions.jsonl`. `forgotten.json` and the
    /// history graph stay, and no name joins the forgotten ones: Robin learns it again when it sees it. On an error the
    /// names are still there, so it can be done again.
    pub fn clear(&mut self, now: f64) -> std::io::Result<()> {
        self.ready()?;
        let rows = std::mem::take(&mut self.rows);
        // The interactions go last: they are what a restart reads, so until then nothing is lost.
        if let Err(e) = self.write().and_then(|_| crate::history::write_private(&self.dir.join("interactions.jsonl"), b"")) {
            self.rows = rows;
            self.dirty = true;
            return Err(e);
        }
        self.last_write = Some(now);
        Ok(())
    }
}

/// "Robin, forget Siddarth": the name (normalised), not "forget my progress on …" nor "forget it".
pub fn forget_cmd(cmd: &str) -> Option<String> {
    let rest = cmd.strip_prefix("forget ")?.trim();
    let rest = rest.strip_prefix("about ").unwrap_or(rest).trim();
    let words = rest.split_whitespace().count();
    let not = ["it", "that", "this", "everything", "about it", "the rest", "what i said", "my progress", "me"];
    (!rest.is_empty() && words <= 4 && !not.contains(&rest) && !rest.starts_with("my ") && !rest.starts_with("what ") && !rest.starts_with("to ")).then(|| rest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::Element;

    fn shot(app: &str, title: &str) -> Screen {
        Screen { front_app: Some(app.into()), window_title: Some(title.into()), ..Default::default() }
    }

    #[test]
    fn names_come_from_titles_and_the_selected_row_only() {
        let s = |app: &str, t: &str| from_screen(&shot(app, t));
        assert_eq!(s("Slack", "Siddarth (DM) - Acme - Slack"), Some(Seen { name: "Siddarth".into(), kind: Kind::Person, app: "Slack".into() }));
        assert_eq!(s("Slack", "nori-kitchen (Channel) - Acme - Slack").map(|x| (x.name, x.kind)), Some(("nori-kitchen".into(), Kind::Channel)));
        assert_eq!(s("Slack", "Slack | #general | Acme").map(|x| x.kind), Some(Kind::Channel));
        assert_eq!(s("Slack", "Activity - Acme - Slack"), None);
        assert_eq!(s("Microsoft Teams", "Chat | Siddarth | Microsoft Teams").map(|x| x.name), Some("Siddarth".into()));
        assert_eq!(s("Mail", "Inbox – 3 messages"), None, "mail is never read");
        assert_eq!(s("Safari", "Siddarth (DM) - Acme - Slack"), None);
        assert_eq!(s("Slack", "Asha, Kunal (DM) - Acme - Slack").map(|x| (x.name, x.kind)), Some(("Asha, Kunal".into(), Kind::Group)));
        assert_eq!(s("Slack", "Are you coming tonight? I booked it (DM) - Acme - Slack"), None, "group names pass the plain-name check");
        // WhatsApp: the selected row in the sidebar, only its first part, and never a message-like label.
        let frame = |x: f64, w: f64| crate::look::Rect { x, y: 100.0, w, h: 40.0 };
        let mut w = shot("WhatsApp", "WhatsApp");
        w.window_frame = Some(crate::look::Rect { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 });
        w.elements = vec![
            Element { id: "e1".into(), role: "AXRow".into(), label: "Nori Kitchen, Siddarth: see you at 7, 10:32".into(), selected: true, frame: frame(0.0, 300.0), ..Default::default() },
            Element { id: "e2".into(), role: "AXRow".into(), label: "Mom".into(), frame: frame(0.0, 300.0), ..Default::default() },
        ];
        assert_eq!(from_screen(&w).map(|x| x.name), Some("Nori Kitchen".into()));
        w.elements[0].label = "Are you coming tonight? I booked the table at 7".into();
        assert_eq!(from_screen(&w), None);
        // A selected message in the chat area: not a name, however plain it looks.
        w.elements[0].label = "Sure thing, see you".into();
        w.elements[0].frame = frame(420.0, 560.0);
        assert_eq!(from_screen(&w), None);
        // No window frame: nothing.
        w.elements[0].frame = frame(0.0, 300.0);
        assert!(from_screen(&w).is_some());
        w.window_frame = None;
        assert_eq!(from_screen(&w), None);
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("history").tempdir().unwrap()
    }
    fn seen(name: &str, app: &str) -> Seen {
        Seen { name: name.into(), kind: Kind::Person, app: app.into() }
    }
    const DAY: f64 = 86_400_000.0;

    #[test]
    fn names_that_cannot_be_read_are_not_written_over() {
        let d = tmp();
        let dir = d.path().join("history");
        let t0 = 1_766_300_000_000.0;
        let mut c = Contacts::open(dir.clone());
        c.record(t0, &seen("Dana Holt", "Slack")).unwrap();
        let (rows, graph) = (dir.join("interactions.jsonl"), dir.join("contacts.json"));
        let kept = fs::read(&graph).unwrap();
        // A folder in its place reads as an error, also for root.
        fs::rename(&rows, dir.join("aside")).unwrap();
        fs::create_dir(&rows).unwrap();
        let mut c = Contacts::open(dir.clone());
        c.record(t0 + DAY, &seen("Mira Holt", "Slack")).unwrap();
        c.flush(t0 + DAY, true).unwrap();
        assert!(c.forget(t0 + DAY, &["dana holt".into()]).is_err() && c.clear(t0 + DAY).is_err());
        assert_eq!(fs::read(&graph).unwrap(), kept);
        assert!(c.damaged().unwrap().contains("interactions.jsonl"));

        fs::remove_dir(&rows).unwrap();
        fs::rename(dir.join("aside"), &rows).unwrap();
        c.record(t0 + DAY, &seen("Mira Holt", "Slack")).unwrap();
        assert_eq!(c.names(), ["Dana Holt", "Mira Holt"], "both, once it can be read");
    }

    #[test]
    fn a_sighting_persists_across_a_restart_with_dedupe_and_days() {
        let d = tmp();
        let dir = d.path().join("history");
        let t0 = 1_766_300_000_000.0;
        let mut c = Contacts::open(dir.clone());
        c.record(t0, &seen("Siddarth", "Slack")).unwrap();
        c.record(t0 + 5_000.0, &seen("Siddarth", "Slack")).unwrap();
        c.record(t0 + 6_000.0, &seen("siddarth", "Slack")).unwrap();
        c.record(t0 + DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(t0 + DAY + 1.0, &seen("Siddarth", "WhatsApp")).unwrap();
        // One line per name, app and day.
        let lines = fs::read_to_string(dir.join("interactions.jsonl")).unwrap();
        assert_eq!(lines.lines().count(), 3);
        assert!(!lines.contains("see you"));
        // A new instance (a restart) reads it back.
        let c2 = Contacts::open(dir.clone());
        assert_eq!(c2.len(), 2);
        let l = c2.lookup("open Siddarth chat");
        assert_eq!(l.len(), 2);
        assert!(l[0].starts_with("Siddarth (person) in Slack") && l[0].contains("on 2 days"), "{l:?}");
        assert!(c2.known_names().contains(&"siddarth".to_string()));
        let last = date(local(((t0 + DAY) / 1000.0) as i64));
        assert_eq!(c2.last_talked(&["siddarth".into()], "Siddarth"), Some(format!("Last talked {last} in WhatsApp.")));
        assert_eq!(c2.last_talked(&["kunal".into()], "Kunal"), None);
        // A chat between local and UTC midnight is dated by the local day.
        let off = crate::proactive::local_offset_secs(1_766_275_200);
        let (night, today) = if off > 0 { (1_766_275_200 - 60, "2025-12-21") } else { (1_766_275_200 + 60, if off < 0 { "2025-12-20" } else { "2025-12-21" }) };
        let mut c3 = Contacts::open(d.path().join("night"));
        c3.record(f64::from(night) * 1000.0, &seen("Kunal", "Slack")).unwrap();
        assert!(c3.last_talked(&["kunal".into()], "Kunal").is_some_and(|l| l.contains(today)));
        // Private: the folder 0700, the files 0600.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(dir.join("interactions.jsonl")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn contacts_json_is_a_property_graph_written_whole_at_most_once_a_minute() {
        let d = tmp();
        let dir = d.path().join("h");
        let t0 = 1_766_300_000_000.0;
        let mut c = Contacts::open(dir.clone());
        c.record(t0, &seen("Siddarth", "Slack")).unwrap();
        let g: Value = serde_json::from_str(&fs::read_to_string(dir.join("contacts.json")).unwrap()).unwrap();
        assert_eq!(g["meta"]["contract"], "ontology-anything-property-graph");
        assert_eq!(g["relations"][0]["type"], "TALKED_WITH");
        assert_eq!(g["relations"][0]["properties"]["app"], "Slack");
        assert!(g["entities"].as_array().unwrap().iter().any(|e| e["type"] == "App") && g["entities"].as_array().unwrap().iter().any(|e| e["type"] == "Person"));
        // Within the minute nothing is rewritten; no temporary file is left behind.
        c.record(t0 + 1_000.0, &seen("Kunal", "Slack")).unwrap();
        assert!(!fs::read_to_string(dir.join("contacts.json")).unwrap().contains("Kunal"));
        c.record(t0 + WRITE_EVERY_MS + 1.0, &seen("Kunal", "Slack")).unwrap();
        assert!(fs::read_to_string(dir.join("contacts.json")).unwrap().contains("Kunal"));
        assert!(fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        // The history graph's people are known too, as names for "open" and the planner.
        c.set_known(vec!["asha rao".into()]);
        assert!(c.known_names().contains(&"asha rao".to_string()));
        assert!(c.lookup("open asha").iter().any(|l| l.contains("from the user's notes")));
    }

    #[test]
    fn forget_removes_the_name_from_both_files() {
        let d = tmp();
        let dir = d.path().join("h");
        let t0 = 1_766_300_000_000.0;
        let mut c = Contacts::open(dir.clone());
        c.record(t0, &seen("Siddarth", "Slack")).unwrap();
        c.record(t0 + DAY, &seen("Siddarth", "WhatsApp")).unwrap();
        c.record(t0 + DAY, &seen("Kunal", "Slack")).unwrap();
        let p = ["siddarth".to_string()];
        assert_eq!(c.seen_in(&p, "Siddarth").as_deref(), Some("seen in Slack and WhatsApp"));
        assert_eq!(c.forget(t0 + DAY + 1.0, &p).unwrap(), 2);
        let jl = fs::read_to_string(dir.join("interactions.jsonl")).unwrap();
        let cj = fs::read_to_string(dir.join("contacts.json")).unwrap();
        assert!(!jl.contains("Siddarth") && !cj.contains("Siddarth") && jl.contains("Kunal") && cj.contains("Kunal"));
        assert!(!Contacts::open(dir.clone()).known_names().contains(&p[0]), "gone after a restart too");
        assert_eq!(forget_cmd("forget siddarth").as_deref(), Some("siddarth"));
        // Seen again, now and after a restart, he stays forgotten.
        c.record(t0 + 2.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        let mut c = Contacts::open(dir.clone());
        c.record(t0 + 2.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        c.flush(t0 + 2.0 * DAY, true).unwrap();
        assert_eq!(c.known_names(), vec!["kunal"]);
        assert!(!fs::read_to_string(dir.join("interactions.jsonl")).unwrap().contains("Siddarth"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(dir.join("forgotten.json")).unwrap().permissions().mode() & 0o777, 0o600);
        // An eval run records nothing.
        assert!(Contacts::start(false, Some(d.path().join("eval"))).is_none());
        assert!(Contacts::start(true, Some(d.path().join("h"))).is_some());
        assert_eq!(forget_cmd("forget it"), None);
        assert_eq!(forget_cmd("forget my progress on rust"), None);
    }

    #[test]
    fn nothing_is_recorded_while_the_forgotten_names_cannot_be_read() {
        let d = tmp();
        let dir = d.path().join("h");
        let mut c = Contacts::open(dir.clone());
        c.record(DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(DAY, &seen("Kunal", "Slack")).unwrap();
        c.forget(DAY, &["siddarth".into()]).unwrap();
        // A hand edit leaves a comma, and robind restarts.
        fs::write(dir.join("forgotten.json"), r#"["siddarth",]"#).unwrap();
        let mut c = Contacts::open(dir.clone());
        c.record(2.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(2.0 * DAY, &seen("Asha", "Slack")).unwrap();
        c.flush(2.0 * DAY, true).unwrap();
        assert!(c.known_names().is_empty() && c.lookup("open siddarth").is_empty());
        for f in ["interactions.jsonl", "contacts.json"] {
            let t = fs::read_to_string(dir.join(f)).unwrap();
            assert!(!t.contains("Siddarth") && !t.contains("Asha") && t.contains("Kunal"), "{f}: {t}");
        }
        // Repaired: the next sighting loads what is stored, without a restart.
        fs::write(dir.join("forgotten.json"), r#"["siddarth"]"#).unwrap();
        c.record(3.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        assert_eq!(c.known_names(), vec!["kunal"]);
        c.record(3.0 * DAY, &seen("Asha", "Slack")).unwrap();
        assert_eq!(c.known_names(), vec!["asha", "kunal"]);
    }

    #[test]
    fn a_forgotten_name_left_on_disk_goes_at_the_next_start_or_write() {
        let d = tmp();
        let dir = d.path().join("h");
        let mut c = Contacts::open(dir.clone());
        c.record(DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(DAY, &seen("Kunal", "Slack")).unwrap();
        c.flush(DAY, true).unwrap();
        let clean = || ["interactions.jsonl", "contacts.json"].iter().all(|f| {
            let t = fs::read_to_string(dir.join(f)).unwrap();
            !t.contains("Siddarth") && t.contains("Kunal")
        });
        // The rewrite fails (a folder is in the way of its temporary file): he can be forgotten again.
        let block = dir.join(".interactions.jsonl.tmp");
        fs::create_dir(&block).unwrap();
        let p = ["siddarth".to_string()];
        assert!(c.forget(DAY, &p).is_err());
        assert!(c.seen_in(&p, "Siddarth").is_some() && !clean());
        // Restarted while it still fails: not known, and still tried again.
        let mut c2 = Contacts::open(dir.clone());
        assert_eq!(c2.known_names(), vec!["kunal"]);
        assert!(c2.record(DAY, &seen("Siddarth", "Slack")).is_err() && !clean());
        fs::remove_dir(&block).unwrap();
        c2.record(DAY, &seen("Siddarth", "Slack")).unwrap();
        assert!(clean());
        // A start alone cleans both files.
        c.forgotten = Some(vec![]);
        c.sweep = false;
        c.record(3.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        c.flush(3.0 * DAY, true).unwrap();
        assert!(!clean());
        Contacts::open(dir.clone());
        assert!(clean());
    }

    #[test]
    fn names_and_count_are_the_people_seen_on_screen() {
        let d = tmp();
        let mut c = Contacts::open(d.path().join("h"));
        c.set_known(vec!["asha rao".into()]);
        c.record(DAY, &seen("siddarth", "WhatsApp")).unwrap();
        c.record(DAY, &seen("Kunal", "WhatsApp")).unwrap();
        c.record(DAY, &seen("Kunal", "Slack")).unwrap();
        assert_eq!(c.names(), vec!["Kunal", "siddarth"], "as stored, each once, without the graph's people");
        assert_eq!(c.count(), 2);
        assert_eq!(c.known_names(), vec!["asha rao", "kunal", "siddarth"]);
    }

    #[test]
    fn clear_removes_every_name_until_it_is_seen_again() {
        let d = tmp();
        let dir = d.path().join("h");
        let mut c = Contacts::open(dir.clone());
        c.set_known(vec!["asha rao".into()]);
        for n in ["Siddarth", "Kunal", "Meera"] {
            c.record(DAY, &seen(n, "Slack")).unwrap();
        }
        c.forget(DAY, &["meera".into()]).unwrap();
        let forgotten = fs::read(dir.join("forgotten.json")).unwrap();
        c.clear(DAY).unwrap();
        assert!(c.names().is_empty() && c.count() == 0);
        assert_eq!(c.known_names(), vec!["asha rao"], "the graph's people stay");
        assert_eq!(fs::read(dir.join("forgotten.json")).unwrap(), forgotten);
        for f in ["interactions.jsonl", "contacts.json"] {
            let t = fs::read_to_string(dir.join(f)).unwrap();
            assert!(!t.contains("Siddarth") && !t.contains("Kunal"), "{f}: {t}");
        }
        assert_eq!(Contacts::open(dir.clone()).count(), 0, "after a restart too");
        // A cleared name comes back when it is seen again, a forgotten one does not.
        c.record(2.0 * DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(2.0 * DAY, &seen("Meera", "Slack")).unwrap();
        assert_eq!(c.names(), vec!["Siddarth"]);
        assert_eq!(Contacts::open(dir.clone()).names(), vec!["Siddarth"]);
    }

    #[test]
    fn a_clear_that_fails_keeps_the_names_to_try_again() {
        let d = tmp();
        let dir = d.path().join("h");
        let mut c = Contacts::open(dir.clone());
        c.record(DAY, &seen("Siddarth", "Slack")).unwrap();
        for f in [".interactions.jsonl.tmp", ".contacts.json.tmp"] {
            // A folder in the way of the temporary file.
            fs::create_dir(dir.join(f)).unwrap();
            assert!(c.clear(DAY).is_err(), "{f}");
            assert_eq!((c.names(), Contacts::open(dir.clone()).names()), (vec!["Siddarth".to_string()], vec!["Siddarth".to_string()]), "{f}");
            fs::remove_dir(dir.join(f)).unwrap();
            c.flush(DAY, true).unwrap();
            assert!(fs::read_to_string(dir.join("contacts.json")).unwrap().contains("Siddarth"), "{f}: both files agree again");
        }
        c.clear(DAY).unwrap();
        // While the forgotten names cannot be read, nothing is loaded: "cleared" would not be true.
        c.record(DAY, &seen("Kunal", "Slack")).unwrap();
        fs::write(dir.join("forgotten.json"), "[").unwrap();
        assert!(Contacts::open(dir.clone()).clear(DAY).is_err());
        assert!(fs::read_to_string(dir.join("interactions.jsonl")).unwrap().contains("Kunal"));
    }

    #[test]
    fn a_line_cut_inside_a_character_does_not_stop_a_forget() {
        let d = tmp();
        let dir = d.path().join("h");
        let mut c = Contacts::open(dir.clone());
        c.record(DAY, &seen("Siddarth", "Slack")).unwrap();
        c.record(DAY, &seen("Kunal", "Slack")).unwrap();
        let mut f = fs::OpenOptions::new().append(true).open(dir.join("interactions.jsonl")).unwrap();
        f.write_all(b"{\"t\":1,\"name\":\"Zo\xc3").unwrap();
        let mut c = Contacts::open(dir.clone());
        assert_eq!(c.len(), 2, "the whole lines are read");
        assert_eq!(c.forget(DAY, &["siddarth".into()]).unwrap(), 1);
        let t = fs::read_to_string(dir.join("interactions.jsonl")).unwrap();
        assert!(t.contains("Kunal") && t.lines().count() == 1, "{t}");
    }
}
