//! robin-hook: tells Robin that a Claude Code or Codex session needs you or finished (docs/AGENTS.md).
//!
//!   robin-hook claude                          a Claude Code hook (Notification, Stop): the hook JSON on stdin
//!   robin-hook codex [--then PROG ARGS…] JSON  Codex `notify`: the JSON as the last argument; `--then` runs the
//!                                              user's own notify command with the same arguments
//!   robin-hook install [--dry-run] [--claude-settings PATH] [--codex-config PATH]
//!   robin-hook uninstall [--dry-run] [--claude-settings PATH] [--codex-config PATH]
//!
//! As a hook it sends only the agent, the session id, the folder and the event kind to robind's agents socket, and
//! always exits 0 at once: a missing Robin or a bad payload never holds up or fails the agent.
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
        _ => {
            eprintln!("usage: robin-hook claude | codex [--then PROG ARGS…] JSON | install|uninstall [--dry-run] [--claude-settings PATH] [--codex-config PATH]");
            std::process::exit(2);
        }
    }
}

fn install(add: bool, args: &[String]) -> i32 {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut dry = false;
    let mut claude = home.join(".claude/settings.json");
    let mut codex = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex")).join("config.toml");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dry-run" => dry = true,
            "--claude-settings" => claude = it.next().map(PathBuf::from).unwrap_or(claude),
            "--codex-config" => codex = it.next().map(PathBuf::from).unwrap_or(codex),
            other => {
                eprintln!("robin-hook: unknown argument {other}");
                return 2;
            }
        }
    }
    let hook = match std::env::current_exe().and_then(|p| p.canonicalize()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("robin-hook: cannot find itself ({e})");
            return 1;
        }
    };
    let mut code = 0;
    for (path, is_claude) in [(claude, true), (codex, false)] {
        let before = std::fs::read_to_string(&path).unwrap_or_default();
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
                if !dry {
                    match write(&path, &before, &after) {
                        Ok(backup) => println!("{}: written{}", path.display(), backup.map(|b| format!(", backup {}", b.display())).unwrap_or_default()),
                        Err(e) => {
                            println!("{}: not written ({e})", path.display());
                            code = 1;
                        }
                    }
                }
            }
        }
    }
    if dry {
        println!("(dry run: nothing written)");
    }
    code
}

/// Backs the file up to `<file>.robin-backup-<unix time>`, then replaces it through a temp file and a rename, with
/// the old file's permissions.
fn write(path: &Path, before: &str, after: &str) -> std::io::Result<Option<PathBuf>> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // A new backup file every time (a second run in the same second never overwrites the first one), private and
    // then given the file's own permissions.
    let mut backup = None;
    if let Ok(meta) = std::fs::metadata(path) {
        use std::os::unix::fs::OpenOptionsExt;
        for n in 0..100 {
            let b = path.with_file_name(if n == 0 { format!("{name}.robin-backup-{secs}") } else { format!("{name}.robin-backup-{secs}-{n}") });
            match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&b) {
                Ok(mut f) => {
                    std::io::Write::write_all(&mut f, before.as_bytes())?;
                    std::fs::set_permissions(&b, meta.permissions())?;
                    backup = Some(b);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        if backup.is_none() {
            return Err(std::io::Error::other("no free backup name"));
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_file_name(format!(".{name}.robin-tmp-{secs}"));
    std::fs::write(&tmp, after)?;
    if let Ok(m) = std::fs::metadata(path) {
        std::fs::set_permissions(&tmp, m.permissions())?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(backup)
}
