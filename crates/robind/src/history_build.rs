//! `robin-history refresh` (docs/HISTORY.md): rebuilds `~/Robin/history/graph.json` from the user's sources.
//!
//! - Obsidian notes (`vault`, default `/Volumes/Elements/OBSIDIAN`; `Attachments` and dot folders skipped) go through
//!   Ontology Anything (OA, pinned in `tools/history/OA_COMMIT`, built by `tools/history/setup.sh`) and the local shim
//!   (`tools/history/shim.py`) to gpt-6.1-terra on the user's Codex sign-in. Each note's result is cached by a hash
//!   of its text, so only new and changed notes reach the model. A deleted note drops its facts. An unmounted vault
//!   keeps the last results.
//! - Calendar (holiday calendars skipped), Contacts (names, organisations, titles and e-mail, never phone numbers),
//!   git repos under `repos` (names, remotes without credentials, branches, authors, dates and commit counts) and Hex
//!   meeting titles, times and attendees are read here, offline: they never reach a model. Hex text reaches the model
//!   only when `~/Robin/history.md` says `hex: model`. A source that cannot be read keeps its last result.
//!
//! One run at a time (a lock file). Output is written whole and renamed into place: graph.json (0600, the previous one
//! kept as graph.prev.json), held.json, graph.mermaid, SUMMARY.md and status.json (counts only).
use crate::history::{self, apply_forgotten, cleanup, counts, link, write_private, Entity, Graph, Me, Prov, Relation};
use crate::apps::normalize;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The OA schema and the shim, built into the binary (written to a private run folder for each run).
pub const SCHEMA: &str = include_str!("../../../tools/history/history.schema.yaml");
pub const SHIM: &str = include_str!("../../../tools/history/shim.py");
/// The OA commit `tools/history/setup.sh` builds; part of each note's cache key.
pub const OA_COMMIT: &str = include_str!("../../../tools/history/OA_COMMIT");
pub const LABEL: &str = "com.robin.history";
/// The model OA's calls go to (through the shim).
pub const MODEL: &str = "gpt-6.1-terra";
/// The version of how an OA result becomes a cached part (`oa_part`): raise it when that changes, and every note is
/// extracted again.
pub const CONVERT: u32 = 1;

/// What a cached note result depends on besides its text (H-15): OA's commit, the schema, the conversion and the model.
pub fn salt() -> String {
    format!("{}|{}|convert{CONVERT}|{MODEL}", OA_COMMIT.trim(), sha(&[SCHEMA]))
}
/// The nightly run: 03:30 local time.
pub const AT: (i64, i64) = (3, 30);

/// Where things live.
#[derive(Debug, Clone)]
pub struct Paths {
    /// `~/Robin/history`: the outputs.
    pub out: PathBuf,
    /// `~/Robin/history/cache`: per-note results and the last result of each source.
    pub cache: PathBuf,
    /// `~/Robin/history.md`: the settings.
    pub config: PathBuf,
    /// `~/Library/Application Support/Robin/bin/oa`.
    pub oa: PathBuf,
    pub home: PathBuf,
}

impl Paths {
    pub fn for_home(home: &Path) -> Paths {
        let out = home.join("Robin/history");
        Paths { cache: out.join("cache"), out, config: home.join("Robin/history.md"), oa: home.join("Library/Application Support/Robin/bin/oa"), home: home.to_path_buf() }
    }
}

/// `~/Robin/history.md`, one `key: value` per line (any other line is ignored).
#[derive(Debug, Clone)]
pub struct Config {
    pub vault: PathBuf,
    pub repos: PathBuf,
    /// `hex: model`: meeting text goes to the model. Default off: titles, times and attendees only, offline.
    pub hex_model: bool,
    pub me: Me,
}

pub fn read_config(text: &str, home: &Path, git_name: Option<String>, git_email: Option<String>) -> Config {
    let mut kv = HashMap::new();
    for l in text.lines() {
        let l = l.trim().trim_start_matches(['-', '*']).trim();
        if let Some((k, v)) = l.split_once(':') {
            kv.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let path = |k: &str, d: &str| {
        let v = kv.get(k).filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| d.to_string());
        match v.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(v),
        }
    };
    let mut emails: Vec<String> = kv.get("emails").map(|v| v.split([',', ' ']).filter(|e| e.contains('@')).map(|e| e.trim().to_lowercase()).collect()).unwrap_or_default();
    if let Some(e) = git_email.filter(|e| e.contains('@')) {
        if !emails.contains(&e.to_lowercase()) {
            emails.push(e.to_lowercase());
        }
    }
    Config {
        vault: path("vault", "/Volumes/Elements/OBSIDIAN"),
        repos: path("repos", "~/Desktop/open"),
        hex_model: kv.get("hex").is_some_and(|v| v.eq_ignore_ascii_case("model")),
        me: Me { name: kv.get("me").cloned().or(git_name).unwrap_or_default(), emails },
    }
}

/// One source's result: entities, relations and what OA held back.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Part {
    pub graph: Graph,
    #[serde(default)]
    pub held: Vec<Value>,
    /// Items read (notes, repos, events, cards, meetings).
    #[serde(default)]
    pub items: usize,
    /// Model calls this part cost when it was made.
    #[serde(default)]
    pub ai_calls: u64,
    /// Repos that could not be read this time: they kept their last result.
    #[serde(default)]
    pub missed: usize,
}

/// The run lock: held while the value lives (flock on an open file, released when the process ends however it ends).
pub struct Lock(fs::File);

impl Drop for Lock {
    /// Closing the file is not enough: a child forked meanwhile shares it until it execs.
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // SAFETY: flock on a descriptor we own; it changes no memory.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Takes the lock at `path`, or None when another run holds it.
pub fn lock(path: &Path) -> std::io::Result<Option<Lock>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path)?;
    // SAFETY: flock on a descriptor we own; it changes no memory.
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    Ok((r == 0).then_some(Lock(f)))
}

fn sha(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `[[Note|shown]]` reads as `shown`, `[[Note]]` and `![[Note]]` as `Note`. Lines stay where they were.
pub fn unwrap_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("[[") {
        let Some(j) = rest[i + 2..].find("]]") else { break };
        let inner = &rest[i + 2..i + 2 + j];
        if inner.contains('\n') {
            out.push_str(&rest[..i + 2]);
            rest = &rest[i + 2..];
            continue;
        }
        let head = rest[..i].strip_suffix('!').unwrap_or(&rest[..i]);
        out.push_str(head);
        let shown = inner.rsplit('|').next().unwrap_or(inner);
        out.push_str(shown.split('#').next().filter(|s| !s.is_empty()).unwrap_or(shown));
        rest = &rest[i + 2 + j + 2..];
    }
    out.push_str(rest);
    out
}

/// Texts read (path, text) and the paths that could not be read.
pub type Scan = (Vec<(String, String)>, Vec<String>);

/// The vault's notes: `.md` files, not under `Attachments` or a dot folder, as (path in the vault, text), and what
/// could not be read: a note (its path) or a folder (its path and `/`). None when the vault itself cannot be listed.
pub fn scan_vault(vault: &Path) -> Option<Scan> {
    let rel = |p: &Path| p.strip_prefix(vault).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = vec![];
    let mut unreadable = vec![];
    let mut stack = vec![vault.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = match fs::read_dir(&d) {
            Ok(rd) => rd,
            Err(_) if d == vault => return None,
            Err(_) => {
                unreadable.push(format!("{}/", rel(&d)));
                continue;
            }
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if name.starts_with('.') || ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if ft.is_dir() {
                if !(d == vault && name == "Attachments") {
                    stack.push(p);
                }
            } else if name.ends_with(".md") {
                match fs::read_to_string(&p) {
                    Ok(t) => out.push((rel(&p), t)),
                    Err(_) => unreadable.push(rel(&p)),
                }
            }
        }
    }
    out.sort();
    Some((out, unreadable))
}

fn line_of(text: &str, char_start: u64) -> u64 {
    text.chars().take(char_start as usize).filter(|c| *c == '\n').count() as u64 + 1
}

fn provs(v: &Value, label: &str, text: &str) -> Vec<Prov> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|p| Prov {
            source: label.to_string(),
            line: p["line"].as_u64().or_else(|| p["char_start"].as_u64().map(|c| line_of(text, c))),
            evidence: p["evidence"].as_str().map(|e| e.chars().take(300).collect()),
        })
        .collect()
}

/// One file's OA `property_graph` as a part: ids made unique by `label`, provenance as `label` and a line.
pub fn oa_part(label: &str, text: &str, onto: &Value) -> Part {
    let mut g = Graph::default();
    let pid = |id: &str| format!("{label}#{id}");
    for e in onto["entities"].as_array().into_iter().flatten() {
        let props = e["properties"].as_object().cloned().unwrap_or_default();
        let name = match &props.get("name") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(a)) => a.first().and_then(Value::as_str).unwrap_or_default().to_string(),
            _ => e["id"].as_str().unwrap_or_default().to_string(),
        };
        g.entities.push(Entity {
            id: pid(e["id"].as_str().unwrap_or_default()),
            kind: e["type"].as_str().unwrap_or_default().to_string(),
            name,
            properties: props.into_iter().filter(|(k, _)| k != "name").collect(),
            aliases: e["aliases"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect(),
            origins: vec!["notes".into()],
            provenance: provs(&e["provenance"], label, text),
        });
    }
    for r in onto["relations"].as_array().into_iter().flatten() {
        g.relations.push(Relation {
            id: pid(r["id"].as_str().unwrap_or_default()),
            kind: r["type"].as_str().unwrap_or_default().to_string(),
            source_id: pid(r["source_id"].as_str().unwrap_or_default()),
            target_id: pid(r["target_id"].as_str().unwrap_or_default()),
            properties: r["properties"].as_object().cloned().unwrap_or_default(),
            provenance: provs(&r["provenance"], label, text),
        });
    }
    let held = onto["held"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| {
            let mut h = h.clone();
            if let Some(cs) = h["provenance"]["char_start"].as_u64() {
                h["provenance"]["line"] = line_of(text, cs).into();
            }
            h["provenance"]["file"] = label.into();
            h
        })
        .collect();
    Part { graph: g, held, items: 1, ai_calls: onto["meta"]["ai_calls"].as_u64().unwrap_or(0), missed: 0 }
}

/// What happened to the notes (or Hex texts) in one run.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NoteStats {
    pub total: usize,
    /// Sent to the model this run (new or changed, and extracted).
    pub to_model: usize,
    pub reused: usize,
    /// The model failed on them: the last result is kept when there is one, and they are tried again next run.
    pub failed: usize,
    /// The most common error code of the failed ones ("oa_missing").
    #[serde(default)]
    pub error: Option<String>,
    pub deleted: usize,
    /// The folder could not be listed (an unmounted disk, no access) or held no notes where the last run had some: every
    /// last result is kept.
    pub unavailable: bool,
    pub ai_calls: u64,
}

/// Extracts notes: (path, text) in, (path, OA graph or error) out.
pub type Extract<'a> = dyn FnMut(&[(String, String)]) -> Vec<(String, Result<Value, String>)> + 'a;

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok())
}

/// The incremental step for one set of texts (`name`: `notes` or `hex`). `texts` None, or none at all where the last
/// run had some: the folder is not there (or not readable), so the last results stand. A path in `unreadable` (or under
/// a folder there, ending in `/`) keeps its last result too: an error is never a deletion. Otherwise a text whose key (`salt`, path and text) has a cached result reuses it, the rest go
/// to `extract` in one batch, a path that is gone drops out, and cached results no path uses are deleted.
pub fn incremental(cache: &Path, name: &str, prefix: &str, texts: Option<Vec<(String, String)>>, unreadable: &[String], salt: &str, extract: &mut Extract) -> std::io::Result<(Vec<Part>, NoteStats)> {
    let dir = cache.join(name);
    history::private_dir(&dir)?;
    let manifest_path = cache.join(format!("{name}.json"));
    let prev: BTreeMap<String, String> = read_json(&manifest_path).unwrap_or_default();
    let load = |key: &str| read_json::<Part>(&dir.join(format!("{key}.json")));
    let mut st = NoteStats::default();
    let Some(texts) = texts.filter(|t| !t.is_empty() || !unreadable.is_empty() || prev.is_empty()) else {
        st.unavailable = true;
        let parts: Vec<Part> = prev.values().filter_map(|k| load(k)).collect();
        st.total = parts.len();
        st.reused = parts.len();
        return Ok((parts, st));
    };
    st.total = texts.len();
    let mut manifest = BTreeMap::new();
    let mut parts = vec![];
    let mut todo = vec![];
    let mut keys = HashMap::new();
    for (rel, raw) in &texts {
        let text = unwrap_links(raw);
        let key = sha(&[salt, rel, &text]);
        if let Some(p) = load(&key) {
            st.reused += 1;
            parts.push(p);
            manifest.insert(rel.clone(), key);
        } else if text.trim().is_empty() {
            let p = Part { items: 1, ..Default::default() };
            write_private(&dir.join(format!("{key}.json")), serde_json::to_string(&p).unwrap_or_default().as_bytes())?;
            parts.push(p);
            manifest.insert(rel.clone(), key);
        } else {
            keys.insert(rel.clone(), (key, text.clone()));
            todo.push((rel.clone(), text));
        }
    }
    let results = if todo.is_empty() { vec![] } else { extract(&todo) };
    let mut answered = HashSet::new();
    let mut errors: BTreeMap<String, usize> = BTreeMap::new();
    for (rel, res) in results {
        let Some((key, text)) = keys.get(&rel) else { continue };
        answered.insert(rel.clone());
        match res {
            Ok(onto) => {
                let p = oa_part(&format!("{prefix}{rel}"), text, &onto);
                st.to_model += 1;
                st.ai_calls += p.ai_calls;
                write_private(&dir.join(format!("{key}.json")), serde_json::to_string(&p).unwrap_or_default().as_bytes())?;
                parts.push(p);
                manifest.insert(rel, key.clone());
            }
            Err(e) => {
                answered.remove(&rel);
                *errors.entry(e).or_default() += 1;
            }
        }
    }
    st.error = errors.into_iter().max_by_key(|(_, n)| *n).map(|(e, _)| e);
    for (rel, _) in &todo {
        if answered.contains(rel) {
            continue;
        }
        st.failed += 1;
        if let Some((k, p)) = prev.get(rel).and_then(|k| load(k).map(|p| (k.clone(), p))) {
            parts.push(p);
            manifest.insert(rel.clone(), k);
        }
    }
    let now: HashSet<&String> = texts.iter().map(|(r, _)| r).collect();
    let unread = |r: &str| unreadable.iter().any(|u| u == r || (u.ends_with('/') && r.starts_with(u.as_str())));
    for (rel, k) in prev.iter().filter(|(r, _)| !now.contains(r)) {
        if !unread(rel) {
            st.deleted += 1;
        } else if let Some(p) = load(k) {
            st.total += 1;
            st.reused += 1;
            parts.push(p);
            manifest.insert(rel.clone(), k.clone());
        }
    }
    write_private(&manifest_path, serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes())?;
    let used: HashSet<String> = manifest.values().map(|k| format!("{k}.json")).collect();
    for e in fs::read_dir(&dir)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.ends_with(".json") && !used.contains(&n) {
            let _ = fs::remove_file(e.path());
        }
    }
    Ok((parts, st))
}

/// Joins every part into one graph: ids stay unique, and entities of one type that share a name, an alias or (for
/// people) an e-mail address become one. Offline sources sort first, so their name and properties win.
pub fn combine(parts: Vec<Part>) -> (Graph, Vec<Value>) {
    let mut g = Graph::default();
    let mut held = vec![];
    for (i, p) in parts.into_iter().enumerate() {
        let pre = |id: &str| format!("{i}:{id}");
        // One source may give one id twice (a place two events share, an author in two repos): one entity.
        let mut at: HashMap<String, usize> = HashMap::new();
        for mut e in p.graph.entities {
            e.id = pre(&e.id);
            match at.get(&e.id) {
                Some(&k) => {
                    let first = &mut g.entities[k];
                    for a in e.aliases.into_iter().chain((e.name != first.name).then_some(e.name)) {
                        if !first.aliases.contains(&a) {
                            first.aliases.push(a);
                        }
                    }
                    for pr in e.provenance {
                        if !first.provenance.contains(&pr) {
                            first.provenance.push(pr);
                        }
                    }
                }
                None => {
                    at.insert(e.id.clone(), g.entities.len());
                    g.entities.push(e);
                }
            }
        }
        for mut r in p.graph.relations {
            r.id = pre(&r.id);
            r.source_id = pre(&r.source_id);
            r.target_id = pre(&r.target_id);
            g.relations.push(r);
        }
        held.extend(p.held);
    }
    let key = |e: &Entity| {
        let mut k: Vec<String> = e.link_keys().into_iter().map(|n| format!("{}|{n}", e.kind)).collect();
        if e.kind == "Person" {
            let mails = std::iter::once(&e.name).chain(&e.aliases).map(String::as_str).filter(|a| a.contains('@'));
            k.extend(e.properties.get("email").and_then(Value::as_str).into_iter().chain(mails).map(|m| format!("email|{}", m.trim().to_lowercase())));
        }
        k
    };
    link(&mut g, key, |e| (!e.origins.iter().any(|o| o == "structured"), std::cmp::Reverse(e.provenance.len())));
    // Short ids, stable within a run.
    let ids: HashMap<String, String> = g.entities.iter().enumerate().map(|(i, e)| (e.id.clone(), format!("n{i}"))).collect();
    for e in g.entities.iter_mut() {
        e.id = ids[&e.id].clone();
    }
    g.relations.retain(|r| ids.contains_key(&r.source_id) && ids.contains_key(&r.target_id));
    for (i, r) in g.relations.iter_mut().enumerate() {
        r.id = format!("e{i}");
        r.source_id = ids[&r.source_id].clone();
        r.target_id = ids[&r.target_id].clone();
    }
    (g, held)
}

// ---- offline sources ----

fn structured(kind: &str, name: &str, source: &str, evidence: &str) -> Entity {
    Entity {
        id: format!("{kind}:{}", normalize(name)),
        kind: kind.into(),
        name: name.trim().to_string(),
        origins: vec!["structured".into()],
        provenance: vec![Prov { source: source.into(), line: None, evidence: Some(evidence.chars().take(200).collect()) }],
        ..Default::default()
    }
}

fn props(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// `https://user:token@host/x` reads as `https://host/x`.
pub fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    // A password or a user name may hold an "@" itself: the host starts after the last one.
    let host = rest.split('/').next().and_then(|a| a.rfind('@')).map_or(0, |a| a + 1);
    format!("{scheme}://{}", &rest[host..])
}

/// A bot by the name or the address's local part: `[bot]`, or `bot` as a word of its own ("Abbott" is a person).
fn is_bot(name: &str, email: &str) -> bool {
    [name, email.split('@').next().unwrap_or("")].iter().any(|s| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "bot" | "dependabot")))
}

/// One repo's authors from `git log` lines (`name\temail\tYYYY-MM-DD`): one Person per e-mail address (named as most
/// of its commits are), with every commit counted. Bots are left out.
pub fn git_authors(repo: &str, log: &str) -> (Vec<Entity>, Vec<Relation>) {
    let mut by: BTreeMap<String, (HashMap<String, usize>, Vec<String>)> = BTreeMap::new();
    for l in log.lines() {
        let mut f = l.split('\t');
        let (Some(n), Some(e), Some(d)) = (f.next(), f.next(), f.next()) else { continue };
        if is_bot(n, e) || n.trim().is_empty() || history::DEFAULT_NAMES.contains(&normalize(n).as_str()) {
            continue;
        }
        let a = by.entry(e.trim().to_lowercase()).or_default();
        *a.0.entry(n.trim().to_string()).or_default() += 1;
        a.1.push(d.trim().to_string());
    }
    let src = format!("git {repo}");
    let mut ents = vec![];
    let mut rels = vec![];
    for (email, (names, mut dates)) in by {
        let mut ns: Vec<(&String, &usize)> = names.iter().collect();
        // A full name ("Sourav Dey") over a handle ("Souravdey777"), then the one most commits use.
        ns.sort_by(|a, b| b.0.contains(' ').cmp(&a.0.contains(' ')).then(b.1.cmp(a.1)).then(a.0.cmp(b.0)));
        let name = ns[0].0.clone();
        dates.sort();
        let mut p = structured("Person", &name, &src, &format!("author {name}"));
        p.id = format!("Person:{email}");
        p.properties = props(json!({"email": email}));
        p.aliases = ns.iter().skip(1).map(|(n, _)| (*n).clone()).collect();
        rels.push(Relation {
            id: format!("commits:{email}:{repo}"),
            kind: "COMMITS_TO".into(),
            source_id: p.id.clone(),
            target_id: format!("Repo:{}", normalize(repo)),
            properties: props(json!({"commits": dates.len(), "since": dates[0], "until": dates[dates.len() - 1]})),
            provenance: vec![Prov { source: src.clone(), line: None, evidence: Some(format!("{name}: {} commits", dates.len())) }],
        });
        ents.push(p);
    }
    (ents, rels)
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let o = output_within(Command::new("git").arg("-C").arg(dir).args(args), CHILD_TIMEOUT).ok()?;
    Some(String::from_utf8_lossy(&o).into_owned())
}

/// Every git repo directly under `root`: structure and authors only, never file contents or diffs. A repo git fails on
/// keeps what `last` (the last run's result) says of it; when git fails on every repo, that is an error.
pub fn git_part(root: &Path, last: Option<&Part>) -> Result<Part, String> {
    let rd = fs::read_dir(root).map_err(|e| format!("repos_unreadable:{:?}", e.kind()))?;
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join(".git").exists()).collect();
    dirs.sort();
    let mut part = Part::default();
    let mut read = 0;
    for d in dirs {
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(log) = git(&d, &["log", "--all", "--format=%an%x09%ae%x09%ad", "--date=short"]) else {
            part.missed += 1;
            let src = format!("git {name}");
            let of = |p: &[Prov]| p.iter().any(|p| p.source == src);
            if let Some(l) = last {
                let n = part.graph.entities.len();
                part.graph.entities.extend(l.graph.entities.iter().filter(|e| of(&e.provenance)).cloned());
                part.graph.relations.extend(l.graph.relations.iter().filter(|r| of(&r.provenance)).cloned());
                part.items += usize::from(part.graph.entities.len() > n);
            }
            continue;
        };
        let mut dates: Vec<&str> = log.lines().filter_map(|l| l.rsplit('\t').next()).collect();
        dates.sort();
        let remotes: Vec<String> = {
            let mut r: Vec<String> = git(&d, &["remote", "-v"]).unwrap_or_default().lines().filter_map(|l| l.split_whitespace().nth(1)).map(strip_userinfo).collect();
            r.sort();
            r.dedup();
            r
        };
        let branches = git(&d, &["branch", "--format=%(refname:short)"]).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        let mut repo = structured("Repo", &name, &format!("git {name}"), &format!("repo {name}"));
        repo.properties = props(json!({
            "remote_url": remotes.join(" "), "default_branch": git(&d, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default().trim(),
            "branches": branches, "first_commit": dates.first(), "last_commit": dates.last(), "commit_count": dates.len(),
        }));
        let (ents, rels) = git_authors(&name, &log);
        part.graph.entities.push(repo);
        part.graph.entities.extend(ents);
        part.graph.relations.extend(rels);
        part.items += 1;
        read += 1;
    }
    if read == 0 && part.missed > 0 {
        return Err("git_failed".into());
    }
    Ok(part)
}

/// Copies a SQLite database and its write-ahead log into `tmp` and opens the private copy read-write, so SQLite
/// rebuilds the index and replays the log there (H-12). The live `-shm` index is never copied: it belongs to Apple's
/// open connections and may not match the copied log. Apple's own files are never opened or locked.
fn open_copy(db: &Path, tmp: &Path) -> Result<rusqlite::Connection, String> {
    history::private_dir(tmp).map_err(|e| format!("tmp:{:?}", e.kind()))?;
    let name = db.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    fs::copy(db, tmp.join(&name)).map_err(|e| format!("copy:{:?}", e.kind()))?;
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    if wal.exists() {
        fs::copy(&wal, tmp.join(format!("{name}-wal"))).map_err(|e| format!("copy:{:?}", e.kind()))?;
    }
    rusqlite::Connection::open_with_flags(tmp.join(&name), rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(|_| "open".to_string())
}

/// Calendar items of every calendar but holiday ones: the title, the date and the place. The date is local
/// (`offset`: seconds east of UTC at a unix time), so an evening event is not dated the next day (H-16).
pub fn calendar_part(db: &Path, tmp: &Path, offset: impl Fn(i64) -> i64) -> Result<Part, String> {
    let c = open_copy(db, tmp)?;
    let mut st = c
        .prepare(
            "select i.summary, i.start_date, l.title from CalendarItem i join Calendar c on i.calendar_id=c.ROWID left join Location l on i.location_id=l.ROWID
             where c.title not like '%Holiday%' and coalesce(trim(i.summary),'')!='' and i.summary!='New Event'",
        )
        .map_err(|_| "calendar_query".to_string())?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<String>>(2)?)))
        .map_err(|_| "calendar_query".to_string())?;
    let mut part = Part::default();
    let mut seen = HashSet::new();
    for (summary, start, loc) in rows.flatten() {
        let date = start.map(|s| s as i64 + 978_307_200).map(|t| crate::contacts::date(t + offset(t)));
        if !seen.insert((summary.clone(), date.clone())) {
            continue;
        }
        let mut e = structured("Event", &summary, "macOS Calendar", &summary);
        e.id = format!("Event:{}:{}", normalize(&summary), date.clone().unwrap_or_default());
        if let Some(d) = &date {
            e.properties = props(json!({"date": d}));
        }
        if let Some(l) = loc.filter(|l| !l.trim().is_empty() && l.chars().count() <= 80) {
            let pl = structured("Place", &l, "macOS Calendar", &l);
            part.graph.relations.push(Relation {
                id: format!("at:{}", e.id),
                kind: "HAPPENED_AT".into(),
                source_id: e.id.clone(),
                target_id: pl.id.clone(),
                properties: Map::new(),
                provenance: vec![Prov { source: "macOS Calendar".into(), line: None, evidence: Some(format!("{summary} at {l}")) }],
            });
            part.graph.entities.push(pl);
        }
        part.graph.entities.push(e);
        part.items += 1;
    }
    Ok(part)
}

/// Contact cards: the name, organisation, job title and e-mail addresses. Never phone numbers or anything else. A
/// database that is there but cannot be read is an error, so its people are not taken for deleted.
pub fn contacts_part(base: &Path, tmp: &Path) -> Result<Part, String> {
    let mut dbs = vec![base.join("AddressBook-v22.abcddb")];
    match fs::read_dir(base.join("Sources")) {
        Ok(rd) => dbs.extend(rd.flatten().map(|e| e.path().join("AddressBook-v22.abcddb"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("contacts_unreadable:{:?}", e.kind())),
    }
    dbs.retain(|p| !matches!(p.try_exists(), Ok(false)));
    if dbs.is_empty() {
        return Err("contacts_unreadable".into());
    }
    let mut part = Part::default();
    let mut seen = HashSet::new();
    for (i, db) in dbs.iter().enumerate() {
        let c = open_copy(db, &tmp.join(format!("ab{i}")))?;
        let mut st = c.prepare("select Z_PK, ZFIRSTNAME, ZLASTNAME, ZORGANIZATION, ZJOBTITLE from ZABCDRECORD where ZFIRSTNAME is not null or ZLASTNAME is not null or ZORGANIZATION is not null").map_err(|_| "contacts_query".to_string())?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))).map_err(|_| "contacts_query".to_string())?;
        for (pk, first, last, org, title) in rows.flatten() {
            let full = [first, last].into_iter().flatten().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
            if !seen.insert((full.clone(), org.clone())) {
                continue;
            }
            let emails: Vec<String> = c
                .prepare("select ZADDRESS from ZABCDEMAILADDRESS where ZOWNER=?")
                .and_then(|mut s| s.query_map([pk], |r| r.get::<_, Option<String>>(0)).map(|r| r.flatten().flatten().map(|e| e.to_lowercase()).collect()))
                .unwrap_or_default();
            let org = org.filter(|o| !o.trim().is_empty());
            let org_e = org.as_ref().map(|o| structured("Organisation", o, "macOS Contacts", &format!("ORG:{o}")));
            if full.is_empty() {
                if let Some(o) = org_e {
                    part.graph.entities.push(o);
                    part.items += 1;
                }
                continue;
            }
            let mut p = structured("Person", &full, "macOS Contacts", &format!("FN:{full}"));
            p.id = format!("Person:card:{i}:{pk}");
            let mut pr = Map::new();
            if let Some(e) = emails.first() {
                pr.insert("email".into(), e.clone().into());
            }
            if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
                pr.insert("role".into(), t.into());
            }
            p.properties = pr;
            p.aliases = emails.iter().skip(1).cloned().collect();
            if let Some(o) = org_e {
                part.graph.relations.push(Relation {
                    id: format!("works:{}", p.id),
                    kind: "WORKS_AT".into(),
                    source_id: p.id.clone(),
                    target_id: o.id.clone(),
                    properties: Map::new(),
                    provenance: vec![Prov { source: "macOS Contacts".into(), line: None, evidence: Some(format!("FN:{full} ORG:{}", o.name)) }],
                });
                part.graph.entities.push(o);
            }
            part.graph.entities.push(p);
            part.items += 1;
        }
    }
    Ok(part)
}

fn str_of<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).filter(|s| !s.trim().is_empty())
}

/// Hex meetings from `hex meetings list --json`: each a Meeting (title and date) and its attendees, offline.
pub fn hex_meetings(list: &Value) -> Part {
    let mut part = Part::default();
    for m in list["meetings"].as_array().into_iter().flatten() {
        let Some(title) = str_of(m, &["title", "name"]) else { continue };
        let date = str_of(m, &["started_at", "start", "date", "created_at"]).map(|d| d.chars().take(10).collect::<String>());
        let id = str_of(m, &["id"]).unwrap_or(title);
        let mut e = structured("Meeting", title, "Hex meetings", title);
        e.id = format!("Meeting:hex:{id}");
        if let Some(d) = &date {
            e.properties = props(json!({"date": d}));
        }
        for a in m.get("attendees").or_else(|| m.get("participants")).and_then(Value::as_array).into_iter().flatten() {
            let Some(n) = a.as_str().or_else(|| str_of(a, &["name"])) else { continue };
            let p = structured("Person", n, "Hex meetings", &format!("{title}: {n}"));
            part.graph.relations.push(Relation {
                id: format!("att:{id}:{}", p.id),
                kind: "ATTENDED".into(),
                source_id: p.id.clone(),
                target_id: e.id.clone(),
                properties: Map::new(),
                provenance: vec![Prov { source: "Hex meetings".into(), line: None, evidence: Some(format!("{title}: {n}")) }],
            });
            part.graph.entities.push(p);
        }
        part.graph.entities.push(e);
        part.items += 1;
    }
    part
}

/// The texts of the listed meetings (transcript, notes, summary) for `hex: model`, and the ids `show` failed on.
pub fn hex_texts(list: &Value, mut show: impl FnMut(&str) -> Result<Value, String>) -> Scan {
    let mut texts = vec![];
    let mut failed = vec![];
    for id in list["meetings"].as_array().into_iter().flatten().filter_map(|m| str_of(m, &["id"])) {
        match show(id) {
            Ok(v) => texts.push((id.to_string(), ["transcript", "notes", "summary"].iter().filter_map(|k| str_of(&v, &[k])).collect::<Vec<_>>().join("\n\n"))),
            Err(_) => failed.push(id.to_string()),
        }
    }
    (texts, failed)
}

/// `hex` on PATH or in the usual places (never launched: only its read-only `meetings` commands run).
pub fn find_hex() -> Option<PathBuf> {
    let dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    dirs.into_iter().chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]).map(|d| d.join("hex")).find(|p| p.is_file())
}

/// The longest one git or hex command may take: the run holds the lock while it waits.
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// The output of a command that ends well within `limit`. One that does not is killed with its children: `timeout`.
fn output_within(cmd: &mut Command, limit: Duration) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let deadline = Instant::now() + limit;
    let mut child = Kill::spawn(cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())).map_err(|e| format!("spawn:{:?}", e.kind()))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let pipe = child.0.stdout.take();
    std::thread::spawn(move || {
        let mut buf = vec![];
        let r = pipe.map(|mut p| p.read_to_end(&mut buf));
        let _ = tx.send(matches!(r, Some(Ok(_))).then_some(buf));
    });
    let out = rx.recv_timeout(limit).map_err(|_| "timeout".to_string())?;
    loop {
        match child.0.try_wait() {
            Ok(Some(s)) => return out.filter(|_| s.success()).ok_or_else(|| "exit".into()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => return Err("timeout".into()),
        }
    }
}

fn run_json(bin: &Path, args: &[&str]) -> Result<Value, String> {
    serde_json::from_slice(&output_within(Command::new(bin).args(args), CHILD_TIMEOUT)?).map_err(|_| "json".into())
}

// ---- the model step: OA through the shim ----

/// `python3` on PATH, else the system one.
fn find_python() -> PathBuf {
    let dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    dirs.into_iter().map(|d| d.join("python3")).find(|p| p.is_file()).unwrap_or_else(|| "/usr/bin/python3".into())
}

/// The longest one OA run may take (the first full run took 51 minutes): then it and the shim are killed, and the
/// notes it did not finish are tried again next run.
pub const OA_TIMEOUT: Duration = Duration::from_secs(2 * 3600);

/// Process groups of this run's children (the shim and its Codex, OA): killed when the run ends, however it ends, and
/// when robin-history is told to stop (H-11).
static GROUPS: [std::sync::atomic::AtomicI32; 4] = [const { std::sync::atomic::AtomicI32::new(0) }; 4];

fn track(pg: i32, on: bool) {
    use std::sync::atomic::Ordering::SeqCst;
    let (from, to) = if on { (0, pg) } else { (pg, 0) };
    GROUPS.iter().any(|s| s.compare_exchange(from, to, SeqCst, SeqCst).is_ok());
}

extern "C" fn on_signal(sig: libc::c_int) {
    for s in &GROUPS {
        let pg = s.load(std::sync::atomic::Ordering::SeqCst);
        if pg > 0 {
            // SAFETY: kill and _exit are async-signal-safe; nothing here allocates or locks.
            unsafe { libc::kill(-pg, libc::SIGKILL) };
        }
    }
    // SAFETY: as above.
    unsafe { libc::_exit(128 + sig) };
}

/// SIGTERM (launchd, robind), SIGINT and SIGHUP kill the children's process groups before robin-history exits.
pub fn kill_children_on_signal() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: installs a handler that only calls async-signal-safe functions.
        unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
    }
}

/// A child started in its own process group: the whole group (a child's children too) is killed when this drops.
struct Kill(std::process::Child);

impl Kill {
    fn spawn(cmd: &mut Command) -> std::io::Result<Kill> {
        use std::os::unix::process::CommandExt;
        let c = cmd.process_group(0).spawn()?;
        track(c.id() as i32, true);
        Ok(Kill(c))
    }
}

impl Drop for Kill {
    fn drop(&mut self) {
        let pg = self.0.id() as i32;
        // SAFETY: signals the group this child leads; no memory is touched.
        unsafe { libc::kill(-pg, libc::SIGKILL) };
        let _ = self.0.wait();
        track(pg, false);
    }
}

/// Deletes the shim's cached answers this run did not use (written or read since `since`, the shim touches a file it
/// answers from): the cache holds prompts with note text, so it keeps only what the latest run needed (H-4).
pub fn prune_unused(cache: &Path, since: std::time::SystemTime) -> usize {
    let mut n = 0;
    for e in fs::read_dir(cache).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < since);
        if old && e.file_name().to_string_lossy().ends_with(".json") && fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// Runs OA once over `notes` (written into a private run folder) with the shim answering its model calls. Neither
/// OA's nor the shim's output is kept: only results and error codes come back.
pub fn run_oa(oa: &Path, run: &Path, shim_cache: &Path, notes: &[(String, String)], timeout: Duration) -> Vec<(String, Result<Value, String>)> {
    let fail = |e: &str| notes.iter().map(|(r, _)| (r.clone(), Err(e.to_string()))).collect::<Vec<_>>();
    if !oa.is_file() {
        return fail("oa_missing");
    }
    let _ = fs::remove_dir_all(run);
    let dir = run.join("in");
    if history::private_dir(&dir).is_err() || history::private_dir(shim_cache).is_err() {
        return fail("run_dir");
    }
    let mut names = HashMap::new();
    for (i, (rel, text)) in notes.iter().enumerate() {
        let f = format!("n{i:05}.txt");
        if write_private(&dir.join(&f), text.as_bytes()).is_err() {
            return fail("run_dir");
        }
        names.insert(f, rel.clone());
    }
    let mut tok = [0u8; 24];
    if getrandom::fill(&mut tok).is_err() {
        return fail("random");
    }
    let token: String = tok.iter().map(|b| format!("{b:02x}")).collect();
    let (shim, schema, port_file, out) = (run.join("shim.py"), run.join("history.schema.yaml"), run.join("port"), run.join("out.jsonl"));
    if write_private(&shim, SHIM.as_bytes()).is_err() || write_private(&schema, SCHEMA.as_bytes()).is_err() {
        return fail("run_dir");
    }
    let shim_proc = Kill::spawn(
        Command::new(find_python())
        .arg("-I")
        .arg(&shim)
        .env("SHIM_TOKEN", &token)
        .env("SHIM_PORT_FILE", &port_file)
        .env("SHIM_CACHE", shim_cache)
        .env("SHIM_CWD", run)
        .env("SHIM_MODEL", MODEL)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null()),
    );
    let Ok(shim_proc) = shim_proc else { return fail("shim_spawn") };
    let started = std::time::SystemTime::now();
    let _shim = shim_proc;
    let t = Instant::now();
    let port = loop {
        if let Some(p) = fs::read_to_string(&port_file).ok().and_then(|s| s.trim().parse::<u16>().ok()) {
            break p;
        }
        if t.elapsed() > Duration::from_secs(20) {
            return fail("shim_start");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let toml = format!(
        "[limits]\nmax_concurrent_ai_calls = 3\nmax_concurrent_requests = 3\nmax_concurrent_jobs = 3\n\n[provider]\ndefault_provider = \"shim\"\n\n\
         [provider.openrouter]\nbase_url = \"http://127.0.0.1:9/disabled\"\napi_key_env = \"OA_NO_OPENROUTER_KEY\"\ndecisions_enabled = false\n\n\
         [[providers]]\nname = \"shim\"\nkind = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:{port}/v1\"\napi_key_env = \"SHIM_TOKEN\"\n\
         text_model = \"{MODEL}\"\ntimeout_secs = 300\nmax_retries = 1\n"
    );
    if write_private(&run.join("oa.toml"), toml.as_bytes()).is_err() {
        return fail("run_dir");
    }
    let proc = Kill::spawn(
        Command::new(oa)
        .args(["extract"])
        .arg(&dir)
        .arg("-s")
        .arg(&schema)
        .args(["-m", "strict", "--provider", "shim", "-o"])
        .arg(&out)
        .env("ONTOLOGY_CONFIG", run.join("oa.toml"))
        .env("SHIM_TOKEN", &token)
        .env_remove("OPENROUTER_API_KEY")
        .current_dir(run)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null()),
    );
    let Ok(mut proc) = proc else { return fail("oa_spawn") };
    let deadline = Instant::now() + timeout;
    let timed_out = loop {
        match proc.0.try_wait() {
            Ok(Some(_)) => break false,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            _ => break true,
        }
    };
    drop(proc);
    if !timed_out {
        prune_unused(shim_cache, started);
    }
    let missing = if timed_out { "oa_timeout" } else { "no_result" };
    let mut got: HashMap<String, Result<Value, String>> = HashMap::new();
    for l in fs::read_to_string(&out).unwrap_or_default().lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        let file = v["file"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string();
        let Some(rel) = names.get(&file) else { continue };
        let r = if v["ontology"].is_object() { Ok(v["ontology"].clone()) } else { Err("oa_error".to_string()) };
        got.insert(rel.clone(), r);
    }
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&out);
    notes.iter().map(|(rel, _)| (rel.clone(), got.remove(rel).unwrap_or_else(|| Err(missing.into())))).collect()
}

// ---- the run ----

/// One source's state in a run.
fn source(cache: &Path, name: &str, r: Result<Part, String>) -> (Part, String) {
    let path = cache.join(format!("source-{name}.json"));
    match r {
        Ok(p) => {
            let _ = write_private(&path, serde_json::to_string(&p).unwrap_or_default().as_bytes());
            let state = if p.missed > 0 { format!("ok, but {} not readable: kept last", p.missed) } else { "ok".into() };
            (p, state)
        }
        Err(e) => match read_json::<Part>(&path) {
            Some(p) => (p, format!("kept last ({e})")),
            None => (Part::default(), format!("failed ({e})")),
        },
    }
}

fn degree(g: &Graph) -> HashMap<&str, usize> {
    let mut d = HashMap::new();
    for r in &g.relations {
        *d.entry(r.source_id.as_str()).or_default() += 1;
        *d.entry(r.target_id.as_str()).or_default() += 1;
    }
    d
}

/// The 40 best-connected nodes and the relations between them.
pub fn mermaid(g: &Graph) -> String {
    let d = degree(g);
    let mut top: Vec<&Entity> = g.entities.iter().filter(|e| d.contains_key(e.id.as_str())).collect();
    top.sort_by_key(|e| (std::cmp::Reverse(d[e.id.as_str()]), e.id.clone()));
    top.truncate(40);
    let ids: HashSet<&str> = top.iter().map(|e| e.id.as_str()).collect();
    let esc = |s: &str| s.replace('"', "'");
    let mut s = String::from("graph LR\n");
    for e in &top {
        s += &format!("  {}[\"{}<br/><i>{}</i>\"]\n", e.id, esc(&e.name), e.kind);
    }
    for r in g.relations.iter().filter(|r| ids.contains(r.source_id.as_str()) && ids.contains(r.target_id.as_str())) {
        s += &format!("  {} -->|\"{}\"| {}\n", r.source_id, r.kind, r.target_id);
    }
    s
}

fn fmt_types(v: &Value) -> String {
    let mut t: Vec<(String, i64)> = v["types"].as_object().into_iter().flatten().map(|(k, n)| (k.clone(), n.as_i64().unwrap_or(0))).collect();
    t.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    t.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
}

/// SUMMARY.md from the run's status and the graph.
pub fn summary(status: &Value, g: &Graph) -> String {
    let d = degree(g);
    let top = |t: &str| {
        let mut v: Vec<&Entity> = g.entities.iter().filter(|e| e.kind == t && d.contains_key(e.id.as_str())).collect();
        v.sort_by_key(|e| (std::cmp::Reverse(d[e.id.as_str()]), e.name.clone()));
        v.iter().take(8).map(|e| format!("{} ({})", e.name, d[e.id.as_str()])).collect::<Vec<_>>().join(", ")
    };
    let mut rt: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &g.relations {
        *rt.entry(r.kind.as_str()).or_default() += 1;
    }
    let mut rts: Vec<(&str, usize)> = rt.into_iter().collect();
    rts.sort_by_key(|r| std::cmp::Reverse(r.1));
    let iso = g.entities.iter().filter(|e| !d.contains_key(e.id.as_str())).count();
    let s = &status["sources"];
    let n = &status["notes"];
    let row = |name: &str, how: &str, k: &str| format!("| {name} | {how} | {} | {} |\n", s[k]["state"].as_str().unwrap_or("-"), s[k]["items"]);
    format!(
        "# History graph\n\nBuilt by `robin-history refresh` on {} in {} s ({}). Every entity and relation in `graph.json` carries its source and line. \
         `held.json` lists what Ontology Anything refused to keep. `graph.mermaid` draws the 40 best-connected nodes. Details: docs/HISTORY.md in the Robin repo.\n\n\
         ## Sources\n\n| Source | Read by | State | Items |\n| --- | --- | --- | --- |\n{}{}{}{}{}\n\
         Notes this run: {} in the vault, {} sent to the model ({} model calls), {} reused from the cache, {} failed (kept their last result), {} deleted.\n\n\
         ## Counts\n\n- Before cleanup: {} entities, {} relations.\n- After cleanup: {} entities ({}), {} relations ({}).\n- Cleanup: {} of the user's own addresses and names joined the user, {} names under two types merged, {} one-note topics with no relation dropped, {} forgotten names removed.\n\
         - Held back: {}.\n- Entities with no relation: {} of {}.\n\n## Top nodes by degree\n\n- People: {}\n- Organisations: {}\n- Projects: {}\n- Repos: {}\n",
        status["finished"].as_str().unwrap_or(""),
        status["ms"].as_u64().unwrap_or(0) / 1000,
        if status["ok"] == true { "ok" } else { "with failures" },
        row("Obsidian vault", "gpt-6.1-terra through Codex (changed notes only)", "notes"),
        row("Git repos", "offline", "git"),
        row("macOS Calendar", "offline", "calendar"),
        row("macOS Contacts", "offline", "contacts"),
        row("Hex meetings", if status["hex_model"] == true { "titles offline, text through the model" } else { "offline (titles, times, attendees)" }, "hex"),
        n["total"], n["to_model"], n["ai_calls"], n["reused"], n["failed"], n["deleted"],
        status["before"]["entities"], status["before"]["relations"],
        g.entities.len(), fmt_types(&counts(g)), g.relations.len(), rts.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", "),
        status["cleanup"]["user_aliases"], status["cleanup"]["cross_type_merged"], status["cleanup"]["topics_dropped"], status["forgotten"],
        status["held"], iso, g.entities.len(),
        top("Person"), top("Organisation"), top("Project"), top("Repo"),
    )
}

/// The ISO time (local, with its offset) of unix seconds `t`.
pub fn iso(t: i64) -> String {
    let off = crate::proactive::local_offset_secs(t) as i64;
    let l = t + off;
    let (h, m, s) = (l.rem_euclid(86_400) / 3600, l.rem_euclid(3600) / 60, l.rem_euclid(60));
    format!("{}T{h:02}:{m:02}:{s:02}{}{:02}:{:02}", crate::contacts::date(l), if off < 0 { '-' } else { '+' }, off.abs() / 3600, off.abs() % 3600 / 60)
}

/// The next 03:30 local time after unix seconds `now`.
pub fn next_run(now: i64) -> i64 {
    let off = crate::proactive::local_offset_secs(now) as i64;
    let local = now + off;
    let at = local - local.rem_euclid(86_400) + AT.0 * 3600 + AT.1 * 60;
    (if at > local { at } else { at + 86_400 }) - off
}

/// How a `robin-history refresh` ended (H-5), as its exit code: 0 every source and note read, 3 the graph was written
/// but some note or meeting failed (it kept its last facts), 1 nothing was written, 75 another run holds the lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Done {
    Ok = 0,
    Failed = 1,
    Partial = 3,
    Busy = 75,
}

impl Done {
    pub fn of(r: &Result<Value, String>) -> Done {
        match r {
            Ok(s) if s["ok"] == true => Done::Ok,
            Ok(_) => Done::Partial,
            Err(e) if e == "already_running" => Done::Busy,
            Err(_) => Done::Failed,
        }
    }

    /// From the child's exit code (None: killed by a signal).
    pub fn from_code(code: Option<i32>) -> Done {
        match code {
            Some(0) => Done::Ok,
            Some(3) => Done::Partial,
            Some(75) => Done::Busy,
            _ => Done::Failed,
        }
    }
}

/// The card after a run that wrote the graph, from its status: the new counts and what could not be read.
pub fn done_text(st: &Value) -> String {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let notes = &st["notes"];
    let mut t = format!("History updated: {} entities, {} relations.", n(&st["after"]["entities"]), n(&st["after"]["relations"]));
    if notes["unavailable"] == true {
        t += " Your vault was not reachable, so notes kept their last facts.";
    }
    let missed = |k: u64, what: &str| format!(" {k} {what}{} could not be read and kept any facts from before.", if k == 1 { "" } else { "s" });
    if n(&notes["failed"]) > 0 {
        t += &missed(n(&notes["failed"]), "note");
    }
    if n(&st["hex"]["failed"]) > 0 {
        t += &missed(n(&st["hex"]["failed"]), "meeting");
    }
    if notes["error"] == "oa_missing" || st["hex"]["error"] == "oa_missing" {
        t += " Ontology Anything is not installed: run tools/history/setup.sh.";
    }
    t
}

/// A full run. Returns the status written to status.json.
pub fn refresh(paths: &Paths, cfg: &Config, extract: &mut Extract) -> Result<Value, String> {
    let t0 = Instant::now();
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    history::private_dir(&paths.out).map_err(|e| format!("out_dir:{:?}", e.kind()))?;
    history::private_dir(&paths.cache).map_err(|e| format!("cache_dir:{:?}", e.kind()))?;
    let Some(_lock) = lock(&paths.out.join(".refresh.lock")).map_err(|e| format!("lock:{:?}", e.kind()))? else {
        return Err("already_running".into());
    };
    // A damaged forgotten.json stops the run before any work: a graph without it would bring forgotten people back.
    let forgotten = || history::read_forgotten(&paths.out).map_err(|e| format!("forgotten:{:?}", e.kind()));
    forgotten()?;
    let tmp = paths.cache.join("tmp");
    let mut parts = vec![];
    let mut sources = Map::new();
    let mut add = |name: &str, (p, state): (Part, String), parts: &mut Vec<Part>| {
        sources.insert(name.into(), json!({"state": state, "items": p.items}));
        parts.push(p);
    };
    add("git", source(&paths.cache, "git", git_part(&cfg.repos, read_json(&paths.cache.join("source-git.json")).as_ref())), &mut parts);
    let cal = paths.home.join("Library/Group Containers/group.com.apple.calendar/Calendar.sqlitedb");
    add("calendar", source(&paths.cache, "calendar", calendar_part(&cal, &tmp.join("cal"), |t| crate::proactive::local_offset_secs(t) as i64)), &mut parts);
    add("contacts", source(&paths.cache, "contacts", contacts_part(&paths.home.join("Library/Application Support/AddressBook"), &tmp.join("ab"))), &mut parts);
    let _ = fs::remove_dir_all(&tmp);
    let salt = salt();
    // Hex: titles, times and attendees offline; the text only with `hex: model`.
    let mut hex_stats = None;
    match find_hex() {
        None => add("hex", (Part::default(), "absent".into()), &mut parts),
        Some(hex) => {
            let listed = run_json(&hex, &["meetings", "list", "--json"]);
            // A meeting `show` fails on keeps its last result (H-14): unreadable, not deleted.
            let (texts, unreadable) = match (&listed, cfg.hex_model) {
                (Ok(l), true) => {
                    // Once hex hangs, the rest of its meetings are not tried: each would wait as long.
                    let mut hung = false;
                    let (t, u) = hex_texts(l, |id| {
                        let r = if hung { Err("timeout".into()) } else { run_json(&hex, &["meetings", "show", id, "--json"]) };
                        hung |= r.as_ref().is_err_and(|e| e == "timeout");
                        r
                    });
                    (Some(t), u)
                }
                _ => (None, vec![]),
            };
            add("hex", source(&paths.cache, "hex", listed.map(|l| hex_meetings(&l))), &mut parts);
            if cfg.hex_model {
                let (p, st) = incremental(&paths.cache, "hex", "hex/", texts, &unreadable, &salt, extract).map_err(|e| format!("hex_cache:{:?}", e.kind()))?;
                parts.extend(p);
                hex_stats = Some(st);
            }
        }
    }
    let (note_parts, notes) = {
        let (texts, unreadable) = scan_vault(&cfg.vault).map_or((None, vec![]), |(t, u)| (Some(t), u));
        incremental(&paths.cache, "notes", "obsidian/", texts, &unreadable, &salt, extract)
    }.map_err(|e| format!("notes_cache:{:?}", e.kind()))?;
    sources.insert("notes".into(), json!({"state": if notes.unavailable { "vault not readable (not mounted or no access): kept last results" } else { "ok" }, "items": notes.total}));
    parts.extend(note_parts);
    let (mut g, held) = combine(parts);
    let before = counts(&g);
    let cleaned = cleanup(&mut g, &cfg.me);
    let names = forgotten()?;
    let forgotten = apply_forgotten(&mut g, &names);
    g.meta = json!({"contract": "robin-history/1", "built_by": format!("robin-history, ontology-anything {} (grounded_v17, strict)", OA_COMMIT.trim().chars().take(12).collect::<String>()), "schema": "history.schema.yaml"});
    let held = history::held_file(held, &names);
    let finished = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let failed = notes.failed + hex_stats.as_ref().map_or(0, |h| h.failed);
    let status = json!({
        "started": iso(started), "finished": iso(finished), "started_unix": started, "ms": t0.elapsed().as_millis() as u64,
        "ok": failed == 0, "sources": sources, "notes": notes, "hex": hex_stats, "hex_model": cfg.hex_model,
        "before": before, "after": counts(&g), "cleanup": cleaned, "forgotten": forgotten, "held": held["count"],
    });
    // Outputs: the previous graph is kept, then each file is written whole and renamed in; graph.json last.
    let gp = paths.out.join("graph.json");
    if let Ok(prev) = fs::read(&gp) {
        write_private(&paths.out.join("graph.prev.json"), &prev).map_err(|e| format!("write:{:?}", e.kind()))?;
    }
    let w = |name: &str, bytes: &[u8]| write_private(&paths.out.join(name), bytes).map_err(|e| format!("write:{:?}", e.kind()));
    w("held.json", serde_json::to_string_pretty(&held).unwrap_or_default().as_bytes())?;
    w("graph.mermaid", mermaid(&g).as_bytes())?;
    w("SUMMARY.md", summary(&status, &g).as_bytes())?;
    w("graph.json", serde_json::to_string_pretty(&g).unwrap_or_default().as_bytes())?;
    w("status.json", serde_json::to_string_pretty(&status).unwrap_or_default().as_bytes())?;
    Ok(status)
}

/// The last run's status (status.json), if any.
pub fn read_status(out: &Path) -> Option<Value> {
    read_json(&out.join("status.json"))
}

/// The refresh card's estimate: the last run's length in whole minutes (at least 1), or None before the first run.
pub fn eta_min(out: &Path) -> Option<u64> {
    read_status(out).and_then(|s| s["ms"].as_u64()).map(|ms| ms.div_ceil(60_000).max(1))
}

/// Writes the launchd agent's plist and creates `~/Robin/history` (0700) first, where launchd opens its log: a missing
/// folder would fail every run (H-13). Returns the plist's path.
pub fn write_agent(home: &Path, exe: &Path, path_env: &str) -> std::io::Result<PathBuf> {
    history::private_dir(&Paths::for_home(home).out)?;
    let dest = home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"));
    if let Some(d) = dest.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&dest, plist(exe, home, path_env))?;
    Ok(dest)
}

/// The launchd agent: 03:30 daily, never at login, low priority.
pub fn plist(exe: &Path, home: &Path, path_env: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let log = home.join("Robin/history/refresh.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>refresh</string><string>--scheduled</string></array>
  <key>StartCalendarInterval</key>
  <dict><key>Hour</key><integer>{}</integer><key>Minute</key><integer>{}</integer></dict>
  <key>RunAtLoad</key><false/>
  <key>Nice</key><integer>10</integer>
  <key>ProcessType</key><string>Background</string>
  <key>LowPriorityIO</key><true/>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>{}</string><key>HOME</key><string>{}</string></dict>
  <key>StandardOutPath</key><string>{}</string>
  <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
        esc(&exe.to_string_lossy()),
        AT.0,
        AT.1,
        esc(path_env),
        esc(&home.to_string_lossy()),
        esc(&log.to_string_lossy()),
        esc(&log.to_string_lossy()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn onto(names: &[(&str, &str)]) -> Value {
        json!({
            "entities": names.iter().enumerate().map(|(i, (t, n))| json!({"id": format!("e{i}"), "type": t, "properties": {"name": n},
                "provenance": [{"char_start": 8, "evidence": n}]})).collect::<Vec<_>>(),
            "relations": [{"id": "r0", "type": "WORKS_AT", "source_id": "e0", "target_id": "e1", "provenance": [{"char_start": 8}]}],
            "held": [{"reason": "evidence_not_found", "provenance": {"char_start": 0}}],
            "meta": {"ai_calls": 2},
        })
    }

    #[test]
    fn links_unwrap_and_lines_stay() {
        assert_eq!(unwrap_links("see [[People/Asha Rao|Asha]] and [[Norvex]]\n![[pic.png]] [[Note#Part]]"), "see Asha and Norvex\npic.png Note");
        assert_eq!(unwrap_links("a [[broken\nlink]] b"), "a [[broken\nlink]] b");
        assert_eq!(line_of("# T\n\nAsha", 5), 3);
    }

    #[test]
    fn only_new_and_changed_notes_reach_the_model_and_deleted_ones_drop() {
        let d = tempfile::tempdir().unwrap();
        let cache = d.path().join("cache");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = Default::default();
        let mut fake = |notes: &[(String, String)]| {
            calls.borrow_mut().push(notes.iter().map(|(r, _)| r.clone()).collect());
            notes.iter().map(|(r, t)| (r.clone(), if t.contains("FAIL") { Err("model".to_string()) } else { Ok(onto(&[("Person", "Asha Rao"), ("Organisation", r)])) })).collect()
        };
        let v1 = vec![("a.md".to_string(), "# A\n\nAsha works at A".to_string()), ("b.md".into(), "# B\n\nAsha works at B".into()), ("empty.md".into(), "  \n".into())];
        let (parts, st) = incremental(&cache, "notes", "obsidian/", Some(v1.clone()), &[], "s", &mut fake).unwrap();
        assert_eq!((st.total, st.to_model, st.reused, st.failed, st.ai_calls), (3, 2, 0, 0, 4));
        assert_eq!(parts.len(), 3);
        let a = parts.iter().find(|p| p.graph.entities.iter().any(|e| e.provenance.iter().any(|p| p.source == "obsidian/a.md"))).unwrap();
        assert_eq!(a.graph.entities[0].provenance[0], Prov { source: "obsidian/a.md".into(), line: Some(3), evidence: Some("Asha Rao".into()) });
        // Nothing changed: no model call at all.
        let (_, st) = incremental(&cache, "notes", "obsidian/", Some(v1.clone()), &[], "s", &mut fake).unwrap();
        assert_eq!((st.to_model, st.reused), (0, 3));
        // b changes, a is deleted, c is new, d fails: only b, c and d go to the model.
        let v2 = vec![("b.md".to_string(), "# B\n\nAsha works at B now".to_string()), ("c.md".into(), "# C".into()), ("empty.md".into(), "  \n".into()), ("d.md".into(), "FAIL".into())];
        let (parts, st) = incremental(&cache, "notes", "obsidian/", Some(v2.clone()), &[], "s", &mut fake).unwrap();
        assert_eq!((st.to_model, st.reused, st.failed, st.deleted), (2, 1, 1, 1));
        assert!(!parts.iter().any(|p| p.graph.entities.iter().any(|e| e.provenance.iter().any(|p| p.source == "obsidian/a.md"))), "a's facts are gone");
        assert_eq!(calls.borrow().len(), 2);
        assert_eq!(calls.borrow()[1], vec!["b.md", "c.md", "d.md"]);
        // The vault is unmounted: the last results stand, nothing is sent.
        let (parts, st) = incremental(&cache, "notes", "obsidian/", None, &[], "s", &mut fake).unwrap();
        assert!(st.unavailable && st.to_model == 0);
        assert_eq!(parts.len(), 3, "b, c and the empty note");
        // d still fails; a changed salt (new OA or schema) re-extracts everything.
        let (_, st) = incremental(&cache, "notes", "obsidian/", Some(v2.clone()), &[], "s", &mut fake).unwrap();
        assert_eq!(st.failed, 1);
        let (_, st) = incremental(&cache, "notes", "obsidian/", Some(v2), &[], "s2", &mut fake).unwrap();
        assert_eq!(st.to_model, 2, "b and c again (d still fails, the empty note needs no model)");
        // Unused cached results are deleted.
        let n = fs::read_dir(cache.join("notes")).unwrap().count();
        assert_eq!(n, 3, "b, c and the empty note");
    }

    #[test]
    fn a_failed_note_keeps_its_last_result() {
        let d = tempfile::tempdir().unwrap();
        let cache = d.path().join("cache");
        let mut ok = |n: &[(String, String)]| n.iter().map(|(r, _)| (r.clone(), Ok(onto(&[("Person", "Asha Rao"), ("Organisation", "Norvex")])))).collect();
        incremental(&cache, "notes", "obsidian/", Some(vec![("a.md".into(), "v1".into())]), &[], "s", &mut ok).unwrap();
        let mut bad = |n: &[(String, String)]| n.iter().map(|(r, _)| (r.clone(), Err("codex_limit".to_string()))).collect();
        let (parts, st) = incremental(&cache, "notes", "obsidian/", Some(vec![("a.md".into(), "v2".into())]), &[], "s", &mut bad).unwrap();
        assert_eq!((st.failed, parts.len()), (1, 1));
        assert_eq!(parts[0].graph.entities[0].name, "Asha Rao");
    }

    #[test]
    fn read_errors_and_an_empty_scan_never_delete() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let v = d.path().join("vault");
        fs::create_dir_all(v.join("sub")).unwrap();
        fs::write(v.join("a.md"), "# A\n\nAsha").unwrap();
        fs::write(v.join("sub/b.md"), "# B").unwrap();
        fs::write(v.join("bad.md"), [0xffu8, 0xfe, 0x00]).unwrap();
        let (t, u) = scan_vault(&v).unwrap();
        assert_eq!(t.iter().map(|(r, _)| r.as_str()).collect::<Vec<_>>(), vec!["a.md", "sub/b.md"]);
        assert_eq!(u, vec!["bad.md"], "a note that is not UTF-8 is unreadable, not gone");
        let mode = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        mode(&v.join("sub"), 0o000);
        let sub = scan_vault(&v).map(|(_, u)| u);
        mode(&v.join("sub"), 0o755);
        assert_eq!(sub, Some(vec!["bad.md".to_string(), "sub/".to_string()]));
        mode(&v, 0o000);
        let root = scan_vault(&v);
        mode(&v, 0o755);
        assert!(root.is_none(), "an unreadable vault is not an empty one");

        let cache = d.path().join("cache");
        let mut ok = |n: &[(String, String)]| n.iter().map(|(r, _)| (r.clone(), Ok(onto(&[("Person", "Asha Rao"), ("Organisation", r)])))).collect();
        let both = vec![("a.md".to_string(), "A".to_string()), ("sub/b.md".to_string(), "B".to_string())];
        incremental(&cache, "notes", "obsidian/", Some(both), &[], "s", &mut ok).unwrap();
        let only_a = || Some(vec![("a.md".to_string(), "A".to_string())]);
        // An empty scan where the last run had notes: the last results stand.
        let (parts, st) = incremental(&cache, "notes", "obsidian/", Some(vec![]), &[], "s", &mut ok).unwrap();
        assert!(st.unavailable && st.deleted == 0 && parts.len() == 2);
        // b could not be read, or its folder could not be listed: kept.
        for u in ["sub/b.md", "sub/"] {
            let (parts, st) = incremental(&cache, "notes", "obsidian/", only_a(), &[u.to_string()], "s", &mut ok).unwrap();
            assert_eq!((parts.len(), st.deleted, st.reused), (2, 0, 2), "{u}");
        }
        // b is really gone.
        let (parts, st) = incremental(&cache, "notes", "obsidian/", only_a(), &[], "s", &mut ok).unwrap();
        assert_eq!((parts.len(), st.deleted), (1, 1));
    }

    #[test]
    fn a_failed_hex_show_keeps_the_last_result() {
        let list = json!({"meetings": [{"id": "m1", "title": "Standup"}, {"id": "m2", "title": "Review"}]});
        let (t, u) = hex_texts(&list, |id| if id == "m2" { Err("exit".into()) } else { Ok(json!({"transcript": "Asha spoke"})) });
        assert_eq!((t, u.clone()), (vec![("m1".to_string(), "Asha spoke".to_string())], vec!["m2".to_string()]));
        let d = tempfile::tempdir().unwrap();
        let mut ok = |n: &[(String, String)]| n.iter().map(|(r, _)| (r.clone(), Ok(onto(&[("Person", "Asha Rao"), ("Organisation", r)])))).collect();
        let both = vec![("m1".to_string(), "Asha spoke".to_string()), ("m2".to_string(), "Ravi spoke".to_string())];
        incremental(d.path(), "hex", "hex/", Some(both), &[], "s", &mut ok).unwrap();
        let (parts, st) = incremental(d.path(), "hex", "hex/", Some(vec![("m1".into(), "Asha spoke".into())]), &u, "s", &mut ok).unwrap();
        assert_eq!((parts.len(), st.deleted), (2, 0));
    }

    #[test]
    fn the_shim_cache_keeps_only_what_the_last_run_used() {
        let d = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        for f in ["stale.json", "used.json", "notes.txt"] {
            fs::write(d.path().join(f), "{}").unwrap();
            fs::File::options().write(true).open(d.path().join(f)).unwrap().set_modified(old).unwrap();
        }
        let since = std::time::SystemTime::now() - Duration::from_secs(60);
        fs::File::options().write(true).open(d.path().join("used.json")).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
        fs::write(d.path().join("new.json"), "{}").unwrap();
        assert_eq!(prune_unused(d.path(), since), 1);
        let mut left: Vec<String> = fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, vec!["new.json", "notes.txt", "used.json"]);
        assert!(SHIM.contains("os.utime(path)"), "a cache hit marks the answer as used");
    }

    #[test]
    fn the_shim_passes_its_own_tests() {
        // tools/history/test_shim.py: a fake Codex, no network and no model.
        let t = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/history/test_shim.py");
        let o = Command::new(find_python()).arg("-I").arg(t).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn exit_codes_tell_ok_partial_failed_and_busy_apart() {
        let codes: Vec<u8> = [Ok(json!({"ok": true})), Ok(json!({"ok": false})), Err("notes_cache:Other".to_string()), Err("already_running".to_string())]
            .iter()
            .map(|r| Done::of(r) as u8)
            .collect();
        assert_eq!(codes, vec![0, 3, 1, 75]);
        for c in [0, 3, 1, 75] {
            assert_eq!(Done::from_code(Some(c)) as i32, c);
        }
        assert_eq!(Done::from_code(None), Done::Failed, "killed");
        assert_eq!(Done::from_code(Some(2)), Done::Failed, "usage error");
    }

    #[test]
    fn linking_never_joins_by_a_first_name_a_handle_or_a_placeholder() {
        let p = |id: &str, name: &str, aliases: &[&str], email: Option<&str>| {
            let mut e = structured("Person", name, "git x", name);
            e.id = id.into();
            e.aliases = aliases.iter().map(|a| a.to_string()).collect();
            if let Some(m) = email {
                e.properties = props(json!({"email": m}));
            }
            e
        };
        let mut part = Part::default();
        part.graph.entities = vec![
            p("1", "Nikhil Sen", &["Nikhil", "nikhil@norvex.com"], None),
            p("2", "Nikhil Kumar", &["Nikhil"], None),
            p("3", "Sourav Dey", &["Souravdey777"], None),
            p("4", "Souravdey777", &[], None),
            p("5", "Your Name", &[], Some("a@x.com")),
            p("6", "Your Name", &[], Some("b@y.com")),
            p("7", "A. Rao", &["nikhil@norvex.com"], None),
            p("8", "Nikhil Sen", &[], None),
        ];
        let (g, _) = combine(vec![part]);
        let names: Vec<&str> = g.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(g.entities.len(), 6, "{names:?}: only the full name and the address joined");
        assert_eq!(names.iter().filter(|n| **n == "Your Name").count(), 2);
        assert!(names.contains(&"Nikhil Kumar") && names.contains(&"Souravdey777"));
        let (e, _) = git_authors("r", "Your Name\tyou@example.com\t2026-12-01\nroot\troot@host\t2026-12-02\n");
        assert!(e.is_empty(), "placeholder authors are left out");
    }

    fn gone(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        (0..50).any(|_| {
            let dead = unsafe { libc::kill(pid, 0) } != 0;
            if !dead {
                std::thread::sleep(Duration::from_millis(100));
            }
            dead
        })
    }

    #[test]
    fn a_slow_oa_is_killed_with_its_children_at_the_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let pidf = d.path().join("grandchild.pid");
        let oa = d.path().join("oa");
        fs::write(&oa, format!("#!/bin/sh\nsleep 300 &\necho $! > '{}'\nsleep 300\n", pidf.display())).unwrap();
        fs::set_permissions(&oa, fs::Permissions::from_mode(0o755)).unwrap();
        let t = Instant::now();
        let r = run_oa(&oa, &d.path().join("run"), &d.path().join("shim"), &[("a.md".into(), "Asha".into())], Duration::from_secs(2));
        assert!(t.elapsed() < Duration::from_secs(30), "{:?}", t.elapsed());
        assert_eq!(r, vec![("a.md".to_string(), Err("oa_timeout".to_string()))]);
        let pid: i32 = fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
        assert!(gone(pid), "OA's own child is killed with it");
        // Other tests' children are tracked too, but only for a moment.
        let none = || GROUPS.iter().all(|g| g.load(std::sync::atomic::Ordering::SeqCst) == 0);
        assert!((0..100).any(|_| none() || { std::thread::sleep(Duration::from_millis(20)); false }), "no group left tracked");
    }

    #[test]
    fn a_stop_signal_kills_the_children_first() {
        // A forked copy of this test installs the handler, starts a child group and waits; SIGTERM must take the
        // child down too. The fork only calls async-signal-safe functions until it execs or exits.
        let mut fds = [0i32; 2];
        // SAFETY: plain pipe/fork/exec/kill/waitpid calls on descriptors and pids this test owns.
        unsafe {
            assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
            let pid = libc::fork();
            if pid == 0 {
                // Not the groups other tests are running.
                GROUPS.iter().for_each(|g| g.store(0, std::sync::atomic::Ordering::SeqCst));
                kill_children_on_signal();
                let g = libc::fork();
                if g == 0 {
                    libc::setpgid(0, 0);
                    let sleep = c"/bin/sleep";
                    let args = [sleep.as_ptr(), c"300".as_ptr(), std::ptr::null()];
                    libc::execv(sleep.as_ptr(), args.as_ptr());
                    libc::_exit(127);
                }
                libc::setpgid(g, g);
                GROUPS[0].store(g, std::sync::atomic::Ordering::SeqCst);
                libc::write(fds[1], (&g as *const i32).cast(), 4);
                loop {
                    libc::pause();
                }
            }
            let mut g = 0i32;
            assert_eq!(libc::read(fds[0], (&mut g as *mut i32).cast(), 4), 4);
            std::thread::sleep(Duration::from_millis(200));
            libc::kill(pid, libc::SIGTERM);
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
            assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 128 + libc::SIGTERM, "{status}");
            assert!(gone(g), "the child group died with it");
        }
    }

    #[test]
    fn calendar_reads_the_log_from_a_private_copy_and_dates_are_local() {
        let d = tempfile::tempdir().unwrap();
        let live = d.path().join("live");
        fs::create_dir_all(&live).unwrap();
        let db = live.join("Calendar.sqlitedb");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "pragma journal_mode=wal; pragma wal_autocheckpoint=0;
             create table Calendar (title text); create table Location (title text);
             create table CalendarItem (summary text, start_date real, calendar_id integer, location_id integer);
             insert into Calendar (rowid, title) values (1, 'Work'), (2, 'Indian Holidays');
             insert into Location (rowid, title) values (1, 'Norvex office');",
        )
        .unwrap();
        // 2026-12-21 20:00 UTC is 2026-12-22 01:30 in India: still uncheckpointed, so only in the log.
        c.execute_batch("insert into CalendarItem values ('Planning', 819576000, 1, 1), ('Christmas', 819576000, 2, null);").unwrap();
        // The copy Robin sees: the file and its log, then Apple writes again before the index is copied, so the index
        // describes a longer log than the one copied.
        let src = d.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::copy(&db, src.join("Calendar.sqlitedb")).unwrap();
        fs::copy(live.join("Calendar.sqlitedb-wal"), src.join("Calendar.sqlitedb-wal")).unwrap();
        for i in 0..50 {
            c.execute("insert into CalendarItem values (?1, 819576000, 1, null)", [format!("Later {i}")]).unwrap();
        }
        let newer_shm = fs::read(live.join("Calendar.sqlitedb-shm")).unwrap();
        fs::write(src.join("Calendar.sqlitedb-shm"), &newer_shm).unwrap();
        drop(c);
        let ist = |_: i64| 19_800;
        let p = calendar_part(&src.join("Calendar.sqlitedb"), &d.path().join("tmp"), ist).unwrap();
        let ev: Vec<(&str, Option<&str>)> = p.graph.entities.iter().filter(|e| e.kind == "Event").map(|e| (e.name.as_str(), e.properties.get("date").and_then(Value::as_str))).collect();
        assert_eq!(ev, vec![("Planning", Some("2026-12-22"))], "holidays skipped, the local date");
        assert!(p.graph.entities.iter().any(|e| e.kind == "Place" && e.name == "Norvex office"));
        assert_eq!(fs::read(src.join("Calendar.sqlitedb-shm")).unwrap(), newer_shm, "the source is never touched");
    }

    #[test]
    fn install_creates_the_private_history_folder_first() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dest = write_agent(d.path(), Path::new("/Applications/Robin.app/Contents/MacOS/robin-history"), "/usr/bin:/bin").unwrap();
        assert_eq!(dest, d.path().join("Library/LaunchAgents/com.robin.history.plist"));
        let out = d.path().join("Robin/history");
        assert_eq!(fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(fs::read_to_string(&dest).unwrap().contains(&out.join("refresh.log").display().to_string()), "launchd logs there");
    }

    #[test]
    fn the_cache_key_changes_with_the_conversion_and_the_model() {
        let s = salt();
        assert!(s.starts_with(OA_COMMIT.trim()));
        assert!(s.contains(&format!("convert{CONVERT}")) && s.ends_with(MODEL), "{s}");
    }

    #[test]
    fn git_authors_merge_by_email_and_sum() {
        let log = "Souravdey777\tsd@x.com\t2026-12-16\nSourav Dey\tSD@x.com\t2026-12-18\nSouravdey777\tsd@x.com\t2026-12-19\nKapil Chauhan\tk@y.com\t2026-12-19\ndependabot[bot]\tb@gh\t2026-12-01\n";
        let (e, r) = git_authors("notchling", log);
        assert_eq!(e.len(), 2);
        let (p, _) = git_authors("x", "Sarah Abbott\tsarah@robotics.example\t2026-12-01\nRenovate\trenovate-bot@x.com\t2026-12-01\nCI Bot\tci@x.com\t2026-12-01\n");
        assert_eq!(p.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["Sarah Abbott"], "bot is a whole word, not in the domain");
        let s = e.iter().find(|e| e.name == "Sourav Dey").unwrap();
        assert_eq!(s.aliases, vec!["Souravdey777"]);
        let c = r.iter().find(|r| r.source_id == s.id).unwrap();
        assert_eq!((c.properties["commits"].as_u64(), c.properties["since"].as_str(), c.properties["until"].as_str()), (Some(3), Some("2026-12-16"), Some("2026-12-19")));
        assert_eq!(strip_userinfo("https://u:tok@github.com/a/b.git"), "https://github.com/a/b.git");
        assert_eq!(strip_userinfo("https://user:p@ssw0rd@host/x.git"), "https://host/x.git");
        assert_eq!(strip_userinfo("https://me@work.com:tok@github.com/a/b.git"), "https://github.com/a/b.git");
        assert_eq!(strip_userinfo("git@github.com:a/b.git"), "git@github.com:a/b.git");
    }

    #[test]
    fn combine_links_one_type_and_email_across_sources() {
        let mut gitp = Part::default();
        let (e, r) = git_authors("robin", "Kapil Chauhan\tk@y.com\t2026-12-19\n");
        gitp.graph.entities.extend(e);
        gitp.graph.entities.push(structured("Repo", "robin", "git robin", "robin"));
        gitp.graph.relations.extend(r);
        let mut card = Part::default();
        let mut p = structured("Person", "K. Chauhan", "macOS Contacts", "FN");
        p.properties = props(json!({"email": "kc@home.com", "role": "MD"}));
        p.aliases = vec!["K@y.com".into()];
        card.graph.entities.push(p);
        let notes = oa_part("obsidian/a.md", "# A\n\nKapil Chauhan works at Norvex", &onto(&[("Person", "Kapil Chauhan"), ("Organisation", "Norvex")]));
        // The same author in a second repo: the same id twice in one part.
        let (e2, r2) = git_authors("notchling", "Kapil Chauhan\tk@y.com\t2026-12-18\n");
        gitp.graph.entities.extend(e2);
        gitp.graph.entities.push(structured("Repo", "notchling", "git notchling", "notchling"));
        gitp.graph.relations.extend(r2);
        let (g, held) = combine(vec![gitp, card, notes]);
        let ids: HashSet<&str> = g.entities.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), g.entities.len(), "ids are unique");
        assert_eq!(held.len(), 1);
        let k: Vec<&Entity> = g.entities.iter().filter(|e| e.kind == "Person").collect();
        assert_eq!(k.len(), 1, "{k:?}");
        assert_eq!(k[0].name, "Kapil Chauhan");
        assert_eq!(k[0].properties["role"], "MD", "the card joined by its second address");
        assert!([k[0].properties["email"].as_str().unwrap(), &k[0].aliases.join(" ")].join(" ").contains("kc@home.com"), "both addresses stay: {k:?}");
        assert!(g.relations.iter().all(|r| g.entities.iter().any(|e| e.id == r.source_id) && g.entities.iter().any(|e| e.id == r.target_id)));
        assert_eq!(g.relations.len(), 3);
        assert_eq!(g.relations.iter().filter(|r| r.kind == "COMMITS_TO").count(), 2, "one per repo");
    }

    #[test]
    fn a_failing_git_or_contact_database_is_never_a_deletion() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("repos");
        let run = |repo: &str, args: &[&str]| {
            let o = Command::new("git").arg("-C").arg(root.join(repo)).args(["-c", "user.name=Asha Rao", "-c", "user.email=asha@x.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?}");
        };
        for r in ["a", "b"] {
            fs::create_dir_all(root.join(r)).unwrap();
            run(r, &["init", "-q"]);
            run(r, &["commit", "-q", "--allow-empty", "-m", "one"]);
        }
        let first = git_part(&root, None).unwrap();
        assert_eq!((first.items, first.missed, first.graph.relations.len()), (2, 0, 2));
        // One damaged repo keeps its last facts, and the other is still read.
        fs::write(root.join("b/.git/HEAD"), "broken").unwrap();
        run("a", &["commit", "-q", "--allow-empty", "-m", "two"]);
        let p = git_part(&root, Some(&first)).unwrap();
        assert_eq!((p.items, p.missed), (2, 1));
        let commits = |p: &Part, r: &str| p.graph.relations.iter().find(|x| x.target_id == format!("Repo:{r}")).and_then(|x| x.properties["commits"].as_u64());
        assert_eq!((commits(&p, "a"), commits(&p, "b")), (Some(2), Some(1)));
        // Git fails on all of them: an error, so the whole source keeps its last result.
        fs::write(root.join("a/.git/HEAD"), "broken").unwrap();
        assert_eq!(git_part(&root, Some(&p)).unwrap_err(), "git_failed");

        // Contacts: one of two databases is damaged.
        let ab = d.path().join("ab");
        fs::create_dir_all(ab.join("Sources/x")).unwrap();
        let c = rusqlite::Connection::open(ab.join("Sources/x/AddressBook-v22.abcddb")).unwrap();
        c.execute_batch(
            "create table ZABCDRECORD (Z_PK integer, ZFIRSTNAME text, ZLASTNAME text, ZORGANIZATION text, ZJOBTITLE text);
             create table ZABCDEMAILADDRESS (ZOWNER integer, ZADDRESS text);
             insert into ZABCDRECORD values (1, 'Asha', 'Rao', null, null);",
        )
        .unwrap();
        drop(c);
        assert_eq!(contacts_part(&ab, &d.path().join("t1")).unwrap().items, 1, "a base database that does not exist is no error");
        fs::write(ab.join("AddressBook-v22.abcddb"), "not a database").unwrap();
        assert_eq!(contacts_part(&ab, &d.path().join("t2")).unwrap_err(), "contacts_query");
    }

    #[test]
    fn a_command_that_hangs_is_killed_at_its_limit() {
        let t = Instant::now();
        assert_eq!(output_within(Command::new("/bin/sh").args(["-c", "sleep 60"]), Duration::from_millis(300)).unwrap_err(), "timeout");
        assert_eq!(output_within(Command::new("/bin/sh").args(["-c", "exec >&-; sleep 60"]), Duration::from_millis(300)).unwrap_err(), "timeout");
        assert!(t.elapsed() < Duration::from_secs(20));
        // More than a pipe holds.
        assert_eq!(output_within(Command::new("/bin/sh").args(["-c", "head -c 300000 /dev/zero"]), Duration::from_secs(20)).unwrap().len(), 300_000);
    }

    #[test]
    fn a_refresh_stops_on_a_damaged_forgotten_list() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let cfg = Config { vault: d.path().join("vault"), repos: d.path().join("repos"), hex_model: false, me: Me::default() };
        history::private_dir(&paths.out).unwrap();
        fs::write(paths.out.join("forgotten.json"), r#"["nikhil sen""#).unwrap();
        // It stops before it reads a source.
        assert_eq!(refresh(&paths, &cfg, &mut |_| unreachable!()).unwrap_err(), "forgotten:UnexpectedEof");
        assert!(!paths.out.join("graph.json").exists());
    }

    #[test]
    fn the_done_card_says_what_was_not_read() {
        let d = tempfile::tempdir().unwrap();
        let mut none = |n: &[(String, String)]| run_oa(Path::new("/nonexistent/oa"), &d.path().join("run"), &d.path().join("shim"), n, Duration::from_secs(1));
        let (_, notes) = incremental(&d.path().join("cache"), "notes", "obsidian/", Some(vec![("a.md".into(), "Asha".into())]), &[], "s", &mut none).unwrap();
        let t = done_text(&json!({"after": {"entities": 5, "relations": 2}, "notes": notes}));
        assert_eq!(t, "History updated: 5 entities, 2 relations. 1 note could not be read and kept any facts from before. Ontology Anything is not installed: run tools/history/setup.sh.");
        let t = done_text(&json!({"after": {"entities": 5, "relations": 2}, "notes": {"failed": 0, "unavailable": true}}));
        assert!(t.ends_with("Your vault was not reachable, so notes kept their last facts."), "{t}");
    }

    #[test]
    fn hex_meetings_are_titles_dates_and_attendees() {
        let p = hex_meetings(&json!({"meetings": [{"id": "m1", "title": "Weekly sync", "started_at": "2026-12-20T10:00:00Z", "attendees": ["Asha Rao", {"name": "Kunal"}], "transcript": "secret"}]}));
        assert_eq!(p.items, 1);
        assert!(p.graph.entities.iter().any(|e| e.kind == "Meeting" && e.properties["date"] == "2026-12-20"));
        assert_eq!(p.graph.relations.iter().filter(|r| r.kind == "ATTENDED").count(), 2);
        assert!(!serde_json::to_string(&p).unwrap().contains("secret"), "text never comes in offline");
    }

    #[test]
    fn one_run_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".refresh.lock");
        let a = lock(&p).unwrap();
        assert!(a.is_some());
        assert!(lock(&p).unwrap().is_none(), "a second run is refused while the first holds the lock");
        // A child forked meanwhile shares the open file until it execs: the lock is free all the same.
        let _forked = a.as_ref().unwrap().0.try_clone().unwrap();
        drop(a);
        assert!(lock(&p).unwrap().is_some());
    }

    #[test]
    fn config_defaults_and_overrides() {
        let home = Path::new("/Users/x");
        let c = read_config("", home, Some("Kapil Chauhan".into()), Some("K@Y.com".into()));
        assert_eq!(c.vault, PathBuf::from("/Volumes/Elements/OBSIDIAN"));
        assert_eq!(c.repos, PathBuf::from("/Users/x/Desktop/open"));
        assert!(!c.hex_model);
        assert_eq!((c.me.name.as_str(), c.me.emails.clone()), ("Kapil Chauhan", vec!["k@y.com".to_string()]));
        let c = read_config("# History\n- hex: model\n- vault: ~/Notes\nemails: a@b.com, c@d.com\nme: K C", home, None, None);
        assert!(c.hex_model);
        assert_eq!(c.vault, PathBuf::from("/Users/x/Notes"));
        assert_eq!(c.me.emails, vec!["a@b.com", "c@d.com"]);
        assert_eq!(c.me.name, "K C");
    }

    #[test]
    fn the_agent_runs_at_half_past_three_and_never_at_login() {
        let p = plist(Path::new("/Applications/Robin.app/Contents/MacOS/robin-history"), Path::new("/Users/x"), "/usr/bin:/bin");
        assert!(p.contains("<key>Hour</key><integer>3</integer><key>Minute</key><integer>30</integer>"));
        assert!(p.contains("<key>RunAtLoad</key><false/>") && p.contains("<key>Nice</key><integer>10</integer>"));
        assert!(p.contains("<string>refresh</string><string>--scheduled</string>"));
        let now = 1_766_300_000;
        let n = next_run(now);
        assert!(n > now && n - now <= 86_400);
        let off = crate::proactive::local_offset_secs(n) as i64;
        assert_eq!((n + off).rem_euclid(86_400), 3 * 3600 + 30 * 60);
    }
}
