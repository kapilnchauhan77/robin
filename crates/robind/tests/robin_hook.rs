//! The real `robin-hook` as the settings window runs it, with a HOME of its own.
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Home {
    dir: tempfile::TempDir,
    hook: PathBuf,
}

impl Home {
    /// The hook is inside `at`/Robin.app, relative to HOME.
    fn new(at: &str) -> Home {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().canonicalize().unwrap().join(at).join("Robin.app/Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        let hook = bin.join("robin-hook");
        std::fs::copy(env!("CARGO_BIN_EXE_robin-hook"), &hook).unwrap();
        Home { dir, hook }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(p)
    }
    fn put(&self, p: &str, text: &str) {
        std::fs::create_dir_all(self.path(p).parent().unwrap()).unwrap();
        std::fs::write(self.path(p), text).unwrap();
    }
    fn text(&self, p: &str) -> String {
        std::fs::read_to_string(self.path(p)).unwrap()
    }
    /// The exit code and what it printed.
    fn run(&self, args: &[&str]) -> (i32, String) {
        let o = Command::new(&self.hook).args(args).env_clear().env("HOME", self.path("")).output().unwrap();
        (o.status.code().unwrap(), String::from_utf8(o.stdout).unwrap())
    }
    fn status(&self) -> Value {
        let (code, out) = self.run(&["status", "--json"]);
        assert_eq!((code, out.lines().count()), (0, 1), "{out}");
        serde_json::from_str(&out).unwrap()
    }
    /// Every file and folder below HOME.
    fn files(&self) -> Vec<PathBuf> {
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                }
                out.push(p);
            }
        }
        let mut v = vec![];
        walk(&self.path(""), &mut v);
        v.sort();
        v
    }
}

const CLAUDE: &str = ".claude/settings.json";
const CODEX: &str = ".codex/config.toml";

#[test]
fn only_changes_one_file_and_status_follows() {
    let h = Home::new("Applications");
    let (claude, codex) = ("{\n  \"model\": \"x\"\n}\n", "model = \"y\"\nnotify = [\"/bin/echo\", \"done\"]\n");
    h.put(CLAUDE, claude);
    h.put(CODEX, codex);
    let before = h.files();
    assert_eq!(h.status(), json!({"claude": "off", "codex": "off", "can_install": true}));
    assert_eq!(h.files(), before, "status writes nothing");

    assert_eq!(h.run(&["install", "--only", "claude"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "on", "codex": "off", "can_install": true}));
    assert_eq!(h.text(CODEX), codex);
    let with_hook = h.text(CLAUDE);

    assert_eq!(h.run(&["install", "--only", "codex"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "on", "codex": "on", "can_install": true}));
    assert_eq!(h.text(CLAUDE), with_hook);
    // Already there: nothing to do, and that is a success.
    assert_eq!(h.run(&["install", "--only", "codex"]).0, 0);

    assert_eq!(h.run(&["uninstall", "--only", "claude"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "off", "codex": "on", "can_install": true}));
    assert_eq!(h.run(&["uninstall", "--only", "codex"]).0, 0);
    assert_eq!(h.text(CODEX), codex, "the user's own notify is back");
}

#[test]
fn files_that_are_missing_are_off_and_install_makes_them() {
    let h = Home::new("Applications");
    assert_eq!(h.status(), json!({"claude": "off", "codex": "off", "can_install": true}));
    assert!(!h.path(".claude").exists() && !h.path(".codex").exists());
    assert_eq!(h.run(&["install", "--only", "codex"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "off", "codex": "on", "can_install": true}));
    assert!(!h.path(".claude").exists());
    // Without --only, both, as before.
    assert_eq!(h.run(&["install"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "on", "codex": "on", "can_install": true}));
    assert_eq!(h.run(&["uninstall"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "off", "codex": "off", "can_install": true}));
}

#[test]
fn a_file_that_cannot_be_read_is_unreadable_and_left_alone() {
    let h = Home::new("Applications");
    h.put(CLAUDE, "{\"hooks\": ");
    h.put(CODEX, "notify = [\n");
    assert_eq!(h.status(), json!({"claude": "unreadable", "codex": "unreadable", "can_install": true}));
    for (cmd, ai) in [("install", "claude"), ("install", "codex"), ("uninstall", "claude"), ("uninstall", "codex")] {
        assert_eq!(h.run(&[cmd, "--only", ai]).0, 1, "{cmd} {ai}");
    }
    assert_eq!((h.text(CLAUDE), h.text(CODEX)), ("{\"hooks\": ".to_string(), "notify = [\n".to_string()));
    // Not text at all.
    std::fs::write(h.path(CLAUDE), [0xff, 0xfe]).unwrap();
    assert_eq!(h.status()["claude"], "unreadable");
    // One broken file does not stop the other, and does not fail it.
    h.put(CODEX, "");
    assert_eq!(h.run(&["install", "--only", "codex"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "unreadable", "codex": "on", "can_install": true}));
}

#[test]
fn a_hook_whose_app_was_moved_is_off_and_install_repairs_it() {
    // A quote in the path is written another way in Claude's command.
    let mut h = Home::new("it's/build");
    h.put(CODEX, "notify = [\"/bin/echo\", \"done\"]\n");
    assert_eq!(h.run(&["install"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "on", "codex": "on", "can_install": false}));

    std::fs::create_dir_all(h.path("Applications")).unwrap();
    std::fs::rename(h.path("it's/build/Robin.app"), h.path("Applications/Robin.app")).unwrap();
    h.hook = h.path("Applications/Robin.app/Contents/MacOS/robin-hook");
    assert_eq!(h.status(), json!({"claude": "off", "codex": "off", "can_install": true}));

    assert_eq!(h.run(&["install", "--only", "claude"]).0, 0);
    assert_eq!(h.run(&["install", "--only", "codex"]).0, 0);
    assert_eq!(h.status(), json!({"claude": "on", "codex": "on", "can_install": true}));
    assert!(!h.text(CLAUDE).contains("build") && !h.text(CODEX).contains("build"));
    // Taking a hook out works also when its program is gone.
    std::fs::rename(h.path("Applications/Robin.app"), h.path("Robin.app")).unwrap();
    h.hook = h.path("Robin.app/Contents/MacOS/robin-hook");
    assert_eq!((h.run(&["uninstall", "--only", "claude"]).0, h.run(&["uninstall", "--only", "codex"]).0), (0, 0));
    assert_eq!(h.text(CODEX), "notify = [\"/bin/echo\", \"done\"]\n");
}

#[test]
fn half_a_hook_is_off_and_install_completes_it() {
    let h = Home::new("Applications");
    assert_eq!(h.run(&["install", "--only", "claude"]).0, 0);
    let mut v: Value = serde_json::from_str(&h.text(CLAUDE)).unwrap();
    v["hooks"].as_object_mut().unwrap().remove("Stop");
    h.put(CLAUDE, &v.to_string());
    assert_eq!(h.status()["claude"], "off");
    assert_eq!(h.run(&["install", "--only", "claude"]).0, 0);
    assert_eq!(h.status()["claude"], "on");
}

#[test]
fn a_notify_that_robin_leaves_alone_is_off_and_fails() {
    let h = Home::new("Applications");
    // Valid for TOML, not a list: install skips it.
    h.put(CODEX, "notify = \"say done\"\n");
    assert_eq!(h.status()["codex"], "off");
    assert_eq!(h.run(&["install", "--only", "codex"]).0, 1);
    assert_eq!(h.text(CODEX), "notify = \"say done\"\n");
    assert_eq!(h.run(&["uninstall", "--only", "codex"]).0, 0, "it has no hook of Robin's");
}

#[test]
fn outside_applications_it_cannot_install() {
    let h = Home::new("Downloads");
    assert_eq!(h.status(), json!({"claude": "off", "codex": "off", "can_install": false}));
    assert_eq!(h.run(&["install", "--only", "claude"]).0, 1);
    assert!(!h.path(".claude").exists());
}

#[test]
fn only_needs_a_known_name() {
    let h = Home::new("Applications");
    let before = h.files();
    assert_eq!(h.run(&["install", "--only"]).0, 2);
    assert_eq!(h.run(&["install", "--only", "gemini"]).0, 2);
    assert_eq!(h.run(&["status"]).0, 2);
    assert_eq!(h.run(&["install", "--only", "codex", "--dry-run"]).0, 0);
    assert_eq!(h.files(), before);
}
