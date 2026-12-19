//! Per-utterance state machine. Pure: time is passed in (epoch ms), output is returned.
use crate::apps::{normalize, AppIndex};
use crate::attention::{find_wake, Follow};
use crate::audit::{self, Timing};
use crate::grammar::{self, Resolved};
use crate::ipc::{Action, Outgoing, PresenceState, Transcript};
use crate::safety;
use serde_json::Value;
use std::collections::HashMap;

pub const STABLE_MS: f64 = 200.0;
pub const IDLE_MS: f64 = 1200.0;
pub const PENDING_TIMEOUT_MS: f64 = 10_000.0;
const EPS: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Send(Outgoing),
    Audit(Value),
}

struct Utt {
    id: i64,
    follow_ok: bool,
    for_robin: bool,
    acted: bool,
    closed: bool,
    words: usize,
    speech_end: Option<f64>,
    last_cmd: Option<String>,
    last_change: f64,
    cand: Option<Resolved>,
    cand_heard: f64,
    heard_label: Option<String>,
}

struct Pending {
    utt: i64,
    kind: &'static str,
    target: String,
    speech_end: Option<f64>,
    t_heard: f64,
    t_dispatch: f64,
}

pub struct Engine {
    index: AppIndex,
    utt: Option<Utt>,
    follow: Follow,
    idle_at: Option<f64>,
    pending: HashMap<String, Pending>,
    /// Finished actions whose audit record waits for the utterance's speech-end time (or FINISH_WAIT_MS).
    finished: Vec<(Pending, bool, Option<String>, f64)>,
    next_id: u64,
}

/// How long a finished action's audit record may wait for its utterance's speech-end time.
const FINISH_WAIT_MS: f64 = 2000.0;

fn presence(out: &mut Vec<Out>, idle_at: &mut Option<f64>, state: PresenceState, label: Option<String>) {
    if state != PresenceState::Idle {
        *idle_at = None;
    }
    let label = label.map(|l| l.chars().take(40).collect());
    out.push(Out::Send(Outgoing::Presence { state, label }));
}

impl Engine {
    pub fn new(index: AppIndex) -> Self {
        Self { index, utt: None, follow: Follow::default(), idle_at: None, pending: HashMap::new(), finished: Vec::new(), next_id: 0 }
    }

    pub fn app_count(&self) -> usize {
        self.index.len()
    }

    /// Ends the current utterance: counts it if ignored, or drops presence back to idle.
    fn close_utt(&mut self, now: f64, out: &mut Vec<Out>) {
        let Some(u) = self.utt.as_mut() else { return };
        if u.closed {
            return;
        }
        u.closed = true;
        if !u.acted {
            // Not for Robin, or for Robin but no command came of it: counted, never stored.
            out.push(Out::Audit(audit::ignored(now, u.words)));
            if u.for_robin {
                presence(out, &mut self.idle_at, PresenceState::Idle, None);
            }
        }
        let id = u.id;
        self.flush_finished(now, Some(id), out);
    }

    /// Writes the audit records of finished actions: those of utterance `utt`, and any that waited too long.
    fn flush_finished(&mut self, now: f64, utt: Option<i64>, out: &mut Vec<Out>) {
        let (ready, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.finished)
            .into_iter()
            .partition(|(p, _, _, t_done)| Some(p.utt) == utt || now + EPS >= t_done + FINISH_WAIT_MS);
        self.finished = keep;
        for (p, ok, error, t_done) in ready {
            let tm = Timing { speech_end: p.speech_end, heard: Some(p.t_heard), dispatch: Some(p.t_dispatch), done: Some(t_done) };
            out.push(Out::Audit(audit::action(now, p.kind, &p.target, ok, error.as_deref(), &tm)));
        }
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript) -> Vec<Out> {
        let mut out = Vec::new();
        if self.utt.as_ref().map(|u| u.id) != Some(t.utterance) {
            self.close_utt(now, &mut out);
            self.utt = Some(Utt {
                id: t.utterance,
                follow_ok: self.follow.is_open(now),
                for_robin: false,
                acted: false,
                closed: false,
                words: 0,
                speech_end: None,
                last_cmd: None,
                last_change: now,
                cand: None,
                cand_heard: t.t_heard,
                heard_label: None,
            });
        }
        let norm = normalize(&t.text);
        let wake_rest = find_wake(&t.text);
        let u = self.utt.as_mut().unwrap();
        if u.closed {
            return out;
        }
        if let Some(se) = t.t_speech_end {
            u.speech_end = Some(se);
            // A speech-end time that arrives after the command ran still belongs in its timing.
            let id = u.id;
            for p in self.pending.values_mut().chain(self.finished.iter_mut().map(|f| &mut f.0)) {
                if p.utt == id {
                    p.speech_end = Some(se);
                }
            }
        }
        u.words = t.text.split_whitespace().count();
        if !u.for_robin && (wake_rest.is_some() || u.follow_ok) {
            u.for_robin = true;
            presence(&mut out, &mut self.idle_at, PresenceState::Listening, None);
        }
        let mut dispatch = false;
        if u.for_robin && !u.acted {
            let cmd = wake_rest.unwrap_or(norm);
            // The recogniser sometimes glues a stray fragment onto the last word ("calculatorcul") and then takes it
            // back. Such a partial keeps the command already heard and its 200 ms clock.
            let glued = u.cand.is_some()
                && u.last_cmd.as_deref().is_some_and(|last| cmd.len() > last.len() && cmd.starts_with(last) && !cmd[last.len()..].contains(' '));
            let new_cand = if glued { None } else { grammar::parse(&cmd).and_then(|p| grammar::resolve(&p, &mut self.index)) };
            if glued && !t.is_final {
                // keep u.cand, u.last_cmd and u.last_change
            } else if u.last_cmd.as_deref() != Some(cmd.as_str()) {
                u.cand = new_cand;
                u.last_cmd = Some(cmd);
                u.last_change = now;
                u.cand_heard = t.t_heard;
                let label = u.cand.as_ref().map(|c| c.label());
                if label != u.heard_label {
                    match &label {
                        Some(l) => presence(&mut out, &mut self.idle_at, PresenceState::Heard, Some(l.clone())),
                        None => presence(&mut out, &mut self.idle_at, PresenceState::Listening, None),
                    }
                    u.heard_label = label;
                }
            }
            dispatch = t.is_final && u.cand.is_some();
        } else if u.for_robin && u.acted {
            self.follow.touch(now);
        }
        if dispatch {
            self.dispatch(now, &mut out);
        }
        if t.is_final {
            self.close_utt(now, &mut out);
        }
        out
    }

    fn dispatch(&mut self, now: f64, out: &mut Vec<Out>) {
        let (cand, t_heard, speech_end) = {
            let u = self.utt.as_mut().unwrap();
            u.acted = true;
            (u.cand.clone().unwrap(), u.cand_heard, u.speech_end)
        };
        self.follow.touch(now);
        let kind = cand.kind();
        let target = cand.target().to_string();
        let label = cand.label();
        let built: Result<Action, String> = safety::permit(kind).and_then(|_| match &cand {
            Resolved::OpenApp { path, .. } => Ok(Action::OpenApp { path: path.to_string_lossy().into_owned() }),
            Resolved::QuitApp { path, .. } => self
                .index
                .bundle_id(path)
                .map(|bundle_id| Action::QuitApp { bundle_id })
                .ok_or_else(|| "no bundle id".to_string()),
            Resolved::OpenUrl { url, .. } => Ok(Action::OpenUrl { url: url.clone() }),
        });
        match built {
            Ok(action) => {
                self.next_id += 1;
                let id = format!("a{}", self.next_id);
                presence(out, &mut self.idle_at, PresenceState::Acting, Some(label));
                out.push(Out::Send(Outgoing::Action { id: id.clone(), action }));
                let utt = self.utt.as_ref().map_or(0, |u| u.id);
                self.pending.insert(id, Pending { utt, kind, target, speech_end, t_heard, t_dispatch: now });
            }
            Err(e) => {
                let tm = Timing { speech_end, heard: Some(t_heard), dispatch: Some(now), done: None };
                out.push(Out::Audit(audit::action(now, kind, &target, false, Some(&e), &tm)));
                presence(out, &mut self.idle_at, PresenceState::Error, Some(format!("Can't {}", label.to_lowercase())));
                self.idle_at = Some(now + IDLE_MS);
            }
        }
    }

    pub fn on_action_result(&mut self, now: f64, id: &str, ok: bool, error: Option<&str>, t_done: f64) -> Vec<Out> {
        let mut out = Vec::new();
        let Some(p) = self.pending.remove(id) else { return out };
        let utt = p.utt;
        let closed = self.utt.as_ref().is_none_or(|u| u.id != utt || u.closed);
        self.finished.push((p, ok, if ok { None } else { Some(error.unwrap_or("failed").to_string()) }, t_done));
        if closed {
            self.flush_finished(now, Some(utt), &mut out);
        }
        if ok {
            presence(&mut out, &mut self.idle_at, PresenceState::Done, None);
        } else {
            presence(&mut out, &mut self.idle_at, PresenceState::Error, Some(error.unwrap_or("Failed").to_string()));
        }
        self.idle_at = Some(now + IDLE_MS);
        out
    }

    pub fn tick(&mut self, now: f64) -> Vec<Out> {
        let mut out = Vec::new();
        let stable = self
            .utt
            .as_ref()
            .is_some_and(|u| u.for_robin && !u.acted && !u.closed && u.cand.is_some() && now + EPS >= u.last_change + STABLE_MS);
        if stable {
            self.dispatch(now, &mut out);
        }
        self.flush_finished(now, None, &mut out);
        if self.idle_at.is_some_and(|t| now + EPS >= t) {
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
        }
        let expired: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| now + EPS >= p.t_dispatch + PENDING_TIMEOUT_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for id in expired {
            out.extend(self.fail_pending(now, &id, "timeout"));
        }
        out
    }

    fn fail_pending(&mut self, now: f64, id: &str, why: &str) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(p) = self.pending.remove(id) {
            let tm = Timing { speech_end: p.speech_end, heard: Some(p.t_heard), dispatch: Some(p.t_dispatch), done: None };
            out.push(Out::Audit(audit::action(now, p.kind, &p.target, false, Some(why), &tm)));
            presence(&mut out, &mut self.idle_at, PresenceState::Error, Some(why.to_string()));
            self.idle_at = Some(now + IDLE_MS);
        }
        out
    }

    /// The app connection went away: unfinished actions are recorded as failed.
    pub fn on_disconnect(&mut self, now: f64) -> Vec<Out> {
        let ids: Vec<String> = self.pending.keys().cloned().collect();
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.fail_pending(now, &id, "disconnected"));
        }
        self.utt = None;
        self.idle_at = None;
        out
    }

    pub fn next_deadline(&self) -> Option<f64> {
        let mut d: Option<f64> = None;
        let mut min = |x: f64| d = Some(d.map_or(x, |c: f64| c.min(x)));
        if let Some(u) = &self.utt {
            if u.for_robin && !u.acted && !u.closed && u.cand.is_some() {
                min(u.last_change + STABLE_MS);
            }
        }
        if let Some(t) = self.idle_at {
            min(t);
        }
        for p in self.pending.values() {
            min(p.t_dispatch + PENDING_TIMEOUT_MS);
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppEntry;

    fn eng() -> Engine {
        Engine::new(AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
        ]))
    }

    fn tr(u: i64, text: &str, fin: bool, se: Option<f64>, heard: f64) -> Transcript {
        Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: heard }
    }

    fn actions(o: &[Out]) -> Vec<&Outgoing> {
        o.iter()
            .filter_map(|x| match x {
                Out::Send(a @ Outgoing::Action { .. }) => Some(a),
                _ => None,
            })
            .collect()
    }

    fn states(o: &[Out]) -> Vec<PresenceState> {
        o.iter()
            .filter_map(|x| match x {
                Out::Send(Outgoing::Presence { state, .. }) => Some(*state),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn final_dispatches_immediately() {
        let mut e = eng();
        let o = e.on_transcript(1000.0, &tr(1, "Robin, open Calculator.", true, Some(990.0), 1000.0));
        let a = actions(&o);
        assert_eq!(a.len(), 1);
        match a[0] {
            Outgoing::Action { action: Action::OpenApp { path }, .. } => assert!(path.ends_with("Calculator.app")),
            x => panic!("{x:?}"),
        }
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Heard, PresenceState::Acting]);
    }

    #[test]
    fn stability_timer() {
        let mut e = eng();
        let o = e.on_transcript(1000.0, &tr(1, "Robin open", false, None, 1000.0));
        assert!(actions(&o).is_empty());
        assert_eq!(e.next_deadline(), None);
        let o = e.on_transcript(1100.0, &tr(1, "Robin open Calculator", false, None, 1100.0));
        assert!(actions(&o).is_empty());
        assert_eq!(e.next_deadline(), Some(1300.0));
        assert!(actions(&e.tick(1250.0)).is_empty());
        // unchanged repeat does not reset the timer
        e.on_transcript(1250.0, &tr(1, "Robin, open Calculator", false, None, 1250.0));
        assert_eq!(e.next_deadline(), Some(1300.0));
        let o = e.tick(1300.0);
        assert_eq!(actions(&o).len(), 1);
        assert_eq!(e.next_deadline().map(|d| d > 1300.0), Some(true)); // pending timeout only
    }

    #[test]
    fn text_change_resets_timer_and_one_per_utterance() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "Robin open Notes", false, None, 1000.0));
        e.on_transcript(1150.0, &tr(1, "Robin open Notes please", false, None, 1150.0));
        assert!(actions(&e.tick(1300.0)).is_empty());
        assert_eq!(actions(&e.tick(1350.0)).len(), 1);
        let o = e.on_transcript(1400.0, &tr(1, "Robin open Notes please", true, Some(1390.0), 1400.0));
        assert!(actions(&o).is_empty());
        assert!(actions(&e.tick(5000.0)).is_empty());
    }

    #[test]
    fn partial_losing_match_goes_back_to_listening() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open notes", false, None, 0.0));
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Heard]);
        let o = e.on_transcript(50.0, &tr(1, "robin open notes and photos", false, None, 50.0));
        assert_eq!(states(&o), vec![PresenceState::Listening]);
        assert_eq!(e.next_deadline(), None);
    }

    #[test]
    fn glued_fragment_keeps_the_command_and_its_clock() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open notes", false, None, 0.0));
        let o = e.on_transcript(150.0, &tr(1, "robin open notesx", false, None, 150.0));
        assert!(states(&o).is_empty());
        assert_eq!(actions(&e.tick(200.0)).len(), 1);
    }

    #[test]
    fn wake_word_after_room_talk_in_one_utterance() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "By the way. Okay, Robin, open Notes.", false, Some(0.0), 0.0));
        assert_eq!(actions(&e.tick(200.0)).len(), 1);
    }

    #[test]
    fn no_wake_word_is_ignored_and_counted() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "open calculator", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert!(states(&o).is_empty());
        match &o[..] {
            [Out::Audit(v)] => {
                assert_eq!(v["kind"], "ignored");
                assert_eq!(v["words"], 2);
            }
            x => panic!("{x:?}"),
        }
        // never counted twice
        assert!(e.on_transcript(10.0, &tr(2, "hello", false, None, 10.0)).is_empty());
    }

    #[test]
    fn follow_up_window() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "robin open calculator", true, Some(990.0), 1000.0));
        let o = e.on_transcript(5000.0, &tr(2, "open notes", true, Some(4990.0), 5000.0));
        assert_eq!(actions(&o).len(), 1);
        // window renews from the follow-up command
        let o = e.on_transcript(12_000.0, &tr(3, "open calculator", true, Some(11_990.0), 12_000.0));
        assert_eq!(actions(&o).len(), 1);
        let o = e.on_transcript(21_000.0, &tr(4, "open calculator", true, Some(20_990.0), 21_000.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn follow_up_only_decided_at_utterance_start() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        // utterance starts after the window closed, keeps going into where it would have been open
        e.on_transcript(9000.0, &tr(2, "open", false, None, 9000.0));
        let o = e.on_transcript(9100.0, &tr(2, "open notes", true, None, 9100.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn no_match_is_idle_after_final() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, open calculatorcul", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Idle]);
    }

    #[test]
    fn quit_has_bundle_id() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin quit Calculator", true, None, 0.0));
        match actions(&o)[0] {
            Outgoing::Action { action: Action::QuitApp { bundle_id }, .. } => assert_eq!(bundle_id, "com.apple.calculator"),
            x => panic!("{x:?}"),
        }
    }

    #[test]
    fn url_action() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin open excalidraw", true, None, 0.0));
        match actions(&o)[0] {
            Outgoing::Action { action: Action::OpenUrl { url }, .. } => assert_eq!(url, "https://excalidraw.com"),
            x => panic!("{x:?}"),
        }
    }

    #[test]
    fn result_flow_audit_and_idle() {
        let mut e = eng();
        let o = e.on_transcript(1100.0, &tr(1, "robin open calculator", false, Some(1000.0), 1060.0));
        assert!(actions(&o).is_empty());
        let o = e.tick(1300.0);
        let id = match actions(&o)[0] {
            Outgoing::Action { id, .. } => id.clone(),
            _ => unreachable!(),
        };
        let o = e.on_action_result(1400.0, &id, true, None, 1380.0);
        assert_eq!(states(&o), vec![PresenceState::Done]);
        assert!(!o.iter().any(|x| matches!(x, Out::Audit(_))), "audit waits for the utterance to end");
        let o = e.on_transcript(2000.0, &tr(1, "robin open calculator", true, Some(1000.0), 2000.0));
        let v = o.iter().find_map(|x| if let Out::Audit(v) = x { Some(v) } else { None }).unwrap();
        assert_eq!(v["kind"], "open_app");
        assert_eq!(v["target"], "Calculator");
        assert_eq!(v["ok"], true);
        assert_eq!(v["ms"]["speech_end_to_heard"], 60.0);
        assert_eq!(v["ms"]["speech_end_to_dispatch"], 300.0);
        assert_eq!(v["ms"]["speech_end_to_done"], 380.0);
        assert_eq!(states(&e.tick(2600.0)), vec![PresenceState::Idle]);
    }

    #[test]
    fn failed_result_is_error() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let id = match actions(&o)[0] {
            Outgoing::Action { id, .. } => id.clone(),
            _ => unreachable!(),
        };
        let o = e.on_action_result(10.0, &id, false, Some("not found"), 9.0);
        assert_eq!(states(&o), vec![PresenceState::Error]);
        let v = o.iter().find_map(|x| if let Out::Audit(v) = x { Some(v) } else { None }).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "not found");
        assert!(v["ms"]["speech_end_to_heard"].is_null()); // no speech end known
    }

    #[test]
    fn disconnect_fails_pending() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let o = e.on_disconnect(5.0);
        let v = o.iter().find_map(|x| if let Out::Audit(v) = x { Some(v) } else { None }).unwrap();
        assert_eq!(v["error"], "disconnected");
        assert_eq!(e.next_deadline(), None);
    }

    #[test]
    fn speech_end_uses_latest_seen() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", false, Some(-100.0), 0.0));
        let o = e.on_transcript(10.0, &tr(1, "robin open calculator", true, None, 10.0));
        let id = match actions(&o)[0] {
            Outgoing::Action { id, .. } => id.clone(),
            _ => unreachable!(),
        };
        let o = e.on_action_result(50.0, &id, true, None, 40.0);
        let v = o.iter().find_map(|x| if let Out::Audit(v) = x { Some(v) } else { None }).unwrap();
        assert_eq!(v["ms"]["speech_end_to_dispatch"], 110.0);
    }
}
