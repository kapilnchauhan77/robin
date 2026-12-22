//! Robin usage tools: import macOS app-usage history into Robin's memory and backtest the suggestion engine on it.
//!
//!   robin-usage import [--db PATH] [--memory PATH] [--dry-run]
//!   robin-usage backtest [--db PATH] [--days N]
//!
//! Reads only the `/app/usage` stream of knowledgeC (from a copy). Prints counts and dates, never app names.
use robind::eprintln;
use robind::memory::{default_db_path, KeychainKey, Memory};
use robind::proactive::local_offset_secs;
use robind::usage::*;
use std::path::PathBuf;

fn die(msg: &str) -> ! {
    eprintln!("robin-usage: {msg}");
    std::process::exit(2)
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).map(|i| args.get(i + 1).cloned().unwrap_or_else(|| die(&format!("{name} needs a value"))))
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let db = opt(&args, "--db").map(PathBuf::from).unwrap_or_else(default_knowledge_db);
    match args.first().map(String::as_str) {
        Some("import") => import(&args, &db),
        Some("backtest") => run_backtest(&args, &db),
        _ => die("usage: robin-usage import [--db PATH] [--memory PATH] [--dry-run] | backtest [--db PATH] [--days N]"),
    }
}

fn import(args: &[String], db: &std::path::Path) {
    let dry = args.iter().any(|a| a == "--dry-run");
    let mem_path = opt(args, "--memory").map(PathBuf::from).unwrap_or_else(default_db_path);
    let usage = read_usage(db).unwrap_or_else(|e| die(&e));
    let names = bundle_names();
    let sw = switches(&usage, &|b| app_name(&names, b));
    let tz = |t| local_offset_secs(t);
    let (apps, days) = summary(&sw, &tz);
    // The daemon hashes the bundle id; keep that when the id is known, else hash the name.
    let rev: std::collections::HashMap<&String, &String> = names.iter().map(|(b, n)| (n, b)).collect();
    let bundle_of = |app: &str| rev.get(&app.to_string()).map(|s| s.to_string()).unwrap_or_default();

    // A dry run never creates the memory file or a Keychain item.
    let mem = if !dry || mem_path.exists() {
        match Memory::open(&mem_path, &KeychainKey::default()) {
            Ok(m) => Some(m),
            Err(e) if dry => {
                eprintln!("robin-usage: memory not opened for dedup ({e}); counting as empty");
                None
            }
            Err(e) => die(&format!("memory not opened ({e}). Nothing was written")),
        }
    } else {
        None
    };
    // Without the rows already there a real import would write them all again.
    let existing = match mem.as_ref().map(|m| m.timeline_since(0)) {
        None => vec![],
        Some(Ok(rows)) => rows,
        Some(Err(e)) if dry => {
            eprintln!("robin-usage: timeline not read for dedup ({e}); counting as empty");
            vec![]
        }
        Some(Err(e)) => die(&format!("timeline not read ({e}). Nothing was written")),
    };
    let rows = new_rows(&sw, &bundle_of, &existing);
    let kinds = count_by_kind(&rows);
    let total_after: Vec<_> = existing.iter().cloned().chain(rows.iter().cloned()).collect();
    let drop_n = prune_would_drop(&total_after, now());
    if !dry {
        mem.as_ref().unwrap().record_events(&rows).unwrap_or_else(|e| die(&format!("write failed: {e}")));
    }
    println!("{}", if dry { "DRY RUN: nothing written" } else { "IMPORTED" });
    println!("usage rows read: {}", usage.len());
    println!("app switches: {}", sw.len());
    println!("rows {}: {} (app {}, trigger {})", if dry { "that would be added" } else { "added" }, rows.len(), kinds.get("app").unwrap_or(&0), kinds.get("trigger").unwrap_or(&0));
    println!("days covered: {days}");
    println!("distinct apps: {apps}");
    println!("rows memory.prune would drop (older than 7 days, daemon prunes once a day): {drop_n} of {}", total_after.len());
}

fn run_backtest(args: &[String], db: &std::path::Path) {
    let days = opt(args, "--days").map(|d| d.parse::<usize>().unwrap_or_else(|_| die("--days needs a number")));
    let usage = read_usage(db).unwrap_or_else(|e| die(&e));
    let names = bundle_names();
    let sw = switches(&usage, &|b| app_name(&names, b));
    let res = backtest(&sw, &|t| local_offset_secs(t), days);
    println!("Simulated from macOS app-usage history, acceptance is a proxy, not user answers.");
    println!("Proxy: a suggestion counts as accepted if the pattern's next app was opened within 10 minutes of the card.");
    println!("Learning: each day uses only the 7 days before it (the daemon's timeline length). Unaccepted cards count as expired.");
    println!();
    println!("{:<12} {:>11} {:>15}", "date", "suggestions", "proxy-accepted");
    for d in &res {
        println!("{:<12} {:>11} {:>15}", civil_date(d.day), d.shown, d.accepted);
    }
    let t = totals(&res);
    println!();
    println!("days: {}", t.days);
    println!("suggestions: {}  proxy-accepted: {}", t.shown, t.accepted);
    println!("mean suggestions per day: {:.2} (need >= {PASS_PER_DAY}) {}", t.per_day, if t.pass_per_day { "PASS" } else { "FAIL" });
    println!("proxy acceptance: {:.1}% (need >= {:.0}%) {}", t.accept_rate * 100.0, PASS_ACCEPT * 100.0, if t.pass_accept { "PASS" } else { "FAIL" });
    println!("overall: {}", if t.pass_per_day && t.pass_accept { "PASS" } else { "FAIL" });
}
