//! Index of installed .app bundles.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const RESCAN_MIN: Duration = Duration::from_secs(60);

/// Lowercase, drop ".app", drop punctuation, collapse spaces.
pub fn normalize(s: &str) -> String {
    let lower = s.to_lowercase();
    let lower = lower.strip_suffix(".app").unwrap_or(&lower);
    let cleaned: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub norm: String,
    pub path: PathBuf,
    /// None = not read yet, Some(None) = unreadable.
    pub bundle_id: Option<Option<String>>,
}

impl AppEntry {
    pub fn new(path: PathBuf, bundle_id: Option<&str>) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().trim_end_matches(".app").to_string())
            .unwrap_or_default();
        let norm = normalize(&name);
        Self { name, norm, path, bundle_id: bundle_id.map(|b| Some(b.to_string())) }
    }
}

pub fn default_roots() -> Vec<PathBuf> {
    let mut v = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        // One app, not the folder: the rest of CoreServices is not for the user.
        PathBuf::from("/System/Library/CoreServices/Finder.app"),
    ];
    if let Some(h) = std::env::var_os("HOME") {
        v.push(PathBuf::from(h).join("Applications"));
    }
    v
}

pub struct AppIndex {
    entries: Vec<AppEntry>,
    roots: Vec<PathBuf>,
    last_scan: Option<Instant>,
}

fn apps_in(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "app") {
            out.push(p);
        }
    }
}

impl AppIndex {
    /// Fixed entries, never rescans (tests).
    pub fn from_entries(entries: Vec<AppEntry>) -> Self {
        Self { entries, roots: vec![], last_scan: None }
    }

    pub fn scan(roots: Vec<PathBuf>) -> Self {
        let mut s = Self { entries: vec![], roots, last_scan: None };
        s.rescan();
        s
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn entries(&self) -> &[AppEntry] {
        &self.entries
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn rescan(&mut self) {
        let mut paths = Vec::new();
        for r in &self.roots {
            if r.extension().is_some_and(|x| x == "app") {
                paths.extend(r.exists().then(|| r.clone()));
                continue;
            }
            apps_in(r, &mut paths);
            // "/Applications/*/": one level of subfolders (only for /Applications and ~/Applications)
            if r.ends_with("Applications") && !r.starts_with("/System") {
                if let Ok(rd) = std::fs::read_dir(r) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_dir() && p.extension().is_none_or(|x| x != "app") {
                            apps_in(&p, &mut paths);
                        }
                    }
                }
            }
        }
        let mut entries: Vec<AppEntry> = Vec::new();
        for p in paths {
            let e = AppEntry::new(p, None);
            if e.norm.is_empty() || entries.iter().any(|x| x.norm == e.norm) {
                continue;
            }
            entries.push(e);
        }
        self.entries = entries;
        self.last_scan = Some(Instant::now());
    }

    /// Rescan after a miss, at most every 60 s. Returns true if a rescan ran.
    pub fn maybe_rescan(&mut self) -> bool {
        if self.roots.is_empty() {
            return false;
        }
        if self.last_scan.is_some_and(|t| t.elapsed() < RESCAN_MIN) {
            return false;
        }
        self.rescan();
        true
    }

    pub fn exact(&self, norm: &str) -> Option<&AppEntry> {
        self.entries.iter().find(|e| e.norm == norm)
    }

    /// `name` is an installed app's own name, in any letter case.
    pub fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|e| e.name.to_lowercase() == name.to_lowercase())
    }

    /// Unique app whose name words start with the target words (whole words). When none does, the unique one whose
    /// name ends with them ("chrome" is Google Chrome, "settings" is System Settings).
    pub fn loose(&self, norm: &str) -> Option<&AppEntry> {
        // Zoom's bundle is "zoom.us.app".
        if norm == "zoom" {
            if let Some(e) = self.exact("zoomus") {
                return Some(e);
            }
        }
        let mut starts = self.entries.iter().filter(|e| e.norm.starts_with(&format!("{norm} ")));
        if let Some(e) = starts.next() {
            return starts.next().is_none().then_some(e);
        }
        let mut ends = self.entries.iter().filter(|e| e.norm.ends_with(&format!(" {norm}")));
        ends.next().filter(|_| ends.next().is_none())
    }

    pub fn bundle_id(&mut self, path: &Path) -> Option<String> {
        if let Some(e) = self.entries.iter_mut().find(|e| e.path == path) {
            if e.bundle_id.is_none() {
                e.bundle_id = Some(read_bundle_id(path));
            }
            return e.bundle_id.clone().flatten();
        }
        read_bundle_id(path)
    }
}

/// Minimal XML plist lookup.
pub fn parse_xml_bundle_id(xml: &str) -> Option<String> {
    let k = xml.find("<key>CFBundleIdentifier</key>")?;
    let rest = &xml[k + "<key>CFBundleIdentifier</key>".len()..];
    let s = rest.find("<string>")? + "<string>".len();
    let e = rest[s..].find("</string>")?;
    let id = rest[s..s + e].trim();
    (!id.is_empty()).then(|| id.to_string())
}

pub fn read_bundle_id(app: &Path) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    if let Ok(bytes) = std::fs::read(&plist) {
        if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<!DOCTYPE") {
            if let Some(id) = parse_xml_bundle_id(&String::from_utf8_lossy(&bytes)) {
                return Some(id);
            }
        }
    }
    let out = std::process::Command::new("plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize("Calculator.app"), "calculator");
        assert_eq!(normalize("  Google   Chrome! "), "google chrome");
        assert_eq!(normalize("Pixelmator Pro"), "pixelmator pro");
    }

    #[test]
    fn exact_and_loose() {
        let i = AppIndex::from_entries(vec![
            AppEntry::new("/A/Calculator.app".into(), None),
            AppEntry::new("/A/Calendar.app".into(), None),
            AppEntry::new("/A/System Settings.app".into(), None),
            AppEntry::new("/A/System Information.app".into(), None),
            AppEntry::new("/A/Google Chrome.app".into(), None),
        ]);
        assert!(i.exact("calculator").is_some());
        assert!(i.exact("calculatorcul").is_none());
        assert!(i.loose("cal").is_none());
        assert!(i.loose("google").is_some());
        assert!(i.loose("system").is_none());
        assert!(i.loose("system settings").is_none()); // exact only, not loose
        // the last words of a name, when only one app has them
        assert_eq!(i.loose("chrome").unwrap().name, "Google Chrome");
        assert_eq!(i.loose("settings").unwrap().name, "System Settings");
        assert!(i.loose("hrome").is_none());
        let i = AppIndex::from_entries(vec![
            AppEntry::new("/A/Microsoft Word.app".into(), None),
            AppEntry::new("/A/Other Word.app".into(), None),
            AppEntry::new("/A/zoom.us.app".into(), None),
        ]);
        assert!(i.loose("word").is_none(), "two apps");
        assert_eq!(i.loose("zoom").unwrap().name, "zoom.us");
    }

    #[test]
    fn finder_is_indexed_without_the_rest_of_its_folder() {
        let finder = default_roots().into_iter().find(|r| r.ends_with("Finder.app")).unwrap();
        if finder.exists() {
            let i = AppIndex::scan(vec![finder, "/nowhere/Gone.app".into()]);
            assert_eq!(i.entries().iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Finder"]);
        }
    }

    #[test]
    fn xml_plist() {
        let x = "<dict><key>CFBundleName</key><string>X</string><key>CFBundleIdentifier</key>\n<string>com.apple.calculator</string></dict>";
        assert_eq!(parse_xml_bundle_id(x).as_deref(), Some("com.apple.calculator"));
        assert_eq!(parse_xml_bundle_id("<dict></dict>"), None);
    }

    #[test]
    fn real_calculator_bundle_id() {
        let p = Path::new("/System/Applications/Calculator.app");
        if p.exists() {
            assert_eq!(read_bundle_id(p).as_deref(), Some("com.apple.calculator"));
        }
    }
}
