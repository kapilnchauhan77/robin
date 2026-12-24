//! robin-hook: tells Robin that a Claude Code or Codex session needs you or finished (docs/AGENTS.md).
//!
//!   robin-hook claude                          a Claude Code hook (Notification, Stop): the hook JSON on stdin
//!   robin-hook codex [--then PROG ARGS…] JSON  Codex `notify`: the JSON as the last argument; `--then` runs the
//!                                              user's own notify command with the same arguments
//!   robin-hook install [--only claude|codex] [--dry-run] [--claude-settings PATH] [--codex-config PATH]
//!   robin-hook uninstall [--only claude|codex] [--dry-run] [--claude-settings PATH] [--codex-config PATH]
//!   robin-hook status --json                   one line for Robin's settings window; writes nothing
//!
//! As a hook it sends only the agent, the session id, the folder and the event kind to robind's agents socket, and
//! always exits 0 at once: a missing Robin or a bad payload never holds up or fails the agent.
use robind::eprintln;
use robind::agent_hooks::{self as ah, Edit};
use std::io::Read;
use std::path::{Path, PathBuf};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let own_run = std::env::var_os(ah::JOB_ENV).is_some();
    match args.first().map(String::as_str) {
        Some("claude") => {
            let mut s = String::new();
            let _ = std::io::stdin().take(1 << 20).read_to_string(&mut s);
            if let (Some(v), false) = (ah::from_claude(&s), own_run) {
                ah::send(&ah::default_socket(), &v);
            }
        }
        Some("codex") => {
            let rest = &args[1..];
            if let (Some(v), false) = (rest.last().and_then(|a| ah::from_codex(a)), own_run) {
                ah::send(&ah::default_socket(), &v);
            }
            // The user's own notify command takes this process's place, with Codex's arguments as they were.
            if let Some((prog, pargs)) = ah::chained(rest) {
                use std::os::unix::process::CommandExt;
                let _ = std::process::Command::new(prog).args(pargs).exec();
            }
        }
        Some(cmd @ ("install" | "uninstall")) => std::process::exit(install(cmd == "install", &args[1..])),
        Some("status") if args[1..] == ["--json"] => println!("{}", status()),
        _ => {
            eprintln!("usage: robin-hook claude | codex [--then PROG ARGS…] JSON | install|uninstall [--only claude|codex] [--dry-run] [--claude-settings PATH] [--codex-config PATH] | status --json");
            std::process::exit(2);
        }
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn itself() -> std::io::Result<PathBuf> {
    std::env::current_exe().and_then(|p| p.canonicalize())
}

/// Claude Code's `settings.json` and Codex's `config.toml`.
fn default_files(home: &Path) -> (PathBuf, PathBuf) {
    let codex = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    (home.join(".claude/settings.json"), codex.join("config.toml"))
}

/// Whether the file has Robin's hook, with a program `there` says yes to. None when it cannot be read or parsed.
fn has_hook(path: &Path, is_claude: bool, there: fn(&Path) -> bool) -> Option<bool> {
    let text = ah::read_file(path).ok()?;
    if is_claude { ah::claude_has(&text, there) } else { ah::codex_has(&text, there) }
}

fn status() -> serde_json::Value {
    let home = home();
    let (claude, codex) = default_files(&home);
    // A hook whose program is gone (Robin.app was moved) never runs: off, so the window offers to install it again.
    let word = |path: &Path, is_claude| match has_hook(path, is_claude, Path::is_file) {
        Some(true) => "on",
        Some(false) => "off",
        None => "unreadable",
    };
    let can_install = itself().is_ok_and(|p| ah::in_applications(&p, &home));
    serde_json::json!({"claude": word(&claude, true), "codex": word(&codex, false), "can_install": can_install})
}

fn install(add: bool, args: &[String]) -> i32 {
    let home = home();
    let mut dry = false;
    // One file: true for Claude's.
    let mut only = None;
    let (mut claude, mut codex) = default_files(&home);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dry-run" => dry = true,
            "--only" => match it.next().map(String::as_str) {
                Some("claude") => only = Some(true),
                Some("codex") => only = Some(false),
                _ => {
                    eprintln!("robin-hook: --only needs claude or codex");
                    return 2;
                }
            },
            "--claude-settings" => claude = it.next().map(PathBuf::from).unwrap_or(claude),
            "--codex-config" => codex = it.next().map(PathBuf::from).unwrap_or(codex),
            other => {
                eprintln!("robin-hook: unknown argument {other}");
                return 2;
            }
        }
    }
    let hook = match itself() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("robin-hook: cannot find itself ({e})");
            return 1;
        }
    };
    if add {
        if let Err(e) = ah::hook_path_ok(&hook, &home) {
            eprintln!("robin-hook: not installing: {e}");
            return 1;
        }
    }
    let mut code = 0;
    for (path, is_claude) in [(claude, true), (codex, false)] {
        if only.is_some_and(|o| o != is_claude) {
            continue;
        }
        let before = match ah::read_file(&path) {
            Ok(t) => t,
            Err(e) => {
                println!("{}: skipped (cannot read it: {e})", path.display());
                code = 1;
                continue;
            }
        };
        let edit = match (add, is_claude) {
            (true, true) => ah::claude_install(&before, &hook),
            (false, true) => ah::claude_uninstall(&before),
            (true, false) => ah::codex_install(&before, &hook),
            (false, false) => ah::codex_uninstall(&before),
        }
        .unwrap_or_else(Edit::Skip);
        match edit {
            Edit::Same => println!("{}: no change", path.display()),
            Edit::Skip(why) => {
                println!("{}: skipped ({why})", path.display());
                code = 1;
            }
            Edit::Change(after) => {
                print!("{}", ah::diff(&path.display().to_string(), &before, &after));
                if add && !is_claude && ah::codex_chains(&after) {
                    println!("Note: Robin's hook now runs in front of your own Codex notify command and then starts it with the same arguments. `robin-hook uninstall` puts your line back exactly as it was.");
                }
                if !dry {
                    match ah::write_file(&path, &before, &after) {
                        Ok((real, backup)) => println!("{}: written{}", real.display(), backup.map(|b| format!(", backup {}", b.display())).unwrap_or_default()),
                        Err(e) => {
                            println!("{}: not written ({e})", path.display());
                            code = 1;
                        }
                    }
                }
            }
        }
        // The settings window goes by the exit code: it says what the file has now, whatever was skipped above.
        if only.is_some() && !dry {
            code = i32::from(has_hook(&path, is_claude, |_| true) != Some(add));
        }
    }
    if dry {
        println!("(dry run: nothing written)");
    }
    code
}
