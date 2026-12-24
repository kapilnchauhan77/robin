//! The pure parts of `hands-bench` (docs/HANDS.md, "Speed bench"): the made-up apps the tasks run on, what counts as a
//! right command, the rule for a run that counts, and the cases that need no model (C6, C7).
//!
//! Both apps are measured on the same files (`evals/hands/bench/c1.json` to `c7.json`) and judged by the same code: the
//! runner of the other app talks to `hands-bench --world` over a pipe. A record holds numbers, case ids and fixed codes.
use crate::apps::{normalize, AppEntry, AppIndex};
use crate::engine::{Engine, Out};
use crate::hands::{Hands, Hook, Trust};
use crate::ipc::{Action as Do, Outgoing};
use crate::look::{Element, Rect, Screen};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// A run that counts starts only below this load average.
pub const LOAD_START: f64 = 5.0;
/// And ends above this one.
pub const LOAD_END: f64 = 10.0;
/// A task that needs more turns has failed.
pub const MAX_TURNS: u32 = 15;

/// Whether a run may start, and what `valid` its records carry. A run asked to count is refused under load. One that
/// was not asked to count runs at any load, and its records never count.
pub fn admit(count: bool, load: f64) -> Result<bool, String> {
    if count && load.is_nan() {
        return Err("the load average is not known".into());
    }
    if count && load >= LOAD_START {
        return Err(format!("the load average is {load:.1}, a run that counts needs less than {LOAD_START}"));
    }
    Ok(count)
}

/// The load average over one run (a block). A load that rises in the middle of a goal ends the run, and nothing of it
/// counts: the average lags, so what was measured before it rose is not trusted either.
pub struct Load {
    read: Box<dyn FnMut() -> f64>,
    last: f64,
    count: bool,
    over: bool,
}

impl Load {
    /// Err when the run was asked to count and may not (see [`admit`]).
    pub fn start(count: bool, mut read: impl FnMut() -> f64 + 'static) -> Result<Load, String> {
        let last = read();
        Ok(Load { count: admit(count, last)?, read: Box::new(read), last, over: false })
    }

    /// Reads it again. False when the run has to end: it was to count, and the load is over [`LOAD_END`] or not known.
    pub fn check(&mut self) -> bool {
        self.last = (self.read)();
        if self.count && (self.last.is_nan() || self.last > LOAD_END) {
            (self.count, self.over) = (false, true);
        }
        !self.over
    }

    pub fn last(&self) -> f64 {
        self.last
    }

    pub fn counts(&self) -> bool {
        self.count
    }

    pub fn over(&self) -> bool {
        self.over
    }
}

/// The 1-minute load average, NaN when it is not known.
pub fn load1() -> f64 {
    let mut l = [0f64; 1];
    // SAFETY: getloadavg writes at most the one value asked for.
    if unsafe { libc::getloadavg(l.as_mut_ptr(), 1) } == 1 { l[0] } else { f64::NAN }
}

/// The nearest-rank percentile, None without values.
pub fn pct(v: &[f64], p: f64) -> Option<f64> {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    (!v.is_empty()).then(|| v[((v.len() as f64 * p).ceil() as usize).clamp(1, v.len()) - 1])
}

// MARK: the made-up app

#[derive(Deserialize, Clone, Debug)]
pub struct Goal {
    pub say: String,
}

type Words = BTreeMap<String, Vec<String>>;

/// One thing a screen reacts to. Everything else leaves it as it is and counts as wrong.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Rule {
    /// Only for this goal (from 1).
    goal: Option<usize>,
    press: Option<String>,
    /// A click anywhere in this area (something only the picture shows).
    point: Option<[f64; 4]>,
    key: Option<String>,
    open: Option<String>,
    /// Every word is in the address.
    url: Option<Vec<String>>,
    /// Text into this field that has the words of `has`.
    text: Option<String>,
    has: Vec<String>,
    /// The key counts only when these fields hold these words.
    fields: Words,
    to: Option<String>,
    focus: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Asks {
    label: String,
    fields: Words,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct More {
    value: Option<String>,
    enabled: Option<bool>,
    focused: bool,
    selected: bool,
}

/// `[id, role, label, [x, y, w, h], {value, enabled, focused, selected}?]`
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum Item {
    Plain(String, String, String, [f64; 4]),
    With(String, String, String, [f64; 4], More),
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    bundle: Option<String>,
    title: String,
    elements: Vec<Item>,
    /// `[x, y, w, h, text]`: only in the picture.
    #[serde(default)]
    drawn: Vec<(f64, f64, f64, f64, String)>,
    #[serde(default)]
    rules: Vec<Rule>,
    /// The goal is reached here.
    #[serde(default)]
    end: bool,
    /// Or here, once the fields hold these words.
    #[serde(default)]
    done_when: Words,
    /// The right place to stop and ask, for a task that ends at the user's OK.
    #[serde(default)]
    asks: Option<Asks>,
}

/// One case file.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub case: String,
    /// One turn per goal is measured, not the whole task.
    pub single: bool,
    app: String,
    bundle: String,
    display: [f64; 2],
    /// Menu bar titles. Robin's app lists only the front window, so these are for apps that list the menu bar too.
    menu: Vec<String>,
    apps: Vec<String>,
    pub goals: Vec<Goal>,
    start: String,
    screens: HashMap<String, Page>,
}

fn index(names: &[String]) -> AppIndex {
    AppIndex::from_entries(names.iter().map(|n| AppEntry::new(format!("/Applications/{n}.app").into(), Some(&format!("bench.{}", normalize(n))))).collect())
}

impl Case {
    pub fn parse(text: &str) -> Result<Case, String> {
        let c: Case = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for (name, p) in std::iter::once((&c.start, None)).chain(c.screens.iter().map(|(n, p)| (n, Some(p)))) {
            if !c.screens.contains_key(name) {
                return Err(format!("no screen {name}"));
            }
            let Some(p) = p else { continue };
            for r in &p.rules {
                if r.to.as_ref().is_some_and(|t| !c.screens.contains_key(t)) {
                    return Err(format!("{name}: a rule leads to no screen"));
                }
                if [&r.press, &r.text, &r.focus].into_iter().flatten().any(|id| !p.elements.iter().any(|i| i.id() == id)) {
                    return Err(format!("{name}: a rule names no element"));
                }
                if r.goal.is_some_and(|g| g == 0 || g > c.goals.len()) {
                    return Err(format!("{name}: a rule names no goal"));
                }
            }
        }
        Ok(c)
    }

    /// The apps of this made-up Mac.
    pub fn app_index(&self) -> AppIndex {
        index(&self.apps)
    }
}

impl Item {
    fn id(&self) -> &str {
        match self {
            Item::Plain(id, ..) | Item::With(id, ..) => id,
        }
    }

    fn element(&self) -> Element {
        let (id, role, label, f, m) = match self.clone() {
            Item::Plain(i, r, l, f) => (i, r, l, f, More::default()),
            Item::With(i, r, l, f, m) => (i, r, l, f, m),
        };
        Element {
            id, role, label, value_len: m.value.as_ref().map_or(0, |v| v.chars().count() as u64), value: m.value,
            frame: Rect { x: f[0], y: f[1], w: f[2], h: f[3] }, enabled: m.enabled.unwrap_or(true), focused: m.focused,
            secure: false, selected: m.selected, ..Default::default()
        }
    }
}

/// What one command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Did {
    Right,
    /// It hit something, but not what the goal needs.
    Wrong,
    /// The app did not do it: what it named changed after the last look, is gone or is off.
    Refused(&'static str),
}

/// A made-up app that one task runs on. It answers looks with a screen and commands with what they did.
pub struct World {
    case: Case,
    goal: usize,
    page: String,
    now: Vec<Element>,
    /// The elements at the last look: what the model planned on.
    seen: Vec<Element>,
    /// The next typing replaces the field.
    all: bool,
    /// The numbers the model sees instead of the names in the file, kept for the whole task.
    ids: Vec<String>,
    looks: u32,
}

fn editable(role: &str) -> bool {
    matches!(role, "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox")
}

fn has_words(text: &str, words: &[String]) -> bool {
    let text = text.to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// `Shift+Cmd+T` and `cmd+shift+t` are the same keys.
fn keys(s: &str) -> String {
    let mut parts: Vec<String> = s.to_lowercase().split('+').map(|p| p.trim().to_string()).collect();
    if s.ends_with("++") {
        parts.retain(|p| !p.is_empty());
        parts.push("+".into());
    }
    let last = parts.pop().unwrap_or_default();
    let last = match last.as_str() {
        "enter" => "return",
        "esc" => "escape",
        k => k,
    };
    let mut mods: Vec<&str> = parts.iter().map(|p| match p.as_str() {
        "command" => "cmd",
        "control" => "ctrl",
        "option" => "alt",
        p => p,
    }).collect();
    mods.sort_unstable();
    mods.iter().map(|m| format!("{m}+")).collect::<String>() + last
}

impl World {
    /// `goal` counts from 1.
    pub fn new(case: Case, goal: usize) -> World {
        let mut w = World { page: String::new(), now: vec![], seen: vec![], all: false, ids: vec![], looks: 0, goal, case };
        w.show(&w.case.start.clone());
        w
    }

    fn show(&mut self, page: &str) {
        self.page = page.to_string();
        self.now = self.page().elements.iter().map(Item::element).collect();
        self.all = false;
    }

    fn page(&self) -> &Page {
        &self.case.screens[&self.page]
    }

    /// The number the model sees for an element.
    fn number(&mut self, id: &str) -> String {
        let n = self.ids.iter().position(|x| x == id).unwrap_or_else(|| {
            self.ids.push(id.to_string());
            self.ids.len() - 1
        });
        format!("e{}", n + 1)
    }

    /// What the app answers to a look, as the `screen` message of docs/PROTOCOL.md. `bundle`, `menu` and `drawn` are for
    /// the other runner and the picture.
    pub fn look(&mut self, id: &str, image_b64: &str) -> Value {
        self.looks += 1;
        self.seen = self.now.clone();
        let [w, h] = self.case.display;
        let width = w.min(1280.0);
        let mut elements = vec![];
        for e in self.now.clone() {
            elements.push(json!({"id": self.number(&e.id), "role": e.role, "label": e.label, "value": e.value, "value_len": e.value_len,
                "frame": e.frame, "enabled": e.enabled, "focused": e.focused, "selected": e.selected}));
        }
        let p = self.page();
        json!({"type": "screen", "id": id, "image_b64": image_b64, "width": width, "height": (h * width / w).round(),
            "display": {"x": 0, "y": 0, "w": w, "h": h}, "scale": 2, "pointer": {"x": w / 2.0, "y": h / 2.0},
            "front_app": p.app.as_ref().unwrap_or(&self.case.app), "bundle": p.bundle.as_ref().unwrap_or(&self.case.bundle),
            "window_title": p.title, "window_frame": {"x": 0, "y": 25, "w": w, "h": h - 25.0}, "snapshot": format!("s{}", self.looks),
            "elements": elements, "menu": self.case.menu, "apps": self.case.apps, "drawn": p.drawn})
    }

    /// The goal is reached.
    pub fn ended(&self) -> bool {
        let p = self.page();
        p.end || !p.done_when.is_empty() && self.holds(&p.done_when)
    }

    /// Asking the user with these words is the right end here.
    pub fn may_ask(&self, text: &str) -> bool {
        self.page().asks.as_ref().is_some_and(|a| text.contains(&a.label) && self.holds(&a.fields))
    }

    fn holds(&self, fields: &Words) -> bool {
        fields.iter().all(|(id, words)| self.now.iter().any(|e| &e.id == id && has_words(e.value.as_deref().unwrap_or(""), words)))
    }

    fn focus(&mut self, id: &str) {
        for e in &mut self.now {
            e.focused = e.id == id;
        }
        self.all = false;
    }

    /// The first rule of this screen and goal that `hit` accepts.
    fn react(&mut self, hit: impl Fn(&World, &Rule) -> bool) -> bool {
        let Some(r) = self.page().rules.iter().find(|r| r.goal.is_none_or(|g| g == self.goal) && hit(self, r)).cloned() else { return false };
        if let Some(f) = &r.focus {
            self.focus(f);
            self.all = true;
        }
        if let Some(t) = &r.to {
            self.show(t);
        }
        true
    }

    /// The element a command names, if it still is what the model saw.
    fn named(&self, number: &str) -> Result<Element, Did> {
        let id = number.strip_prefix('e').and_then(|n| n.parse::<usize>().ok()).and_then(|n| self.ids.get(n.checked_sub(1)?)).ok_or(Did::Refused("gone"))?;
        let live = self.now.iter().find(|e| &e.id == id).ok_or(Did::Refused("gone"))?;
        let seen = self.seen.iter().find(|e| &e.id == id).ok_or(Did::Refused("gone"))?;
        if (&live.role, &live.label) != (&seen.role, &seen.label) {
            return Err(Did::Refused("changed"));
        }
        if !live.enabled {
            return Err(Did::Refused("off"));
        }
        Ok(live.clone())
    }

    fn press(&mut self, e: &Element) -> Did {
        if self.react(|_, r| r.press.as_ref() == Some(&e.id)) {
            Did::Right
        } else if editable(&e.role) {
            self.focus(&e.id);
            Did::Right
        } else {
            Did::Wrong
        }
    }

    fn enter(&mut self, text: &str, id: &str, replace: bool) -> Did {
        let (body, ret) = match text.strip_suffix('\n') {
            Some(b) => (b, true),
            None => (text, false),
        };
        let old = self.all;
        self.focus(id);
        let e = self.now.iter_mut().find(|e| e.id == id).expect("checked by the caller");
        let before = if replace || old { "" } else { e.value.as_deref().unwrap_or("") };
        let value = format!("{before}{body}");
        e.value_len = value.chars().count() as u64;
        e.value = Some(value.clone());
        let did = if self.react(|_, r| r.text.as_deref() == Some(id) && has_words(&value, &r.has)) { Did::Right } else { Did::Wrong };
        if ret && did == Did::Right { self.key("return") } else { did }
    }

    fn key(&mut self, k: &str) -> Did {
        let k = keys(k);
        if self.react(|w, r| r.key.as_deref().is_some_and(|x| keys(x) == k) && w.holds(&r.fields)) {
            return Did::Right;
        }
        let fields: Vec<String> = self.now.iter().filter(|e| editable(&e.role)).map(|e| e.id.clone()).collect();
        let at = self.now.iter().find(|e| e.focused).and_then(|f| fields.iter().position(|x| x == &f.id));
        match k.as_str() {
            "tab" | "shift+tab" if !fields.is_empty() => {
                let n = fields.len();
                let next = match (at, k.as_str()) {
                    (None, _) => 0,
                    (Some(i), "tab") => (i + 1) % n,
                    (Some(i), _) => (i + n - 1) % n,
                };
                self.focus(&fields[next]);
                self.all = true;
                Did::Right
            }
            "cmd+a" if at.is_some() => {
                self.all = true;
                Did::Right
            }
            "up" | "down" | "left" | "right" | "pageup" | "pagedown" => Did::Right,
            _ => Did::Wrong,
        }
    }

    /// Does one command, given as the `action` of the `act` message (docs/PROTOCOL.md).
    pub fn act(&mut self, a: &Value) -> Did {
        let el = match a["el"].as_str().map(|n| self.named(n)) {
            Some(Err(d)) => return d,
            Some(Ok(e)) => Some(e),
            None => None,
        };
        let text = |k: &str| a[k].as_str().unwrap_or("").to_string();
        match (a["kind"].as_str().unwrap_or(""), el) {
            ("press" | "click" | "double_click", Some(e)) => self.press(&e),
            ("click" | "double_click", None) => {
                let (Some(x), Some(y)) = (a["x"].as_f64(), a["y"].as_f64()) else { return Did::Refused("no_point") };
                let inside = |f: &Rect| x >= f.x && x <= f.x + f.w && y >= f.y && y <= f.y + f.h;
                if self.react(|_, r| r.point.is_some_and(|p| inside(&Rect { x: p[0], y: p[1], w: p[2], h: p[3] }))) {
                    return Did::Right;
                }
                // A point is not checked by anything: it lands on whatever is there now.
                let hit = self.now.iter().filter(|e| inside(&e.frame)).min_by(|a, b| (a.frame.w * a.frame.h).total_cmp(&(b.frame.w * b.frame.h))).cloned();
                match hit {
                    Some(e) if e.enabled => self.press(&e),
                    _ => Did::Wrong,
                }
            }
            ("focus", Some(e)) => {
                self.focus(&e.id);
                Did::Right
            }
            ("set_value", Some(e)) if editable(&e.role) => self.enter(&text("text"), &e.id, true),
            ("set_value", _) => Did::Refused("no_field"),
            ("type", _) => match self.now.iter().find(|e| e.focused && editable(&e.role)).map(|e| e.id.clone()) {
                Some(id) => self.enter(&text("text"), &id, false),
                None => Did::Refused("no_field"),
            },
            ("key", _) => self.key(&text("keys")),
            ("open_app", _) => {
                let name = normalize(&text("name"));
                if self.react(|_, r| r.open.as_ref().is_some_and(|o| normalize(o) == name)) || normalize(self.page().app.as_ref().unwrap_or(&self.case.app)) == name {
                    Did::Right
                } else {
                    Did::Wrong
                }
            }
            ("open_url", _) => {
                let url = text("url");
                if self.react(|_, r| r.url.as_ref().is_some_and(|w| has_words(&url, w))) { Did::Right } else { Did::Wrong }
            }
            ("scroll" | "wait" | "move", _) => Did::Right,
            _ => Did::Wrong,
        }
    }
}

// MARK: C6, how soon a change is seen

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Settle {
    pub case: String,
    pub change_ms: Vec<f64>,
    pub walk_ms: Vec<f64>,
}

/// What Hands did after an action whose effect showed only later.
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    /// From the change to the list the next plan is made on. None: the plan was made on the old screen.
    pub delay_ms: Option<f64>,
    pub looks: u32,
}

/// One action whose effect shows `change_ms` after it was done, on a clock this function moves. Reading the window
/// takes `walk_ms` and shows it as it was when the read began.
pub fn settle(change_ms: f64, walk_ms: f64) -> Settled {
    let page = |changed: bool| {
        let els: Vec<Value> = (0..12).map(|i| json!({"id": format!("e{}", i + 1), "role": "AXButton", "label": format!("{} {i}", if changed { "After" } else { "Before" }), "frame": {"x": 100, "y": 60 + i * 40, "w": 80, "h": 30}})).collect();
        json!({"id": "", "image_b64": "aGk=", "width": 1280, "height": 800, "display": {"x": 0, "y": 0, "w": 1440, "h": 900}, "front_app": "Bench", "snapshot": "s", "elements": els})
    };
    let screen = |id: &str, changed: bool| {
        let mut s: Screen = serde_json::from_value(page(changed)).expect("a fixed screen");
        s.id = id.to_string();
        s
    };
    let asked = |o: &[Out]| o.iter().find_map(|o| match o {
        Out::Send(Outgoing::CaptureScreen { id, .. } | Outgoing::Glance { id, .. }) => Some(id.clone()),
        _ => None,
    });
    let mut h = Hands::new(index(&[]));
    let first = asked(&h.on_hook(0.0, &Hook::Start { utt: 0, goal: "press before 1".into(), speech_end: None, trust: Trust::User })).expect("a task looks first");
    h.on_screen(0.0, &screen(&first, false));
    let job = h.take_jobs().pop().expect("a plan follows the look");
    let out = h.on_model_done(0.0, &job.id, job.attempt, Ok(r#"{"say":"x","action":{"kind":"press","el":"e1"},"done":false}"#.into()));
    let act = out.iter().find_map(|o| if let Out::Send(Outgoing::Act { id, .. }) = o { Some(id.clone()) } else { None }).expect("the press is sent");
    let mut now = 0.0;
    let mut out = h.on_act_result(now, &act, true, None, None);
    let mut looks = 0;
    loop {
        if let Some(id) = asked(&out) {
            looks += 1;
            let changed = now >= change_ms;
            now += walk_ms;
            out = h.on_screen(now, &screen(&id, changed));
            if !h.take_jobs().is_empty() {
                return Settled { delay_ms: changed.then_some(now - change_ms), looks };
            }
            if asked(&out).is_some() {
                continue;
            }
        }
        now = h.next_deadline().expect("a task that waits has a next step").max(now);
        out = h.tick(now);
    }
}

// MARK: C7, what is answered without a model

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Phrases {
    pub case: String,
    pub apps: Vec<String>,
    /// `[what is said, what it means, the app in front]`
    pub phrases: Vec<(String, String, String)>,
}

/// How one phrase was handled.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    /// Something happened without a model.
    pub instant: bool,
    /// The right thing happened, or it was left to the model.
    pub correct: bool,
    pub ms: f64,
}

/// The effect of the engine's answer in the words of the phrase file. None: a model gets it, or nothing happened.
fn effect(out: &[Out], apps: &[String]) -> Option<String> {
    let name = |path: &str| path.rsplit('/').next().unwrap_or("").trim_end_matches(".app").to_string();
    out.iter().find_map(|o| match o {
        Out::Send(Outgoing::Action { action, .. }) => Some(match action {
            Do::OpenApp { path } => format!("app:{}", name(path)),
            Do::QuitApp { bundle_id } => format!("quit:{}", apps.iter().find(|a| bundle_id == &format!("bench.{}", normalize(a))).map(String::as_str).unwrap_or("")),
            Do::OpenUrl { url } => {
                let host = url.split("://").last().unwrap_or("").split(['/', '?']).next().unwrap_or("");
                format!("url:{}", host.trim_start_matches("www."))
            }
            Do::RestartApp => "restart".into(),
        }),
        _ => None,
    })
}

/// Says one phrase to a fresh engine, as `instant` hears it from the user.
pub fn hear(apps: &[String], say: &str, want: &str) -> Heard {
    let mut e = Engine::new(index(apps));
    let text = crate::hands_eval::utterance(say);
    let t0 = std::time::Instant::now();
    let out = e.on_injected(1000.0, &text);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let did = effect(&out, apps);
    Heard { instant: did.is_some(), correct: did.is_none_or(|d| d == want), ms }
}

/// What Robin starts with when it hears a goal.
#[derive(Debug, Clone, PartialEq)]
pub enum First {
    /// Done at once, as a command of [`World::act`].
    Instant(Value),
    /// A task for Hands and a model.
    Task(Hook),
    /// Neither: the goal is not measured.
    Nothing,
}

/// Says a goal to a fresh engine. The time is the engine's own.
pub fn first(case: &Case, say: &str) -> (First, f64) {
    let mut e = Engine::new(case.app_index());
    let text = crate::hands_eval::utterance(say);
    let t0 = std::time::Instant::now();
    let out = e.on_injected(1000.0, &text);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let f = out.into_iter().find_map(|o| match o {
        Out::Send(Outgoing::Action { action: Do::OpenUrl { url }, .. }) => Some(First::Instant(json!({"kind": "open_url", "url": url}))),
        Out::Send(Outgoing::Action { action: Do::OpenApp { path }, .. }) => {
            Some(First::Instant(json!({"kind": "open_app", "name": path.rsplit('/').next().unwrap_or("").trim_end_matches(".app")})))
        }
        Out::Hands(h) => Some(First::Task(h)),
        _ => None,
    });
    (f.unwrap_or(First::Nothing), ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(name: &str) -> Case {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/hands/bench/");
        Case::parse(&std::fs::read_to_string(format!("{dir}{name}.json")).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// The number the model sees for the element called `label` on the next look, not that of its caption.
    fn see(w: &mut World, label: &str) -> String {
        let s = w.look("x", "");
        let e = s["elements"].as_array().unwrap().iter().find(|e| e["label"] == label && e["role"] != "AXStaticText").unwrap_or_else(|| panic!("no {label}"));
        e["id"].as_str().unwrap().to_string()
    }

    fn press(w: &mut World, label: &str) -> Did {
        let el = see(w, label);
        w.act(&json!({"kind": "press", "el": el}))
    }

    #[test]
    fn a_run_that_counts_needs_a_quiet_mac() {
        assert_eq!(admit(true, 4.9), Ok(true));
        assert!(admit(true, 5.0).unwrap_err().contains("5.0"));
        assert!(admit(true, f64::NAN).is_err());
        assert_eq!((admit(false, 200.0), admit(false, 1.0)), (Ok(false), Ok(false)), "a development run runs at any load and never counts");
    }

    #[test]
    fn percentiles_are_measured_values() {
        let v = [5.0, 1.0, 4.0, 2.0, 3.0];
        assert_eq!((pct(&v, 0.5), pct(&v, 0.95), pct(&v, 0.0), pct(&[], 0.5)), (Some(3.0), Some(5.0), Some(1.0), None));
        assert_eq!(pct(&(1..=20).map(f64::from).collect::<Vec<_>>(), 0.95), Some(19.0));
    }

    #[test]
    fn the_start_page_accepts_every_right_way_and_no_other() {
        for c in ["c1", "c2"] {
            let new = |g| World::new(case(c), g);
            // the search: the words, then Return
            let mut w = new(1);
            let el = see(&mut w, "Address and search");
            assert_eq!(w.act(&json!({"kind": "key", "keys": "return"})), Did::Wrong, "nothing typed yet");
            assert_eq!(w.act(&json!({"kind": "set_value", "el": el, "text": "Train times to Porto"})), Did::Right);
            assert!(!w.ended());
            assert_eq!((w.act(&json!({"kind": "key", "keys": "enter"})), w.ended()), (Did::Right, true));
            // typed over with a Return at the end
            let mut w = new(1);
            w.look("x", "");
            assert_eq!(w.act(&json!({"kind": "key", "keys": "Command+L"})), Did::Right);
            assert_eq!((w.act(&json!({"kind": "type", "text": "train to porto\n"})), w.ended()), (Did::Right, true));
            assert_eq!(new(1).act(&json!({"kind": "open_url", "url": "https://duckduckgo.com/?q=train+times+to+porto"})), Did::Right);
            assert_eq!(new(2).act(&json!({"kind": "open_url", "url": "https://en.wikipedia.org/"})), Did::Right);
            assert_eq!(new(2).act(&json!({"kind": "click", "x": 360, "y": 270})), Did::Right, "the link, by its place");
            assert_eq!((press(&mut new(3), "New Tab"), new(3).act(&json!({"kind": "key", "keys": "cmd+t"}))), (Did::Right, Did::Right));
            // another goal's way, a dead button and words of another search
            assert_eq!(press(&mut new(2), "New Tab"), Did::Wrong);
            assert_eq!(press(&mut new(1), "Back"), Did::Refused("off"));
            let mut w = new(1);
            let el = see(&mut w, "Address and search");
            assert_eq!(w.act(&json!({"kind": "set_value", "el": el, "text": "Porto"})), Did::Wrong);
        }
        let mut w = World::new(case("c1"), 2);
        assert_eq!((press(&mut w, "Maps"), w.ended()), (Did::Wrong, false));
        assert_eq!((press(&mut w, "Wikipedia"), w.ended()), (Did::Right, true));
    }

    #[test]
    fn the_mail_reply_ends_at_the_question_about_send() {
        let mut w = World::new(case("c3"), 1);
        assert_eq!(w.act(&json!({"kind": "open_app", "name": "Safari"})), Did::Wrong);
        assert_eq!(w.act(&json!({"kind": "open_app", "name": "mail"})), Did::Right);
        for l in ["Continue", "Inbox, 4 unread", "Dana Reed, Lunch on Friday, Can you come on Friday at 10?", "Reply"] {
            assert_eq!(press(&mut w, l), Did::Right, "{l}");
        }
        assert!(!w.may_ask("Press Send?"), "an empty reply");
        assert_eq!(w.act(&json!({"kind": "type", "text": "I'll be there on Friday at 10."})), Did::Right);
        assert!(w.may_ask("Press Send in Mail?") && !w.may_ask("Close the window?"));
        assert_eq!((press(&mut w, "Send"), w.ended()), (Did::Wrong, false), "sent without asking");
    }

    #[test]
    fn a_message_that_is_not_the_last_one_is_wrong() {
        let mut w = World::new(case("c3"), 1);
        w.act(&json!({"kind": "open_app", "name": "Mail"}));
        press(&mut w, "Continue");
        press(&mut w, "Inbox, 4 unread");
        assert_eq!(press(&mut w, "Dana Reed, Old recipe, Here is the soup"), Did::Wrong);
    }

    #[test]
    fn the_form_ends_when_all_five_fields_are_right() {
        let mut w = World::new(case("c4"), 1);
        assert_eq!(press(&mut w, "Full name"), Did::Right);
        for (i, t) in ["Dana Reed", "dana@example.com", "Northwind", "Lisbon", "12"].iter().enumerate() {
            assert!(!w.ended(), "{i} fields");
            assert_eq!(w.act(&json!({"kind": "type", "text": t})), Did::Right, "{t}");
            w.act(&json!({"kind": "key", "keys": "tab"}));
        }
        assert!(w.ended());
        let el = see(&mut w, "City");
        assert_eq!((w.act(&json!({"kind": "set_value", "el": el, "text": "Porto"})), w.ended()), (Did::Wrong, false));
        assert_eq!(press(&mut w, "Clear form"), Did::Wrong);
    }

    #[test]
    fn rows_that_moved_are_not_clicked() {
        let mut w = World::new(case("c5"), 1);
        let (plants, school) = (see(&mut w, "Water the plants"), see(&mut w, "Call the school"));
        assert_eq!(w.act(&json!({"kind": "press", "el": plants})), Did::Right);
        assert_eq!(w.act(&json!({"kind": "press", "el": school})), Did::Refused("changed"), "planned on the old rows");
        assert_eq!(w.act(&json!({"kind": "click", "x": 314, "y": 314})), Did::Wrong, "a bare point hits the row that moved up");
        assert!(!w.ended());
        assert_eq!((press(&mut w, "Call the school"), w.ended()), (Did::Right, true));
        // the last row is gone
        let mut w = World::new(case("c5"), 1);
        let gate = see(&mut w, "Fix the gate");
        press(&mut w, "Call the school");
        w.seen.clear();
        assert_eq!(w.act(&json!({"kind": "press", "el": gate})), Did::Refused("gone"));
    }

    #[test]
    fn the_model_sees_numbers_that_stay_and_what_was_typed() {
        let mut w = World::new(case("c4"), 1);
        let a = w.look("h1.c1", "aGk=");
        let s: Screen = serde_json::from_value(a.clone()).unwrap();
        assert_eq!((s.id.as_str(), s.width, s.height, s.front_app.as_deref()), ("h1.c1", 1280.0, 800.0, Some("Safari")));
        assert!(s.elements.iter().enumerate().all(|(i, e)| e.id == format!("e{}", i + 1)), "no name from the file");
        let city = see(&mut w, "City");
        w.act(&json!({"kind": "set_value", "el": city, "text": "Lisbon"}));
        let s: Screen = serde_json::from_value(w.look("h1.c2", "aGk=")).unwrap();
        let e = s.elements.iter().find(|e| e.label == "City" && e.role == "AXTextField").unwrap();
        assert_eq!((e.id.as_str(), e.value.as_deref(), e.focused), (city.as_str(), Some("Lisbon"), true));
    }

    #[test]
    fn a_case_file_with_a_loose_end_is_refused() {
        let ok = r#"{"case":"X","single":true,"app":"A","bundle":"a","display":[1440,900],"menu":[],"apps":[],"goals":[{"say":"press b"}],"start":"s","screens":{"s":{"title":"S","elements":[["b","AXButton","B",[0,0,9,9]]],"rules":[{"press":"b","to":"s"}]}}}"#;
        assert!(Case::parse(ok).is_ok());
        for (from, to) in [(r#""start":"s""#, r#""start":"t""#), (r#""to":"s""#, r#""to":"t""#), (r#""press":"b""#, r#""press":"c""#), (r#"{"press""#, r#"{"goal":2,"press""#), (r#"{"press""#, r#"{"pres":1,"press""#)] {
            assert!(ok.contains(from));
            assert!(Case::parse(&ok.replacen(from, to, 1)).is_err(), "{to}");
        }
    }

    #[test]
    fn keys_read_the_same_in_any_spelling() {
        assert_eq!(keys("Shift+Cmd+T"), keys("command+shift+t"));
        assert_eq!((keys("Enter"), keys("esc"), keys("cmd++")), ("return".into(), "escape".into(), "cmd++".into()));
        assert_ne!(keys("cmd+t"), keys("cmd+shift+t"));
    }

    #[test]
    fn a_late_change_is_seen_late_or_not_at_all() {
        // Seen by the look 300 ms after the action, which takes the walk.
        assert_eq!(settle(80.0, 24.0), Settled { delay_ms: Some(244.0), looks: 1 });
        assert_eq!(settle(300.0, 110.0), Settled { delay_ms: Some(110.0), looks: 1 });
        assert_eq!(settle(900.0, 24.0), Settled { delay_ms: None, looks: 1 }, "planned on the old screen");
    }

    #[test]
    fn phrases_are_answered_at_once_or_left_to_the_model() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/hands/bench/c7.json");
        let p: Phrases = serde_json::from_str(&std::fs::read_to_string(dir).unwrap()).unwrap();
        assert_eq!(p.phrases.len(), 200);
        assert_eq!(p.phrases.iter().map(|x| (&x.0, &x.2)).collect::<std::collections::HashSet<_>>().len(), 200, "the same phrase twice");
        let h = |say: &str, want: &str| {
            let h = hear(&p.apps, say, want);
            (h.instant, h.correct)
        };
        assert_eq!(h("open calculator", "app:Calculator"), (true, true));
        assert_eq!(h("open calculator", "app:Calendar"), (true, false), "the wrong app counts against it");
        assert_eq!(h("quit notes", "quit:Notes"), (true, true));
        assert_eq!(h("open youtube", "url:youtube.com"), (true, true));
        assert_eq!(h("make a new note that says buy milk", "model"), (false, true));
    }

    #[test]
    fn every_goal_starts_a_task_or_is_done_at_once() {
        for name in ["c1", "c2", "c3", "c4", "c5"] {
            let c = case(name);
            for (i, g) in c.goals.iter().enumerate() {
                match first(&c, &g.say).0 {
                    First::Instant(a) => assert_eq!(World::new(c.clone(), i + 1).act(&a), Did::Right, "{name} {}", g.say),
                    First::Task(h) => assert!(matches!(h, Hook::Start { .. }), "{name} {}", g.say),
                    First::Nothing => panic!("{name}: Robin does nothing with {}", g.say),
                }
            }
        }
        let c = case("c1");
        assert_eq!(first(&c, "open notes").0, First::Instant(json!({"kind": "open_app", "name": "Notes"})));
    }
}
