//! Index of installed .app bundles.
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

const RESCAN_MIN: Duration = Duration::from_secs(60);

/// Lowercase, one Unicode form (the file system may give an accent as its own character), drop ".app", drop punctuation,
/// collapse spaces.
pub fn normalize(s: &str) -> String {
    if s.is_ascii() {
        let (name, suffix) = s.split_at(s.len().saturating_sub(4));
        let text = if suffix.eq_ignore_ascii_case(".app") { name } else { s };
        let mut out = String::with_capacity(text.len());
        let mut space = false;
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() {
                if space {
                    out.push(' ');
                    space = false;
                }
                out.push(byte.to_ascii_lowercase() as char);
            } else if char::from(byte).is_whitespace() {
                space = !out.is_empty();
            }
        }
        return out;
    }
    let lower: String = s.to_lowercase().nfc().collect();
    let lower = lower.strip_suffix(".app").unwrap_or(&lower);
    let cleaned: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Names people use that are no part of the app's own.
const KNOWN_AS: &[(&str, &str)] =
    &[("vs code", "visual studio code"), ("vscode", "visual studio code"), ("imessage", "messages"), ("system preferences", "system settings")];
/// Words around a name that are not in it: "the Mail app", "Apple Notes", "MS Teams".
const NAME_LEADS: &[&str] = &["the ", "apple ", "ms "];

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

    /// The names its file gives it, normalized: "Microsoft Outlook" is also Outlook, and Zoom's bundle is "zoom.us.app".
    fn file_names(&self) -> Vec<String> {
        let short = if self.norm == "zoomus" { Some("zoom") } else { self.norm.strip_prefix("microsoft ") };
        std::iter::once(self.norm.as_str()).chain(short).map(String::from).collect()
    }
}

/// For each entry the names of its file and those it has while it runs ("iTerm" runs as "iTerm2", Calendar as "Kalender" on
/// a German Mac), normalized.
type Names = Arc<OnceLock<Vec<Vec<String>>>>;

fn read_names(entries: &[AppEntry]) -> Vec<Vec<String>> {
    let languages = bundle::preferred_languages();
    entries
        .iter()
        .map(|e| {
            let mut names = e.file_names();
            for n in bundle::running_names(&e.path, &languages).iter().map(|n| normalize(n)) {
                if !n.is_empty() && !names.contains(&n) {
                    names.push(n);
                }
            }
            names
        })
        .collect()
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
    names: Names,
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
        let names = entries.iter().map(AppEntry::file_names).collect::<Vec<_>>();
        Self { entries, roots: vec![], last_scan: None, names: Arc::new(names.into()) }
    }

    pub fn scan(roots: Vec<PathBuf>) -> Self {
        let mut s = Self { entries: vec![], roots, last_scan: None, names: Names::default() };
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
        self.names = Names::default();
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

    /// As if the last scan was long ago.
    #[cfg(test)]
    pub fn age(&mut self) {
        self.last_scan = None;
    }

    pub fn exact(&self, norm: &str) -> Option<&AppEntry> {
        self.entries.iter().find(|e| e.norm == norm)
    }

    /// Reads the names the apps have while they run on another thread: it takes a few hundred ms.
    pub fn read_names_ahead(&self) {
        let (names, entries) = (self.names.clone(), self.entries.clone());
        std::thread::spawn(move || names.get_or_init(|| read_names(&entries)).len());
    }

    fn names(&self) -> &[Vec<String>] {
        self.names.get_or_init(|| read_names(&self.entries))
    }

    /// When the apps were last read from disk.
    pub fn scanned(&self) -> Option<Instant> {
        self.last_scan
    }

    /// The installed apps a person means by `name`, by the names of their files: the app of that name, else the one that
    /// runs as it, else each with those words in its name ("Chrome", "Photoshop").
    pub fn meant(&self, name: &str) -> Vec<String> {
        let said = normalize(name);
        let said = KNOWN_AS.iter().find(|(n, _)| *n == said).map_or(said.as_str(), |(_, n)| n);
        let short = NAME_LEADS.iter().find_map(|l| said.strip_prefix(l)).unwrap_or(said);
        let short = short.strip_suffix(" app").unwrap_or(short);
        if short.is_empty() {
            return vec![];
        }
        let files = |test: &dyn Fn(&AppEntry) -> bool| self.entries.iter().filter(|e| test(e)).map(|e| e.name.clone()).collect::<Vec<_>>();
        for name in [said, short] {
            let mut found = files(&|e| e.file_names().iter().any(|n| n == name));
            if found.is_empty() {
                found = self.named(|n| n == name);
            }
            if !found.is_empty() {
                return found;
            }
        }
        files(&|e| format!(" {} ", e.norm).contains(&format!(" {short} ")))
    }

    /// `name` is an installed app's, by its file or as it is called while it runs.
    pub fn has(&self, name: &str) -> bool {
        let name = normalize(name);
        !self.named(|n| n == name).is_empty()
    }

    /// Both names are one app's.
    pub fn same(&self, a: &str, b: &str) -> bool {
        let (na, nb) = (normalize(a), normalize(b));
        a.to_lowercase() == b.to_lowercase() || !na.is_empty() && na == nb || self.names().iter().any(|n| n.contains(&na) && n.contains(&nb))
    }

    /// The apps one of whose normalized names passes `test`, by the names of their files.
    pub fn named(&self, test: impl Fn(&str) -> bool) -> Vec<String> {
        self.entries.iter().zip(self.names()).filter(|(_, names)| names.iter().any(|n| test(n))).map(|(e, _)| e.name.clone()).collect()
    }

    /// `text` holds the whole name of an app that is one product. Apple's apps have plain words for names: "mail" and
    /// "calendar" may as well be another maker's.
    pub fn names_a_product(&self, text: &str) -> bool {
        let words = format!(" {text} ");
        self.entries.iter().filter(|e| !e.path.starts_with("/System")).flat_map(AppEntry::file_names).any(|n| words.contains(&format!(" {n} ")))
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
        let mut starts = self.entries.iter().filter(|e| e.norm.strip_prefix(norm).is_some_and(|rest| rest.starts_with(' ')));
        if let Some(e) = starts.next() {
            return starts.next().is_none().then_some(e);
        }
        let mut ends = self.entries.iter().filter(|e| e.norm.strip_suffix(norm).is_some_and(|rest| rest.ends_with(' ')));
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

/// What macOS calls an app while it runs, read the way the settings window does for its list of apps.
#[cfg(target_os = "macos")]
mod bundle {
    use std::ffi::{c_char, c_void, CStr};
    use std::path::Path;
    use std::ptr::null;

    type Ref = *const c_void;
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(r: Ref);
        fn CFGetTypeID(r: Ref) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Ref;
        fn CFStringGetCString(s: Ref, buf: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFURLCreateFromFileSystemRepresentation(alloc: Ref, bytes: *const u8, len: isize, dir: u8) -> Ref;
        fn CFBundleCreate(alloc: Ref, url: Ref) -> Ref;
        fn CFBundleGetInfoDictionary(bundle: Ref) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFBundleCopyLocalizedStringForLocalizations(bundle: Ref, key: Ref, value: Ref, table: Ref, languages: Ref) -> Ref;
        fn CFLocaleCopyPreferredLanguages() -> Ref;
    }

    /// A CoreFoundation object this code owns. It may be null.
    pub struct Owned(Ref);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a create or copy function returned it and nothing else releases it.
                unsafe { CFRelease(self.0) }
            }
        }
    }

    fn string(s: &str) -> Owned {
        // SAFETY: `s` is valid UTF-8 of that length and is copied.
        Owned(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
    }

    /// # Safety
    /// `r` is null or a live CoreFoundation object.
    unsafe fn text(r: Ref) -> Option<String> {
        if r.is_null() || CFGetTypeID(r) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0 as c_char; 1024];
        (CFStringGetCString(r, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0).then(|| CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }

    pub fn preferred_languages() -> Owned {
        // SAFETY: takes nothing and returns an array the caller owns.
        Owned(unsafe { CFLocaleCopyPreferredLanguages() })
    }

    #[cfg(test)]
    pub fn languages(tags: &[&str]) -> Owned {
        extern "C" {
            static kCFTypeArrayCallBacks: c_void;
            fn CFArrayCreate(alloc: Ref, values: *const Ref, count: isize, callbacks: Ref) -> Ref;
        }
        let tags: Vec<Owned> = tags.iter().map(|t| string(t)).collect();
        let refs: Vec<Ref> = tags.iter().map(|t| t.0).collect();
        // SAFETY: the array copies the pointers and retains the strings.
        Owned(unsafe { CFArrayCreate(null(), refs.as_ptr(), refs.len() as isize, &raw const kCFTypeArrayCallBacks) })
    }

    /// The display and bundle names of the app at `app`, as in its Info.plist and in the first of `languages` it has.
    pub fn running_names(app: &Path, languages: &Owned) -> Vec<String> {
        use std::os::unix::ffi::OsStrExt;
        let path = app.as_os_str().as_bytes();
        let mut names = vec![];
        // SAFETY: every object is checked for null before use and lives in an `Owned` until the end of its scope. What
        // the info dictionary returns belongs to the bundle, which outlives it here.
        unsafe {
            let url = Owned(CFURLCreateFromFileSystemRepresentation(null(), path.as_ptr(), path.len() as isize, 1));
            let bundle = Owned(if url.0.is_null() { null() } else { CFBundleCreate(null(), url.0) });
            if bundle.0.is_null() || languages.0.is_null() {
                return names;
            }
            let info = CFBundleGetInfoDictionary(bundle.0);
            let table = string("InfoPlist");
            for key in ["CFBundleDisplayName", "CFBundleName"] {
                let k = string(key);
                let plain = if info.is_null() { null() } else { CFDictionaryGetValue(info, k.0) };
                let localized = Owned(CFBundleCopyLocalizedStringForLocalizations(bundle.0, k.0, plain, table.0, languages.0));
                // The key itself: the app has no such name.
                names.extend(text(localized.0).filter(|n| n != key));
                names.extend(text(plain));
            }
        }
        names
    }
}

/// Only robin-relay runs elsewhere, and it knows no apps.
#[cfg(not(target_os = "macos"))]
mod bundle {
    pub fn preferred_languages() {}
    pub fn running_names(_: &std::path::Path, _: &()) -> Vec<String> {
        vec![]
    }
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
    fn lookup_cost_loose_keeps_word_boundaries_and_prefix_priority() {
        let index = AppIndex::from_entries(
            [
                "/Fake/Studio Aster.app",
                "/Fake/Aster Studio.app",
                "/Fake/Asterix.app",
                "/Fake/Deep Bronze.app",
                "/Fake/Bronze Lab.app",
                "/Fake/Bronze Tools.app",
            ]
            .into_iter()
            .map(|path| AppEntry::new(path.into(), None))
            .collect(),
        );
        for (target, expected) in [
            ("aster", Some("Aster Studio")),
            ("aster ", None),
            ("bronze", None), // Two prefixes block the unique suffix.
            ("lab", Some("Bronze Lab")),
            ("ab", None),
        ] {
            assert_eq!(index.loose(target).map(|entry| entry.name.as_str()), expected, "{target:?}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn scan_uses_the_app_filename_without_macos() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("File Name.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleName</key><string>Bundle Name</string></dict></plist>"#;
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();

        let index = AppIndex::scan(vec![dir.path().into()]);
        assert_eq!(index.entries().len(), 1);
        assert_eq!(index.entries()[0].path, app);
        assert!(index.has("file name"));
        assert!(!index.has("bundle name"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_is_known_by_the_name_it_runs_under() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("iTerm.app");
        std::fs::create_dir_all(app.join("Contents/Resources/de.lproj")).unwrap();
        let plist = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleName</key><string>iTerm2</string></dict></plist>";
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        std::fs::write(app.join("Contents/Resources/de.lproj/InfoPlist.strings"), "\"CFBundleDisplayName\" = \"Endger\u{e4}t\";").unwrap();
        // The languages of this Mac: whichever they are, the name in Info.plist counts.
        let i = AppIndex::scan(vec![dir.path().into()]);
        assert!(i.has("iTerm2") && i.has("iterm") && !i.has("iTerm3"));
        assert!(i.same("iTerm2", "iTerm") && !i.same("iTerm2", "Notes"));
        let german = bundle::languages(&["de"]);
        assert_eq!(bundle::running_names(&app, &german), ["Endger\u{e4}t", "iTerm2", "iTerm2"]);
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
