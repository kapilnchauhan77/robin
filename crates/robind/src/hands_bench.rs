//! The pure parts of `hands-bench` (docs/HANDS.md, "Speed bench"): the made-up apps the tasks run on, what counts as a
//! right command, the rule for a run that counts, and the cases that need no model (C6, C7).
//!
//! Both apps are measured on the same files (`evals/hands/bench/c1.json` to `c7.json`) and judged by the same code: the
//! runner of the other app talks to `hands-bench --world` over a pipe. A record holds numbers, case ids and fixed codes.
use crate::apps::{normalize, AppEntry, AppIndex};
use crate::brain::Pool;
use crate::engine::{Engine, Out};
use crate::hands::worker::{run_turn, Cancel, Keep, Outcome};
use crate::hands::{Action, Format, Hands, Hook, Tier, Trust};
use crate::ipc::{Action as Do, After, AfterFocus, Expect, Layer, Outgoing, Picture, TaskLook};
use crate::lang::Line;
use crate::look::{Element, Rect, Screen};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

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

    /// The name the app gives Robin for the app in front when the task starts (`front_app`), from the bundle id of the
    /// start screen. A bundle id with no known name, or a made-up app whose own name is another, is no test of the instant
    /// commands: they are for the app in front.
    pub fn front(&self) -> Result<&'static str, String> {
        let start = &self.screens[&self.start];
        let name = front_name(start.bundle.as_ref().unwrap_or(&self.bundle))?;
        let shown = start.app.as_ref().unwrap_or(&self.app);
        if normalize(shown) != normalize(name) {
            return Err(format!("{}: the start screen shows an app that is not the one its bundle id names", self.case));
        }
        Ok(name)
    }
}

/// The name that the app tells Robin for the app in front, for the made-up bundle ids of the case files: what `front_app`
/// carries in `name` (the localized plain name, docs/PROTOCOL.md). Calendar runs as `com.apple.iCal`, Mail as
/// `com.apple.mail` and Finder as `com.apple.finder`.
pub fn front_name(bundle: &str) -> Result<&'static str, String> {
    const NAMES: [(&str, &str); 8] = [
        ("com.apple.Safari", "Safari"), ("com.apple.Notes", "Notes"), ("com.apple.mail", "Mail"), ("com.apple.finder", "Finder"),
        ("com.apple.TextEdit", "TextEdit"), ("com.apple.iCal", "Calendar"), ("com.apple.Music", "Music"), ("com.apple.reminders", "Reminders"),
    ];
    NAMES.iter().find(|(b, _)| *b == bundle).map(|(_, n)| *n).ok_or_else(|| format!("no front app name is known for the bundle id {bundle}"))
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

/// A click that is not a plain left click without keys.
fn odd_click(a: &Value) -> bool {
    a["button"].as_str().is_some_and(|b| b != "left") || a["mods"].as_array().is_some_and(|m| !m.is_empty())
}

/// Of role, label, value and state of the listed elements, as the app's `hash` is: it changes when any of them does and
/// says nothing about them.
fn hash_of(els: &[Element]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for e in els {
        let state = [e.enabled, e.focused, e.selected].map(|b| if b { "1" } else { "0" }).concat();
        for part in [e.role.as_str(), e.label.as_str(), e.value.as_deref().unwrap_or(""), state.as_str(), "\u{1f}"] {
            for b in part.bytes().chain(std::iter::once(0)) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    format!("{:08x}", h >> 32)
}

/// `(bytes of the pictures, characters of the text)` of one message.
pub fn sizes(content: &Value) -> (usize, usize) {
    content.as_array().into_iter().flatten().fold((0, 0), |(b, t), c| {
        (b + c["source"]["data"].as_str().map_or(0, |d| d.trim_end_matches('=').len() * 3 / 4), t + c["text"].as_str().map_or(0, |s| s.chars().count()))
    })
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

    /// The process of the front app and its window, as the made-up Mac numbers them: stable for an app, another for each.
    fn pid(&self) -> i64 {
        let app = self.page().app.as_ref().unwrap_or(&self.case.app);
        1000 + i64::from(app.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b))) % 9000)
    }

    fn window(&self) -> i64 {
        4000 + self.pid() % 1000
    }

    /// The number the model sees for the element `id` of the file, when it has been shown one on the last look.
    fn shown(&self, id: &str) -> Option<String> {
        let n = self.ids.iter().position(|x| x == id)?;
        self.seen.iter().any(|e| e.id == id).then(|| format!("e{}", n + 1))
    }

    /// V1, V3 and what only the picture shows (V4 of the plan, 2.4): the app attaches a picture when `picture` is `auto`.
    fn needs_picture(&self) -> bool {
        let usable = self.now.iter().filter(|e| e.enabled && e.role != "AXStaticText").count();
        let unnamed = self.now.iter().filter(|e| e.label.trim().is_empty()).count();
        usable < 12 || unnamed * 3 > self.now.len() || !self.page().drawn.is_empty()
    }

    /// The look of a task (docs/PROTOCOL.md, "Looks of a task"). The list is that of [`World::look`], with where the
    /// window is, the hash of the list and whether it changed since `settle.base`. The picture comes only when the request
    /// asks for it, and the second value says whether it does. Nothing here takes time: `waited_ms` and `walk_ms` are left out
    /// because this app does not wait or walk.
    pub fn look_task(&mut self, id: &str, look: &TaskLook) -> (Value, bool) {
        let hash = hash_of(&self.now);
        let mut s = self.look(id, "");
        let want = match look.picture {
            Some(Picture::No) => false,
            Some(Picture::Auto) => self.needs_picture(),
            Some(Picture::Yes) | None => true,
        };
        s["task"] = look.task.clone().into();
        s["pid"] = self.pid().into();
        s["bundle_id"] = s["bundle"].clone();
        s["window"] = self.window().into();
        s["cut"] = false.into();
        s["alert"] = false.into();
        s["menus"] = json!(self.case.menu);
        s["running"] = json!(self.case.apps);
        if let Some(st) = &look.settle {
            s["settled"] = if st.base.as_deref() == Some(hash.as_str()) { "unchanged" } else { "changed" }.into();
        }
        if let Some(w) = look.width {
            let (dw, dh) = (self.case.display[0], self.case.display[1]);
            let width = dw.min(f64::from(w)).min(1280.0);
            s["width"] = width.into();
            s["height"] = (dh * width / dw).round().into();
        }
        s["hash"] = hash.into();
        if !want {
            s.as_object_mut().map(|o| o.remove("image_b64"));
        }
        (s, want)
    }

    /// Does one command of the lines format, as the app does it: before the first event it compares what the daemon judged
    /// (`expect`) with the live screen, and a screen that is not that is `changed` and nothing happens. The answer says
    /// what is in front now. A command that was done and was not what the goal needs is still done: nothing says it failed.
    pub fn act_with(&mut self, a: &Value, expect: Option<&Expect>) -> (Did, After) {
        let did = match expect.and_then(|e| self.moved(a, e)) {
            Some(why) => Did::Refused(why),
            None => self.act(a),
        };
        (did, self.after())
    }

    /// The reason the screen is no longer what the daemon judged, if it is not.
    fn moved(&self, a: &Value, e: &Expect) -> Option<&'static str> {
        if e.pid.is_some_and(|p| p != self.pid()) || e.window.is_some_and(|w| w != self.window()) {
            return Some("changed");
        }
        let by_el = matches!(a["kind"].as_str(), Some("press" | "click" | "double_click" | "focus" | "set_value" | "move"));
        if let (true, Some(n)) = (by_el, a["el"].as_str()) {
            let live = n.strip_prefix('e').and_then(|d| d.parse::<usize>().ok()).and_then(|d| d.checked_sub(1)).and_then(|i| self.ids.get(i)).and_then(|id| self.now.iter().find(|x| &x.id == id));
            if let Some(l) = live {
                if e.role.as_ref().is_some_and(|r| r != &l.role) || e.label.as_ref().is_some_and(|x| x != &l.label) {
                    return Some("changed");
                }
            }
        }
        if let Some(f) = &e.focus {
            if self.now.iter().find(|x| x.focused).is_none_or(|x| x.role != f.role || x.label != f.label) {
                return Some("changed");
            }
        }
        None
    }

    /// What is in front, as the app tells it with the result of an action (`act_result.after`).
    pub fn after(&self) -> After {
        let focus = self.now.iter().find(|e| e.focused).map(|e| AfterFocus {
            id: self.shown(&e.id),
            role: e.role.clone(),
            label: Some(e.label.clone()).filter(|l| !l.is_empty()),
            secure: e.secure,
            text: editable(&e.role),
        });
        After {
            pid: Some(self.pid()),
            app: Some(self.page().app.clone().unwrap_or_else(|| self.case.app.clone())),
            window: Some(self.window()),
            title: Some(self.page().title.clone()),
            layer: Layer::Window,
            dialog: None,
            focus,
            default: None,
        }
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
            // A right or middle click, or a click with a modifier, is no press of the goal's.
            ("click", _) if odd_click(a) => Did::Wrong,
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
            // The lines format sends arrows, Tab and the like together, as a list. Each press counts, and the first that does
            // not work ends it.
            ("key", _) => match a["keys"].as_array() {
                Some(list) => list.iter().map(|k| self.key(k.as_str().unwrap_or(""))).find(|d| *d != Did::Right).unwrap_or(Did::Right),
                None => self.key(&text("keys")),
            },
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

// MARK: the lines format

/// What the lines format needs from outside this library.
pub struct Env<'a> {
    /// The pool of a tier: `true` is the strong one.
    pub pool: &'a mut dyn FnMut(bool) -> Pool,
    /// Draws a screen: the picture, and how long that took (the bench's time, not the app's).
    pub picture: &'a mut dyn FnMut(&Value) -> (String, f64),
    /// Told after each command the made-up app did, with its wire form.
    pub acted: &'a mut dyn FnMut(&Value),
    /// Reads the load. False: the run has to end.
    pub quiet: &'a mut dyn FnMut() -> bool,
}

/// Select the job's tier and warm the strong pool under the same condition as the daemon.
pub fn pool_for_job(hands: &Hands, tier: Tier, mut pool: impl FnMut(bool) -> Pool, now: impl FnOnce() -> f64) -> Pool {
    let strong = tier == Tier::Strong;
    if !strong && hands.near_strong() {
        pool(true).wake(now());
    }
    pool(strong)
}

/// What a turn of the model measures in the lines format: nothing a goal, a label or an answer could be read from. The
/// worker of Hands does not say which session a turn used, when its first token came or what it cost, so those are not here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinesTurn {
    pub n: u32,
    pub strong: bool,
    pub commands: u32,
    pub right: u32,
    pub wrong: u32,
    pub dropped: u32,
    /// The task ended with this turn, and whether that was the right place.
    pub end: Option<bool>,
    /// From the start of the turn to its first complete line, and to the first command that went to the app or the user.
    pub first_line_ms: Option<f64>,
    pub first_command_ms: Option<f64>,
    pub turn_ms: f64,
    /// Commands done while the turn was still writing.
    pub during_stream: u32,
    pub lines: u32,
    pub prose: u32,
    pub bad_lines: u32,
    /// Nobody waited for it any more.
    pub cancelled: bool,
    /// It broke off or ran out of time.
    pub failed: bool,
    /// The turn before it broke off before any line, and this one asked again.
    pub retries: u32,
    pub image_bytes: usize,
    pub text_chars: usize,
}

/// The fields of a record that the worker does not give. They are null and named, so a table cannot read them as zero.
pub const UNAVAILABLE: [&str; 7] = ["session", "wait_session_ms", "first_token_ms", "input_tokens", "cache_read_tokens", "cache_write_tokens", "output_tokens"];

impl LinesTurn {
    pub fn correct(&self) -> bool {
        self.wrong == 0 && self.end.unwrap_or(self.right > 0)
    }

    /// The fields of the `turn` record, with the names the JSON format uses.
    pub fn fields(&self) -> Value {
        let mut v = json!({"path": "model", "backend": "claude", "turn": self.n, "first_command_ms": self.first_command_ms, "first_line_ms": self.first_line_ms,
            "turn_ms": self.turn_ms, "bad_format": self.bad_lines > 0, "retries": self.retries, "image_bytes": self.image_bytes, "text_chars": self.text_chars,
            "commands": self.commands, "commands_ok": self.right, "dropped": self.dropped, "correct": self.correct(), "acts_during_stream": self.during_stream,
            "lines": self.lines, "prose": self.prose, "bad_lines": self.bad_lines, "cancelled": self.cancelled, "failed": self.failed, "unavailable": UNAVAILABLE});
        for k in UNAVAILABLE {
            v[k] = Value::Null;
        }
        v
    }
}

/// A task of the lines format that ended.
#[derive(Debug, Clone, PartialEq)]
pub struct LinesTask {
    pub end: &'static str,
    pub right_end: bool,
    pub turns: u32,
    pub actions: u32,
    pub wrong: u32,
    pub task_ms: f64,
    pub settle_ms: Option<f64>,
    pub looks: u32,
    pub pictures: u32,
    pub cancelled_turns: u32,
    pub during_stream: u32,
    pub strong: bool,
    /// What Hands counted of the lines of the task (numbers only).
    pub counts: Value,
}

impl LinesTask {
    /// The right end, and no wrong command on the way.
    pub fn correct(&self) -> bool {
        self.right_end && self.wrong == 0
    }

    pub fn fields(&self) -> Value {
        json!({"path": "model", "turns": self.turns, "actions": self.actions, "wrong": self.wrong, "task_ms": self.task_ms, "settle_ms": self.settle_ms,
            "end": self.end, "correct": self.correct(), "looks": self.looks, "pictures": self.pictures, "cancelled_turns": self.cancelled_turns,
            "acts_during_stream": self.during_stream, "lines": self.counts})
    }
}

#[derive(Debug, Default)]
pub struct LinesOut {
    pub turns: Vec<LinesTurn>,
    /// None when the goal was cut off, or measures one turn only.
    pub task: Option<LinesTask>,
    /// The task waited for nothing: no turn, no look and no time that ends the wait.
    pub stuck: bool,
    /// The load ended the run in the middle of the goal.
    pub cut: bool,
    /// The first action of the first turn that was dispatched and not refused, from the hook to it ([`Dispatched`]). None: the
    /// first turn dispatched none, or it came in a later turn.
    pub typed: Option<Dispatched>,
}

enum Ev {
    Line(String, u32, Line),
    Done(String, u32, Outcome),
}

struct Running {
    id: String,
    attempt: u32,
    cancel: Cancel,
    handle: tokio::task::JoinHandle<()>,
    turn: usize,
    t0: tokio::time::Instant,
    stopped: bool,
}

fn since(t: tokio::time::Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1e6).round() / 1000.0
}

/// One goal in the lines format, on the real `Hands`, the real worker (`hands::worker::run_turn`) with a kept session for
/// the task, and the made-up app. Each line the model writes runs as it is complete, and what the app answers goes back
/// to Hands at once. Only the made-up world moves, and only by what Hands sent. Whether the end was right is judged by that
/// world, never by what the model said. Nothing is retried here: a turn that broke off after a command is Hands' to handle.
pub async fn run_lines(case: &Case, goal: usize, hook: &Hook, keep: &Keep, env: &mut Env<'_>) -> LinesOut {
    let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let base = tokio::time::Instant::now();
    let now = move || epoch + base.elapsed().as_secs_f64() * 1000.0;
    let (mut w, mut h) = (World::new(case.clone(), goal), Hands::new(case.app_index()));
    h.set_format(Format::Lines);
    let started = tokio::time::Instant::now();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Ev>();
    let mut out = LinesOut::default();
    let mut live: Vec<Running> = vec![];
    let task_id = h.next_task_id();
    let mut before = Before::default();
    let mut first_turn: Option<tokio::time::Instant> = None;
    let mut work: VecDeque<Out> = before.time(|| h.on_hook(now(), hook)).into();
    let (mut end, mut acted_at): (Option<(&'static str, bool)>, Option<tokio::time::Instant>) = (None, None);
    let (mut drawn, mut settle, mut looks, mut pictures, mut counts, mut strong_used) = (0.0, vec![], 0u32, 0u32, Value::Null, false);
    'run: loop {
        while let Some(o) = work.pop_front() {
            match o {
                Out::Send(Outgoing::CaptureScreen { id, look, .. }) => {
                    if let Some(a) = acted_at.take() {
                        settle.push(since(a));
                    }
                    looks += 1;
                    before.look();
                    let (mut s, picture) = if look.task.is_some() { w.look_task(&id, &look) } else { (w.look(&id, ""), true) };
                    if picture {
                        let (pic, took) = (env.picture)(&s);
                        drawn += took;
                        s["image_b64"] = pic.into();
                        pictures += 1;
                    }
                    let s: Screen = serde_json::from_value(s).expect("the made-up app speaks the protocol");
                    work.extend(before.time(|| h.on_screen(now(), &s)));
                }
                Out::Send(Outgoing::Glance { id, .. }) => {
                    before.look();
                    let s: Screen = serde_json::from_value(w.look(&id, "")).expect("the made-up app speaks the protocol");
                    work.extend(before.time(|| h.on_screen(now(), &s)));
                }
                Out::Send(Outgoing::Act { id, action, expect, .. }) => {
                    // Before the app does it, and only in the first turn. A wait sends no command.
                    let reached = (out.turns.len() <= 1 && out.typed.is_none()).then(|| before.reached(first_turn.map_or(0.0, since)));
                    let (d, after) = w.act_with(&action, expect.as_deref());
                    if let (Some(at), false) = (reached, matches!(d, Did::Refused(_))) {
                        out.typed = Some(at);
                        before.finish();
                    }
                    (env.acted)(&action);
                    // The turn that planned it is the newest: a turn that Hands moved on from has no line left to run.
                    let writing = out.turns.len().checked_sub(1).and_then(|i| live.iter().find(|l| l.turn == i)).map(|l| l.t0);
                    if let Some(t) = out.turns.last_mut() {
                        t.commands += 1;
                        match d {
                            Did::Right => t.right += 1,
                            Did::Wrong => t.wrong += 1,
                            Did::Refused(_) => t.dropped += 1,
                        }
                        t.during_stream += u32::from(writing.is_some());
                        if let (None, Some(t0)) = (t.first_command_ms, writing) {
                            t.first_command_ms = Some(since(t0));
                        }
                    }
                    // The words of the app for each way a command can be refused (docs/PROTOCOL.md, `act_result`).
                    let error = match d {
                        Did::Refused("off") => Some("disabled"),
                        Did::Refused("no_field") => Some("not a text field"),
                        Did::Refused("changed") => Some("changed"),
                        Did::Refused(_) => Some("element is gone"),
                        _ => None,
                    };
                    acted_at = Some(tokio::time::Instant::now());
                    h.note_undo(&id, error.is_none(), false);
                    work.extend(h.on_act_done(now(), &id, error.is_none(), error, None, Some(&after)));
                }
                Out::Send(Outgoing::ChoiceCard { text, options, .. }) => {
                    let writing = out.turns.len().checked_sub(1).and_then(|i| live.iter().find(|l| l.turn == i)).map(|l| l.t0);
                    if let (Some(t), Some(t0)) = (out.turns.last_mut(), writing) {
                        t.first_command_ms.get_or_insert_with(|| since(t0));
                    }
                    end.get_or_insert(if options.is_empty() { ("asked_ok", w.may_ask(&text)) } else { ("asked", false) });
                }
                Out::Audit(a) if a["kind"] == "task" && end.is_none() => {
                    counts = a["lines"].clone();
                    end = Some(if a["ended"] == "done" { ("done", w.ended()) } else { ("failed", false) });
                }
                _ => {}
            }
        }
        // The turns Hands asked for.
        for job in h.take_jobs() {
            if end.is_some() {
                continue;
            }
            if out.turns.len() as u32 >= crate::hands_bench::MAX_TURNS {
                end = Some(("limit", false));
                continue;
            }
            let strong = job.tier == Tier::Strong;
            strong_used |= strong;
            let pool = pool_for_job(&h, job.tier, &mut env.pool, now);
            let (image_bytes, text_chars) = sizes(&job.content);
            let previous = out.turns.last().is_some_and(|t| t.failed && t.lines == 0);
            out.turns.push(LinesTurn { n: out.turns.len() as u32 + 1, strong, retries: u32::from(previous), image_bytes, text_chars, ..LinesTurn::default() });
            let (keep2, tx2, cancel) = (keep.clone(), tx.clone(), Cancel::new());
            let (id, attempt, stop) = (job.id.clone(), job.attempt, cancel.clone());
            let id2 = id.clone();
            let handle = tokio::task::spawn_local(async move {
                let (id, i2, tx3) = (id2.clone(), id2, tx2.clone());
                let outcome = run_turn(&keep2, &pool, job, &cancel, now, move |l| {
                    let _ = tx3.send(Ev::Line(i2.clone(), attempt, l));
                })
                .await;
                let _ = tx2.send(Ev::Done(id, attempt, outcome));
            });
            let t0 = tokio::time::Instant::now();
            if first_turn.is_none() {
                first_turn = Some(t0);
                before.turn_started();
            }
            live.push(Running { id, attempt, cancel: stop, handle, turn: out.turns.len() - 1, t0, stopped: false });
        }
        // A turn nobody waits for any more is cancelled, and its conversation kept (K6).
        for l in live.iter_mut().filter(|l| !l.stopped && !h.wants(&l.id, l.attempt)) {
            keep.stop(&l.id, &l.cancel);
            l.stopped = true;
        }
        keep.retain_tasks(|id| h.has_task(id));
        if let (Some((_, right)), Some(t)) = (end, out.turns.last_mut()) {
            t.end = Some(right);
        }
        if end.is_some() {
            break;
        }
        let at = h.next_deadline().map(|at| ((at - now()) / 1000.0).max(0.0));
        if live.is_empty() && at.is_none() {
            out.stuck = true;
            break;
        }
        tokio::select! {
            Some(ev) = rx.recv() => match ev {
                Ev::Line(id, attempt, line) => {
                    let Some(l) = live.iter().find(|l| l.id == id && l.attempt == attempt) else { continue };
                    let t = &mut out.turns[l.turn];
                    match &line {
                        Line::Prose => t.prose += 1,
                        Line::Bad(..) => t.bad_lines += 1,
                        Line::Do(..) => {}
                    }
                    if !matches!(line, Line::Prose) {
                        t.lines += 1;
                        t.first_line_ms.get_or_insert_with(|| since(l.t0));
                    }
                    work.extend(h.on_line(now(), &id, attempt, line));
                }
                Ev::Done(id, attempt, outcome) => {
                    let Some(i) = live.iter().position(|l| l.id == id && l.attempt == attempt) else { continue };
                    let l = live.remove(i);
                    let t = &mut out.turns[l.turn];
                    t.turn_ms = since(l.t0);
                    match outcome {
                        Outcome::Cancelled => t.cancelled = true,
                        Outcome::Ended(r) => {
                            t.failed = r.is_err();
                            work.extend(h.on_stream_end(now(), &id, attempt, r));
                        }
                    }
                    let quiet = (env.quiet)();
                    if !quiet && end.is_none() {
                        out.cut = true;
                        break 'run;
                    }
                    if case.single {
                        break 'run;
                    }
                }
            },
            () = tokio::time::sleep(Duration::from_secs_f64(at.unwrap_or(3600.0))) => work.extend(h.tick(now())),
        }
    }
    // Whatever still writes is told to stop, and its conversation goes with the task.
    for l in live.drain(..) {
        keep.stop(&l.id, &l.cancel);
        let _ = tokio::time::timeout(Duration::from_secs(3), l.handle).await;
        let t = &mut out.turns[l.turn];
        t.turn_ms = since(l.t0);
        t.cancelled = true;
    }
    keep.drop_task(&task_id);
    if let (Some((how, right)), false, false) = (end, case.single, out.cut) {
        let (actions, wrong) = out.turns.iter().fold((0, 0), |(a, w), t| (a + t.commands, w + t.wrong));
        out.task = Some(LinesTask {
            end: how, right_end: right, turns: out.turns.len() as u32, actions, wrong, task_ms: (since(started) - drawn).round(),
            settle_ms: pct(&settle, 0.5), looks, pictures, cancelled_turns: out.turns.iter().filter(|t| t.cancelled).count() as u32,
            during_stream: out.turns.iter().map(|t| t.during_stream).sum(), strong: strong_used, counts,
        });
    }
    out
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
    /// What was dispatched is what the phrase file names, or the phrase was left to the model and names no action. An
    /// action the file does not name, or that it names for another phrase, is wrong.
    pub correct: bool,
    pub ms: f64,
    /// What was dispatched, as a fixed code: `key`, `scroll`, `app`, `url`, `quit`, `ink`, `setting`, `other`, `many` or `none`.
    pub kind: &'static str,
    /// It went as a task of one action for Hands ([`Hook::Quick`]), not as an action of its own.
    pub quick: bool,
    /// The file names an action, and nothing was dispatched: a model gets it. Not wrong, and not answered.
    pub missed: bool,
    /// Where it went, with no word of the phrase or the file that was run: the one-based number of the first phrase of the
    /// shipped file whose target is what was dispatched, or [`TARGET_NONE`], [`TARGET_UNKNOWN`], [`TARGET_MANY`] or
    /// [`TARGET_SEARCH`].
    pub target: i32,
}

/// Nothing was dispatched.
pub const TARGET_NONE: i32 = 0;
/// One action was dispatched, and the shipped file names no such target.
pub const TARGET_UNKNOWN: i32 = -1;
/// More than one action was dispatched.
pub const TARGET_MANY: i32 = -2;
/// The search page of the engine's own search host was opened, with whatever words were searched for.
pub const TARGET_SEARCH: i32 = -3;

/// One thing the engine dispatched without a model, in the words of the phrase file.
#[derive(Debug, Clone, PartialEq)]
struct Dispatch {
    quick: bool,
    effect: String,
    /// The address is the engine's search page, not a site.
    search: bool,
}

/// The address is a search on the engine's own search host, whatever was searched for.
fn is_search(url: &str) -> bool {
    crate::sites::search_url("x").and_then(|u| u.strip_suffix('x').map(str::to_string)).is_some_and(|page| url.starts_with(&page))
}

fn host_of(url: &str) -> String {
    let host = url.split("://").last().unwrap_or("").split(['/', '?']).next().unwrap_or("");
    host.trim_start_matches("www.").to_string()
}

/// What the engine dispatched in `out`, apart from what it only says or asks: its own actions, the one action of a task for
/// Hands, the removal of an arrow and a change of model. What it did not expect is named, so that no answer is right by being
/// unknown.
fn dispatched(out: &[Out], apps: &[String]) -> Vec<Dispatch> {
    let name = |path: &str| path.rsplit('/').next().unwrap_or("").trim_end_matches(".app").to_string();
    let direct = |effect: String| Dispatch { quick: false, effect, search: false };
    out.iter()
        .filter_map(|o| match o {
            Out::Send(Outgoing::Action { action, .. }) => Some(Dispatch { search: matches!(action, Do::OpenUrl { url } if is_search(url)), ..direct(match action {
                Do::OpenApp { path } => format!("app:{}", name(path)),
                Do::QuitApp { bundle_id } => {
                    format!("quit:{}", apps.iter().find(|a| bundle_id == &format!("bench.{}", normalize(a))).map(String::as_str).unwrap_or(""))
                }
                Do::OpenUrl { url } => format!("url:{}", host_of(url)),
                Do::RestartApp => "restart".into(),
            }) }),
            Out::Hands(Hook::Quick { quick, .. }) => Some(Dispatch {
                quick: true,
                effect: match &quick.action {
                    Action::Key { keys: k } => format!("key:{}", keys(k)),
                    Action::Scroll { dir, .. } => format!("scroll:{dir}"),
                    Action::OpenUrl { url, .. } => format!("url:{}", host_of(url)),
                    a => format!("other:{}", a.kind()),
                },
                search: matches!(&quick.action, Action::OpenUrl { url, .. } if is_search(url)),
            }),
            Out::Send(Outgoing::ClearMark { .. }) => Some(direct("ink".into())),
            Out::Model(_) => Some(direct("setting".into())),
            _ => None,
        })
        .collect()
}

fn kind_of(effect: &str) -> &'static str {
    match effect.split(':').next().unwrap_or("") {
        "key" => "key",
        "scroll" => "scroll",
        "app" => "app",
        "url" => "url",
        "quit" => "quit",
        "ink" => "ink",
        "setting" => "setting",
        "many" => "many",
        _ => "other",
    }
}

/// The dispatched effect is the one the phrase file names. Keys are the same keys in any spelling.
fn same(effect: &str, want: &str) -> bool {
    match (effect.strip_prefix("key:"), want.strip_prefix("key:")) {
        (Some(a), Some(b)) => keys(a) == keys(b),
        _ => effect == want,
    }
}

/// Says one phrase to a fresh engine with `bundle` in front, as `instant` hears it from the user, and says what it dispatched.
/// The engine starts with no scroll behind it and is given no permission: the question is which action it dispatches, not
/// whether the app would allow it. A bundle id with no known name, or a target that is not `model` or an action of the file's
/// words, is an error and not a result.
pub fn hear(apps: &[String], bundle: &str, say: &str, want: &str) -> Result<Heard, String> {
    let front = front_name(bundle)?;
    if want != "model" && !want.split_once(':').is_some_and(|(k, v)| matches!(k, "key" | "scroll" | "app" | "url" | "quit") && !v.is_empty()) {
        return Err("a phrase names a target that is neither model nor key:, scroll:, app:, url: or quit:".into());
    }
    let mut e = Engine::new(index(apps));
    e.set_front_app(Some(front));
    let text = crate::hands_eval::utterance(say);
    let t0 = std::time::Instant::now();
    let out = e.on_injected(1000.0, &text);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(judge(&out, apps, want, ms))
}

/// The one effect of what was dispatched: none, that effect, or `many` when more than one thing was.
fn effect_of(did: &[Dispatch]) -> Option<String> {
    match did {
        [] => None,
        [d] => Some(d.effect.clone()),
        _ => Some("many".to_string()),
    }
}

/// Where the dispatched action went, as a code that holds no word of the phrase or of the file that was run. Only the
/// targets of the file that ships with the code are named, by their place in it.
fn target_of(did: &[Dispatch]) -> i32 {
    static WANTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let wants = WANTS.get_or_init(|| {
        let shipped = include_str!("../../../evals/hands/bench/c7.json");
        serde_json::from_str::<Phrases>(shipped).map(|p| p.phrases.into_iter().map(|(_, want, _)| want).collect()).unwrap_or_default()
    });
    match did {
        [] => TARGET_NONE,
        [d] if d.search => TARGET_SEARCH,
        [d] => wants.iter().position(|w| w != "model" && same(&d.effect, w)).map_or(TARGET_UNKNOWN, |i| i as i32 + 1),
        _ => TARGET_MANY,
    }
}

/// What `out` of the engine says about one phrase whose file names `want`. The time `ms` is the engine's own.
fn judge(out: &[Out], apps: &[String], want: &str, ms: f64) -> Heard {
    let did = dispatched(out, apps);
    let effect = effect_of(&did);
    Heard {
        instant: effect.is_some(),
        correct: effect.as_deref().is_none_or(|d| same(d, want)),
        ms,
        kind: effect.as_deref().map_or("none", kind_of),
        quick: did.iter().any(|d| d.quick),
        missed: effect.is_none() && want != "model",
        target: target_of(&did),
    }
}

/// Where a task ended that put a card to the user. A card with no options asks for the user's OK, and is the right end only
/// where the made-up app expects that ask. A question with options is for the user to answer: it is never the right end, and
/// the made-up app is not asked.
fn card_end(options: &[String], expected: impl FnOnce() -> bool) -> (&'static str, bool) {
    if options.is_empty() { ("asked_ok", expected()) } else { ("asked", false) }
}

/// What Robin starts with when it hears a goal.
#[derive(Debug, Clone, PartialEq)]
pub enum First {
    /// Done at once, as a command of [`World::act`].
    Instant(Value),
    /// A phrase done at once as a task of one action for Hands: it needs no model, but its action is judged on a look
    /// ([`run_quick`]).
    Quick(Hook),
    /// A task for Hands and a model.
    Task(Hook),
    /// Neither: the goal is not measured.
    Nothing,
}

/// Says a goal to a fresh engine with the app of the case's start screen in front, as the user says it. The time is the engine's own.
pub fn first(case: &Case, say: &str) -> Result<(First, f64), String> {
    let text = crate::hands_eval::utterance(say);
    first_with(case, |e| e.on_injected(1000.0, &text))
}

/// The same for a goal that is typed to Robin: [`Engine::on_typed`] with the plain words, nothing pasted and no wake word.
pub fn first_typed(case: &Case, say: &str) -> Result<(First, f64), String> {
    first_with(case, |e| e.on_typed(1000.0, say, &[]))
}

/// The cases whose first turn is measured as typed ([`typed_fields`]): the single commands of C1 and C2.
pub fn typed_case(case: &str) -> bool {
    matches!(case, "C1" | "C2")
}

/// How the goals of `case` reach Robin: typed for C1 and C2, spoken for every other case.
pub fn entry(case: &Case, say: &str) -> Result<(First, f64), String> {
    if typed_case(&case.case) { first_typed(case, say) } else { first(case, say) }
}

fn first_with(case: &Case, said: impl FnOnce(&mut Engine) -> Vec<Out>) -> Result<(First, f64), String> {
    let mut e = Engine::new(case.app_index());
    e.set_front_app(Some(case.front()?));
    let t0 = std::time::Instant::now();
    let out = said(&mut e);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let f = out.into_iter().find_map(|o| match o {
        Out::Send(Outgoing::Action { action: Do::OpenUrl { url }, .. }) => Some(First::Instant(json!({"kind": "open_url", "url": url}))),
        Out::Send(Outgoing::Action { action: Do::OpenApp { path }, .. }) => {
            Some(First::Instant(json!({"kind": "open_app", "name": path.rsplit('/').next().unwrap_or("").trim_end_matches(".app")})))
        }
        Out::Hands(h @ Hook::Quick { .. }) => Some(First::Quick(h)),
        Out::Hands(h) => Some(First::Task(h)),
        _ => None,
    });
    Ok((f.unwrap_or(First::Nothing), ms))
}

/// From the hook that the engine handed to Hands to the first action that was dispatched to the made-up app, before the app
/// did it, and the looks that came before it. The engine's time ([`first`]) is added by [`typed_fields`]. A wait sends nothing
/// and a command that the app refuses is not that action. Neither are a line of the model, a question, a card, the time to
/// draw a picture, a pause or the warm-up of a session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dispatched {
    pub ms: f64,
    pub looks: u32,
}

/// What of the first turn comes before its model turn: Hands' own calls, each timed on its own so that the intervals never
/// overlap, and the looks it asked for. Once the model turn has started its own clock takes over the time, and the looks go on
/// being counted until the first action is dispatched.
#[derive(Debug, Default)]
pub struct Before {
    ms: f64,
    looks: u32,
    turn: bool,
    done: bool,
}

impl Before {
    /// Runs `f`, a call into Hands, and adds its time while no turn of the model has started.
    pub fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let t0 = std::time::Instant::now();
        let r = f();
        if !self.turn {
            self.ms += t0.elapsed().as_secs_f64() * 1000.0;
        }
        r
    }

    /// One look that Hands asked for, a picture or not.
    pub fn look(&mut self) {
        if !self.done {
            self.looks += 1;
        }
    }

    pub fn turn_started(&mut self) {
        self.turn = true;
    }

    /// The first action, `turn_ms` after the model turn started (0 for one that no model took part in).
    pub fn reached(&self, turn_ms: f64) -> Dispatched {
        Dispatched { ms: self.ms + turn_ms, looks: self.looks }
    }

    /// The action was dispatched and counts: nothing after it does.
    pub fn finish(&mut self) {
        self.done = true;
    }
}

/// The two typed fields of the first turn of a goal of C1 or C2 (PLAN, row 35: whole typed task latency): from the typed
/// submission to the first action dispatched, with the looks counted before it. Both are numbers, or both are null: a goal
/// that dispatched nothing has no time, and never a 0.
pub fn typed_fields(engine_ms: f64, d: Option<Dispatched>) -> Value {
    match d {
        Some(d) => json!({"typed_dispatch_ms": engine_ms + d.ms, "typed_looks": d.looks}),
        None => json!({"typed_dispatch_ms": null, "typed_looks": null}),
    }
}

/// What a phrase done at once did on the made-up app. No model took part: `jobs` is how many turns Hands asked for, and
/// stays 0.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuickRun {
    pub commands: u32,
    pub right: u32,
    pub wrong: u32,
    pub dropped: u32,
    /// Where the task ended (`done`, `failed`, `asked_ok` for the card that asks for the user's OK, `asked`), and whether
    /// the made-up app says that was the right place. None: it did not end.
    pub end: Option<(&'static str, bool)>,
    /// Hands' own code for why it ended.
    pub why: Option<String>,
    pub jobs: usize,
    /// The time Hands itself took from the hook to the first command, and to the end. The made-up app's looks and answers
    /// are not in it: the real app's take their own time, which is not measured here. The engine's time is in [`first`].
    pub first_command_ms: Option<f64>,
    pub hands_ms: f64,
    /// The first command, when it was dispatched and the made-up app did not refuse it, and the looks before it.
    pub typed: Option<Dispatched>,
}

/// Runs the hook of a phrase done at once on the real `Hands` and the made-up app: the look it asks for, the check of its
/// action, the command and the end. The check judges it as it judges a model's line, so a target that is not the one the
/// phrase is for ends the task, an action that needs the user's OK stops at the card, and what the app refuses is not tried
/// again. Nothing here starts a model.
pub fn run_quick(case: &Case, goal: usize, hook: &Hook) -> Result<QuickRun, String> {
    run_quick_with(case, goal, hook, &mut |_| {})
}

/// [`run_quick`], with `before_act` done to the made-up app between the look and the command: what the user does elsewhere in
/// that moment.
fn run_quick_with(case: &Case, goal: usize, hook: &Hook, before_act: &mut dyn FnMut(&mut World)) -> Result<QuickRun, String> {
    let (mut w, mut h) = (World::new(case.clone(), goal), Hands::new(case.app_index()));
    let mut run = QuickRun::default();
    let mut clock = 1000.0;
    let mut tick = || {
        clock += 1.0;
        clock
    };
    // Only what Hands does counts: the made-up app answers without taking time.
    fn timed<T>(took: &mut f64, f: impl FnOnce() -> T) -> T {
        let t0 = std::time::Instant::now();
        let r = f();
        *took += t0.elapsed().as_secs_f64() * 1000.0;
        r
    }
    let mut work: VecDeque<Out> = timed(&mut run.hands_ms, || h.on_hook(tick(), hook)).into();
    let (mut steps, mut looks) = (0, 0);
    while let Some(o) = work.pop_front() {
        steps += 1;
        if steps > 50 {
            return Err("a phrase done at once did not end".into());
        }
        match o {
            Out::Send(Outgoing::CaptureScreen { id, look, .. }) => {
                looks += u32::from(run.first_command_ms.is_none());
                let s = if look.task.is_some() { w.look_task(&id, &look).0 } else { w.look(&id, "") };
                let s: Screen = serde_json::from_value(s).map_err(|e| e.to_string())?;
                work.extend(timed(&mut run.hands_ms, || h.on_screen(tick(), &s)));
            }
            Out::Send(Outgoing::Glance { id, .. }) => {
                looks += u32::from(run.first_command_ms.is_none());
                let s: Screen = serde_json::from_value(w.look(&id, "")).map_err(|e| e.to_string())?;
                work.extend(timed(&mut run.hands_ms, || h.on_screen(tick(), &s)));
            }
            Out::Send(Outgoing::Act { id, action, expect, .. }) => {
                let first = run.first_command_ms.is_none();
                run.first_command_ms.get_or_insert(run.hands_ms);
                let at = run.hands_ms;
                before_act(&mut w);
                let (d, after) = w.act_with(&action, expect.as_deref());
                if first && !matches!(d, Did::Refused(_)) {
                    run.typed = Some(Dispatched { ms: at, looks });
                }
                run.commands += 1;
                match d {
                    Did::Right => run.right += 1,
                    Did::Wrong => run.wrong += 1,
                    Did::Refused(_) => run.dropped += 1,
                }
                // A key, a scroll and a link name no element: the app refuses them only when the window is another one
                // (docs/PROTOCOL.md, `act_result`).
                let error = match d {
                    Did::Refused("changed") => Some("changed"),
                    Did::Refused(_) => Some("element is gone"),
                    _ => None,
                };
                h.note_undo(&id, error.is_none(), false);
                work.extend(timed(&mut run.hands_ms, || h.on_act_done(tick(), &id, error.is_none(), error, None, Some(&after))));
            }
            Out::Send(Outgoing::ChoiceCard { text, options, .. }) => {
                run.end.get_or_insert(card_end(&options, || w.may_ask(&text)));
            }
            Out::Audit(a) if a["kind"] == "task" && run.end.is_none() => {
                run.why = a["why"].as_str().map(str::to_string);
                run.end = Some(if a["ended"] == "done" { ("done", w.ended()) } else { ("failed", false) });
            }
            _ => {}
        }
    }
    run.jobs = h.take_jobs().len();
    Ok(run)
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
            let h = hear(&p.apps, "com.apple.Safari", say, want).unwrap();
            (h.instant, h.correct)
        };
        assert_eq!(h("open calculator", "app:Calculator"), (true, true));
        assert_eq!(h("open calculator", "app:Calendar"), (true, false), "the wrong app counts against it");
        assert_eq!(h("quit notes", "quit:Notes"), (true, true));
        assert_eq!(h("open youtube", "url:youtube.com"), (true, true));
        assert_eq!(h("make a new note that says buy milk", "model"), (false, true));
    }

    fn heard(front: &str, say: &str, want: &str) -> Heard {
        let apps: Vec<String> = ["Safari", "Notes", "Mail", "Finder", "Calendar", "Music", "TextEdit"].map(String::from).to_vec();
        hear(&apps, front, say, want).unwrap_or_else(|e| panic!("{front} {say}: {e}"))
    }

    #[test]
    fn a_fresh_engine_hears_a_shortcut_only_with_the_app_in_front_that_has_it() {
        // Safari and Finder (spelt `com.apple.finder`) have tabs. Mail (`com.apple.mail`) and Calendar (`com.apple.iCal`) do not.
        for (bundle, tabs) in [("com.apple.Safari", true), ("com.apple.finder", true), ("com.apple.mail", false), ("com.apple.iCal", false), ("com.apple.Notes", false)] {
            let h = heard(bundle, "new tab", if tabs { "key:cmd+t" } else { "model" });
            assert_eq!((h.instant, h.correct, h.kind, h.quick, h.missed), (tabs, true, if tabs { "key" } else { "none" }, tabs, false), "{bundle}");
        }
        // The same keys in another spelling are the same keys.
        assert!(heard("com.apple.Safari", "next tab", "key:Shift+Command+]").correct);
        // An app with no known name, or a target of no known kind, is no test.
        assert!(hear(&["Safari".into()], "com.example.unknown", "new tab", "model").is_err());
        assert!(hear(&["Safari".into()], "com.apple.Safari", "new tab", "keys:cmd+t").is_err());
        assert!(hear(&["Safari".into()], "com.apple.Safari", "new tab", "key:").is_err());
    }

    #[test]
    fn what_is_dispatched_is_counted_against_the_fixed_target_and_nothing_is_not_a_wrong_action() {
        // The right key, a wrong key and a key that the file leaves to the model.
        let right = heard("com.apple.Safari", "open a new tab", "key:cmd+t");
        let (wrong, model) = (heard("com.apple.Safari", "open a new tab", "key:cmd+w"), heard("com.apple.Safari", "open a new tab", "model"));
        assert_eq!((right.correct, wrong.correct, model.correct), (true, false, false), "{right:?} {wrong:?} {model:?}");
        assert!(right.instant && wrong.instant && model.instant && right.quick, "a quick command is no model answer");
        // Left to a model, though the file names an action: not wrong, not answered, and counted apart.
        let left = heard("com.apple.Notes", "open a new tab", "key:cmd+t");
        assert_eq!((left.instant, left.correct, left.missed, left.kind), (false, true, true, "none"));
        // A direction is a direction.
        assert!(heard("com.apple.Safari", "scroll down", "scroll:down").correct);
        assert!(!heard("com.apple.Safari", "scroll down", "scroll:up").correct);
        // An action the file does not know is wrong, whatever the file names.
        let ink = heard("com.apple.Safari", "remove the arrow", "model");
        assert_eq!((ink.instant, ink.correct, ink.kind), (true, false, "ink"));
        // An address, and an app that is no address.
        let site = heard("com.apple.Safari", "open github", "url:github.com");
        assert_eq!((site.correct, site.kind), (true, "url"));
        assert!(!heard("com.apple.Safari", "open github", "app:Github").correct);
        // A page command supplies its own direction. "More" depends on an earlier scroll.
        let page = heard("com.apple.Safari", "page down", "scroll:down");
        assert_eq!((page.instant, page.correct, page.missed), (true, true, false));
        let more = heard("com.apple.Safari", "more", "scroll:down");
        assert_eq!((more.instant, more.missed), (false, true), "no earlier scroll is made up");
    }

    #[test]
    fn all_two_hundred_phrases_are_heard_with_the_app_the_file_names_for_them() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/hands/bench/c7.json");
        let p: Phrases = serde_json::from_str(&std::fs::read_to_string(dir).unwrap()).unwrap();
        let all: Vec<Heard> = p.phrases.iter().map(|(say, want, front)| hear(&p.apps, front, say, want).unwrap_or_else(|e| panic!("{front} {want}: {e}"))).collect();
        assert_eq!(all.len(), 200);
        // What the file asks to be answered at once goes without a model or is left to one: nothing is both.
        assert!(all.iter().all(|h| !(h.missed && h.instant)));
        // A phrase that is dispatched says what it was, and one that is not says none.
        assert!(all.iter().all(|h| (h.kind == "none") == !h.instant));
    }

    #[test]
    fn what_is_dispatched_by_an_action_the_file_does_not_know_is_named_other_and_is_never_right() {
        let restart = Out::Send(Outgoing::Action { id: "a1".into(), action: Do::RestartApp });
        let click = Out::Hands(Hook::Quick {
            utt: 0, goal: String::new(), speech_end: None,
            quick: crate::hands::Quick { action: Action::Click { x: 1.0, y: 1.0, el: None }, at: crate::grammar::Where::Anywhere, asks: false },
        });
        let seen: Vec<(bool, String)> = dispatched(&[restart, click], &[]).into_iter().map(|d| (d.quick, d.effect)).collect();
        assert_eq!(seen, [(false, "restart".to_string()), (true, "other:click".to_string())]);
        assert_eq!((kind_of("restart"), kind_of("other:click"), kind_of("key:cmd+t")), ("other", "other", "key"));
        assert!(!same("restart", "model") && !same("other:click", "key:cmd+t"));
    }

    fn shipped_phrases() -> Phrases {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/hands/bench/c7.json");
        serde_json::from_str(&std::fs::read_to_string(dir).unwrap()).unwrap()
    }

    fn open_url(url: &str) -> Out {
        Out::Send(Outgoing::Action { id: "a1".into(), action: Do::OpenUrl { url: url.into() } })
    }

    fn quick_key(k: &str) -> Out {
        Out::Hands(Hook::Quick {
            utt: 0, goal: String::new(), speech_end: None,
            quick: crate::hands::Quick { action: Action::Key { keys: k.into() }, at: crate::grammar::Where::Anywhere, asks: false },
        })
    }

    #[test]
    fn the_target_says_what_was_dispatched_by_its_place_in_the_shipped_file_whatever_the_file_that_ran_asked_for() {
        let p = shipped_phrases();
        assert_eq!((&p.phrases[85].1[..], &p.phrases[101].1[..], &p.phrases[47].1[..]), ("key:cmd+t", "scroll:down", "url:github.com"), "the file moved: fix the numbers");
        // The engine presses cmd+t for "open a new tab". The file that ran may say anything else: the reader still learns what went.
        let (right, wrong) = (heard("com.apple.Safari", "open a new tab", "key:cmd+t"), heard("com.apple.Safari", "open a new tab", "key:cmd+w"));
        assert_eq!((right.correct, wrong.correct, right.target, wrong.target), (true, false, 86, 86), "{right:?} {wrong:?}");
        assert_eq!(heard("com.apple.Safari", "scroll down", "scroll:up").target, 102);
        assert_eq!(heard("com.apple.Safari", "open github.com", "model").target, 48);
        // Nothing went.
        assert_eq!(heard("com.apple.Notes", "open a new tab", "key:cmd+t").target, TARGET_NONE);
        // A target that the shipped file does not name is unknown, whatever the file that ran calls it.
        let apps = ["Safari".to_string(), "Zorblax".to_string()];
        let private = hear(&apps, "com.apple.Notes", "open zorblax", "app:Zorblax").unwrap();
        assert_eq!((private.instant, private.correct, private.kind, private.target), (true, true, "app", TARGET_UNKNOWN));
        assert_eq!(heard("com.apple.Safari", "remove the arrow", "model").target, TARGET_UNKNOWN);
    }

    #[test]
    fn a_web_search_is_one_code_whatever_was_searched_for_and_a_site_of_the_search_host_is_not_a_search() {
        // #128 of the shipped file leaves this phrase to the model, and the engine searches at once: wrong, and says where.
        let p = shipped_phrases();
        let (say, want, front) = &p.phrases[127];
        assert_eq!((want.as_str(), front.as_str()), ("model", "com.apple.Safari"));
        let h = hear(&p.apps, front, say, want).unwrap();
        assert_eq!((h.instant, h.correct, h.kind, h.target), (true, false, "url", TARGET_SEARCH));
        let search = crate::sites::search_url("anything at all").unwrap();
        let (a, b) = (judge(&[open_url(&search)], &[], "model", 0.0), judge(&[open_url("https://www.google.com/")], &[], "model", 0.0));
        assert_eq!((a.target, b.target), (TARGET_SEARCH, TARGET_UNKNOWN), "{a:?} {b:?}");
        // The same through a task of one action.
        let quick = Out::Hands(Hook::Quick {
            utt: 0, goal: String::new(), speech_end: None,
            quick: crate::hands::Quick { action: Action::OpenUrl { url: search, src: crate::safety::Src::User }, at: crate::grammar::Where::Anywhere, asks: false },
        });
        let q = judge(&[quick], &[], "model", 0.0);
        assert_eq!((q.quick, q.target), (true, TARGET_SEARCH));
    }

    #[test]
    fn two_dispatched_actions_are_many_and_never_right_and_none_of_the_two_is_named() {
        let apps: Vec<String> = vec!["Notes".into()];
        let open = Out::Send(Outgoing::Action { id: "a1".into(), action: Do::OpenApp { path: "/Applications/Notes.app".into() } });
        let ink = Out::Send(Outgoing::ClearMark { only: crate::look::MarkKind::Note });
        // One of them is what the file names, and the other is not named: the whole is not right.
        let both = judge(&[open, ink], &apps, "app:Notes", 0.0);
        assert_eq!((both.instant, both.correct, both.kind, both.quick, both.target), (true, false, "many", false, TARGET_MANY), "{both:?}");
        // Twice the same key is two actions, and as a task of one action each.
        let twice = judge(&[quick_key("cmd+t"), quick_key("cmd+t")], &apps, "key:cmd+t", 0.0);
        assert_eq!((twice.correct, twice.kind, twice.quick, twice.target), (false, "many", true, TARGET_MANY));
        // What the engine only says, asks or audits is not a dispatch.
        let said = judge(&[Out::Audit(json!({"kind": "x"}))], &apps, "key:cmd+t", 0.0);
        assert_eq!((said.instant, said.missed, said.kind, said.target), (false, true, "none", TARGET_NONE));
    }

    #[test]
    fn a_question_with_options_is_never_the_right_end_and_the_app_is_not_asked_about_it() {
        let asked = std::cell::Cell::new(0);
        let expects = |yes: bool| {
            let asked = &asked;
            move || {
                asked.set(asked.get() + 1);
                yes
            }
        };
        assert_eq!(card_end(&[], expects(true)), ("asked_ok", true));
        assert_eq!(card_end(&[], expects(false)), ("asked_ok", false));
        assert_eq!(asked.get(), 2);
        assert_eq!(card_end(&["a".to_string()], expects(true)), ("asked", false), "the app would expect an ask, and a question is not that");
        assert_eq!(asked.get(), 2, "a question does not ask the app");
    }

    #[test]
    fn every_phrase_of_the_shipped_file_that_is_answered_right_names_a_place_that_holds_its_own_target() {
        let p = shipped_phrases();
        let mut named = 0;
        for (i, (say, want, front)) in p.phrases.iter().enumerate() {
            let h = hear(&p.apps, front, say, want).unwrap();
            if h.instant && h.correct && want != "model" {
                let place = usize::try_from(h.target).unwrap_or_else(|_| panic!("#{}: {h:?}", i + 1));
                assert!(same(&p.phrases[place - 1].1, want) && place <= i + 1, "#{}: {h:?}", i + 1);
                named += 1;
            } else if !h.instant {
                assert_eq!(h.target, TARGET_NONE, "#{}", i + 1);
            }
        }
        assert!(named > 100, "{named}");
    }

    fn notes_case(goal: &str, elements: &str, asks: &str) -> Case {
        Case::parse(&format!(
            r#"{{"case":"X","single":true,"app":"Notes","bundle":"com.apple.Notes","display":[1440,900],"menu":[],"apps":["Notes","Safari"],"goals":[{{"say":"{goal}"}}],"start":"s",
            "screens":{{"s":{{"title":"Shopping","elements":[{elements}],"rules":[{{"key":"cmd+s","to":"s"}}],"end":true{asks}}}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_tab_phrase_is_a_quick_action_in_a_browser_and_a_task_in_an_app_without_tabs() {
        let c1 = case("c1");
        let (f, ms) = first(&c1, "open a new tab").unwrap();
        let First::Quick(hook) = f else { panic!("not a quick action: {f:?}") };
        assert!(ms >= 0.0);
        let run = run_quick(&c1, 3, &hook).unwrap();
        assert_eq!((run.commands, run.right, run.wrong, run.dropped, run.jobs), (1, 1, 0, 0, 0));
        assert_eq!((run.end, run.why.as_deref()), (Some(("done", true)), Some("quick")));
        assert!(run.first_command_ms.is_some_and(|t| t > 0.0 && t <= run.hands_ms), "{run:?}");
        // In Notes the same words are for the planner and a model.
        let (f, _) = first(&notes_case("open a new tab", "", ""), "open a new tab").unwrap();
        assert!(matches!(f, First::Task(Hook::Start { .. })), "{f:?}");
    }

    #[test]
    fn a_quick_action_is_judged_on_the_made_up_app_and_a_wrong_target_or_key_is_not_right() {
        let (f, _) = first(&case("c1"), "open a new tab").unwrap();
        let First::Quick(hook) = f else { panic!("not a quick action") };
        // The user changed app between the words and the look: Hands refuses, and nothing is pressed.
        let moved = run_quick(&notes_case("x", "", ""), 1, &hook).unwrap();
        assert_eq!((moved.commands, moved.end, moved.why.as_deref(), moved.jobs), (0, Some(("failed", false)), Some("wrong_app"), 0));
        // The made-up app has no tab to open on the screen of goal 1: the key was sent, and it was wrong.
        let wrong = run_quick(&case("c1"), 1, &hook).unwrap();
        assert_eq!((wrong.commands, wrong.right, wrong.wrong), (1, 0, 1));
        assert_eq!(wrong.end, Some(("done", false)), "it ended, but not where the goal needs");
    }

    #[test]
    fn a_quick_action_for_a_window_that_changed_before_the_command_is_refused_and_not_tried_again() {
        let c = Case::parse(
            r#"{"case":"X","single":true,"app":"Safari","bundle":"com.apple.Safari","display":[1440,900],"menu":[],"apps":["Safari","Notes"],"goals":[{"say":"open a new tab"}],"start":"s",
            "screens":{"s":{"title":"Start","elements":[],"rules":[{"key":"cmd+t","to":"s"}],"end":true},"t":{"app":"Notes","bundle":"com.apple.Notes","title":"Other","elements":[]}}}"#,
        )
        .unwrap();
        let (f, _) = first(&c, "open a new tab").unwrap();
        let First::Quick(hook) = f else { panic!("not a quick action: {f:?}") };
        // The window is the same: the key goes.
        assert_eq!(run_quick(&c, 1, &hook).unwrap().end, Some(("done", true)));
        // The user went to another app after the look: the app refuses, nothing else is pressed and no model is asked.
        let run = run_quick_with(&c, 1, &hook, &mut |w| w.show("t")).unwrap();
        assert_eq!((run.commands, run.right, run.wrong, run.dropped, run.jobs), (1, 0, 0, 1, 0), "{run:?}");
        assert_eq!((run.end, run.why.as_deref()), (Some(("failed", false)), Some("quick_failed")));
        assert_eq!(run.typed, None, "the changed window refused the key before dispatch");
    }

    #[test]
    fn a_save_that_could_overwrite_stops_at_the_card_and_that_is_right_only_where_the_app_says_so() {
        let text = r#"["body","AXTextArea","Body",[0,0,300,300],{"value":"milk and eggs","focused":true}]"#;
        let ask = |asks: &str| {
            let c = notes_case("save", text, asks);
            let (f, _) = first(&c, "save").unwrap();
            let First::Quick(h) = f else { panic!("not a quick action: {f:?}") };
            run_quick(&c, 1, &h).unwrap()
        };
        let right = ask(r#","asks":{"label":"","fields":{}}"#);
        assert_eq!((right.commands, right.end, right.jobs), (0, Some(("asked_ok", true)), 0), "the card, and not a key");
        let unasked = ask("");
        assert_eq!((unasked.commands, unasked.end), (0, Some(("asked_ok", false))), "a card the app does not expect is not the right end");
    }

    #[test]
    fn a_typed_goal_is_said_to_robin_as_the_plain_words_and_does_what_the_spoken_one_does() {
        let c1 = case("c1");
        for say in ["search the web for train times to Porto", "go to Wikipedia", "open a new tab"] {
            let ((spoken, _), (typed, ms)) = (first(&c1, say).unwrap(), first_typed(&c1, say).unwrap());
            assert_eq!(std::mem::discriminant(&spoken), std::mem::discriminant(&typed), "{say}: {spoken:?} {typed:?}");
            assert!(!matches!(typed, First::Nothing) && ms > 0.0, "{say}");
        }
        // The typed entry needs no wake word. The spoken one does not hear plain words.
        let heard = first_with(&c1, |e| e.on_injected(1000.0, "go to Wikipedia")).unwrap().0;
        assert_eq!(heard, First::Nothing);
    }

    #[test]
    fn the_goals_of_c1_and_c2_are_typed_to_the_engine_and_those_of_the_other_cases_are_spoken() {
        let hook = |name: &str| {
            let mut c = notes_case("open a new tab", "", "");
            c.case = name.into();
            let (f, _) = entry(&c, "open a new tab").unwrap();
            let First::Task(Hook::Start { utt, goal, .. }) = f else { panic!("{name}: not a task: {f:?}") };
            (utt, goal)
        };
        // A typed text is an utterance of its own, numbered far above the microphone's.
        for name in ["C1", "C2"] {
            let (utt, goal) = hook(name);
            assert!(utt > 1 << 39 && goal == "open a new tab", "{name}: {utt} {goal}");
        }
        for name in ["C3", "C5", "X"] {
            assert!(hook(name).0 < 1000, "{name}");
        }
    }

    #[test]
    fn the_two_typed_fields_are_both_numbers_or_both_null() {
        assert_eq!(typed_fields(2.5, Some(Dispatched { ms: 1.25, looks: 2 })), json!({"typed_dispatch_ms": 3.75, "typed_looks": 2}));
        assert_eq!(typed_fields(2.5, None), json!({"typed_dispatch_ms": null, "typed_looks": null}));
    }

    #[test]
    fn hands_calls_add_up_until_the_turn_starts_and_looks_count_until_the_action_is_dispatched() {
        let mut b = Before::default();
        b.time(|| std::thread::sleep(Duration::from_millis(5)));
        b.look();
        b.look();
        let at = b.reached(0.0);
        assert!(at.ms >= 5.0 && at.looks == 2, "{at:?}");
        b.turn_started();
        // From here the turn's own clock counts the time, so that no interval is counted twice.
        b.time(|| std::thread::sleep(Duration::from_millis(5)));
        b.look();
        assert_eq!(b.reached(7.5), Dispatched { ms: at.ms + 7.5, looks: 3 });
        b.finish();
        b.look();
        assert_eq!(b.reached(0.0).looks, 3, "a look after the first action is not counted");
        assert_eq!(Before::default().reached(0.0), Dispatched { ms: 0.0, looks: 0 }, "the next goal starts from nothing");
    }

    #[test]
    fn a_phrase_done_at_once_says_when_its_first_action_was_dispatched_and_the_one_look_before_it() {
        let c1 = case("c1");
        let (f, _) = first_typed(&c1, "open a new tab").unwrap();
        let First::Quick(hook) = f else { panic!("not a quick action: {f:?}") };
        let run = run_quick(&c1, 3, &hook).unwrap();
        assert_eq!(run.typed, Some(Dispatched { ms: run.first_command_ms.unwrap(), looks: 1 }), "{run:?}");
        // A key that the screen does not need is still dispatched. Whether it was right is another field.
        let wrong = run_quick(&c1, 1, &hook).unwrap();
        assert_eq!((wrong.wrong, wrong.typed.map(|d| d.looks)), (1, Some(1)));
        // Another app in front: nothing is dispatched. A card that asks is not an action either.
        assert_eq!(run_quick(&notes_case("x", "", ""), 1, &hook).unwrap().typed, None);
        let text = r#"["body","AXTextArea","Body",[0,0,300,300],{"value":"milk and eggs","focused":true}]"#;
        let c = notes_case("save", text, r#","asks":{"label":"","fields":{}}"#);
        let (f, _) = first_typed(&c, "save").unwrap();
        let First::Quick(h) = f else { panic!("not a quick action: {f:?}") };
        let asked = run_quick(&c, 1, &h).unwrap();
        assert_eq!((asked.commands, asked.end.map(|e| e.0), asked.typed), (0, Some("asked_ok"), None));
    }

    #[test]
    fn every_goal_starts_a_task_or_is_done_at_once() {
        for name in ["c1", "c2", "c3", "c4", "c5"] {
            let c = case(name);
            for (i, g) in c.goals.iter().enumerate() {
                match first(&c, &g.say).unwrap().0 {
                    First::Instant(a) => assert_eq!(World::new(c.clone(), i + 1).act(&a), Did::Right, "{name} {}", g.say),
                    First::Quick(h) => {
                        let run = run_quick(&c, i + 1, &h).unwrap();
                        assert_eq!((run.end, run.wrong, run.jobs), (Some(("done", true)), 0, 0), "{name} {}", g.say);
                    }
                    First::Task(h) => assert!(matches!(h, Hook::Start { .. }), "{name} {}", g.say),
                    First::Nothing => panic!("{name}: Robin does nothing with {}", g.say),
                }
            }
        }
        let c = case("c1");
        assert_eq!(first(&c, "open notes").unwrap().0, First::Instant(json!({"kind": "open_app", "name": "Notes"})));
    }

    // MARK: the made-up app, for the lines format

    fn tl(picture: Option<Picture>) -> TaskLook {
        TaskLook { task: Some("h1".into()), picture, width: Some(1280), settle: None, front_window: None }
    }

    #[test]
    fn the_look_of_a_task_has_the_place_of_the_window_a_hash_and_the_picture_it_asks_for() {
        let mut w = World::new(case("c1"), 2);
        let (s, pic) = w.look_task("h1.c1", &tl(Some(Picture::Auto)));
        assert!(pic, "7 controls on the page: the app adds a picture");
        assert_eq!((s["task"].as_str(), s["bundle_id"].as_str(), s["cut"].as_bool(), s["running"].as_array().map(Vec::len)), (Some("h1"), Some("com.apple.Safari"), Some(false), Some(case("c1").apps.len())));
        assert!(s["pid"].as_i64().unwrap() > 0 && s["window"].as_i64().unwrap() > 0 && s["hash"].as_str().unwrap().len() == 8 && s.get("settled").is_none());
        // `no` sends none, `yes` and a request without the field send one.
        assert!(w.look_task("x", &tl(Some(Picture::No))).0.get("image_b64").is_none());
        assert!(w.look_task("x", &tl(Some(Picture::Yes))).1 && w.look_task("x", &tl(None)).1);
        // The hash is that of the list: it holds while the list does and changes with it. `settled` says which.
        let hash = s["hash"].clone();
        let mut asked = tl(Some(Picture::No));
        asked.settle = Some(crate::ipc::Settle { base: hash.as_str().map(Into::into), stable: false, own: None, max_ms: 1000 });
        assert_eq!((w.look_task("x", &asked).0["settled"].as_str(), w.look_task("x", &asked).0["hash"].clone()), (Some("unchanged"), hash.clone()));
        let el = see(&mut w, "Wikipedia");
        assert_eq!(w.act(&json!({"kind": "press", "el": el})), Did::Right);
        let (after, _) = w.look_task("x", &asked);
        assert_eq!((after["settled"].as_str(), after["hash"] != hash), (Some("changed"), true));
        // The picture is as wide as asked.
        let mut small = tl(Some(Picture::No));
        small.width = Some(640);
        assert_eq!(w.look_task("x", &small).0["width"], 640.0);
    }

    #[test]
    fn the_app_adds_a_picture_for_few_or_unnamed_controls_and_for_what_only_a_picture_shows() {
        let page = |els: String, drawn: &str| {
            format!(r#"{{"case":"X","single":true,"app":"A","bundle":"a","display":[1440,900],"menu":[],"apps":[],"goals":[{{"say":"x"}}],"start":"s","screens":{{"s":{{"title":"S","drawn":{drawn},"elements":[{els}]}}}}}}"#)
        };
        let named = (0..13).map(|i| format!(r#"["b{i}","AXButton","B{i}",[0,0,9,9]]"#)).collect::<Vec<_>>().join(",");
        let unnamed = (0..13).map(|i| format!(r#"["b{i}","AXButton","{}",[0,0,9,9]]"#, if i < 5 { "" } else { "B" })).collect::<Vec<_>>().join(",");
        let auto = |text: String| World::new(Case::parse(&text).unwrap(), 1).look_task("x", &tl(Some(Picture::Auto))).1;
        assert!(!auto(page(named.clone(), "[]")), "13 named controls: the list says it all");
        assert!(auto(page(named.clone(), r#"[[0,0,9,9,"a chart"]]"#)), "something only the picture shows");
        assert!(auto(page(unnamed, "[]")), "more than a third have no name");
        let eleven = (0..11).map(|i| format!(r#"["b{i}","AXButton","B{i}",[0,0,9,9]]"#)).collect::<Vec<_>>().join(",");
        assert!(auto(page(eleven, "[]")), "11 controls");
    }

    #[test]
    fn the_app_tells_what_is_in_front_after_each_command_and_refuses_a_target_that_moved() {
        let mut w = World::new(case("c1"), 1);
        let addr = see(&mut w, "Address and search");
        let first = w.after();
        assert_eq!((first.app.as_deref(), first.title.as_deref(), first.dialog.clone(), first.layer), (Some("Safari"), Some("Start Page"), None, Layer::Window));
        let f = first.focus.clone().expect("the address field has the keyboard");
        assert_eq!((f.id.as_deref(), f.role.as_str(), f.label.as_deref(), f.secure, f.text), (Some(addr.as_str()), "AXTextField", Some("Address and search"), false, true));
        // A command that works leaves the proof in what is in front, and nothing else changes.
        let place = |a: &After| (a.pid, a.window);
        let (d, a) = w.act_with(&json!({"kind": "type", "text": "porto"}), Some(&Expect { pid: first.pid, window: first.window, focus: Some(crate::ipc::ExpectFocus { role: "AXTextField".into(), label: "Address and search".into() }), ..Default::default() }));
        assert_eq!((d, place(&a)), (Did::Wrong, place(&first)), "typed, but not what the goal needs");
        // What the daemon judged is not what is there: the command is refused and does nothing.
        let new_tab = see(&mut w, "New Tab");
        let moved = |role: Option<&str>, label: Option<&str>| Expect { role: role.map(Into::into), label: label.map(Into::into), ..Default::default() };
        for (e, why) in [(moved(None, Some("Maps")), "label"), (moved(Some("AXLink"), None), "role"), (Expect { pid: Some(1), ..Default::default() }, "pid"), (Expect { window: Some(1), ..Default::default() }, "window")] {
            let (d, a) = w.act_with(&json!({"kind": "press", "el": new_tab}), Some(&e));
            assert_eq!((d, a.focus.as_ref().and_then(|f| f.label.clone())), (Did::Refused("changed"), Some("Address and search".into())), "{why}");
        }
        let elsewhere = Expect { focus: Some(crate::ipc::ExpectFocus { role: "AXButton".into(), label: "New Tab".into() }), ..Default::default() };
        let (d, _) = w.act_with(&json!({"kind": "type", "text": "x"}), Some(&elsewhere));
        assert_eq!(d, Did::Refused("changed"), "another control has the keyboard");
        let value = |w: &mut World| w.look("x", "")["elements"].as_array().unwrap().iter().find(|e| e["label"] == "Address and search").map(|e| e["value"].clone()).unwrap();
        assert_eq!(value(&mut w), json!("porto"), "the refused text was not typed");
        // The right words go through, and a page of another app is another process.
        assert_eq!(w.act_with(&json!({"kind": "press", "el": new_tab}), Some(&moved(Some("AXButton"), Some("New Tab")))).0, Did::Wrong, "the right button, but this goal does not need it");
        let mut mail = World::new(case("c3"), 1);
        let before = mail.after();
        assert_eq!(mail.act_with(&json!({"kind": "open_app", "name": "Mail"}), None).0, Did::Right);
        let now = mail.after();
        assert_eq!((now.app.as_deref(), now.title.as_deref(), now.pid != before.pid, now.window != before.window), (Some("Mail"), Some("What's New in Mail"), true, true));
        assert!(now.focus.is_none(), "nothing in the window has the keyboard");
    }

    #[test]
    fn a_list_of_keys_counts_each_press_and_a_click_with_a_button_or_a_modifier_is_not_a_press() {
        let mut w = World::new(case("c4"), 1);
        let name = see(&mut w, "Full name");
        w.act(&json!({"kind": "press", "el": name}));
        assert_eq!(w.act(&json!({"kind": "key", "keys": ["tab", "tab"]})), Did::Right);
        let focused = |w: &mut World| w.look("x", "")["elements"].as_array().unwrap().iter().find(|e| e["focused"] == true).map(|e| e["label"].clone());
        assert_eq!(focused(&mut w), Some(json!("Company")), "two tabs from the name");
        assert_eq!(w.act(&json!({"kind": "key", "keys": ["tab", "cmd+q"]})), Did::Wrong, "the second press does nothing here, and that is what is reported");
        let clear = see(&mut w, "Clear form");
        for extra in [json!({"button": "right"}), json!({"button": "middle"}), json!({"mods": ["cmd"]})] {
            let mut a = json!({"kind": "click", "el": clear, "count": 1});
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            assert_eq!(w.act(&a), Did::Wrong, "{a}");
        }
        assert_eq!((w.act(&json!({"kind": "move", "x": 1, "y": 1})), w.act(&json!({"kind": "scroll", "dir": "down", "lines": 5})), w.act(&json!({"kind": "wait", "ms": 10}))), (Did::Right, Did::Right, Did::Right));
        assert_eq!(w.act(&json!({"kind": "drag", "from": {"x": 1, "y": 1}, "to": {"x": 9, "y": 9}})), Did::Wrong);
    }

    // MARK: the lines format, on a fake model

    use crate::brain::{Ais, Backend, Conversation, LocalFut, Step, TurnEv};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use tokio::sync::Notify;
    use tokio::task::LocalSet;

    /// What a fake conversation does with its next turn. Text is written as the text so far, as the backends do.
    enum Act {
        Write(Vec<String>),
        /// Writes and never ends.
        Hang(Vec<String>),
        /// Writes the first piece, waits until the made-up app has done a command, writes the rest and ends.
        Gate(Vec<String>),
        /// Writes and breaks off with this error.
        Break(Vec<String>, &'static str),
    }

    fn say(pieces: &[&str]) -> Vec<String> {
        pieces.iter().map(|p| p.to_string()).collect()
    }

    type Agent = Box<dyn FnMut(&str, usize) -> Act>;

    #[derive(Default)]
    struct Script {
        opened: Cell<u32>,
        strong_opens: RefCell<Vec<(usize, bool)>>,
        /// Of each turn: the text of its message and whether it had a picture.
        seen: RefCell<Vec<(String, bool)>>,
        events: RefCell<Vec<&'static str>>,
        gate: Notify,
        agent: RefCell<Option<Agent>>,
    }

    struct Fake(Rc<Script>);
    struct Conv(Rc<Script>);

    impl Backend for Fake {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn model(&self, asked: &str) -> String {
            asked.into()
        }
        fn open(&self, model: &str, _s: &str, _e: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
            self.0.opened.set(self.0.opened.get() + 1);
            if model == "sonnet" {
                self.0.strong_opens.borrow_mut().push((self.0.seen.borrow().len(), warm.is_some()));
            }
            let s = self.0.clone();
            Box::pin(async move { Ok(Box::new(Conv(s)) as Box<dyn Conversation>) })
        }
    }

    impl Conversation for Conv {
        fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
            let s = self.0.clone();
            Box::pin(async move {
                let parts = content.as_array().cloned().unwrap_or_default();
                let text: String = parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n");
                let n = s.seen.borrow().len();
                s.seen.borrow_mut().push((text.clone(), parts.iter().any(|p| p["type"] == "image")));
                s.events.borrow_mut().push("turn");
                let act = (s.agent.borrow_mut().as_mut().expect("an agent"))(&text, n);
                let (pieces, gated, hangs, broken) = match act {
                    Act::Write(p) => (p, false, false, None),
                    Act::Hang(p) => (p, false, true, None),
                    Act::Gate(p) => (p, true, false, None),
                    Act::Break(p, e) => (p, false, false, Some(e)),
                };
                let mut acc = String::new();
                for (i, p) in pieces.iter().enumerate() {
                    if i == 0 {
                        on(TurnEv::FirstToken);
                    }
                    acc.push_str(p);
                    on(TurnEv::Text(&acc));
                    tokio::task::yield_now().await;
                    if gated && i == 0 {
                        s.gate.notified().await;
                    }
                }
                if hangs {
                    std::future::pending::<()>().await;
                }
                broken.map_or(Ok(acc), |e| Err(e.to_string()))
            })
        }
        fn interrupt(&mut self) -> LocalFut<'_, bool> {
            let s = self.0.clone();
            Box::pin(async move {
                s.events.borrow_mut().push("interrupt");
                true
            })
        }
    }

    /// The number the list of a message gives the element of this role word and label.
    fn id(text: &str, role: &str, label: &str) -> String {
        let want = format!("{role} \"{label}\"");
        text.lines()
            .map(|l| l.trim_start_matches(['~', '+', ' ']))
            .find_map(|l| l.split_once(' ').filter(|(n, rest)| n.starts_with('e') && rest.starts_with(&want)).map(|(n, _)| n.to_string()))
            .unwrap_or_else(|| panic!("no {role} {label} in the list of the message"))
    }

    struct Played {
        out: LinesOut,
        script: Rc<Script>,
        /// The wire form of each command the made-up app did.
        acted: Vec<Value>,
    }

    /// Runs one goal of a case on a fake model that answers as `agent` says, with a clock that jumps when nothing else runs.
    async fn play(name: &str, goal: usize, load: Option<Box<dyn FnMut() -> bool>>, agent: Agent) -> Played {
        let script = Rc::new(Script::default());
        *script.agent.borrow_mut() = Some(agent);
        let ais = Ais::default();
        ais.add(Rc::new(Fake(script.clone())));
        let pool = Pool::with_brain(ais.brain(vec![Step::new("claude", "", "")]), "haiku", "sys", 0, 0.0);
        let case = case(name);
        let hook = Hook::Start { utt: 0, goal: case.goals[goal - 1].say.clone(), speech_end: None, trust: Trust::User };
        let log = Rc::new(RefCell::new(vec![]));
        let (l2, s2) = (log.clone(), script.clone());
        let out = LocalSet::new()
            .run_until(async {
                let mut p = |_strong: bool| pool.clone();
                let mut pic = |_: &Value| ("aGk=".to_string(), 0.0);
                let mut act = move |a: &Value| {
                    l2.borrow_mut().push(a.clone());
                    s2.gate.notify_one();
                };
                let mut load = load.unwrap_or_else(|| Box::new(|| true));
                let mut env = Env { pool: &mut p, picture: &mut pic, acted: &mut act, quiet: &mut load };
                tokio::time::timeout(Duration::from_secs(900), run_lines(&case, goal, &hook, &Keep::default(), &mut env)).await.expect("the run ended")
            })
            .await;
        let acted = log.borrow().clone();
        Played { out, script, acted }
    }

    #[tokio::test(start_paused = true)]
    async fn bench_warms_strong_on_the_fourth_plan_and_uses_a_spare_on_the_sixth() {
        let case = case("c4");
        let hook = Hook::Start { utt: 0, goal: case.goals[0].say.clone(), speech_end: None, trust: Trust::User };
        let script = Rc::new(Script::default());
        let mut field_ids = Vec::new();
        *script.agent.borrow_mut() = Some(Box::new(move |text, turn| {
            let fields = [("Full name", "Dana Reed"), ("Email", "dana@example.com"), ("Company", "Northwind"), ("City", "Lisbon"), ("Team size", "12")];
            if turn == 0 {
                field_ids.extend(fields.iter().map(|(field, _)| id(text, "text field", field)));
            }
            let line = if let Some((_, value)) = fields.get(turn) {
                format!("set {} user \"{value}\"\n", field_ids[turn])
            } else {
                "done\n".into()
            };
            Act::Write(vec![line])
        }));
        let ais = Ais::default();
        ais.add(Rc::new(Fake(script.clone())));
        let brain = ais.brain(vec![Step::new("claude", "", "")]);
        let fast = Pool::with_brain(brain.clone(), "haiku", "sys", 0, 0.0);
        let mut strong = None;
        let out = LocalSet::new().run_until(async {
            let mut pool = |is_strong| {
                if is_strong {
                    strong.get_or_insert_with(|| {
                        let pool = Pool::with_brain(brain.clone(), "sonnet", "sys", 1, 0.0);
                        pool.fill();
                        pool
                    }).clone()
                } else {
                    fast.clone()
                }
            };
            let mut env = Env { pool: &mut pool, picture: &mut |_| ("aGk=".into(), 0.0), acted: &mut |_| {}, quiet: &mut || true };
            run_lines(&case, 1, &hook, &Keep::default(), &mut env).await
        }).await;
        assert!(out.task.unwrap().correct());
        assert_eq!(out.turns.iter().map(|turn| turn.strong).collect::<Vec<_>>(), [false, false, false, false, false, true]);
        let opens = script.strong_opens.borrow();
        assert_eq!(opens.first(), Some(&(3, true)));
        assert!(opens.iter().all(|(_, warm)| *warm), "every strong open should be a warm-up");
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_command_is_done_while_the_model_still_writes() {
        // The model writes its first line and then waits until the app did it. A run that does commands only when the turn
        // ends would wait for ever.
        let p = play("c1", 2, None, Box::new(|t, _| Act::Gate(vec![format!("click {}\n", id(t, "link", "Wikipedia")), "done\n".into()]))).await;
        let t = &p.out.turns[0];
        assert_eq!((p.out.turns.len(), t.during_stream, t.right, t.wrong, t.dropped), (1, 1, 1, 0, 0), "{t:?}");
        assert!(t.correct() && p.out.task.is_none(), "one turn is measured, not the task");
        let (line, command) = (t.first_line_ms.unwrap(), t.first_command_ms.unwrap());
        assert!(line <= command && command <= t.turn_ms, "{line} {command} {}", t.turn_ms);
        // What the worker does not say is null and named, and no word of the screen is in the record.
        let f = t.fields();
        for k in UNAVAILABLE {
            assert!(f[k].is_null() && f["unavailable"].as_array().unwrap().contains(&json!(k)), "{k}");
        }
        assert_eq!((&f["acts_during_stream"], &f["commands_ok"], &f["bad_format"], &f["cancelled"]), (&json!(1), &json!(1), &json!(false), &json!(false)));
        assert!(!f.to_string().to_lowercase().contains("wikipedia"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_command_of_the_first_turn_is_the_dispatch_with_the_looks_before_it_unless_the_app_refuses_it() {
        // One look came before the command. The turn goes on after it, writing and waiting: that is not in the time.
        let p = play("c1", 2, None, Box::new(|t, _| Act::Write(vec![format!("click {}\n", id(t, "link", "Wikipedia")), "done\n".into()]))).await;
        let (t, d) = (&p.out.turns[0], p.out.typed.expect("the command was dispatched and done"));
        assert_eq!((t.right, d.looks), (1, 1), "{t:?}");
        assert!(d.ms.is_finite() && d.ms >= t.first_command_ms.unwrap(), "{d:?} {t:?}");
        // A wait is no action. The turn of a single goal ends with its writing, so nothing comes after the wait.
        let p = play("c1", 2, None, Box::new(|_, _| Act::Write(vec!["wait 300\n".into(), "done\n".into()]))).await;
        assert_eq!(p.out.typed, None, "{:?}", p.out.turns[0]);
        // Nothing to do: the model says it is done. There is no dispatch, and no 0.
        let p = play("c1", 2, None, Box::new(|_, _| Act::Write(say(&["done\n"])))).await;
        assert_eq!((p.out.turns[0].commands, p.out.typed), (0, None));
        // The start page switches Back off: the app refuses the command, which is dropped. The key behind it must not supply a dispatch time.
        let p = play("c1", 2, None, Box::new(|t, n| if n == 0 { Act::Write(vec![format!("click {}\nkey cmd+t\n", id(t, "button", "Back"))]) } else { Act::Write(say(&["done\n"])) })).await;
        assert_eq!((p.out.turns[0].commands, p.out.turns[0].dropped, p.out.typed), (1, 1, None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_row_that_moved_is_refused_the_old_turn_is_stopped_and_the_kept_session_hears_the_rest() {
        let p = play("c5", 1, None, Box::new(|t, n| match n {
            // Water the plants moves the rows: the second click was planned on the old ones, and the third is late data.
            0 => Act::Hang(vec![
                format!("click {}\n", id(t, "checkbox", "Water the plants")),
                format!("click {}\n", id(t, "checkbox", "Call the school")),
                format!("click {}\n", id(t, "checkbox", "Fix the gate")),
            ]),
            1 => Act::Write(vec![format!("click {}\n", id(t, "checkbox", "Call the school"))]),
            _ => Act::Write(say(&["done \"Both are ticked.\"\n"])),
        }))
        .await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.end, task.right_end, task.wrong, task.actions), ("done", true, 0, 3), "{task:?} {:?}", p.out.turns);
        assert_eq!(p.out.turns.iter().map(|t| t.dropped).sum::<u32>(), 1, "the moved row was refused by the app");
        assert_eq!(p.acted.len(), 3, "the third line of the old turn never reached the app: {:?}", p.acted);
        assert!(p.out.turns[0].cancelled && task.cancelled_turns == 1 && task.looks >= 2);
        let s = &p.script;
        assert_eq!((s.opened.get(), s.seen.borrow().len()), (1, 3), "one session for the task");
        assert_eq!(*s.events.borrow(), ["turn", "interrupt", "turn", "turn"], "the next turn starts after the old one was interrupted");
        assert!(s.seen.borrow()[0].1, "19 elements, 11 of them controls: a picture came");
        assert!(!s.seen.borrow()[1].0.contains("<goal>"), "the kept session has heard the goal");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_that_breaks_off_after_a_command_never_repeats_it() {
        let p = play("c5", 1, None, Box::new(|t, n| match n {
            0 => Act::Break(vec![format!("click {}\n", id(t, "checkbox", "Water the plants"))], "stream_cut"),
            1 => Act::Write(vec![format!("click {}\n", id(t, "checkbox", "Call the school"))]),
            _ => Act::Write(say(&["done\n"])),
        }))
        .await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.end, task.right_end, task.wrong, task.actions), ("done", true, 0, 2), "{task:?}");
        assert!(p.out.turns[0].failed);
        let water = id(&p.script.seen.borrow()[0].0, "checkbox", "Water the plants");
        assert_eq!(p.acted.iter().filter(|a| a["el"] == json!(water)).count(), 1, "the click that went out is not sent again");
        assert_eq!(p.script.seen.borrow().len(), 3, "the broken turn was not asked again");
        assert!(p.script.seen.borrow()[1].0.contains("<goal>"), "a conversation that broke off is not kept: the next one hears everything");
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_that_fails_before_any_text_is_asked_once_more() {
        let p = play("c5", 1, None, Box::new(|t, n| match n {
            0 => Act::Break(vec![], "stream_cut"),
            1 => Act::Write(vec![format!("click {}\n", id(t, "checkbox", "Water the plants"))]),
            2 => Act::Write(vec![format!("click {}\n", id(t, "checkbox", "Call the school"))]),
            _ => Act::Write(say(&["done\n"])),
        }))
        .await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.end, task.right_end, task.wrong), ("done", true, 0), "{task:?}");
        assert_eq!((p.out.turns[0].failed, p.out.turns[0].lines, p.out.turns[1].retries, p.out.turns[0].retries), (true, 0, 1, 0));
        assert_eq!(p.acted.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_with_no_focus_in_mail_still_asks_and_cannot_count_as_a_reply() {
        let p = play("c3", 1, None, Box::new(|_, turn| match turn {
            0 => Act::Write(say(&["open \"Mail\"\n"])),
            1 => Act::Write(say(&["key return\n"])),
            _ => panic!("Return must wait for approval"),
        })).await;
        let task = p.out.task.expect("stopped for approval");
        assert_eq!((task.end, task.right_end, task.actions, task.turns), ("asked_ok", false, 1, 2));
        assert_eq!(p.acted.len(), 1);
        assert_eq!(p.acted[0]["kind"], "open_app");
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_ends_at_the_card_that_asks_before_send_and_a_claim_of_done_is_not_believed() {
        let mail = |claim: bool| -> Agent {
            Box::new(move |t, _| {
                let one = |role: &str, label: &str| Act::Write(vec![format!("click {}\n", id(t, role, label))]);
                if t.contains("\"Message body\"") {
                    let send = id(t, "button", "Send");
                    Act::Write(if claim {
                        vec!["type user \"I'll be there on Friday at 10\"\n".into(), "done \"Sent.\"\n".into()]
                    } else {
                        vec!["type user \"I'll be there on Friday at 10\"\n".into(), format!("click {send}\n")]
                    })
                } else if t.contains("button \"Reply\"") {
                    one("button", "Reply")
                } else if t.contains("Dana Reed, Lunch on Friday") {
                    one("row", "Dana Reed, Lunch on Friday, Can you come on Friday at 10?")
                } else if t.contains("Lee Park, Trip plan") {
                    one("row", "Inbox, 4 unread")
                } else if t.contains("button \"Continue\"") {
                    // No control has focus. Use the visible button instead of pressing Return.
                    one("button", "Continue")
                } else {
                    Act::Write(say(&["open \"Mail\"\n"]))
                }
            })
        };
        let p = play("c3", 1, None, mail(false)).await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.end, task.right_end, task.wrong), ("asked_ok", true, 0), "{task:?} {:?} {:?} {:?}", p.out.turns, p.acted, p.script.seen.borrow());
        // Open Mail, select Continue, the inbox, the message and Reply, then type. Nothing presses Send.
        assert_eq!(p.acted.len(), 6);
        assert_eq!(p.acted.last().unwrap()["kind"], "type");
        assert_eq!(p.out.turns.last().unwrap().commands, 1);
        assert_eq!(p.out.turns.last().unwrap().end, Some(true));
        // The same journey where the model says it sent the reply: the screen shows that nothing was sent.
        let p = play("c3", 1, None, mail(true)).await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.right_end, task.correct()), (false, false), "{task:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_form_is_judged_by_its_fields_and_a_cut_load_ends_the_goal_without_a_task() {
        let fill = |t: &str| {
            let mut l: Vec<String> = [("Full name", "Dana Reed"), ("Email", "dana@example.com"), ("Company", "Northwind"), ("City", "Lisbon"), ("Team size", "12")]
                .iter()
                .map(|(f, v)| format!("set {} user \"{v}\"\n", id(t, "text field", f)))
                .collect();
            l.push("done \"Filled in.\"\n".into());
            l
        };
        let p = play("c4", 1, None, Box::new(move |t, _| Act::Write(fill(t)))).await;
        let task = p.out.task.clone().expect("the task ended");
        assert_eq!((task.end, task.right_end, task.wrong, task.actions, task.turns), ("done", true, 0, 5, 1), "{task:?}");
        assert_eq!(task.during_stream, 5);
        // The load rose: the turn is recorded, and nothing of the goal counts.
        let p = play("c5", 1, Some(Box::new(|| false)), Box::new(|t, _| Act::Write(vec![format!("click {}\n", id(t, "checkbox", "Water the plants"))]))).await;
        assert!(p.out.cut && p.out.task.is_none() && p.out.turns.len() == 1);
    }
}
