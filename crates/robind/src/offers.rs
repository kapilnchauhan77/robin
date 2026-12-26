//! P5 cards: runs the proactive engine when a trigger fires and shows the top suggestion as a `choice_card`
//! (Accept / Dismiss). docs/HANDS.md section 4.
//!
//! Triggers: an app opened, or brought back after half an hour (`app_opened`, from the app's `front_app`), and the clock times of `## When`
//! rules (checked every 30 s). Learned patterns come from the timeline through `proactive::suggest`.
//! An accepted card starts its action as a Hands task. Every card ends with an outcome in memory and an
//! `audit.jsonl` record `{kind:"suggestion", trigger, outcome}`; nothing else about it is logged.
//!
//! Pure apart from the memory database: time is passed in (epoch ms), output is returned.
use crate::engine::Out;
use crate::hands::Hook;
use crate::ipc::Outgoing;
use crate::memory::{Memory, Outcome, SuggestionRec};
use crate::proactive::{self, Ctx, Held, Suggestion, Trigger, TriggerKind};
use crate::rules::Rules;

/// How long a suggestion card shows.
pub const CARD_TTL_MS: u64 = 30_000;
/// A `choice{ok:false}` this close to the card's end is the app's timeout, not a dismissal.
const TIMEOUT_SLACK_MS: f64 = 500.0;
/// With no answer from the app this long after the card's end, it counts as expired.
const GRACE_MS: f64 = 2000.0;
/// How often clock-time rules are checked.
pub const TIMER_MS: f64 = 30_000.0;
const WEEK_SECS: i64 = 7 * 86_400;
/// An app that was in front this recently was switched to, not opened.
const REOPEN_MS: f64 = 30.0 * 60_000.0;

/// The front app became `name` (was `prev`): a timeline row and an `app_opened` trigger, unless it is the same app or
/// one on the `## Ignore apps` list (an ignored app leaves no trace), which any may be while the rules are unknown.
pub fn records_app_switch(rules: &Rules, prev: Option<&str>, name: &str) -> bool {
    !name.is_empty() && prev != Some(name) && !rules.unknown && !rules.ignores_app(name)
}

struct Card {
    id: String,
    /// The suggestion row in memory.
    rec: Option<i64>,
    kind: TriggerKind,
    /// What fired it.
    trig: Trigger,
    /// What Hands does on Accept.
    action: String,
    shown: f64,
}

pub struct Offers {
    card: Option<Card>,
    next: u64,
    /// Clock time (s) up to which time rules were checked.
    last_check: Option<i64>,
    next_timer: f64,
    pruned_day: Option<i64>,
    /// Triggers that fired in quiet hours or under an answer, and clock times that came while Robin was busy or a card was up. A tick
    /// offers them one at a time once nothing is in the way.
    held: Held,
    /// Suggestion rows of cards that Robin's own work took down: they are offered again, so they start no cool-down.
    withdrawn: Vec<i64>,
    /// When each app was last in front.
    left: std::collections::HashMap<String, f64>,
    /// Tests fix the time zone; the daemon uses the Mac's.
    pub tz_override: Option<i32>,
}

fn secs(now: f64) -> i64 {
    (now / 1000.0).floor() as i64
}

/// The unasked cards: a suggestion, ambient help, a notification summary, a demo guide's Run card, the running
/// user monitor's next step and a coding agent's "waiting for you" or "finished" card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unasked {
    Suggestion,
    Ambient,
    Notify,
    Guide,
    Monitor,
    Agents,
}

/// Which unasked cards are on screen now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CardsUp {
    pub suggestion: bool,
    pub ambient: bool,
    pub notify: bool,
    pub guide: bool,
    pub monitor: bool,
    pub agents: bool,
    /// A card the user asked for: "Forget X?", "Which project?", a failed model's, the dot's or a job's
    /// ([`crate::jobs::Jobs::asked_card_up`]).
    pub asked: bool,
}

impl CardsUp {
    /// An unasked card other than `me`'s, or one the user asked for, is up, so `me` waits: no unasked card ever
    /// replaces another.
    pub fn besides(&self, me: Unasked) -> bool {
        self.asked
            || (self.suggestion && me != Unasked::Suggestion)
            || (self.ambient && me != Unasked::Ambient)
            || (self.notify && me != Unasked::Notify)
            || (self.guide && me != Unasked::Guide)
            || (self.monitor && me != Unasked::Monitor)
            || (self.agents && me != Unasked::Agents)
    }
}

impl Default for Offers {
    fn default() -> Self {
        Self::new()
    }
}

impl Offers {
    pub fn new() -> Self {
        Offers { card: None, next: 0, last_check: None, next_timer: 0.0, pruned_day: None, held: Held::default(), withdrawn: vec![], left: Default::default(), tz_override: None }
    }

    fn tz(&self, s: i64) -> i32 {
        self.tz_override.unwrap_or_else(|| proactive::local_offset_secs(s))
    }

    /// The card `id` is a suggestion (its `choice` goes to [`Offers::on_choice`]).
    pub fn owns(&self, id: &str) -> bool {
        self.card.as_ref().is_some_and(|c| c.id == id)
    }

    /// A suggestion card is up.
    pub fn showing(&self) -> bool {
        self.card.is_some()
    }

    pub fn next_deadline(&self) -> Option<f64> {
        let card = self.card.as_ref().map(|c| c.shown + CARD_TTL_MS as f64 + GRACE_MS);
        Some(card.map_or(self.next_timer, |c| c.min(self.next_timer)))
    }

    /// `name` came to the front after `prev`: whether that counts as opening it for an `app_opened` trigger. Switching
    /// back to an app that was in front in the last half hour does not.
    pub fn opened(&mut self, now: f64, prev: Option<&str>, name: &str) -> bool {
        if let Some(p) = prev {
            self.left.insert(p.to_string(), now);
        }
        self.left.get(name).is_none_or(|t| now - t >= REOPEN_MS)
    }

    /// A trigger fired. It is recorded in the timeline; a card shows when no other card, task or question is up
    /// (`busy`, which counts every other unasked card: [`CardsUp::besides`]), it is not quiet hours, and `proactive::suggest` has something. In quiet hours the trigger is held
    /// and offered by [`Offers::tick`] once they end. So is a clock time that comes while something is up: it would not
    /// come again that day.
    pub fn on_trigger(&mut self, now: f64, trig: &Trigger, rules: &Rules, mem: &Memory, busy: bool) -> Vec<Out> {
        let row = trig.timeline_row();
        let _ = mem.record_event(row.t, &row.kind, &row.app, &row.detail_hash);
        let s = secs(now);
        let tz = self.tz(s);
        if proactive::in_quiet_hours(rules, s, tz) {
            self.held.hold(trig.clone());
            return vec![];
        }
        if busy || self.card.is_some() {
            if trig.kind == TriggerKind::Time {
                self.held.hold(trig.clone());
            }
            return vec![];
        }
        let timeline = mem.timeline_since(s - WEEK_SECS).unwrap_or_default();
        let history = self.history(s, mem);
        let ctx = Ctx { now: s, tz_offset: tz, rules, timeline: &timeline, history: &history };
        let mut found = proactive::suggest(&ctx, trig);
        // Highest score first; on a tie the user's own rule before a learned pattern (suggest lists rules first).
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        found.into_iter().next().map(|top| self.show(now, trig.clone(), top, mem)).unwrap_or_default()
    }

    /// A trigger that fired while only an answer was on screen: recorded, and offered by [`Offers::tick`] once the
    /// answer has gone.
    pub fn wait(&mut self, trig: &Trigger, mem: &Memory) {
        let row = trig.timeline_row();
        let _ = mem.record_event(row.t, &row.kind, &row.app, &row.detail_hash);
        self.held.hold(trig.clone());
    }

    /// The suggestions of the last week that the user could answer.
    fn history(&mut self, s: i64, mem: &Memory) -> Vec<SuggestionRec> {
        let mut h = mem.suggestions_since(s - WEEK_SECS).unwrap_or_default();
        self.withdrawn.retain(|id| h.iter().any(|r| r.id == *id));
        h.retain(|r| !self.withdrawn.contains(&r.id));
        h
    }

    /// Shows `top`, which `trig` fired, as the suggestion card.
    fn show(&mut self, now: f64, trig: Trigger, top: Suggestion, mem: &Memory) -> Vec<Out> {
        let rec = mem.add_suggestion(&top.key, secs(now)).ok();
        self.next += 1;
        let id = format!("p{}", self.next);
        self.card = Some(Card { id: id.clone(), rec, kind: top.kind, trig, action: top.action, shown: now });
        // Not asked for: Enter and Esc stay with the user's app, only a click answers it.
        vec![Out::Send(Outgoing::AmbientCard { id, text: top.text, yes: "Accept".into(), no: "Dismiss".into(), ttl_ms: CARD_TTL_MS, keys: false })]
    }

    /// Triggers held, still waiting.
    pub fn held(&self) -> usize {
        self.held.len()
    }

    fn finish(&mut self, now: f64, outcome: Outcome, mem: &Memory) -> Vec<Out> {
        let Some(c) = self.card.take() else { return vec![] };
        if let Some(r) = c.rec {
            let _ = mem.set_outcome(r, outcome);
        }
        let mut out = vec![Out::Audit(proactive::audit_record(now, c.kind, outcome))];
        if outcome == Outcome::Accepted {
            out.push(Out::Hands(Hook::Start { utt: 0, goal: c.action, speech_end: None, trust: Default::default() }));
        }
        out
    }

    /// Robin became busy (a task, a question, a demo): the card goes, so a late Accept cannot replace that work.
    /// A clock time does not come again that day, so its card comes back after the work.
    pub fn on_busy(&mut self, now: f64, busy: bool, mem: &Memory) -> Vec<Out> {
        let Some(c) = self.card.as_ref().filter(|_| busy) else { return vec![] };
        let mut out = vec![Out::Send(Outgoing::DismissChoice { id: c.id.clone() })];
        if c.trig.kind == TriggerKind::Time {
            self.held.hold(c.trig.clone());
            self.withdrawn.extend(c.rec);
        }
        out.extend(self.finish(now, Outcome::Expired, mem));
        out
    }

    /// The app answered the card: Accept starts the action as a task, unless Robin is `busy` with another.
    pub fn on_choice(&mut self, now: f64, id: &str, ok: bool, busy: bool, mem: &Memory) -> Vec<Out> {
        let Some(c) = self.card.as_ref().filter(|c| c.id == id) else { return vec![] };
        let outcome = if ok && busy {
            Outcome::Expired
        } else if ok {
            Outcome::Accepted
        } else if now + TIMEOUT_SLACK_MS >= c.shown + CARD_TTL_MS as f64 {
            Outcome::Expired
        } else {
            Outcome::Dismissed
        };
        self.finish(now, outcome, mem)
    }

    /// The user erases what Robin keeps: the card goes and ends as expired, and of what was held back for later
    /// only the clock times of the user's own rules stay.
    pub fn end_card(&mut self, now: f64, mem: &Memory) -> Vec<Out> {
        self.held.forget_activity();
        let Some(c) = &self.card else { return vec![] };
        let mut out = vec![Out::Send(Outgoing::DismissChoice { id: c.id.clone() })];
        out.extend(self.finish(now, Outcome::Expired, mem));
        out
    }

    /// Another `choice_card` (an approval) took the card's place before the user answered it.
    pub fn replaced(&mut self, now: f64, mem: &Memory) -> Vec<Out> {
        self.finish(now, Outcome::Expired, mem)
    }

    /// Expires an unanswered card, runs clock-time rules every 30 s and prunes memory once a day.
    pub fn tick(&mut self, now: f64, rules: &Rules, mem: &Memory, busy: bool) -> Vec<Out> {
        let mut out = vec![];
        if self.card.as_ref().is_some_and(|c| now >= c.shown + CARD_TTL_MS as f64 + GRACE_MS) {
            out.extend(self.finish(now, Outcome::Expired, mem));
        }
        if now < self.next_timer {
            return out;
        }
        self.next_timer = now + TIMER_MS;
        let s = secs(now);
        let tz = self.tz(s);
        let day = proactive::local_day(s, tz);
        if self.pruned_day != Some(day) {
            self.pruned_day = Some(day);
            let _ = mem.prune(s);
        }
        let from = self.last_check.unwrap_or(s);
        self.last_check = Some(s);
        for trig in proactive::due_time_triggers(rules, from, s, tz) {
            out.extend(self.on_trigger(now, &trig, rules, mem, busy));
        }
        // The best of what was held, once quiet hours are over and nothing else is up. The rest waits for its turn.
        if !busy && self.card.is_none() && !self.held.is_empty() {
            let timeline = mem.timeline_since(s - WEEK_SECS).unwrap_or_default();
            let history = self.history(s, mem);
            let ctx = Ctx { now: s, tz_offset: tz, rules, timeline: &timeline, history: &history };
            if let Some((trig, top)) = self.held.release(&ctx) {
                out.extend(self.show(now, trig, top, mem));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_unasked_card_replaces_another() {
        let none = CardsUp::default();
        for me in [Unasked::Suggestion, Unasked::Ambient, Unasked::Notify, Unasked::Guide] {
            assert!(!none.besides(me));
        }
        // A suggestion waits for an ambient card, a notification summary or a guide's Run card.
        // Every one of them waits for a card the user asked for.
        assert!([Unasked::Suggestion, Unasked::Ambient, Unasked::Notify, Unasked::Guide, Unasked::Monitor, Unasked::Agents].into_iter().all(|me| CardsUp { asked: true, ..none }.besides(me)));
        for up in [CardsUp { ambient: true, ..none }, CardsUp { notify: true, ..none }, CardsUp { guide: true, ..none }] {
            assert!(up.besides(Unasked::Suggestion), "{up:?}");
        }
        // Ambient help and the notification summary wait for the guide's Run card too.
        let guide = CardsUp { guide: true, ..none };
        assert!(guide.besides(Unasked::Ambient) && guide.besides(Unasked::Notify) && !guide.besides(Unasked::Guide));
        assert!(CardsUp { suggestion: true, ..none }.besides(Unasked::Guide));
        // Its own card does not hold a kind back.
        assert!(!CardsUp { suggestion: true, ..none }.besides(Unasked::Suggestion));
        // The monitor's next step waits for every other card, and they for it.
        for up in [CardsUp { suggestion: true, ..none }, CardsUp { ambient: true, ..none }, CardsUp { notify: true, ..none }, CardsUp { guide: true, ..none }] {
            assert!(up.besides(Unasked::Monitor), "{up:?}");
        }
        let monitor = CardsUp { monitor: true, ..none };
        assert!([Unasked::Suggestion, Unasked::Ambient, Unasked::Notify, Unasked::Guide].into_iter().all(|me| monitor.besides(me)));
        assert!(!monitor.besides(Unasked::Monitor));
        // An agent's card waits for the others, and they for it.
        let agents = CardsUp { agents: true, ..none };
        assert!([Unasked::Suggestion, Unasked::Ambient, Unasked::Notify, Unasked::Guide, Unasked::Monitor].into_iter().all(|me| agents.besides(me)));
        assert!(monitor.besides(Unasked::Agents) && !agents.besides(Unasked::Agents));
    }
    use crate::memory::FixedKey;

    fn mem(dir: &tempfile::TempDir) -> Memory {
        Memory::open(&dir.path().join("m.db"), &FixedKey("k".repeat(64))).unwrap()
    }

    fn offers() -> Offers {
        let mut o = Offers::new();
        o.tz_override = Some(0);
        o
    }

    fn rules(text: &str) -> Rules {
        Rules::parse(text)
    }

    /// 2026-12-21 09:00 UTC, in ms.
    const NINE: f64 = 1_798_189_200_000.0;

    fn card(o: &[Out]) -> Option<(String, String)> {
        o.iter().find_map(|x| if let Out::Send(Outgoing::AmbientCard { id, text, keys, .. }) = x {
            assert!(!keys, "a suggestion never takes Enter or Esc");
            Some((id.clone(), text.clone()))
        } else {
            None
        })
    }

    fn opened(app: &str, now: f64) -> Trigger {
        Trigger { kind: TriggerKind::AppOpened, name: app.into(), t: secs(now) }
    }

    #[test]
    fn a_when_rule_card_accepted_starts_the_task_and_is_recorded() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        let o = of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false);
        let (id, text) = card(&o).expect("a card");
        assert_eq!(text, "When I open Zoom, mute Slack?");
        assert!(of.owns(&id));
        let o = of.on_choice(NINE + 3000.0, &id, true, false, &m);
        assert!(o.contains(&Out::Hands(Hook::Start { utt: 0, goal: "mute Slack".into(), speech_end: None, trust: Default::default() })));
        let a = o.iter().find_map(|x| if let Out::Audit(v) = x { Some(v.clone()) } else { None }).unwrap();
        assert_eq!((a["kind"].as_str(), a["trigger"].as_str(), a["outcome"].as_str()), (Some("suggestion"), Some("app_opened"), Some("accepted")));
        assert!(!a.to_string().contains("Zoom") && !a.to_string().contains("Slack"), "no names in the audit");
        let h = m.suggestions_since(0).unwrap();
        assert_eq!((h.len(), h[0].outcome), (1, Some(Outcome::Accepted)));
        assert_eq!(m.timeline_since(0).unwrap()[0].kind, "trigger");
        // the same offer is not shown again within the cool-down
        assert!(card(&of.on_trigger(NINE + 60_000.0, &opened("Zoom", NINE + 60_000.0), &r, &m, false)).is_none());
    }

    #[test]
    fn ignored_apps_leave_no_timeline_row_and_fire_no_trigger() {
        let r = rules("## Ignore apps\n- 1Password\n");
        assert!(!records_app_switch(&r, Some("Mail"), "1password"));
        assert!(records_app_switch(&r, Some("1Password"), "Mail"));
        assert!(!records_app_switch(&r, Some("Mail"), "Mail"), "the same app again is no switch");
        assert!(!records_app_switch(&r, None, ""));
    }

    #[test]
    fn dismiss_expire_busy_and_quiet_hours() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        // busy (a task or question runs): recorded, no card
        assert!(of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, true).is_empty());
        // Esc before the end: dismissed, no task
        let (id, _) = card(&of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false)).unwrap();
        let o = of.on_choice(NINE + 1000.0, &id, false, false, &m);
        assert!(!o.iter().any(|x| matches!(x, Out::Hands(_))));
        assert!(o.iter().any(|x| matches!(x, Out::Audit(v) if v["outcome"] == "dismissed")));
        // the app's own timeout answers false at the end: expired
        let later = NINE + 700_000.0;
        let (id, _) = card(&of.on_trigger(later, &opened("Zoom", later), &r, &m, false)).unwrap();
        let o = of.on_choice(later + CARD_TTL_MS as f64, &id, false, false, &m);
        assert!(o.iter().any(|x| matches!(x, Out::Audit(v) if v["outcome"] == "expired")));
        // no answer at all: expired by the tick
        let later = NINE + 1_400_000.0;
        let (id, _) = card(&of.on_trigger(later, &opened("Zoom", later), &r, &m, false)).unwrap();
        let o = of.tick(later + CARD_TTL_MS as f64 + GRACE_MS, &r, &m, false);
        assert!(o.iter().any(|x| matches!(x, Out::Audit(v) if v["outcome"] == "expired")) && !of.owns(&id));
        // quiet hours hold every card
        let q = rules("## When\n- when I open Zoom, mute Slack\n## Quiet hours\n- 08:00-10:00\n");
        let later = NINE + 2_100_000.0;
        assert!(card(&offers().on_trigger(later, &opened("Zoom", later), &q, &m, false)).is_none());
    }

    #[test]
    fn a_trigger_under_an_answer_is_offered_once_when_the_answer_has_gone() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        of.wait(&opened("Zoom", NINE), &m);
        assert_eq!(m.timeline_since(0).unwrap()[0].kind, "trigger");
        assert!(card(&of.tick(NINE + 1000.0, &r, &m, true)).is_none(), "the answer is still up");
        let t = NINE + 1000.0 + TIMER_MS;
        let (id, text) = card(&of.tick(t, &r, &m, false)).expect("a card");
        assert_eq!(text, "When I open Zoom, mute Slack?");
        of.on_choice(t + 1000.0, &id, false, false, &m);
        assert!(card(&of.tick(t + TIMER_MS, &r, &m, false)).is_none(), "once");
    }

    #[test]
    fn clock_rules_fire_on_the_timer_and_memory_is_pruned() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let old = secs(NINE) - 8 * 86_400;
        m.record_event(old, "app", "Notes", "h").unwrap();
        let r = rules("## When\n- at 09:01, open the standup doc\n");
        let mut of = offers();
        assert!(card(&of.tick(NINE, &r, &m, false)).is_none(), "09:00: not yet");
        assert!(m.timeline_since(0).unwrap().iter().all(|row| row.t != old), "pruned on the first tick");
        assert!(of.tick(NINE + 10_000.0, &r, &m, false).is_empty(), "the timer runs every 30 s");
        let o = of.tick(NINE + 60_000.0, &r, &m, false);
        assert_eq!(card(&o).unwrap().1, "When at 09:01, open the standup doc?");
    }

    #[test]
    fn an_approval_card_replacing_the_suggestion_expires_it() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        let (id, _) = card(&of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false)).unwrap();
        let o = of.replaced(NINE + 100.0, &m);
        assert!(o.iter().any(|x| matches!(x, Out::Audit(v) if v["outcome"] == "expired")));
        assert!(of.on_choice(NINE + 200.0, &id, true, false, &m).is_empty(), "a late answer does nothing");
    }

    #[test]
    fn erasing_the_activity_takes_the_card_away_and_offers_it_no_more() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- at 09:01, open the standup doc\n");
        let mut of = offers();
        of.tick(NINE, &r, &m, false);
        let (id, _) = card(&of.tick(NINE + 60_000.0, &r, &m, false)).unwrap();
        let o = of.end_card(NINE + 61_000.0, &m);
        assert!(o.contains(&Out::Send(Outgoing::DismissChoice { id })));
        assert!(o.iter().any(|x| matches!(x, Out::Audit(v) if v["outcome"] == "expired")));
        assert_eq!(of.held(), 0, "a clock time is held only when a task takes its card");
        assert!(of.end_card(NINE + 62_000.0, &m).is_empty());
    }

    #[test]
    fn of_what_quiet_hours_held_back_erasing_the_activity_leaves_only_the_clock_rules() {
        for erased in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let mut m = mem(&d);
            let r = rules("## When\n- when I open Zoom, mute Slack\n- at 09:01, open the standup doc\n## Quiet hours\n- 08:00-09:30\n");
            let mut of = offers();
            of.tick(NINE, &r, &m, false);
            of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false);
            of.tick(NINE + 60_000.0, &r, &m, false);
            assert_eq!(of.held(), 2);
            if erased {
                assert!(of.end_card(NINE + 61_000.0, &m).is_empty(), "no card is up");
                m.erase().unwrap();
            }
            let o = of.tick(NINE + 31.0 * 60_000.0, &r, &m, false);
            let want = if erased { "When at 09:01, open the standup doc?" } else { "When I open Zoom, mute Slack?" };
            assert_eq!(card(&o).unwrap().1, want);
        }
    }

    #[test]
    fn a_trigger_in_quiet_hours_is_held_and_offered_after_them_when_nothing_is_up() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        // Quiet 08:00-09:30; NINE is 09:00.
        let r = rules("## When\n- when I open Zoom, mute Slack\n## Quiet hours\n- 08:00-09:30\n");
        let mut of = offers();
        assert!(of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false).is_empty());
        assert_eq!(of.held(), 1);
        // Still quiet: the tick shows nothing and keeps it.
        assert!(card(&of.tick(NINE + 60_000.0, &r, &m, false)).is_none());
        assert_eq!(of.held(), 1);
        // After 09:30 but a task runs: still held.
        let after = NINE + 31.0 * 60_000.0;
        assert!(card(&of.tick(after, &r, &m, true)).is_none());
        assert_eq!(of.held(), 1);
        // Nothing up: the card shows once and the hold is empty.
        let o = of.tick(after + TIMER_MS, &r, &m, false);
        assert_eq!(card(&o).unwrap().1, "When I open Zoom, mute Slack?");
        assert_eq!(of.held(), 0);
        assert!(card(&of.tick(after + 2.0 * TIMER_MS, &r, &m, false)).is_none(), "offered once");
    }

    #[test]
    fn a_held_trigger_waits_while_another_card_is_up() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n- at 09:31, open the standup doc\n## Quiet hours\n- 08:00-09:30\n");
        let mut of = offers();
        of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false);
        assert_eq!(of.held(), 1);
        // 09:31: the clock rule fires first and its card is up, so the held trigger waits.
        let t = NINE + 31.0 * 60_000.0;
        of.tick(t - TIMER_MS, &r, &m, true);
        let o = of.tick(t + 1000.0, &r, &m, false);
        assert_eq!(card(&o).unwrap().1, "When at 09:31, open the standup doc?");
        assert_eq!(of.held(), 1, "a card is up: nothing released");
    }

    #[test]
    fn a_clock_rule_that_comes_due_while_something_is_up_is_offered_later() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- at 09:01, open the standup doc\n- at 09:02, open Mail\n");
        let mut of = offers();
        of.tick(NINE, &r, &m, false);
        // Both come due while a task runs.
        assert!(card(&of.tick(NINE + 60_000.0, &r, &m, true)).is_none());
        assert!(card(&of.tick(NINE + 120_000.0, &r, &m, true)).is_none());
        // The task is over: one card, then the other once the first is answered.
        let (id, text) = card(&of.tick(NINE + 150_000.0, &r, &m, false)).unwrap();
        assert_eq!(text, "When at 09:01, open the standup doc?");
        of.on_choice(NINE + 151_000.0, &id, false, false, &m);
        assert_eq!(card(&of.tick(NINE + 180_000.0, &r, &m, false)).unwrap().1, "When at 09:02, open Mail?");
        assert_eq!(of.held(), 0);
    }

    #[test]
    fn a_clock_rule_whose_card_a_question_took_down_comes_back() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- at 09:01, open Mail\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        of.tick(NINE, &r, &m, false);
        assert!(card(&of.tick(NINE + 60_000.0, &r, &m, false)).is_some());
        of.on_busy(NINE + 65_000.0, true, &m);
        assert!(card(&of.tick(NINE + 90_000.0, &r, &m, true)).is_none());
        let (id, text) = card(&of.tick(NINE + 120_000.0, &r, &m, false)).expect("back once the question is over");
        assert_eq!(text, "When at 09:01, open Mail?");
        // Answered: that is the end of it.
        of.on_choice(NINE + 125_000.0, &id, false, false, &m);
        assert!(card(&of.tick(NINE + 150_000.0, &r, &m, false)).is_none());
        // An app's card does not come back.
        let t = NINE + 160_000.0;
        assert!(card(&of.on_trigger(t, &opened("Zoom", t), &r, &m, false)).is_some());
        of.on_busy(t + 1000.0, true, &m);
        assert_eq!(of.held(), 0);
    }

    #[test]
    fn after_quiet_hours_one_opened_app_is_offered_and_the_others_are_dropped() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n- when I open Mail, open Calendar\n- at 09:10, open Notes\n## Quiet hours\n- 08:00-09:30\n");
        let mut of = offers();
        of.tick(NINE, &r, &m, false);
        of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false);
        of.on_trigger(NINE, &opened("Mail", NINE), &r, &m, false);
        of.tick(NINE + 600_000.0, &r, &m, false);
        assert_eq!(of.held(), 3);
        let mut t = NINE + 31.0 * 60_000.0;
        let mut texts = vec![];
        for _ in 0..4 {
            if let Some((id, text)) = card(&of.tick(t, &r, &m, false)) {
                texts.push(text);
                of.on_choice(t + 1000.0, &id, false, false, &m);
            }
            t += TIMER_MS;
        }
        assert_eq!(texts, ["When I open Zoom, mute Slack?", "When at 09:10, open Notes?"], "the clock time still gets its turn");
    }

    #[test]
    fn a_suggestion_never_replaces_work_that_started_after_it() {
        let d = tempfile::tempdir().unwrap();
        let m = mem(&d);
        let r = rules("## When\n- when I open Zoom, mute Slack\n");
        let mut of = offers();
        let (id, _) = card(&of.on_trigger(NINE, &opened("Zoom", NINE), &r, &m, false)).unwrap();
        assert!(of.on_busy(NINE + 100.0, false, &m).is_empty() && of.owns(&id));
        let o = of.on_busy(NINE + 200.0, true, &m);
        assert!(o.contains(&Out::Send(Outgoing::DismissChoice { id: id.clone() })) && !of.showing());
        // An Accept that was already on its way.
        let later = NINE + 700_000.0;
        let (id, _) = card(&of.on_trigger(later, &opened("Zoom", later), &r, &m, false)).unwrap();
        let o = of.on_choice(later + 100.0, &id, true, true, &m);
        assert!(!o.iter().any(|x| matches!(x, Out::Hands(_))) && !of.showing());
    }

    #[test]
    fn switching_back_to_an_app_is_not_opening_it() {
        let mut of = offers();
        assert!(of.opened(NINE, Some("Mail"), "Zoom"), "not in front before");
        // An hour in Zoom, a minute in Mail, and back.
        let t = NINE + 3_600_000.0;
        of.opened(t, Some("Zoom"), "Mail");
        assert!(!of.opened(t + 60_000.0, Some("Mail"), "Zoom"));
        of.opened(t + 120_000.0, Some("Zoom"), "Mail");
        assert!(of.opened(t + 120_000.0 + REOPEN_MS, Some("Mail"), "Zoom"));
    }
}
