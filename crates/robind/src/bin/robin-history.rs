//! `robin-history`: keeps the user's history graph up to date (docs/HISTORY.md).
//!
//! - `robin-history refresh [--scheduled]`: one incremental run (history_build.rs). `--scheduled` (the launchd agent)
//!   skips the run on battery power.
//! - `robin-history install [--dry-run]`: the launchd agent `com.robin.history`, 03:30 daily. `--dry-run` prints the
//!   plist and the commands without changing anything.
//! - `robin-history uninstall`, `robin-history status`.
//!
//! Output is counts and error codes only: never names, facts or note text.
use robind::eprintln;
use robind::history_build::{self as hb, Config, Paths};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn git_config(key: &str) -> Option<String> {
    let o = Command::new("git").args(["config", "--global", key]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{}.plist", hb::LABEL))
}

fn domain() -> String {
    // SAFETY: getuid has no preconditions and touches no memory.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn on_battery() -> bool {
    Command::new("pmset").args(["-g", "ps"]).stderr(Stdio::null()).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("'Battery Power'"))
}

fn refresh(scheduled: bool) -> ExitCode {
    if scheduled && on_battery() {
        println!("robin-history: skipped, on battery power");
        return ExitCode::SUCCESS;
    }
    hb::kill_children_on_signal();
    let h = home();
    let paths = Paths::for_home(&h);
    let cfg = config(&paths);
    let (oa, run, shim_cache) = (paths.oa.clone(), paths.cache.join("run"), paths.cache.join("shim"));
    let mut extract = |notes: &[(String, String)]| {
        eprintln!("robin-history: {} note(s) to the model", notes.len());
        // Without OA there is nothing to run: run_oa says so.
        let ready = if oa.is_file() { robind::codex::ready_home(&h, &robind::codex::user_auth()) } else { Ok(()) };
        if let Err(e) = ready {
            eprintln!("robin-history: Codex is not ready ({e})");
            return notes.iter().map(|(rel, _)| (rel.clone(), Err(e.clone()))).collect();
        }
        hb::run_oa(&oa, &run, &shim_cache, notes, hb::OA_TIMEOUT)
    };
    let r = hb::refresh(&paths, &cfg, &mut extract);
    match &r {
        Ok(s) => println!(
            "robin-history: {} ok={} ms={} entities={} relations={} notes={} to_model={} reused={} failed={} deleted={} model_calls={}",
            s["finished"].as_str().unwrap_or(""),
            s["ok"], s["ms"], s["after"]["entities"], s["after"]["relations"], s["notes"]["total"], s["notes"]["to_model"],
            s["notes"]["reused"], s["notes"]["failed"], s["notes"]["deleted"], s["notes"]["ai_calls"],
        ),
        Err(e) if e == "already_running" => eprintln!("robin-history: another refresh is running"),
        Err(e) => eprintln!("robin-history: refresh failed ({e})"),
    }
    // 0 ok, 3 written with some notes failed, 1 failed, 75 busy (docs/HISTORY.md).
    ExitCode::from(hb::Done::of(&r) as u8)
}

fn config(p: &Paths) -> Config {
    hb::read_config(&std::fs::read_to_string(&p.config).unwrap_or_default(), &p.home, git_config("user.name"), git_config("user.email"))
}

fn install(dry: bool) -> ExitCode {
    let h = home();
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).unwrap_or_default();
    // A fixed PATH where Homebrew's codex, hex and python3 and the system git live (launchd gives a bare one).
    let path_env = format!("/opt/homebrew/bin:/usr/local/bin:{}/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin", h.display());
    let plist = hb::plist(&exe, &h, &path_env);
    let dest = plist_path(&h);
    let bootstrap = format!("launchctl bootstrap {} {}", domain(), dest.display());
    if dry {
        println!("Would write {}:\n{plist}\nThen run:\n  launchctl bootout {}/{} (if loaded)\n  {bootstrap}", dest.display(), domain(), hb::LABEL);
        return ExitCode::SUCCESS;
    }
    if let Err(e) = hb::write_agent(&h, &exe, &path_env) {
        eprintln!("robin-history: cannot write the plist ({:?})", e.kind());
        return ExitCode::from(1);
    }
    let _ = Command::new("launchctl").args(["bootout", &format!("{}/{}", domain(), hb::LABEL)]).stderr(Stdio::null()).status();
    match Command::new("launchctl").args(["bootstrap", &domain()]).arg(&dest).status() {
        Ok(s) if s.success() => {
            println!("robin-history: scheduled daily at {:02}:{:02} ({})", hb::AT.0, hb::AT.1, dest.display());
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("robin-history: launchctl bootstrap failed");
            ExitCode::from(1)
        }
    }
}

fn uninstall() -> ExitCode {
    let dest = plist_path(&home());
    let _ = Command::new("launchctl").args(["bootout", &format!("{}/{}", domain(), hb::LABEL)]).stderr(Stdio::null()).status();
    let _ = std::fs::remove_file(&dest);
    println!("robin-history: unscheduled");
    ExitCode::SUCCESS
}

fn status() -> ExitCode {
    let h = home();
    let paths = Paths::for_home(&h);
    let loaded = Command::new("launchctl").args(["print", &format!("{}/{}", domain(), hb::LABEL)]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    match hb::read_status(&paths.out) {
        None => println!("Last run: never"),
        Some(s) => {
            println!("Last run: {} ({} s, {})", s["finished"].as_str().unwrap_or("?"), s["ms"].as_u64().unwrap_or(0) / 1000, if s["ok"] == true { "ok" } else { "failed" });
            println!("Graph: {} entities, {} relations, {} held back", s["after"]["entities"], s["after"]["relations"], s["held"]);
            println!(
                "Notes: {} in the vault, {} sent to the model, {} reused, {} failed, {} deleted{}",
                s["notes"]["total"], s["notes"]["to_model"], s["notes"]["reused"], s["notes"]["failed"], s["notes"]["deleted"],
                if s["notes"]["unavailable"] == true { " (vault not readable: not mounted or no access, last results kept)" } else { "" }
            );
            for (k, v) in s["sources"].as_object().into_iter().flatten() {
                println!("  {k}: {} ({} items)", v["state"].as_str().unwrap_or("?"), v["items"]);
            }
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    if loaded {
        println!("Next run: {}", hb::iso(hb::next_run(now)));
    } else {
        println!("Next run: not scheduled (robin-history install)");
    }
    if !paths.oa.is_file() {
        println!("Ontology Anything is not installed: run tools/history/setup.sh");
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    match args.first().map(String::as_str) {
        Some("refresh") => refresh(has("--scheduled")),
        Some("install") => install(has("--dry-run")),
        Some("uninstall") => uninstall(),
        Some("status") => status(),
        _ => {
            eprintln!("usage: robin-history refresh [--scheduled] | install [--dry-run] | uninstall | status");
            ExitCode::from(2)
        }
    }
}
