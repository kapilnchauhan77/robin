//! P5 proactive engine: pure functions over timeline rows, suggestion history and `now`.
//!
//! Nothing here reads a clock, touches the database or sends a card. The caller (the engine) records trigger events
//! in the timeline with [`Trigger::timeline_row`], calls [`suggest`] when one fires, shows each returned [`Suggestion`]
//! as a `choice_card`, then stores the outcome with `memory::Memory::set_outcome`.
//!
//! Scores are tracked per suggestion key (`<trigger pattern key>|<offer id>`): a dismissal halves the score,
//! an acceptance doubles it back up to 1.0, and a learned suggestion whose score is below [`MIN_SCORE`] is held back.
use crate::memory::{detail_hash, Outcome, SuggestionRec, TimelineRow};
use crate::rules::{parse_clock, Minutes, Rules};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Learned suggestions scoring under this are not shown. Two dismissals in a row (1.0 to 0.25) silence one. A rule the
/// user wrote is never silenced.
pub const MIN_SCORE: f32 = 0.3;
/// Steps after a trigger count as its sequence for this long.
pub const PATTERN_WINDOW_SECS: i64 = 600;
/// A sequence must follow the same trigger on this many different local days.
pub const PATTERN_DAYS: usize = 3;
pub const MIN_SEQ: usize = 2;
pub const MAX_SEQ: usize = 6;
/// `meeting_soon` fires this long before the event starts.
pub const MEETING_LEAD_SECS: i64 = 120;
/// The same offer is not shown again within this time, whatever the outcome.
pub const COOLDOWN_SECS: i64 = 600;
/// A time trigger missed by more than this (the Mac slept) is dropped.
pub const TIME_GRACE_SECS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    MeetingSoon,
    AppOpened,
    Time,
    BuildFailed,
    RepeatedSequence,
}

impl TriggerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TriggerKind::MeetingSoon => "meeting_soon",
            TriggerKind::AppOpened => "app_opened",
            TriggerKind::Time => "time",
            TriggerKind::BuildFailed => "build_failed",
            TriggerKind::RepeatedSequence => "repeated_sequence",
        }
    }
}

/// An event that happened. `name` is the app for `AppOpened`, `hh:mm` for `Time`, an event id for the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    pub name: String,
    pub t: i64,
}

impl Trigger {
    /// What groups occurrences of the same trigger. App and clock time are part of the identity, event ids are not.
    pub fn pattern_key(&self) -> String {
        match self.kind {
            TriggerKind::AppOpened => format!("app_opened:{}", self.name),
            TriggerKind::Time => format!("time:{}", self.name),
            k => k.as_str().to_string(),
        }
    }

    /// The row to store in the timeline when this trigger fires.
    pub fn timeline_row(&self) -> TimelineRow {
        TimelineRow { t: self.t, kind: "trigger".into(), app: self.pattern_key(), detail_hash: detail_hash(&self.name) }
    }
}

/// A trigger as written in a `## When` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerSpec {
    MeetingSoon,
    AppOpened(String),
    Time(Minutes),
    BuildFailed,
}

impl TriggerSpec {
    pub fn matches(&self, t: &Trigger) -> bool {
        match (self, t.kind) {
            (TriggerSpec::MeetingSoon, TriggerKind::MeetingSoon) => true,
            (TriggerSpec::BuildFailed, TriggerKind::BuildFailed) => true,
            (TriggerSpec::AppOpened(a), TriggerKind::AppOpened) => a.eq_ignore_ascii_case(&t.name),
            (TriggerSpec::Time(m), TriggerKind::Time) => parse_clock(&t.name) == Some(*m),
            _ => false,
        }
    }
}

/// The words a clock rule may have around its time.
const DAILY: &[&str] = &["am", "pm", "at", "when", "it", "is", "it's", "the", "time", "clock", "o'clock", "every", "each", "day", "daily", "morning", "afternoon", "evening", "night"];

/// Reads the trigger half of a `When` line: "a meeting starts", "app opened Zoom", "I open Zoom", "at 09:00", "the build fails".
pub fn parse_trigger(text: &str) -> Option<TriggerSpec> {
    let lower = text.to_lowercase();
    let has = |w: &str| lower.split(|c: char| !c.is_alphanumeric()).any(|x| x == w);
    if has("meeting") || has("meetings") {
        return Some(TriggerSpec::MeetingSoon);
    }
    if has("build") && (has("fails") || has("failed") || has("breaks") || has("broken") || has("failing")) {
        return Some(TriggerSpec::BuildFailed);
    }
    let toks: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    for (i, tok) in toks.iter().enumerate() {
        if matches!(tok.to_lowercase().as_str(), "at" | "time") {
            if let Some(m) = toks.get(i + 1).and_then(|n| parse_clock_with_suffix(n, toks.get(i + 2).copied())) {
                // A clock rule runs every day. One that says more ("on Mondays") is not read as something else.
                let rest = toks.iter().enumerate().filter(|(j, _)| *j != i && *j != i + 1);
                return rest.map(|(_, t)| t.to_lowercase()).all(|t| DAILY.contains(&t.as_str())).then_some(TriggerSpec::Time(m));
            }
        }
    }
    const VERBS: &[&str] = &["open", "opens", "opened", "launch", "launches", "launched"];
    const FILLER: &[&str] = &["app", "the", "i", "when", "my", "an", "a", "is", "gets", "get"];
    let verb = toks.iter().position(|t| VERBS.contains(&t.to_lowercase().as_str()))?;
    let after: Vec<&str> = toks[verb + 1..].iter().copied().filter(|t| !FILLER.contains(&t.to_lowercase().as_str())).collect();
    let before: Vec<&str> = toks[..verb].iter().copied().filter(|t| !FILLER.contains(&t.to_lowercase().as_str())).collect();
    let name = if !after.is_empty() { after } else { before };
    (!name.is_empty()).then(|| TriggerSpec::AppOpened(name.join(" ")))
}

fn parse_clock_with_suffix(tok: &str, next: Option<&str>) -> Option<Minutes> {
    let meridiem = next.filter(|n| matches!(n.to_lowercase().as_str(), "am" | "pm")).and_then(|n| parse_clock(&format!("{tok}{n}")));
    meridiem.or_else(|| parse_clock(tok))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Rule,
    Learned,
}

/// An offer to show as a `choice_card` (Accept / Dismiss).
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// Store this as the `trigger` of the suggestion record. It carries the score and outcome history.
    pub key: String,
    pub kind: TriggerKind,
    pub source: Source,
    /// Card text. It may hold the user's own rule words or app names, so it is for the card only, never the log.
    pub text: String,
    /// For `Rule`, the action as the user wrote it. For `Learned`, the steps joined with `; `.
    pub action: String,
    /// For `Learned`, the recorded steps (`app:Notes`).
    pub steps: Vec<String>,
    pub score: f32,
}

/// A learned pattern: `steps` followed `trigger_key` within 10 minutes on `days` different days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub trigger_key: String,
    pub steps: Vec<String>,
    pub days: usize,
}

pub fn local_day(t: i64, tz_offset: i32) -> i64 {
    (t + tz_offset as i64).div_euclid(86_400)
}

pub fn local_minutes(t: i64, tz_offset: i32) -> Minutes {
    ((t + tz_offset as i64).rem_euclid(86_400) / 60) as Minutes
}

/// The machine's UTC offset in seconds at `t`.
pub fn local_offset_secs(t: i64) -> i32 {
    // SAFETY: localtime_r writes only into the zeroed tm we pass, and reads t from a valid pointer.
    unsafe {
        let tt = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i32
        }
    }
}

/// Quiet hours hold every card.
pub fn in_quiet_hours(rules: &Rules, now: i64, tz_offset: i32) -> bool {
    rules.is_quiet(local_minutes(now, tz_offset))
}

/// Calendar events `(id, start)` starting within the lead time that have not fired yet.
pub fn meetings_due(events: &[(String, i64)], fired: &HashSet<String>, now: i64) -> Vec<Trigger> {
    events
        .iter()
        .filter(|(id, start)| !fired.contains(id) && *start >= now && *start - now <= MEETING_LEAD_SECS)
        .map(|(id, _)| Trigger { kind: TriggerKind::MeetingSoon, name: id.clone(), t: now })
        .collect()
}

/// `Time` triggers from `When` rules whose clock time passed in `(last_check, now]`.
pub fn due_time_triggers(rules: &Rules, last_check: i64, now: i64, tz_offset: i32) -> Vec<Trigger> {
    let from = last_check.max(now - TIME_GRACE_SECS);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (trig, _) in &rules.when {
        let Some(TriggerSpec::Time(m)) = parse_trigger(trig) else { continue };
        if !seen.insert(m) {
            continue;
        }
        for day in [local_day(from, tz_offset), local_day(now, tz_offset)] {
            let at = day * 86_400 - tz_offset as i64 + m as i64 * 60;
            if at > from && at <= now && !out.iter().any(|t: &Trigger| t.t == at && parse_clock(&t.name) == Some(m)) {
                out.push(Trigger { kind: TriggerKind::Time, name: format!("{:02}:{:02}", m / 60, m % 60), t: at });
            }
        }
    }
    out
}

fn step_label(r: &TimelineRow) -> Option<String> {
    match r.kind.as_str() {
        "app" => Some(format!("app:{}", r.app)),
        _ => None,
    }
}

/// Finds sequences of at least two app switches that followed the same trigger within 10 minutes on at least 3
/// different local days. A sequence that is the start of a longer one seen on as many days is dropped. Task actions do
/// not count: the timeline has only a hash of what they pressed, which nobody can do again.
pub fn detect_patterns(timeline: &[TimelineRow], tz_offset: i32) -> Vec<Pattern> {
    patterns_after(timeline, tz_offset, None)
}

/// [`detect_patterns`], for one trigger key only when `key` names it.
fn patterns_after(timeline: &[TimelineRow], tz_offset: i32, key: Option<&str>) -> Vec<Pattern> {
    let mut rows: Vec<&TimelineRow> = timeline.iter().collect();
    rows.sort_by_key(|r| r.t);
    // (trigger key, sequence prefix) -> days it was seen on
    let mut seen: BTreeMap<(String, Vec<String>), BTreeSet<i64>> = BTreeMap::new();
    for (i, trig) in rows.iter().enumerate().filter(|(_, r)| r.kind == "trigger" && key.is_none_or(|k| r.app == k)) {
        let own_app = trig.app.strip_prefix("app_opened:").map(|n| format!("app:{n}"));
        let mut labels: Vec<String> = Vec::new();
        for r in rows[i + 1..].iter().take_while(|r| r.t <= trig.t + PATTERN_WINDOW_SECS) {
            if r.t <= trig.t {
                continue;
            }
            let Some(l) = step_label(r) else { continue };
            if labels.last() == Some(&l) {
                continue;
            }
            if labels.is_empty() && own_app.as_ref() == Some(&l) {
                continue;
            }
            labels.push(l);
            if labels.len() == MAX_SEQ {
                break;
            }
        }
        let day = local_day(trig.t, tz_offset);
        for n in MIN_SEQ..=labels.len() {
            seen.entry((trig.app.clone(), labels[..n].to_vec())).or_default().insert(day);
        }
    }
    let qualifying: Vec<(&String, &Vec<String>, usize)> =
        seen.iter().filter(|(_, d)| d.len() >= PATTERN_DAYS).map(|((t, s), d)| (t, s, d.len())).collect();
    qualifying
        .iter()
        .filter(|(t, s, n)| !qualifying.iter().any(|(t2, s2, n2)| t2 == t && s2.len() > s.len() && s2.starts_with(s) && n2 == n))
        .map(|(t, s, n)| Pattern { trigger_key: (*t).clone(), steps: (*s).clone(), days: *n })
        .collect()
}

/// Score of one suggestion key from its outcome history (any order).
pub fn score(history: &[SuggestionRec], key: &str) -> f32 {
    let mut recs: Vec<&SuggestionRec> = history.iter().filter(|r| r.trigger == key).collect();
    recs.sort_by_key(|r| (r.t, r.id));
    recs.iter().fold(1.0f32, |s, r| match r.outcome {
        Some(Outcome::Dismissed) => s * 0.5,
        Some(Outcome::Accepted) => (s * 2.0).min(1.0),
        _ => s,
    })
}

pub struct Ctx<'a> {
    pub now: i64,
    pub tz_offset: i32,
    pub rules: &'a Rules,
    /// Timeline rows of the last 7 days.
    pub timeline: &'a [TimelineRow],
    /// Suggestion records, at least the last 7 days.
    pub history: &'a [SuggestionRec],
}

fn describe_trigger(key: &str) -> String {
    match key.split_once(':') {
        Some(("app_opened", n)) => format!("you open {n}"),
        Some(("time", hm)) => format!("it is {hm}"),
        _ => match key {
            "meeting_soon" => "a meeting is about to start".into(),
            "build_failed" => "a build fails".into(),
            _ => key.into(),
        },
    }
}

fn describe_step(label: &str) -> String {
    match label.split(':').collect::<Vec<_>>().as_slice() {
        ["app", name @ ..] => format!("open {}", name.join(":")),
        _ => label.into(),
    }
}

fn offer_id(s: &str) -> String {
    detail_hash(s)[..8].to_string()
}

/// Suggestions to show now that `trigger` fired. Empty in quiet hours, for offers shown within the last 10 minutes,
/// and for learned offers whose score fell under [`MIN_SCORE`].
pub fn suggest(ctx: &Ctx, trigger: &Trigger) -> Vec<Suggestion> {
    if in_quiet_hours(ctx.rules, ctx.now, ctx.tz_offset) {
        return Vec::new();
    }
    suggest_ignoring_quiet(ctx, trigger)
}

/// A held trigger older than this when quiet hours end is dropped as stale.
pub const HOLD_MAX_SECS: i64 = 2 * 3600;
const HOLD_MAX_ENTRIES: usize = 16;

/// Triggers waiting for a card: those that fired during quiet hours, and clock times that came while Robin was busy or
/// another card was up (docs/HANDS.md section 4): the caller calls
/// [`Held::hold`] instead of dropping the trigger, and [`Held::release`] on its periodic tick.
#[derive(Debug, Default)]
pub struct Held {
    triggers: Vec<Trigger>,
}

impl Held {
    pub fn len(&self) -> usize {
        self.triggers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.triggers.is_empty()
    }

    /// Forgets what the user did, and keeps the clock times: those come from the user's own rules.
    pub fn forget_activity(&mut self) {
        self.triggers.retain(|t| t.kind == TriggerKind::Time);
    }

    /// Keeps `trigger` until a card may show. A repeat of the same trigger replaces the older one. At most 16 are kept.
    pub fn hold(&mut self, trigger: Trigger) {
        self.triggers.retain(|t| t.pattern_key() != trigger.pattern_key() || t.name != trigger.name);
        self.triggers.push(trigger);
        if self.triggers.len() > HOLD_MAX_ENTRIES {
            self.triggers.remove(0);
        }
    }

    /// Nothing while quiet hours are on. Afterwards: drops triggers older than [`HOLD_MAX_SECS`], re-evaluates the
    /// rest against the current history (so cooldowns and scores still apply) and returns the best suggestion, for the
    /// caller to show, with its trigger. The clock times left that still have a suggestion wait for the next call, since
    /// they do not come again that day. Any other trigger left is dropped: an app opened hours ago is old news.
    pub fn release(&mut self, ctx: &Ctx) -> Option<(Trigger, Suggestion)> {
        if self.triggers.is_empty() || in_quiet_hours(ctx.rules, ctx.now, ctx.tz_offset) {
            return None;
        }
        let mut found: Vec<(Trigger, Suggestion)> = Vec::new();
        for t in std::mem::take(&mut self.triggers) {
            if ctx.now - t.t > HOLD_MAX_SECS {
                continue;
            }
            // Highest score first; on a tie the user's own rule, which comes first.
            let best = suggest_ignoring_quiet(ctx, &t).into_iter().reduce(|a, b| if b.score > a.score { b } else { a });
            if let Some(s) = best {
                found.push((t, s));
            }
        }
        let top = (0..found.len()).reduce(|a, b| if found[b].1.score > found[a].1.score { b } else { a })?;
        let best = found.remove(top);
        self.triggers = found.into_iter().map(|(t, _)| t).filter(|t| t.kind == TriggerKind::Time).collect();
        Some(best)
    }
}

fn suggest_ignoring_quiet(ctx: &Ctx, trigger: &Trigger) -> Vec<Suggestion> {
    let pkey = trigger.pattern_key();
    let mut out = Vec::new();
    for (trig_text, action) in &ctx.rules.when {
        if parse_trigger(trig_text).is_some_and(|s| s.matches(trigger)) {
            out.push(Suggestion {
                key: format!("{pkey}|r:{}", offer_id(action)),
                kind: trigger.kind,
                source: Source::Rule,
                text: format!("When {trig_text}, {action}?"),
                action: action.clone(),
                steps: Vec::new(),
                score: 1.0,
            });
        }
    }
    // One learned offer per firing: the best supported pattern, the longer one on a tie.
    let mut learned = patterns_after(ctx.timeline, ctx.tz_offset, Some(&pkey));
    learned.sort_by_key(|p| std::cmp::Reverse((p.days, p.steps.len())));
    for p in learned.into_iter().take(1) {
        let key = format!("{pkey}|l:{}", offer_id(&p.steps.join(";")));
        let todo: Vec<String> = p.steps.iter().map(|s| describe_step(s)).collect();
        out.push(Suggestion {
            key,
            kind: TriggerKind::RepeatedSequence,
            source: Source::Learned,
            text: format!("Each time {} you {}. Do it now?", describe_trigger(&pkey), todo.join(", then ")),
            action: todo.join("; "),
            steps: p.steps,
            score: 1.0,
        });
    }
    out.retain_mut(|s| {
        s.score = score(ctx.history, &s.key);
        let cooling = ctx.history.iter().any(|r| r.trigger == s.key && ctx.now - r.t < COOLDOWN_SECS);
        (s.source == Source::Rule || s.score >= MIN_SCORE) && !cooling
    });
    out
}

/// The `audit.jsonl` record for a finished card. Kinds only, no names or text.
pub fn audit_record(t: f64, kind: TriggerKind, outcome: Outcome) -> Value {
    json!({"t": t, "kind": "suggestion", "trigger": kind.as_str(), "outcome": outcome.as_str()})
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    const H: i64 = 3_600;

    fn row(t: i64, kind: &str, app: &str, d: &str) -> TimelineRow {
        TimelineRow { t, kind: kind.into(), app: app.into(), detail_hash: d.into() }
    }

    fn zoom_trigger(t: i64) -> TimelineRow {
        row(t, "trigger", "app_opened:Zoom", "")
    }

    /// One synthetic day: Zoom opens at 09:00, then the given (offset seconds, app) switches follow.
    fn day(d: i64, steps: &[(i64, &str)]) -> Vec<TimelineRow> {
        let t0 = d * DAY + 9 * H;
        let mut v = vec![row(t0 - 1, "app", "Zoom", ""), zoom_trigger(t0)];
        v.extend(steps.iter().map(|(o, a)| row(t0 + o, "app", a, "")));
        v
    }

    fn pat(rows: &[TimelineRow]) -> Vec<Pattern> {
        detect_patterns(rows, 0)
    }

    #[test]
    fn three_days_make_a_pattern_and_two_do_not() {
        let s = [(30, "Notes"), (60, "Slack")];
        let two: Vec<_> = (1..=2).flat_map(|d| day(d, &s)).collect();
        assert!(pat(&two).is_empty());
        let three: Vec<_> = (1..=3).flat_map(|d| day(d, &s)).collect();
        let p = pat(&three);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].trigger_key, "app_opened:Zoom");
        assert_eq!(p[0].steps, vec!["app:Notes", "app:Slack"]);
        assert_eq!(p[0].days, 3);
    }

    #[test]
    fn a_single_step_is_not_a_sequence() {
        let rows: Vec<_> = (1..=5).flat_map(|d| day(d, &[(30, "Notes")])).collect();
        assert!(pat(&rows).is_empty());
    }

    #[test]
    fn steps_after_ten_minutes_do_not_count() {
        let rows: Vec<_> = (1..=3).flat_map(|d| day(d, &[(30, "Notes"), (601, "Slack")])).collect();
        assert!(pat(&rows).is_empty());
        let ok: Vec<_> = (1..=3).flat_map(|d| day(d, &[(30, "Notes"), (600, "Slack")])).collect();
        assert_eq!(pat(&ok).len(), 1);
    }

    #[test]
    fn same_day_repeats_count_once() {
        let s = [(30, "Notes"), (60, "Slack")];
        let mut rows = day(1, &s);
        rows.extend(day(1, &s).into_iter().map(|mut r| {
            r.t += 2 * H;
            r
        }));
        rows.extend(day(2, &s));
        assert!(pat(&rows).is_empty());
    }

    #[test]
    fn order_matters_and_other_triggers_are_separate() {
        let mut rows = day(1, &[(30, "Notes"), (60, "Slack")]);
        rows.extend(day(2, &[(30, "Notes"), (60, "Slack")]));
        rows.extend(day(3, &[(30, "Slack"), (60, "Notes")]));
        assert!(pat(&rows).is_empty());
        let mut other = day(1, &[(30, "Notes"), (60, "Slack")]);
        other.extend(day(2, &[(30, "Notes"), (60, "Slack")]));
        other.extend(day(3, &[(30, "Notes"), (60, "Slack")]).into_iter().map(|mut r| {
            if r.kind == "trigger" {
                r.app = "app_opened:Teams".into();
            }
            r
        }));
        assert!(pat(&other).is_empty());
    }

    #[test]
    fn longest_qualifying_sequence_wins_and_noise_at_the_tail_is_tolerated() {
        let mut rows = day(1, &[(30, "Notes"), (60, "Slack"), (90, "Mail")]);
        rows.extend(day(2, &[(30, "Notes"), (60, "Slack"), (90, "Mail")]));
        rows.extend(day(3, &[(30, "Notes"), (60, "Slack"), (90, "Mail")]));
        rows.extend(day(4, &[(30, "Notes"), (60, "Slack"), (90, "Safari")]));
        let p = pat(&rows);
        assert_eq!(p.len(), 2, "Notes,Slack on 4 days and Notes,Slack,Mail on 3 days");
        assert!(p.iter().any(|x| x.steps == ["app:Notes", "app:Slack"] && x.days == 4));
        assert!(p.iter().any(|x| x.steps.len() == 3 && x.days == 3));
        // The 2-step prefix is dropped only when the longer sequence has as many days.
        let mut same = Vec::new();
        for d in 1..=3 {
            same.extend(day(d, &[(30, "Notes"), (60, "Slack"), (90, "Mail")]));
        }
        let p = pat(&same);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].steps.len(), 3);
        // suggest() offers one learned card per firing: the best supported pattern.
        let now = 9 * DAY + 9 * H;
        let trig = Trigger { kind: TriggerKind::AppOpened, name: "Zoom".into(), t: now };
        let rules = Rules::default();
        let s = suggest(&ctx(now, &rules, &rows, &[]), &trig);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].steps, vec!["app:Notes", "app:Slack"]);
    }

    #[test]
    fn task_actions_are_no_steps_and_repeated_switches_count_once() {
        let rows = |last: &str| -> Vec<TimelineRow> {
            (1..=3)
                .flat_map(|d| {
                    let t0 = d * DAY + 9 * H;
                    let app = |o, a| row(t0 + o, "app", a, "");
                    vec![row(t0, "trigger", "meeting_soon", "evt"), app(5, "Notes"), app(6, "Notes"), row(t0 + 20, "action", "press", "abc123"), app(30, last)]
                })
                .collect()
        };
        let p = pat(&rows("Slack"));
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].steps, vec!["app:Notes", "app:Slack"]);
        // "open Notes; do a press step" would be a task nobody can do.
        assert!(pat(&rows("Notes")).is_empty());
    }

    #[test]
    fn local_days_follow_the_time_zone() {
        // Occurrences at 20:00 UTC on day 1 and 02:00 UTC on day 2 are one local day at UTC+5.
        let s = [(30, "Notes"), (60, "Slack")];
        let mut rows = Vec::new();
        for (d, hour) in [(1, 20), (2, 2), (3, 9)] {
            let t0 = d * DAY + hour * H;
            rows.push(zoom_trigger(t0));
            rows.extend(s.iter().map(|(o, a)| row(t0 + o, "app", a, "")));
        }
        assert_eq!(detect_patterns(&rows, 0).len(), 1);
        assert!(detect_patterns(&rows, 5 * 3600).is_empty());
    }

    #[test]
    fn scores_halve_on_dismissal_and_recover_on_accept() {
        let rec = |id, t, o| SuggestionRec { id, trigger: "k".into(), t, outcome: o };
        assert_eq!(score(&[], "k"), 1.0);
        let h = [rec(1, 1, Some(Outcome::Dismissed))];
        assert_eq!(score(&h, "k"), 0.5);
        let h2 = [rec(1, 1, Some(Outcome::Dismissed)), rec(2, 2, Some(Outcome::Dismissed))];
        assert_eq!(score(&h2, "k"), 0.25);
        assert!(score(&h2, "k") < MIN_SCORE);
        let h3 = [rec(2, 2, Some(Outcome::Accepted)), rec(1, 1, Some(Outcome::Dismissed))];
        assert_eq!(score(&h3, "k"), 1.0, "order comes from t, not slice order");
        assert_eq!(score(&[rec(1, 1, Some(Outcome::Expired)), rec(2, 2, None)], "k"), 1.0);
        assert_eq!(score(&h, "other"), 1.0);
    }

    #[test]
    fn parses_trigger_text() {
        assert_eq!(parse_trigger("a meeting starts"), Some(TriggerSpec::MeetingSoon));
        assert_eq!(parse_trigger("my next meeting is about to begin"), Some(TriggerSpec::MeetingSoon));
        assert_eq!(parse_trigger("the build fails"), Some(TriggerSpec::BuildFailed));
        assert_eq!(parse_trigger("at 09:00"), Some(TriggerSpec::Time(540)));
        assert_eq!(parse_trigger("every day at 5 pm"), Some(TriggerSpec::Time(17 * 60)));
        assert_eq!(parse_trigger("at 5pm"), Some(TriggerSpec::Time(17 * 60)));
        assert_eq!(parse_trigger("app opened Zoom"), Some(TriggerSpec::AppOpened("Zoom".into())));
        assert_eq!(parse_trigger("I open Visual Studio Code"), Some(TriggerSpec::AppOpened("Visual Studio Code".into())));
        assert_eq!(parse_trigger("Zoom opens"), Some(TriggerSpec::AppOpened("Zoom".into())));
        assert_eq!(parse_trigger("it rains"), None);
        assert_eq!(parse_trigger("every morning at 9"), Some(TriggerSpec::Time(540)));
        for only_some_days in ["at 09:00 on Mondays", "every weekday at 9 am", "on Friday at 17:00"] {
            assert_eq!(parse_trigger(only_some_days), None, "{only_some_days}: never read as every day");
        }
    }

    #[test]
    fn spec_matches_triggers() {
        let z = Trigger { kind: TriggerKind::AppOpened, name: "zoom".into(), t: 0 };
        assert!(TriggerSpec::AppOpened("Zoom".into()).matches(&z));
        assert!(!TriggerSpec::AppOpened("Slack".into()).matches(&z));
        let t = Trigger { kind: TriggerKind::Time, name: "09:00".into(), t: 0 };
        assert!(TriggerSpec::Time(540).matches(&t));
        assert!(!TriggerSpec::Time(541).matches(&t));
        assert!(!TriggerSpec::MeetingSoon.matches(&z));
    }

    #[test]
    fn meetings_fire_two_minutes_ahead_once() {
        let now = 10_000;
        let ev = vec![("a".to_string(), now + 120), ("b".to_string(), now + 121), ("c".to_string(), now - 1), ("d".to_string(), now + 5)];
        let fired: HashSet<String> = ["d".to_string()].into();
        let due = meetings_due(&ev, &fired, now);
        assert_eq!(due.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(due[0].kind, TriggerKind::MeetingSoon);
    }

    #[test]
    fn time_triggers_fire_once_when_crossed() {
        let rules = Rules::parse("## When\n- at 09:00, open Mail\n- at 09:00, open Notes\n- at 17:30: tidy up\n");
        let d = 100 * DAY;
        let nine = d + 9 * H;
        assert!(due_time_triggers(&rules, nine - 60, nine - 1, 0).is_empty());
        let fired = due_time_triggers(&rules, nine - 60, nine, 0);
        assert_eq!(fired.len(), 1, "two rules on one time give one trigger");
        assert_eq!(fired[0].name, "09:00");
        assert_eq!(fired[0].t, nine);
        assert!(due_time_triggers(&rules, nine, nine + 60, 0).is_empty());
        // A long sleep: only a recent miss fires.
        assert!(due_time_triggers(&rules, nine - 3 * H, nine + 10 * 60, 0).is_empty());
        // Time zone: 09:00 at UTC+2 is 07:00 UTC.
        let seven = d + 7 * H;
        assert_eq!(due_time_triggers(&rules, seven - 60, seven, 2 * 3600).len(), 1);
        // Across local midnight.
        let r2 = Rules::parse("## When\n- at 00:05, do x\n");
        let t = d + DAY + 5 * 60;
        assert_eq!(due_time_triggers(&r2, d + DAY - 60, t, 0).len(), 1);
    }

    fn ctx<'a>(now: i64, rules: &'a Rules, tl: &'a [TimelineRow], hist: &'a [SuggestionRec]) -> Ctx<'a> {
        Ctx { now, tz_offset: 0, rules, timeline: tl, history: hist }
    }

    #[test]
    fn rule_suggestion_for_a_matching_trigger() {
        let rules = Rules::parse("## When\n- when a meeting starts, open the notes doc\n- the build fails, open the logs\n");
        let now = 50 * DAY + 10 * H;
        let trig = Trigger { kind: TriggerKind::MeetingSoon, name: "evt1".into(), t: now };
        let s = suggest(&ctx(now, &rules, &[], &[]), &trig);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].source, Source::Rule);
        assert_eq!(s[0].action, "open the notes doc");
        assert!(s[0].text.contains("open the notes doc"));
        assert_eq!(s[0].key, format!("meeting_soon|r:{}", offer_id("open the notes doc")));
    }

    #[test]
    fn quiet_hours_hold_cards() {
        let rules = Rules::parse("## Quiet hours\n- 22:00-07:00\n## When\n- a meeting starts, open the notes doc\n");
        let trig = |now| Trigger { kind: TriggerKind::MeetingSoon, name: "e".into(), t: now };
        let night = 50 * DAY + 23 * H;
        let early = 50 * DAY + 6 * H;
        let day_t = 50 * DAY + 10 * H;
        assert!(suggest(&ctx(night, &rules, &[], &[]), &trig(night)).is_empty());
        assert!(suggest(&ctx(early, &rules, &[], &[]), &trig(early)).is_empty());
        assert_eq!(suggest(&ctx(day_t, &rules, &[], &[]), &trig(day_t)).len(), 1);
        assert!(in_quiet_hours(&rules, night, 0));
        assert!(in_quiet_hours(&rules, night, 3 * 3600), "02:00 local");
        assert!(!in_quiet_hours(&rules, night, 9 * 3600), "08:00 local");
    }

    #[test]
    fn quiet_hours_suggestion_is_held_then_released_after_the_window() {
        let rules = Rules::parse("## Quiet hours\n- 22:00-07:00\n## When\n- a meeting starts, open the notes doc\n");
        let night = 50 * DAY + 23 * H;
        let trig = Trigger { kind: TriggerKind::MeetingSoon, name: "e".into(), t: night };
        let mut held = Held::default();
        assert!(suggest(&ctx(night, &rules, &[], &[]), &trig).is_empty());
        held.hold(trig);
        assert!(held.release(&ctx(night + H, &rules, &[], &[])).is_none(), "still quiet");
        assert_eq!(held.len(), 1);
        let morning = 51 * DAY + 7 * H + 60;
        let mut held2 = Held::default();
        held2.hold(Trigger { kind: TriggerKind::MeetingSoon, name: "e".into(), t: morning - 1800 });
        let out = held2.release(&ctx(morning, &rules, &[], &[]));
        assert_eq!(out.unwrap().1.action, "open the notes doc");
        assert!(held2.is_empty());
    }

    #[test]
    fn held_trigger_is_dropped_when_stale() {
        let rules = Rules::parse("## When\n- a meeting starts, open the notes doc\n");
        let t0 = 50 * DAY + 3 * H;
        let mut held = Held::default();
        held.hold(Trigger { kind: TriggerKind::MeetingSoon, name: "e".into(), t: t0 });
        assert!(held.release(&ctx(t0 + HOLD_MAX_SECS + 1, &rules, &[], &[])).is_none());
        assert!(held.is_empty());
    }

    #[test]
    fn dismissals_never_silence_the_users_own_rule_and_cooldown_blocks_repeats() {
        let rules = Rules::parse("## When\n- a meeting starts, open the notes doc\n");
        let now = 50 * DAY + 10 * H;
        let trig = Trigger { kind: TriggerKind::MeetingSoon, name: "e".into(), t: now };
        let key = suggest(&ctx(now, &rules, &[], &[]), &trig)[0].key.clone();
        let rec = |id, t, o| SuggestionRec { id, trigger: key.clone(), t, outcome: o };
        // Shown 5 minutes ago and still open: cooling down.
        assert!(suggest(&ctx(now, &rules, &[], &[rec(1, now - 300, None)]), &trig).is_empty());
        // One dismissal two days ago: score 0.5, still offered.
        let one = [rec(1, now - 2 * DAY, Some(Outcome::Dismissed))];
        let s = suggest(&ctx(now, &rules, &[], &one), &trig);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].score, 0.5);
        // Two dismissals: the user wrote the rule, so it still runs.
        let two = [rec(1, now - 3 * DAY, Some(Outcome::Dismissed)), rec(2, now - 2 * DAY, Some(Outcome::Dismissed))];
        assert_eq!(suggest(&ctx(now, &rules, &[], &two), &trig).len(), 1);
    }

    #[test]
    fn learned_pattern_is_offered_after_the_trigger_until_dismissed_twice() {
        let rules = Rules::default();
        let mut tl = Vec::new();
        for d in 1..=3 {
            tl.extend(day(d, &[(30, "Notes"), (60, "Slack")]));
        }
        let now = 4 * DAY + 9 * H;
        let trig = Trigger { kind: TriggerKind::AppOpened, name: "Zoom".into(), t: now };
        let s = suggest(&ctx(now, &rules, &tl, &[]), &trig);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].source, Source::Learned);
        assert_eq!(s[0].kind, TriggerKind::RepeatedSequence);
        assert_eq!(s[0].steps, vec!["app:Notes", "app:Slack"]);
        assert!(s[0].text.contains("open Notes, then open Slack"), "{}", s[0].text);
        // A different trigger gets nothing.
        let other = Trigger { kind: TriggerKind::AppOpened, name: "Teams".into(), t: now };
        assert!(suggest(&ctx(now, &rules, &tl, &[]), &other).is_empty());
        // Accepting it ran the steps once, so it is offered the next time too. Two dismissals silence it.
        let past = |outcome| [2, 3].map(|d| SuggestionRec { id: -d, trigger: s[0].key.clone(), t: now - d * DAY, outcome: Some(outcome) });
        assert_eq!(suggest(&ctx(now, &rules, &tl, &past(Outcome::Accepted)), &trig).len(), 1);
        assert!(suggest(&ctx(now, &rules, &tl, &past(Outcome::Dismissed)), &trig).is_empty());
    }

    #[test]
    fn audit_record_has_kinds_only() {
        let v = audit_record(1.0, TriggerKind::RepeatedSequence, Outcome::Accepted);
        assert_eq!(v["kind"], "suggestion");
        assert_eq!(v["trigger"], "repeated_sequence");
        assert_eq!(v["outcome"], "accepted");
        assert_eq!(v.as_object().unwrap().len(), 4);
    }

    #[test]
    fn timeline_row_hides_the_name_in_the_hash() {
        let t = Trigger { kind: TriggerKind::AppOpened, name: "Zoom".into(), t: 5 };
        let r = t.timeline_row();
        assert_eq!((r.kind.as_str(), r.app.as_str()), ("trigger", "app_opened:Zoom"));
        assert!(!r.detail_hash.contains("Zoom"));
    }

    #[test]
    fn local_offset_is_sane() {
        assert!(local_offset_secs(1_700_000_000).abs() <= 14 * 3600);
        assert_eq!(local_minutes(DAY + 90 * 60, 0), 90);
        assert_eq!(local_minutes(DAY + 30 * 60, -3600), 23 * 60 + 30);
    }
}
