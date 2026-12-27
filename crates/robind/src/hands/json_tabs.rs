//! One checked Tab at a time, using focus evidence tied to the task's original snapshot.
use super::{lines, normalize, Action, Answer, Element, Hands, Out, Phase, Screen, Task, MAX_ACTIONS};
use crate::ipc::{After, Expect, ExpectFocus, Layer, FRONT_WINDOW_SNAPSHOT};
use serde::Deserialize;
use std::ops::{Deref, DerefMut};

const INVALID: &str = "invalid Tab sequence";
const NO_FOCUS: &str = "I stopped the Tab sequence because I couldn't verify the focus.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    action: Tabs,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tabs {
    kind: Kind,
    count: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Tabs,
}

pub(super) fn parse(text: &str) -> Result<Answer, String> {
    if text.contains('\\') {
        return Err(INVALID.into());
    }
    let Reply { action: Tabs { kind: Kind::Tabs, count } } = serde_json::from_str(text).map_err(|_| INVALID)?;
    if !(2..=MAX_ACTIONS).contains(&count) {
        return Err(INVALID.into());
    }
    Ok(Answer::Tabs { count })
}

#[derive(Default)]
pub(super) enum State {
    #[default]
    Ready,
    Running(Series),
    Spent,
}

pub(super) struct Series {
    remaining: u32,
    visited: Vec<String>,
    interrupted: bool,
}

/// Retain the application of settings even if a later update restores their old values.
#[derive(Default)]
pub(super) struct Settings {
    config: lines::Config,
    pub(super) revision: u64,
}

impl Deref for Settings {
    type Target = lines::Config;

    fn deref(&self) -> &Self::Target {
        &self.config
    }
}

impl DerefMut for Settings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.revision += 1;
        &mut self.config
    }
}

impl State {
    pub(super) fn in_flight(&self) -> bool {
        matches!(self, Self::Running(_))
    }

    pub(super) fn interrupted(&self) -> bool {
        matches!(self, Self::Running(series) if series.interrupted)
    }

    pub(super) fn interrupt(&mut self) -> bool {
        if let Self::Running(series) = self {
            series.interrupted = true;
            true
        } else {
            false
        }
    }
}

fn safe_focus(sc: &Screen, e: &Element) -> bool {
    let label = normalize(&e.label);
    e.enabled && !e.secure && e.layer == Layer::Window && e.dialog.is_none()
        && matches!(e.role.as_str(), "AXTextField" | "AXTextArea" | "AXSearchField" | "AXButton" | "AXCheckBox" | "AXRadioButton" | "AXLink" | "AXTab")
        && !label.is_empty() && !e.id.is_empty() && e.id != super::UNLISTED
        && sc.elements.iter().filter(|other| other.id == e.id || other.role == e.role && normalize(&other.label) == label).count() == 1
}

fn task_screen<'a>(t: &'a Task, front: Option<&str>) -> Option<&'a Screen> {
    let sc = t.screen.as_ref()?;
    let app = sc.front_app.as_deref()?;
    (!t.front_moved && front.is_none_or(|front| front == app) && !app.trim().is_empty() && app != "Robin"
        && sc.task.as_deref() == Some(t.id.as_str())
        && sc.snapshot.as_deref().is_some_and(|id| !id.trim().is_empty() && id != FRONT_WINDOW_SNAPSHOT)
        && sc.pid.is_some_and(|pid| (1..=i64::from(i32::MAX)).contains(&pid))
        && sc.window.is_some_and(|window| (1..=i64::from(u32::MAX)).contains(&window))
        && sc.window_title.as_deref().is_some_and(|title| !title.trim().is_empty())
        && !sc.cut && !sc.elements_cut && !sc.alert
        && sc.elements.iter().all(|e| matches!(e.layer, Layer::Window | Layer::Menubar) && e.dialog.is_none()))
        .then_some(sc)
}

fn advanced_focus<'a>(sc: &'a Screen, after: &After, visited: &[String]) -> Option<&'a Element> {
    if after.pid != sc.pid || after.app != sc.front_app || after.window != sc.window
        || after.title != sc.window_title || after.layer != Layer::Window || after.dialog.is_some()
    {
        return None;
    }
    let focus = after.focus.as_ref()?;
    let id = focus.id.as_ref()?;
    if focus.secure || visited.contains(id) {
        return None;
    }
    sc.elements.iter().find(|e| {
        e.id == *id && e.role == focus.role && Some(e.label.as_str()) == focus.label.as_deref() && safe_focus(sc, e)
    })
}

impl Task {
    pub(super) fn tabs_expect(&self) -> Expect {
        let sc = self.screen.as_ref().expect("Tab sequence has a task snapshot");
        let e = self.focused().expect("Tab sequence has a checked focus");
        Expect {
            pid: sc.pid,
            window: sc.window,
            focus: Some(ExpectFocus { role: e.role.clone(), label: e.label.clone() }),
            ..Default::default()
        }
    }
}

impl Hands {
    pub(super) fn on_tabs(&mut self, now: f64, count: u32, out: &mut Vec<Out>) {
        let t = self.task.as_ref().unwrap();
        if t.ln.on {
            return;
        }
        if now >= t.deadline.min(t.budget_end) {
            out.extend(self.tick(now));
            return;
        }
        if !matches!(t.tabs, State::Ready) {
            return self.bad_answer(now, "the Tab sequence already ran; use the new view", out);
        }
        if count > MAX_ACTIONS.saturating_sub(t.actions) {
            return self.end(now, "failed", "limit", Some(("There aren't enough steps left for that Tab sequence.", true)), out);
        }
        let first = task_screen(t, self.front_app.as_deref()).filter(|_| self.cfg.revision == t.tabs_settings).and_then(|sc| {
            let mut focused = sc.elements.iter().filter(|e| e.focused);
            let e = focused.next()?;
            (focused.next().is_none() && sc.focused_role.as_ref().is_none_or(|role| role == &e.role) && safe_focus(sc, e))
                .then(|| e.id.clone())
        });
        let Some(first) = first else {
            return self.end(now, "stopped", "tabs_focus", Some((NO_FOCUS, false)), out);
        };
        self.task.as_mut().unwrap().tabs = State::Running(Series { remaining: count, visited: vec![first], interrupted: false });
        self.dispatch_tab(now, out);
    }

    fn dispatch_tab(&mut self, now: f64, out: &mut Vec<Out>) {
        let key = Action::Key { keys: "tab".into() };
        let Some((mut planned, approval)) = self.judged(now, key, out) else { return };
        if approval.is_some() {
            let text = "I stopped the Tab sequence. Ask for one Tab at a time so I can ask for your OK.";
            return self.end(now, "stopped", "tabs_needs_single", Some((text, false)), out);
        }
        let t = self.task.as_mut().unwrap();
        planned.wire["into"] = serde_json::json!(t.focused().unwrap().id);
        t.bad = 0;
        self.execute(now, planned, out);
    }

    pub(super) fn after_tab(&mut self, now: f64, wait: f64, after: Option<&After>, out: &mut Vec<Out>) {
        let t = self.task.as_mut().unwrap();
        if t.tabs.interrupted() {
            return self.after_act(now, wait, false, None, out);
        }
        let sc = task_screen(t, self.front_app.as_deref());
        let State::Running(series) = &t.tabs else { return };
        let progress = sc.zip(after).filter(|_| self.cfg.revision == t.tabs_settings)
            .and_then(|(sc, after)| advanced_focus(sc, after, &series.visited))
            .map(|e| (e.id.clone(), e.role.clone()));
        // The matching reply (or timeout) already settled this action.
        t.phase = Phase::Plan;
        let Some((id, role)) = progress else {
            return self.end(now, "stopped", "tabs_focus", Some((NO_FOCUS, false)), out);
        };
        let State::Running(series) = &mut t.tabs else { unreachable!() };
        series.remaining -= 1;
        if series.remaining == 0 {
            t.tabs = State::Spent;
            return self.look(now, out);
        }
        series.visited.push(id.clone());
        // Keep the snapshot and its ids. The matched after updates only what has the keyboard.
        let sc = t.screen.as_mut().unwrap();
        sc.focused_role = Some(role);
        for e in &mut sc.elements {
            e.focused = e.id == id;
        }
        self.dispatch_tab(now, out);
    }
}
