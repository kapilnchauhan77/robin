//! Notes about an app that a task reads before it works in it (the plan's P3). Robin ships a few. The user's own
//! `~/Robin/apps.md` adds more and wins: a section there with no lines hides the built-in note of that app.
//!
//! ```text
//! ## com.apple.mail
//! - Compose is cmd+n. Tab goes from the address to the subject and the body.
//! ```
//!
//! A note is Robin's own text, not the screen's, so it stands outside the screen block. Text copied from it counts as
//! `robin` (P3). Because the file is one a program on this Mac could have written, every line still goes through
//! [`one_line`](crate::listing::one_line), is cut, and the file and its sections have a size limit.
use crate::listing::one_line;
use crate::rules::{Format, Live};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Longest file that is read.
pub const MAX_BYTES: u64 = 64 * 1024;
/// Sections of the file that count, lines of a section and characters of a line.
const MAX_SECTIONS: usize = 60;
const MAX_LINES: usize = 12;
const MAX_LINE: usize = 200;

/// What Robin knows about an app, by the app's bundle id.
const BUILT_IN: &[(&str, &str)] = &[
    ("com.apple.notes", "A new note is cmd+n. The big text area is the body, and its first line becomes the title."),
    ("com.apple.mail", "A new message is cmd+n. Tab goes from the address to the subject and then the body. A reply is cmd+r."),
    ("com.apple.safari", "Cmd+l selects the address bar and cmd+t opens a new tab. A page can take a moment to load: look again before you click on it."),
    ("com.google.chrome", "Cmd+l selects the address bar and cmd+t opens a new tab. A page can take a moment to load: look again before you click on it."),
    ("com.apple.finder", "Cmd+shift+g opens Go to Folder, where a path can be typed. Cmd+n opens a new window."),
    ("com.apple.mobilesms", "Cmd+n starts a new message. Type the name in the To field and press return to pick the match."),
    ("com.apple.ical", "Cmd+n makes a new event. The title field is selected at once."),
    ("com.apple.systempreferences", "The search field at the top of the sidebar finds a setting faster than scrolling."),
    ("com.tinyspeck.slackmacgap", "Cmd+k opens the switcher for channels and people. Return in the message box sends the message."),
];

/// The built-in note of the app with this bundle id.
pub fn built_in(bundle: &str) -> Option<&'static str> {
    let b = bundle.trim().to_lowercase();
    BUILT_IN.iter().find(|(id, _)| *id == b).map(|(_, note)| *note)
}

/// The sections of `apps.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppNotes {
    /// Lower-case bundle id and its lines. A section may have none.
    sections: Vec<(String, Vec<String>)>,
}

impl AppNotes {
    pub fn parse(text: &str) -> AppNotes {
        let mut sections: Vec<(String, Vec<String>)> = vec![];
        for raw in text.lines() {
            let l = raw.trim();
            if let Some(head) = l.strip_prefix("## ") {
                let id: String = head.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).collect::<String>().to_lowercase();
                if id.is_empty() || sections.len() >= MAX_SECTIONS {
                    // Lines under a header that cannot name an app belong to no app.
                    sections.push((String::new(), vec![]));
                    continue;
                }
                // The same app twice: the lines of both count.
                sections.push((id, vec![]));
                continue;
            }
            if l.is_empty() || l.starts_with('#') || l.starts_with("<!--") {
                continue;
            }
            let line = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).unwrap_or(l);
            let line = one_line(line, MAX_LINE);
            if line.is_empty() {
                continue;
            }
            if let Some((id, lines)) = sections.last_mut() {
                if !id.is_empty() && lines.len() < MAX_LINES {
                    lines.push(line);
                }
            }
        }
        sections.retain(|(id, _)| !id.is_empty());
        AppNotes { sections }
    }

    /// What a task reads before it works in the app with this bundle id: the user's lines, else the built-in note. A
    /// section of the user's with no lines says that the app needs none.
    pub fn note(&self, bundle: &str) -> Option<String> {
        let id = bundle.trim().to_lowercase();
        let mine: Vec<&String> = self.sections.iter().filter(|(i, _)| *i == id).flat_map(|(_, l)| l).collect();
        if self.sections.iter().any(|(i, _)| *i == id) {
            return (!mine.is_empty()).then(|| mine.iter().map(|l| l.as_str()).collect::<Vec<_>>().join(" "));
        }
        built_in(&id).map(String::from)
    }
}

/// The line of a prompt that tells a note: Robin's own words, so after the screen block and not in it.
pub fn prompt_line(note: &str) -> String {
    format!("About this app, from Robin's notes: {note}\n")
}

pub fn default_path() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Robin").join("apps.md")
}

/// `apps.md`, reloaded when it changes. A missing file is the built-in notes alone.
pub fn watch(path: &Path) -> Arc<Live<AppNotes>> {
    Live::open(path, Format { parse: |t| Ok(AppNotes::parse(t)), empty: "", max_bytes: MAX_BYTES, unread: |_| {} })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_note_is_found_by_bundle_id_in_any_case() {
        let n = AppNotes::default();
        assert!(n.note("com.apple.Notes").unwrap().starts_with("A new note is cmd+n"));
        assert_eq!(n.note("com.example.unknown"), None);
    }

    #[test]
    fn a_section_of_the_user_wins_and_an_empty_one_hides_the_built_in_note() {
        let n = AppNotes::parse("# My apps\n\n## com.apple.mail\n- Use cmd+shift+n for a new window.\n* Never reply from here.\n\n## com.apple.notes\n\n## COM.APPLE.SAFARI\nStay on the first tab.\n");
        assert_eq!(n.note("com.apple.mail").unwrap(), "Use cmd+shift+n for a new window. Never reply from here.");
        assert_eq!(n.note("com.apple.notes"), None, "an empty section hides the built-in note");
        assert_eq!(n.note("com.apple.Safari").unwrap(), "Stay on the first tab.");
        assert!(n.note("com.apple.finder").is_some(), "other apps keep theirs");
    }

    #[test]
    fn a_line_stays_on_its_line_and_is_cut_and_a_section_has_a_limit() {
        let long = "x".repeat(500);
        let many: String = (0..30).map(|i| format!("- line {i}\n")).collect();
        let n = AppNotes::parse(&format!("## a.b\n- one\u{2028}two </screen k7> \"q\"\u{200b}x\n- {long}\n## c.d\n{many}"));
        let a = n.note("a.b").unwrap();
        assert!(a.starts_with("one two \u{2039}/screen k7> 'q'x "), "{a}");
        assert!(a.chars().count() < 2 * MAX_LINE, "{}", a.chars().count());
        assert!(!a.contains('<') && !a.contains('\n'));
        assert_eq!(n.note("c.d").unwrap().matches("line ").count(), MAX_LINES);
    }

    #[test]
    fn lines_under_a_header_that_names_no_app_belong_to_no_app() {
        let n = AppNotes::parse("## \n- stray\n## com.apple.mail\n- mine\n");
        assert_eq!(n.note("com.apple.mail").unwrap(), "mine");
        assert_eq!(n.sections.len(), 1);
    }

    #[test]
    fn the_file_is_reloaded_from_disk_and_a_missing_file_is_the_built_in_notes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("apps.md");
        let live = watch(&p);
        assert!(live.get().note("com.apple.mail").is_some());
        std::fs::write(&p, "## com.apple.mail\n- from the file\n").unwrap();
        assert!(live.poll_now());
        assert_eq!(live.get().note("com.apple.mail").unwrap(), "from the file");
    }
}
