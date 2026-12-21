//! Code maps for the explain tour (docs/TEACH.md section 9, docs/JOBS.md): which repository "your code", "this
//! project" or "the notchling code" means, and the map Codex makes of it (components, flows, key functions, the order
//! to teach them in and check questions), verified against the files before anything of it is shown.
//!
//! The map is untrusted model output. Every file must exist under the repository root (after resolving symlinks),
//! with no hidden part below the root and no secret-like name; every line must be inside its file. What fails is
//! dropped, and a map with fewer than 2 components left is refused. Maps are cached per repository and commit in
//! `~/Library/Caches/Robin/codemaps` (0700, files 0600). Logs carry counts only.
use crate::agents::folder_words;
use crate::teach::{code_ext, plain_path, secret_name};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const MIN_COMPONENTS: usize = 2;
pub const MAX_COMPONENTS: usize = 12;
const MAX_KEYS: usize = 6;
const MAX_DEEPER: usize = 4;
const MAX_FILES: usize = 12;
/// A file the tour reads or shows is at most this big.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Map {
    pub summary: String,
    pub components: Vec<Component>,
    pub flows: Vec<Flow>,
    /// Component ids in teaching order (every component, once).
    pub order: Vec<String>,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Component {
    pub id: String,
    pub name: String,
    pub role: String,
    pub files: Vec<String>,
    pub key: Vec<Key>,
    pub deeper: Vec<Deeper>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Key {
    pub symbol: String,
    pub file: String,
    pub line: u32,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Deeper {
    pub title: String,
    /// None in a topic tour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub start: u32,
    pub end: u32,
    pub explain: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Flow {
    pub from: String,
    pub to: String,
    pub label: String,
    pub order: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Question {
    pub component: String,
    pub q: String,
    pub expect: String,
}

impl Map {
    pub fn component(&self, id: &str) -> Option<&Component> {
        self.components.iter().find(|c| c.id == id)
    }
}

/// What verification kept and dropped (for logs and the report: counts only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub components: usize,
    pub dropped_components: usize,
    pub files: usize,
    pub dropped_files: usize,
    pub keys: usize,
    pub dropped_keys: usize,
    pub deeper: usize,
    pub dropped_deeper: usize,
}

impl Stats {
    pub fn dropped(&self) -> usize {
        self.dropped_components + self.dropped_files + self.dropped_keys + self.dropped_deeper
    }
}

fn cut(s: &str, n: usize) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        flat
    } else {
        format!("{}\u{2026}", flat.chars().take(n.saturating_sub(1)).collect::<String>().trim_end())
    }
}

fn text(v: &Value, k: &str, n: usize) -> String {
    v.get(k).and_then(Value::as_str).map(|s| cut(s, n)).unwrap_or_default()
}

fn num(v: &Value, k: &str) -> u32 {
    v.get(k).and_then(Value::as_u64).map(|n| n.min(10_000_000) as u32).unwrap_or(0)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// The first JSON object in a model answer (prose and code fences around it skipped).
pub fn first_object(t: &str) -> Option<Value> {
    t.match_indices('{').find_map(|(i, _)| serde_json::Deserializer::from_str(&t[i..]).into_iter::<Value>().next().and_then(Result::ok).filter(Value::is_object))
}

/// A file of the repository a tour may read: `rel` relative, a code or text file, no hidden part and no secret-like
/// name, and after resolving symlinks still that, inside `root`, a file of at most 4 MB. The resolved path.
pub fn repo_file(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel.trim());
    let ok = |p: &Path| plain_path(p) && !secret_name(p) && code_ext(p);
    if rel.trim().is_empty() || p.is_absolute() || !ok(p) {
        return None;
    }
    let root = std::fs::canonicalize(root).ok()?;
    let c = std::fs::canonicalize(root.join(p)).ok()?;
    let below = c.strip_prefix(&root).ok()?;
    let m = std::fs::metadata(&c).ok()?;
    (ok(below) && m.is_file() && m.len() <= MAX_FILE_BYTES).then_some(c)
}

fn lines_in(path: &Path) -> usize {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).lines().count()).unwrap_or(0)
}

/// Ids as the board takes them (lower case letters, digits, `-` and `_`), unique.
fn unique_id(raw: &str, name: &str, taken: &[String]) -> String {
    let base = crate::diagram::graph::clean_id(raw).or_else(|_| crate::diagram::graph::clean_id(name)).unwrap_or_else(|_| "part".into());
    let base: String = base.chars().take(24).collect();
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}{n}");
        n += 1;
    }
    id
}

/// Builds a map from the model's JSON. `check`: for a code map, the file and line rules against `root` (None for a
/// topic map, whose components have no files). Err when fewer than 2 components are left.
fn build(v: &Value, root: Option<&Path>) -> Result<(Map, Stats), String> {
    let mut st = Stats::default();
    let mut lines: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut file = |rel: &str| -> Option<(String, usize)> {
        let root = root?;
        let rel = rel.trim().trim_start_matches("./").to_string();
        if let Some(n) = lines.get(&rel) {
            return Some((rel, *n));
        }
        let p = repo_file(root, &rel)?;
        let n = lines_in(&p);
        lines.insert(rel.clone(), n);
        Some((rel, n))
    };
    let mut comps: Vec<Component> = vec![];
    // Raw id as the model wrote it -> the id kept.
    let mut ids: Vec<(String, String)> = vec![];
    for c in arr(v, "components").iter().take(MAX_COMPONENTS * 2) {
        let name = text(c, "name", 48);
        if name.is_empty() {
            st.dropped_components += 1;
            continue;
        }
        let mut files = vec![];
        let mut keys = vec![];
        let mut deeper = vec![];
        if root.is_some() {
            for f in arr(c, "files").iter().filter_map(Value::as_str).take(MAX_FILES * 2) {
                match file(f) {
                    Some((rel, _)) if !files.contains(&rel) && files.len() < MAX_FILES => {
                        files.push(rel);
                        st.files += 1;
                    }
                    Some(_) => {}
                    None => st.dropped_files += 1,
                }
            }
            for k in arr(c, "key").iter().take(MAX_KEYS * 2) {
                let line = num(k, "line");
                match file(&text(k, "file", 300)) {
                    Some((rel, n)) if line >= 1 && (line as usize) <= n && keys.len() < MAX_KEYS => {
                        keys.push(Key { symbol: text(k, "symbol", 80), file: rel, line, why: text(k, "why", 120) });
                        st.keys += 1;
                    }
                    _ => st.dropped_keys += 1,
                }
            }
            for d in arr(c, "deeper").iter().take(MAX_DEEPER * 2) {
                let (start, end) = (num(d, "start"), num(d, "end"));
                let title = text(d, "title", 80);
                match file(&text(d, "file", 300)) {
                    Some((rel, n)) if !title.is_empty() && start >= 1 && start <= end && (end as usize) <= n && deeper.len() < MAX_DEEPER => {
                        deeper.push(Deeper { title, file: Some(rel), start, end, explain: text(d, "explain", 200) });
                        st.deeper += 1;
                    }
                    _ => st.dropped_deeper += 1,
                }
            }
            // A part of the code with no file left is not something the tour can show.
            if files.is_empty() && keys.is_empty() {
                st.dropped_components += 1;
                continue;
            }
            // Its key files count as its files.
            for k in &keys {
                if !files.contains(&k.file) {
                    files.push(k.file.clone());
                }
            }
        } else {
            for d in arr(c, "deeper").iter().take(MAX_DEEPER) {
                let title = text(d, "title", 80);
                if !title.is_empty() {
                    deeper.push(Deeper { title, file: None, start: 0, end: 0, explain: text(d, "explain", 200) });
                }
            }
        }
        if comps.len() >= MAX_COMPONENTS {
            st.dropped_components += 1;
            continue;
        }
        let taken: Vec<String> = comps.iter().map(|c| c.id.clone()).collect();
        let raw = text(c, "id", 60);
        let id = unique_id(&raw, &name, &taken);
        ids.push((raw, id.clone()));
        comps.push(Component { id, name, role: text(c, "role", 160), files, key: keys, deeper });
    }
    st.components = comps.len();
    if comps.len() < MIN_COMPONENTS {
        return Err(format!("only {} usable parts", comps.len()));
    }
    let resolve = |raw: &str| -> Option<String> {
        let raw = raw.trim();
        ids.iter().find(|(r, _)| r == raw).map(|(_, id)| id.clone()).or_else(|| comps.iter().find(|c| c.id == raw || c.name.eq_ignore_ascii_case(raw)).map(|c| c.id.clone()))
    };
    let mut flows: Vec<Flow> = arr(v, "flows")
        .iter()
        .filter_map(|f| {
            let (from, to) = (resolve(&text(f, "from", 60))?, resolve(&text(f, "to", 60))?);
            (from != to).then(|| Flow { from, to, label: text(f, "label", 40), order: num(f, "order") })
        })
        .take(24)
        .collect();
    flows.sort_by_key(|f| f.order);
    let mut order: Vec<String> = vec![];
    for id in arr(v, "order").iter().filter_map(Value::as_str).filter_map(resolve) {
        if !order.contains(&id) {
            order.push(id);
        }
    }
    for c in &comps {
        if !order.contains(&c.id) {
            order.push(c.id.clone());
        }
    }
    let questions = arr(v, "questions")
        .iter()
        .filter_map(|q| {
            let component = resolve(&text(q, "component", 60))?;
            let (qt, expect) = (text(q, "q", 200), text(q, "expect", 300));
            (!qt.is_empty()).then_some(Question { component, q: qt, expect })
        })
        .take(MAX_COMPONENTS * 2)
        .collect();
    Ok((Map { summary: text(v, "summary", 300), components: comps, flows, order, questions }, st))
}

/// A code map from Codex's answer, verified against the files under `root`.
pub fn verify(root: &Path, answer: &str) -> Result<(Map, Stats), String> {
    let v = first_object(answer).ok_or("no JSON in the answer")?;
    build(&v, Some(root))
}

/// A topic tour's concept map (no files): problem, core idea, mechanism, example.
pub fn topic_map(v: &Value) -> Option<Map> {
    build(v, None).ok().map(|(m, _)| m)
}

/// What Codex is asked (read-only, in the repository).
pub fn prompt() -> String {
    format!(
        r#"Read this repository and map its architecture so a person can be taught it, from the entry point along the data flow. Do not change any file. Do not read or quote secrets (.env files, keys, credentials).
Reply with ONE JSON object only, no prose, no code fences:
{{"summary":"what the system does, at most 300 characters","components":[{{"id":"short-id","name":"at most 48 characters","role":"what it does and why it exists, at most 160 characters","files":["paths relative to the repository root"],"key":[{{"symbol":"function or type","file":"relative path","line":123,"why":"why it matters, at most 120 characters"}}],"deeper":[{{"title":"a function or mechanism worth a closer look","file":"relative path","start":10,"end":60,"explain":"what happens there, at most 200 characters"}}]}}],"flows":[{{"from":"component id","to":"component id","label":"what moves, a few words","order":1}}],"order":["component ids in teaching order: entry point first, then along the data flow"],"questions":[{{"component":"component id","q":"a check question that needs reasoning (why, what if, what would break), not recall","expect":"what a good answer contains"}}]}}
Rules: 3 to {MAX} components. Every file must exist; every line number must be the 1-based line where that symbol is defined or the range starts. Up to 4 key symbols and 2 deeper items per component. One question per component."#,
        MAX = MAX_COMPONENTS
    )
}

/// `codex exec` arguments for a map: read-only sandbox, events on stdout (`--json`, counted for progress), the last
/// message to `answer`. Run in Robin's own Codex home (agents.rs), in the repository.
pub fn codex_args(answer: &Path) -> Vec<String> {
    vec![
        "exec".into(),
        "--json".into(),
        "--sandbox".into(),
        "read-only".into(),
        "--skip-git-repo-check".into(),
        "-o".into(),
        answer.to_string_lossy().into_owned(),
        prompt(),
    ]
}

// MARK: cache

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// `~/Library/Caches/Robin/codemaps`.
pub fn cache_dir(home: &Path) -> PathBuf {
    home.join("Library/Caches/Robin/codemaps")
}

/// The cached map of `root` at commit `head`: `<sha256(root)>-<head>.json`. A dirty worktree uses its HEAD's map.
pub fn cache_path(home: &Path, root: &Path, head: &str) -> PathBuf {
    use sha2::Digest;
    let h = hex(&sha2::Sha256::digest(root.to_string_lossy().as_bytes()));
    let head: String = head.chars().filter(char::is_ascii_hexdigit).take(64).collect();
    cache_dir(home).join(format!("{h}-{head}.json"))
}

/// Writes the map (dir 0700, file 0600, written whole then renamed).
pub fn save(path: &Path, map: &Map) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec(map).map_err(std::io::Error::other)?;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    std::io::Write::write_all(&mut f, &body)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, path)
}

/// The cached map, verified again (files may have changed since).
pub fn load(path: &Path, root: &Path) -> Option<Map> {
    let t = std::fs::read_to_string(path).ok()?;
    verify(root, &t).ok().map(|(m, _)| m)
}

// MARK: git (blocking: call off the loop)

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let o = std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    o.status.success().then_some(o.stdout)
}

/// The commit checked out in `root`.
pub fn head(root: &Path) -> Option<String> {
    let h = String::from_utf8(git(root, &["rev-parse", "HEAD"])?).ok()?.trim().to_string();
    (h.len() >= 40 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
}

/// How many files git tracks in `root` (the size of the job).
pub fn count_files(root: &Path) -> u32 {
    git(root, &["ls-files", "-z"]).map_or(0, |o| o.iter().filter(|b| **b == 0).count() as u32)
}

// MARK: which code

/// What the user pointed at.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// "Explain your code": Robin's own repository.
    Robin,
    /// "Explain this project": the project in front.
    Front,
    /// "Explain the notchling code", "how does notchling work".
    Named(String),
}

/// The folder (or a file's folder, for a file) and up, under `home` but never `home` itself: the first with `.git`.
/// Never a whole personal folder (~/Desktop, ~/Documents, ~/Downloads).
pub fn git_root(path: &Path, home: &Path) -> Option<PathBuf> {
    let p = std::fs::canonicalize(path).ok()?;
    let home = std::fs::canonicalize(home).ok().filter(|h| h.parent().is_some())?;
    let start = if p.is_dir() { p } else { p.parent()?.to_path_buf() };
    let root = start.ancestors().take_while(|a| a.starts_with(&home) && *a != home.as_path()).find(|a| a.join(".git").exists())?.to_path_buf();
    let broad = ["Desktop", "Documents", "Downloads"].iter().any(|d| root == home.join(d));
    (!broad).then_some(root)
}

/// Robin's own repository: `ROBIN_REPO`, else `robin_repo:` in `~/Robin/teach.md`, else up from the daemon's own
/// binary to a folder with `.git` and `crates/robind`.
pub fn robin_repo(env: Option<&str>, teach_md: Option<&str>, exe: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let expand = |s: &str| -> PathBuf {
        let s = s.trim().trim_matches('`').trim_matches('"');
        match s.strip_prefix("~/") {
            Some(r) => home.join(r),
            None => PathBuf::from(s),
        }
    };
    let is_repo = |p: &Path| p.join(".git").exists() && p.join("crates/robind").is_dir();
    if let Some(p) = env.filter(|e| !e.trim().is_empty()).map(expand).filter(|p| p.is_dir()) {
        return std::fs::canonicalize(p).ok();
    }
    let from_md = teach_md.and_then(|md| {
        md.lines().find_map(|l| {
            let l = l.trim().trim_start_matches(['-', '*']).trim();
            l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("robin_repo")).map(|(_, v)| expand(v))
        })
    });
    if let Some(p) = from_md.filter(|p| p.is_dir()) {
        return std::fs::canonicalize(p).ok();
    }
    let exe = std::fs::canonicalize(exe?).ok()?;
    exe.ancestors().find(|a| is_repo(a)).map(Path::to_path_buf)
}

/// The git projects among `folders` whose folder name is `name` (word for word: "notchling web" is
/// `notchling-web`), git folders first, then shallower. Not under `~/Library` or a hidden folder. At most 4.
pub fn candidates(name: &str, folders: &[(PathBuf, bool)], home: &Path) -> Vec<PathBuf> {
    let q: Vec<String> = folder_words(name).into_iter().filter(|w| !matches!(w.as_str(), "the" | "my" | "code" | "project" | "repo" | "codebase")).collect();
    if q.is_empty() {
        return vec![];
    }
    let mut hits: Vec<(bool, usize, &PathBuf)> = folders
        .iter()
        .filter(|(p, _)| {
            let rel = p.strip_prefix(home).unwrap_or(p);
            !rel.starts_with("Library") && !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        })
        .filter(|(p, _)| {
            let f = folder_words(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            !f.is_empty() && (f == q || f.concat() == q.concat())
        })
        .map(|(p, git)| (*git, p.components().count(), p))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    // A git project hides plain folders of the same name.
    if hits.first().is_some_and(|h| h.0) {
        hits.retain(|h| h.0);
    }
    hits.into_iter().take(4).map(|h| h.2.clone()).collect()
}

/// The project in front: the git root of the front window's document (a file, or a terminal's folder), else a part
/// of the window title that names exactly one project ("main.rs — robin").
pub fn front_root(doc: Option<&str>, title: Option<&str>, folders: &[(PathBuf, bool)], home: &Path) -> Vec<PathBuf> {
    if let Some(d) = doc.filter(|d| !d.is_empty()) {
        let path = d.strip_prefix("file://").map(crate::teach::pct_decode).unwrap_or_else(|| d.to_string());
        if let Some(r) = git_root(Path::new(&path), home) {
            return vec![r];
        }
    }
    let Some(title) = title else { return vec![] };
    let mut found: Vec<PathBuf> = vec![];
    for part in title.split(['\u{2014}', '\u{2013}', '|', ':']).flat_map(|p| p.split(" - ")).map(str::trim).filter(|p| !p.is_empty()) {
        for c in candidates(part, folders, home).into_iter().filter(|c| c.join(".git").exists()) {
            if !found.contains(&c) {
                found.push(c);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("src/net")).unwrap();
        std::fs::write(r.join("src/main.rs"), "fn main() {\n    run();\n}\nfn run() {}\n").unwrap();
        std::fs::write(r.join("src/net/ws.rs"), (1..=50).map(|i| format!("// line {i}\n")).collect::<String>()).unwrap();
        std::fs::write(r.join("src/secret_keys.rs"), "x\n").unwrap();
        std::fs::write(r.join(".env"), "TOKEN=1\n").unwrap();
        d
    }

    fn answer() -> String {
        json!({
            "summary": "A daemon.",
            "components": [
                {"id": "Entry Point", "name": "Entry", "role": "starts it", "files": ["src/main.rs", "src/missing.rs"],
                 "key": [{"symbol": "main", "file": "src/main.rs", "line": 1, "why": "start"}, {"symbol": "ghost", "file": "src/main.rs", "line": 99, "why": "x"}],
                 "deeper": [{"title": "run", "file": "src/main.rs", "start": 4, "end": 4, "explain": "runs"}, {"title": "bad", "file": "src/main.rs", "start": 3, "end": 40, "explain": "x"}]},
                {"id": "net", "name": "Network", "role": "talks", "files": ["./src/net/ws.rs", "../outside.rs", ".env", "src/secret_keys.rs"],
                 "key": [{"symbol": "connect", "file": "src/net/ws.rs", "line": 50, "why": "opens"}]},
                {"id": "ghost", "name": "Ghost", "role": "not there", "files": ["nope/x.rs"], "key": []}
            ],
            "flows": [{"from": "Entry Point", "to": "net", "label": "starts", "order": 1}, {"from": "net", "to": "ghost", "label": "x", "order": 2}],
            "order": ["net", "Entry Point", "ghost"],
            "questions": [{"component": "net", "q": "Why a socket?", "expect": "push"}, {"component": "ghost", "q": "x", "expect": "y"}]
        })
        .to_string()
    }

    #[test]
    fn verify_keeps_only_real_files_and_lines() {
        let d = repo();
        let (m, st) = verify(d.path(), &format!("Here it is:\n```json\n{}\n```", answer())).unwrap();
        assert_eq!(m.components.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["entry_point", "net"]);
        assert_eq!(m.components[0].files, vec!["src/main.rs"]);
        assert_eq!(m.components[0].key.len(), 1, "a line past the end is dropped");
        assert_eq!(m.components[0].deeper.len(), 1, "a range past the end is dropped");
        assert_eq!(m.components[1].files, vec!["src/net/ws.rs"], "no parent dirs, hidden files or secret names");
        assert_eq!(m.order, vec!["net", "entry_point"]);
        assert_eq!(m.flows, vec![Flow { from: "entry_point".into(), to: "net".into(), label: "starts".into(), order: 1 }]);
        assert_eq!(m.questions.len(), 1);
        assert_eq!((st.components, st.dropped_components), (2, 1));
        assert!(st.dropped_files >= 4 && st.dropped_keys == 1 && st.dropped_deeper == 1, "{st:?}");
    }

    #[test]
    fn a_map_with_fewer_than_two_parts_is_refused() {
        let d = repo();
        let one = json!({"components": [{"id": "a", "name": "A", "files": ["src/main.rs"]}, {"id": "b", "name": "B", "files": [".env"]}]}).to_string();
        assert!(verify(d.path(), &one).is_err());
        assert!(verify(d.path(), "no json at all").is_err());
    }

    #[test]
    fn a_symlink_out_of_the_repo_is_refused() {
        let d = repo();
        let out = tempfile::tempdir().unwrap();
        std::fs::write(out.path().join("lib.rs"), "x\n").unwrap();
        std::os::unix::fs::symlink(out.path().join("lib.rs"), d.path().join("src/lib.rs")).unwrap();
        assert_eq!(repo_file(d.path(), "src/lib.rs"), None);
        assert!(repo_file(d.path(), "src/main.rs").is_some());
        assert_eq!(repo_file(d.path(), "/etc/hosts"), None);
        assert_eq!(repo_file(d.path(), ".git/config"), None);
    }

    #[test]
    fn the_cache_is_private_per_repo_and_commit_and_verified_on_load() {
        use std::os::unix::fs::PermissionsExt;
        let d = repo();
        let home = tempfile::tempdir().unwrap();
        let (m, _) = verify(d.path(), &answer()).unwrap();
        let p = cache_path(home.path(), d.path(), "0123456789abcdef0123456789abcdef01234567");
        assert!(p.file_name().unwrap().to_string_lossy().ends_with("-0123456789abcdef0123456789abcdef01234567.json"));
        assert_ne!(p, cache_path(home.path(), Path::new("/other"), "0123456789abcdef0123456789abcdef01234567"));
        save(&p, &m).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(p.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(load(&p, d.path()), Some(m));
        // A file gone since: dropped on load; the map still holds with 2 parts left? Here it does not.
        std::fs::remove_file(d.path().join("src/net/ws.rs")).unwrap();
        assert_eq!(load(&p, d.path()), None);
    }

    #[test]
    fn robin_repo_from_env_then_teach_md_then_the_binary() {
        let home = tempfile::tempdir().unwrap();
        let r = home.path().join("code/robin");
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("crates/robind")).unwrap();
        std::fs::create_dir_all(r.join("target/debug")).unwrap();
        std::fs::write(r.join("target/debug/robind"), "").unwrap();
        let other = home.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        let c = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(robin_repo(Some(other.to_str().unwrap()), None, None, home.path()), Some(c(&other)));
        assert_eq!(robin_repo(None, Some("voice: on\nrobin_repo: ~/other\n"), None, home.path()), Some(c(&other)));
        assert_eq!(robin_repo(Some(""), Some("x: y"), Some(&r.join("target/debug/robind")), home.path()), Some(c(&r)));
        assert_eq!(robin_repo(None, None, Some(&other), home.path()), None);
    }

    #[test]
    fn front_root_from_a_document_a_terminal_folder_or_the_title() {
        let home = tempfile::tempdir().unwrap();
        let h = std::fs::canonicalize(home.path()).unwrap();
        let r = h.join("Desktop/open/robin");
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join("src/a.rs"), "x").unwrap();
        let n = h.join("projects/notchling-web");
        std::fs::create_dir_all(n.join(".git")).unwrap();
        let folders = vec![(r.clone(), true), (n.clone(), true), (h.join("Desktop/open"), false)];
        assert_eq!(front_root(Some(&format!("file://{}/src/a.rs", r.display())), None, &folders, &h), vec![r.clone()]);
        assert_eq!(front_root(Some(r.join("src").to_str().unwrap()), None, &folders, &h), vec![r.clone()], "a terminal's folder");
        assert_eq!(front_root(None, Some("a.rs \u{2014} robin"), &folders, &h), vec![r.clone()]);
        assert_eq!(front_root(None, Some("Notchling Web - index.ts"), &folders, &h), vec![n.clone()]);
        assert!(front_root(None, Some("Untitled"), &folders, &h).is_empty());
        // A file loose on the Desktop names no project.
        std::fs::write(h.join("Desktop/loose.rs"), "x").unwrap();
        assert!(front_root(Some(h.join("Desktop/loose.rs").to_str().unwrap()), None, &folders, &h).is_empty());
    }

    #[test]
    fn candidates_match_whole_folder_names_and_report_ties() {
        let home = Path::new("/h");
        let f = |p: &str, g: bool| (PathBuf::from(p), g);
        let folders = vec![f("/h/Desktop/api", true), f("/h/code/api", true), f("/h/Desktop/robin", true), f("/h/Desktop/robin-old", false), f("/h/Library/robin", true), f("/h/Documents/notes", false)];
        assert_eq!(candidates("the robin code", &folders, home), vec![PathBuf::from("/h/Desktop/robin")]);
        assert_eq!(candidates("api", &folders, home).len(), 2, "two equally good: the caller asks");
        assert!(candidates("rob", &folders, home).is_empty());
    }

    #[test]
    fn topic_maps_have_no_files() {
        let v = json!({"components": [{"id": "problem", "name": "The problem", "role": "r", "files": ["/etc/passwd"], "deeper": [{"title": "t", "explain": "e"}]}, {"id": "idea", "name": "Core idea", "role": "r"}], "order": ["problem", "idea"]});
        let m = topic_map(&v).unwrap();
        assert!(m.components.iter().all(|c| c.files.is_empty()));
        assert_eq!(m.components[0].deeper[0].file, None);
        assert!(topic_map(&json!({"components": [{"name": "one"}]})).is_none());
    }

    #[test]
    fn the_prompt_and_args_are_read_only_and_ask_for_one_object() {
        let a = codex_args(Path::new("/c/x.raw"));
        assert_eq!(&a[..5], ["exec", "--json", "--sandbox", "read-only", "--skip-git-repo-check"]);
        assert_eq!(&a[5..7], ["-o", "/c/x.raw"]);
        assert!(a[7].contains("ONE JSON object") && a[7].contains("Do not change any file"));
    }
}
