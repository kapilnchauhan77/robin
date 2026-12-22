//! Opens Robin.app again after it crashed. Quitting and Force Quit leave no crash report, so they stay final.
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// More crashes than this in `LOOP_WINDOW` and Robin stays closed: something is wrong that a restart does not cure.
const MAX_CRASHES: usize = 3;
const LOOP_WINDOW: Duration = Duration::from_secs(600);
/// macOS writes the report some 10 s after the crash.
const REPORT_WAIT_S: u32 = 30;

#[derive(Debug, PartialEq)]
pub enum Crash {
    None,
    Reopen,
    Looping,
}

/// What the crash reports in `dir` say about an app that went away at `gone`.
pub fn crash_since(dir: &Path, gone: SystemTime) -> Crash {
    let times: Vec<SystemTime> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with("Robin-") && n.ends_with(".ips")
        })
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .collect();
    let after = |t: SystemTime| times.iter().filter(|m| **m >= t).count();
    if after(gone) == 0 {
        Crash::None
    } else if after(gone - LOOP_WINDOW) > MAX_CRASHES {
        Crash::Looping
    } else {
        Crash::Reopen
    }
}

/// The .app this robind runs from.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().nth(3)?;
    (app.extension()? == "app" && exe.parent()?.ends_with("Contents/MacOS")).then(|| app.to_path_buf())
}

/// Waits for a crash report, then opens the app. Returns at once when robind does not run from an app.
pub async fn reopen_after_crash(gone: SystemTime) {
    let Some(app) = std::env::current_exe().ok().and_then(|e| bundle_of(&e)) else { return };
    let Some(home) = std::env::var_os("HOME") else { return };
    let dir = PathBuf::from(home).join("Library/Logs/DiagnosticReports");
    for _ in 0..REPORT_WAIT_S {
        match crash_since(&dir, gone) {
            Crash::None => tokio::time::sleep(Duration::from_secs(1)).await,
            Crash::Looping => {
                eprintln!("robind: the app keeps crashing, not opening it again");
                return;
            }
            Crash::Reopen => {
                eprintln!("robind: the app crashed, opening it again");
                let _ = tokio::process::Command::new("/usr/bin/open").arg("-g").arg(&app).status().await;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(dir: &Path, name: &str, at: SystemTime) {
        std::fs::File::create(dir.join(name)).unwrap().set_modified(at).unwrap();
    }

    #[test]
    fn only_a_crash_of_the_app_after_it_went_away_reopens_it_and_a_crash_loop_does_not() {
        let d = tempfile::tempdir().unwrap();
        let gone = SystemTime::now();
        let s = Duration::from_secs;
        report(d.path(), "Robin-1.ips", gone - s(60));
        report(d.path(), "robind-1.ips", gone + s(5));
        assert_eq!(crash_since(d.path(), gone), Crash::None);
        report(d.path(), "Robin-2.ips", gone + s(5));
        assert_eq!(crash_since(d.path(), gone), Crash::Reopen);
        report(d.path(), "Robin-3.ips", gone - s(90));
        report(d.path(), "Robin-4.ips", gone - s(120));
        assert_eq!(crash_since(d.path(), gone), Crash::Looping);
    }

    #[test]
    fn only_a_robind_inside_an_app_has_a_bundle() {
        assert_eq!(bundle_of(Path::new("/A/Robin.app/Contents/MacOS/robind")), Some("/A/Robin.app".into()));
        assert_eq!(bundle_of(Path::new("/src/target/release/robind")), None);
    }
}
