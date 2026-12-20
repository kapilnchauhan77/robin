//! Import of macOS app-usage history (knowledgeC `/app/usage`) into Robin's timeline, and a backtest of the
//! proactive engine over that history.
//!
//! Only the `/app/usage` stream is read. Callers print counts and dates, never app names or bundle ids.
use crate::memory::{detail_hash, TimelineRow, TIMELINE_DAYS};
use crate::offers::CARD_TTL_MS;
use crate::proactive::{self, Ctx, Trigger, TriggerKind};
use crate::rules::Rules;
use crate::memory::SuggestionRec;
use crate::memory::Outcome;
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Seconds between 1970-01-01 and the 2001-01-01 Core Data epoch.
pub const APPLE_EPOCH_OFFSET: i64 = 978_307_200;
/// How long a card stays up in the daemon before it expires (card TTL plus the tick grace).
pub const CARD_OCCUPIED_SECS: i64 = (CARD_TTL_MS / 1000) as i64 + 2;
pub const PASS_PER_DAY: f64 = 2.0;
pub const PASS_ACCEPT: f64 = 0.40;

pub fn apple_to_unix(secs: f64) -> i64 {
    secs.floor() as i64 + APPLE_EPOCH_OFFSET
}

pub fn default_knowledge_db() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Application Support/Knowledge/knowledgeC.db")
}

/// One `/app/usage` row: unix start, unix end, bundle id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub start: i64,
    pub end: i64,
    pub bundle: String,
}

/// Copies the database and its -wal/-shm to a private temp folder and reads `/app/usage` from the copy.
/// The original is only ever read by `fs::copy`.
pub fn read_usage(db: &Path) -> Result<Vec<UsageRow>, String> {
    let dir = std::env::temp_dir().join(format!("robin-usage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("tmp: {e}"))?;
    let res = read_usage_copy(db, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    res
}

fn read_usage_copy(db: &Path, dir: &Path) -> Result<Vec<UsageRow>, String> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let name = "k.db";
    std::fs::copy(db, dir.join(name)).map_err(|e| format!("cannot read the usage database ({}). Full Disk Access may be needed", e.kind()))?;
    for ext in ["-wal", "-shm"] {
        let mut src = db.as_os_str().to_owned();
        src.push(ext);
        let src = PathBuf::from(src);
        if src.exists() {
            std::fs::copy(&src, dir.join(format!("{name}{ext}"))).map_err(|e| format!("copy {ext}: {}", e.kind()))?;
        }
    }
    let conn = Connection::open_with_flags(dir.join(name), OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("open: {e}"))?;
    let mut st = conn
        .prepare("SELECT ZVALUESTRING, ZSTARTDATE, ZENDDATE FROM ZOBJECT WHERE ZSTREAMNAME = '/app/usage' AND ZVALUESTRING IS NOT NULL AND ZSTARTDATE IS NOT NULL ORDER BY ZSTARTDATE")
        .map_err(|e| format!("query: {e}"))?;
    let rows = st
        .query_map([], |r| {
            let b: String = r.get(0)?;
            let s: f64 = r.get(1)?;
            let e: Option<f64> = r.get(2)?;
            Ok(UsageRow { start: apple_to_unix(s), end: apple_to_unix(e.unwrap_or(s)), bundle: b })
        })
        .map_err(|e| format!("query: {e}"))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| format!("read: {e}"))
}

/// Bundle id -> the name the daemon records (the app's display name). Built from the installed apps' Info.plist.
pub fn bundle_names() -> HashMap<String, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let roots = [
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Library/CoreServices"),
        home.join("Applications"),
    ];
    let mut map = HashMap::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "app") {
                if let Some((id, name)) = plist_name(&p) {
                    map.entry(id).or_insert(name);
                }
            }
        }
    }
    map
}

fn plist_name(app: &Path) -> Option<(String, String)> {
    let out = Command::new("/usr/bin/plutil").args(["-convert", "json", "-o", "-"]).arg(app.join("Contents/Info.plist")).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let id = v.get("CFBundleIdentifier")?.as_str()?.to_string();
    let stem = app.file_stem()?.to_string_lossy().to_string();
    let name = v.get("CFBundleDisplayName").and_then(|x| x.as_str()).or_else(|| v.get("CFBundleName").and_then(|x| x.as_str())).unwrap_or(&stem);
    Some((id, name.to_string()))
}

/// The name the daemon would record for `bundle`: the installed app's name, else the last bundle id component.
pub fn app_name(names: &HashMap<String, String>, bundle: &str) -> String {
    names.get(bundle).cloned().unwrap_or_else(|| bundle.rsplit('.').next().unwrap_or(bundle).to_string())
}

/// App switches `(t, app)` from usage rows: sorted by start, consecutive rows of the same app merged
/// (the daemon only records a change of front app).
pub fn switches(rows: &[UsageRow], name_of: &dyn Fn(&str) -> String) -> Vec<(i64, String)> {
    let mut sorted: Vec<&UsageRow> = rows.iter().collect();
    sorted.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<(i64, String)> = Vec::new();
    for r in sorted {
        let n = name_of(&r.bundle);
        if n.is_empty() || out.last().is_some_and(|(_, a)| *a == n) {
            continue;
        }
        out.push((r.start, n));
    }
    out
}

/// The timeline rows the daemon writes for an app switch: an `app` row and the `app_opened` trigger row.
pub fn switch_rows(t: i64, app: &str, bundle_hash_src: &str) -> [TimelineRow; 2] {
    let trig = Trigger { kind: TriggerKind::AppOpened, name: app.to_string(), t };
    [TimelineRow { t, kind: "app".into(), app: app.into(), detail_hash: detail_hash(bundle_hash_src) }, trig.timeline_row()]
}

/// Rows from `sw` that are not already in `existing` (same t, kind, app), and not duplicated within themselves.
pub fn new_rows(sw: &[(i64, String)], bundle_of: &dyn Fn(&str) -> String, existing: &[TimelineRow]) -> Vec<TimelineRow> {
    let mut have: HashSet<(i64, String, String)> = existing.iter().map(|r| (r.t, r.kind.clone(), r.app.clone())).collect();
    let mut out = Vec::new();
    for (t, app) in sw {
        for row in switch_rows(*t, app, &bundle_of(app)) {
            if have.insert((row.t, row.kind.clone(), row.app.clone())) {
                out.push(row);
            }
        }
    }
    out
}

pub fn civil_date(day: i64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayResult {
    pub day: i64,
    pub shown: usize,
    pub accepted: usize,
}

/// The proxy for acceptance: the user opened the suggested app within the pattern window after the card was shown.
/// `step` is the pattern's first step label (`app:<name>`). Action steps cannot be judged from usage data.
pub fn proxy_accepted(shown_t: i64, step: &str, sw: &[(i64, String)]) -> bool {
    let Some(app) = step.strip_prefix("app:") else { return false };
    sw.iter().any(|(t, a)| *t > shown_t && *t <= shown_t + proactive::PATTERN_WINDOW_SECS && a == app)
}

/// Replays `sw` day by day. For day D patterns come only from the 7 days before D (the daemon's timeline length).
/// Returns one result per local day that had a switch, restricted to the last `days` days when given.
pub fn backtest(sw: &[(i64, String)], tz: &dyn Fn(i64) -> i32, days: Option<usize>) -> Vec<DayResult> {
    let mut rows: Vec<TimelineRow> = Vec::new();
    for (t, app) in sw {
        rows.extend(switch_rows(*t, app, ""));
    }
    let day_of = |t: i64| proactive::local_day(t, tz(t));
    let all_days: BTreeSet<i64> = sw.iter().map(|(t, _)| day_of(*t)).collect();
    let mut report: Vec<i64> = all_days.iter().copied().collect();
    if let Some(n) = days {
        let skip = report.len().saturating_sub(n);
        report.drain(..skip);
    }
    let rules = Rules::default();
    let mut history: Vec<SuggestionRec> = Vec::new();
    let mut next_id = 0;
    let mut results = Vec::new();
    for d in report {
        let off = tz(d * 86_400);
        let day_start = d * 86_400 - off as i64;
        let day_end = day_start + 86_400;
        let learn: Vec<TimelineRow> = rows.iter().filter(|r| r.t < day_start && r.t >= day_start - TIMELINE_DAYS * 86_400).cloned().collect();
        let keys: HashSet<String> = proactive::detect_patterns(&learn, off).into_iter().map(|p| p.trigger_key).collect();
        let mut res = DayResult { day: d, shown: 0, accepted: 0 };
        let mut card_until = i64::MIN;
        let mut triggers: Vec<Trigger> = sw
            .iter()
            .filter(|(t, _)| *t >= day_start && *t < day_end)
            .map(|(t, a)| Trigger { kind: TriggerKind::AppOpened, name: a.clone(), t: *t })
            .collect();
        triggers.extend(proactive::due_time_triggers(&rules, day_start, day_end, off));
        triggers.sort_by_key(|t| t.t);
        for trig in triggers {
            if trig.t < card_until || !keys.contains(&trig.pattern_key()) {
                continue;
            }
            let recent: Vec<SuggestionRec> = history.iter().filter(|r| r.t >= trig.t - 7 * 86_400).cloned().collect();
            let ctx = Ctx { now: trig.t, tz_offset: off, rules: &rules, timeline: &learn, history: &recent };
            let mut found = proactive::suggest(&ctx, &trig);
            found.sort_by(|a, b| b.score.total_cmp(&a.score));
            let Some(top) = found.into_iter().next() else { continue };
            let ok = top.steps.first().is_some_and(|s| proxy_accepted(trig.t, s, sw));
            next_id += 1;
            history.push(SuggestionRec { id: next_id, trigger: top.key, t: trig.t, outcome: Some(if ok { Outcome::Accepted } else { Outcome::Expired }) });
            card_until = trig.t + CARD_OCCUPIED_SECS;
            res.shown += 1;
            res.accepted += ok as usize;
        }
        results.push(res);
    }
    results
}

#[derive(Debug, Clone, PartialEq)]
pub struct Totals {
    pub days: usize,
    pub shown: usize,
    pub accepted: usize,
    pub per_day: f64,
    pub accept_rate: f64,
    pub pass_per_day: bool,
    pub pass_accept: bool,
}

pub fn totals(r: &[DayResult]) -> Totals {
    let days = r.len();
    let shown: usize = r.iter().map(|d| d.shown).sum();
    let accepted: usize = r.iter().map(|d| d.accepted).sum();
    let per_day = if days == 0 { 0.0 } else { shown as f64 / days as f64 };
    let accept_rate = if shown == 0 { 0.0 } else { accepted as f64 / shown as f64 };
    Totals { days, shown, accepted, per_day, accept_rate, pass_per_day: per_day >= PASS_PER_DAY, pass_accept: accept_rate >= PASS_ACCEPT }
}

/// Distinct app count and days covered, for the import summary.
pub fn summary(sw: &[(i64, String)], tz: &dyn Fn(i64) -> i32) -> (usize, usize) {
    let apps: BTreeSet<&String> = sw.iter().map(|(_, a)| a).collect();
    let days: BTreeSet<i64> = sw.iter().map(|(t, _)| proactive::local_day(*t, tz(*t))).collect();
    (apps.len(), days.len())
}

/// Count of rows older than the 7-day timeline, which `Memory::prune` would delete.
pub fn prune_would_drop(rows: &[TimelineRow], now: i64) -> usize {
    rows.iter().filter(|r| r.t < now - TIMELINE_DAYS * 86_400).count()
}

/// Rows per app switch kind, grouped for a quick sanity count in tests.
pub fn count_by_kind(rows: &[TimelineRow]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for r in rows {
        *m.entry(r.kind.clone()).or_insert(0) += 1;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{FixedKey, Memory};

    const DAY: i64 = 86_400;
    const H: i64 = 3_600;

    #[test]
    fn apple_epoch_converts_to_unix() {
        // 2026-12-07 00:00:00 UTC is 1796601600 unix, so 818294400 s after 2001-01-01.
        assert_eq!(apple_to_unix(818_294_400.0), 1_796_601_600);
        assert_eq!(apple_to_unix(0.9), 978_307_200);
        assert_eq!(civil_date(1_796_601_600 / DAY), "2026-12-07");
    }

    #[test]
    fn import_twice_adds_nothing() {
        let d = tempfile::tempdir().unwrap();
        let m = Memory::open(&d.path().join("m.db"), &FixedKey("k".repeat(64))).unwrap();
        let rows = vec![
            UsageRow { start: 1000, end: 1100, bundle: "com.a".into() },
            UsageRow { start: 1100, end: 1200, bundle: "com.a".into() },
            UsageRow { start: 1200, end: 1300, bundle: "com.b".into() },
        ];
        let sw = switches(&rows, &|b| b.to_string());
        assert_eq!(sw.len(), 2, "consecutive rows of one app are one switch");
        let first = new_rows(&sw, &|a| a.to_string(), &m.timeline_since(0).unwrap());
        assert_eq!(first.len(), 4);
        assert_eq!(count_by_kind(&first)["trigger"], 2);
        m.record_events(&first).unwrap();
        let again = new_rows(&sw, &|a| a.to_string(), &m.timeline_since(0).unwrap());
        assert!(again.is_empty());
        assert_eq!(m.timeline_since(0).unwrap().len(), 4);
    }

    /// Zoom then Notes then Slack on days `from..=to`, starting 09:00 UTC.
    fn routine(from: i64, to: i64) -> Vec<(i64, String)> {
        let mut v = Vec::new();
        for d in from..=to {
            let t0 = d * DAY + 9 * H;
            v.push((t0 - 600, "Mail".to_string()));
            v.push((t0, "Zoom".to_string()));
            v.push((t0 + 30, "Notes".to_string()));
            v.push((t0 + 60, "Slack".to_string()));
        }
        v
    }

    #[test]
    fn backtest_never_learns_from_the_day_itself_or_later() {
        // Routine on days 100..=102 only. Day 102 has two earlier days, so no pattern yet. Day 103 would.
        let sw = routine(100, 102);
        let r = backtest(&sw, &|_| 0, None);
        assert_eq!(r.iter().map(|d| d.shown).sum::<usize>(), 0, "3 days exist but each day only sees the days before it");
        let mut sw4 = routine(100, 103);
        sw4.sort();
        let r = backtest(&sw4, &|_| 0, None);
        let by_day: Vec<usize> = r.iter().map(|d| d.shown).collect();
        assert_eq!(by_day, vec![0, 0, 0, 1], "first suggestion only on the 4th day");
    }

    #[test]
    fn proxy_accept_needs_the_suggested_app_inside_the_window() {
        let sw = vec![(1000, "Zoom".to_string()), (1100, "Notes".to_string()), (1700, "Slack".to_string()), (1701, "Slack".to_string())];
        assert!(proxy_accepted(1000, "app:Notes", &sw));
        assert!(!proxy_accepted(1000, "app:Slack", &sw), "1700 is 700 s after the card");
        assert!(proxy_accepted(1100, "app:Slack", &sw));
        assert!(!proxy_accepted(1100, "app:Notes", &sw), "must come after the card, not at it");
        assert!(!proxy_accepted(1000, "action:press:abc", &sw));
    }

    #[test]
    fn backtest_counts_a_followed_suggestion_as_accepted_and_an_ignored_one_as_not() {
        let followed = backtest(&routine(100, 103), &|_| 0, None);
        let d = followed.iter().find(|d| d.day == 103).unwrap();
        assert_eq!((d.shown, d.accepted), (1, 1));
        // Same history, but on day 103 the user opens Zoom and then something else.
        let mut sw = routine(100, 102);
        let t0 = 103 * DAY + 9 * H;
        sw.push((t0, "Zoom".into()));
        sw.push((t0 + 30, "Terminal".into()));
        sw.sort();
        let ignored = backtest(&sw, &|_| 0, None);
        let d = ignored.iter().find(|d| d.day == 103).unwrap();
        assert_eq!((d.shown, d.accepted), (1, 0));
    }
}
