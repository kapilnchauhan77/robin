//! The diagram as a graph, and the operations the model sends to change it. No coordinates: the board lays it out.
//!
//! Op lines (one JSON object per line):
//! `{"node":{"id":"api","label":"API","kind":"box","group":"backend"}}` add a node, or change the given fields of one
//! `{"del":"api"}` remove a node and its edges
//! `{"edge":{"from":"web","to":"api","label":"calls"}}` add an edge, or change its label
//! `{"unedge":{"from":"web","to":"api"}}` remove an edge
//! `{"group":{"id":"backend","label":"Backend"}}` add or rename a group
//! `{"highlight":["api","db"]}` highlight exactly these nodes (`[]` removes the highlight)
//! `{"title":"Photo Sharing App"}` the name of the whole subject (drawn as the board's title)
//! `{"skip":true}` nothing to draw
//!
//! The graph also keeps the diagram clean whatever the model sends: a new node that names the same thing as an
//! existing one is folded into it, and changes the user made on the board win over the model's. A node that only names
//! the subject under the title is held back until it is a part of the drawing (`held`).
use super::phrase;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const MAX_NODES: usize = 80;
pub const MAX_EDGES: usize = 160;
pub const MAX_GROUPS: usize = 16;
const MAX_ID: usize = 40;
const MAX_LABEL: usize = 48;
const MAX_WAITING: usize = 30;
/// At most this many nodes are highlighted at once.
pub const MAX_HIGHLIGHT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Box,
    Note,
    Actor,
    Store,
    Decision,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "box" | "service" | "component" | "process" => Kind::Box,
            "note" | "text" | "comment" => Kind::Note,
            "actor" | "person" | "user" | "client" => Kind::Actor,
            "store" | "db" | "database" | "cache" | "queue" | "storage" => Kind::Store,
            "decision" | "choice" | "condition" => Kind::Decision,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Where the user put it on the board (top-left corner). The layout keeps it there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<[f64; 2]>,
    /// The user renamed it on the board: the model's labels no longer apply.
    #[serde(skip)]
    pub user_label: bool,
    /// The names it had before the user renamed it: people go on saying them.
    #[serde(skip)]
    older: Vec<String>,
    /// Asked for ("Robin, highlight Payments"): drawn in a highlight colour until another highlight replaces it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub highlight: bool,
    /// It had an arrow or a highlight, somebody asked for it, or the user moved or renamed it: it is shown whatever the
    /// title says.
    #[serde(skip)]
    part: bool,
    /// An earlier turn left it held: it is the subject also for a longer title.
    #[serde(skip)]
    subject: bool,
    /// Its place among the nodes, in the order they came.
    #[serde(skip)]
    seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub id: String,
    /// Empty when the user took the name off the frame.
    pub label: String,
    /// The user named it on the board: the model's labels no longer apply.
    #[serde(skip)]
    user_label: bool,
    /// The names it had before that.
    #[serde(skip)]
    older: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Upsert. `None` fields are left as they are. `group: Some(None)` takes the node out of its group.
    Node { id: String, label: Option<String>, kind: Option<Kind>, group: Option<Option<String>> },
    Del { id: String },
    Edge { from: String, to: String, label: Option<String> },
    Unedge { from: String, to: String },
    Group { id: String, label: String },
    Title { label: String },
    /// Exactly these nodes are highlighted afterwards. Empty: no highlight.
    Highlight { ids: Vec<String> },
    /// The drawing is over. Only a turn that holds such a request may say so (mod.rs).
    End,
    /// Something said to Robin is not for the drawing ("email the summary to the team").
    Elsewhere,
    Skip,
}

/// A model output line. `None`: not an op line at all (blank, prose, code fence). `Some(Err)`: looked like an op
/// but could not be used.
pub fn parse_line(line: &str) -> Option<Result<Op, String>> {
    let t = line.trim().trim_start_matches("```json").trim_start_matches("```").trim().trim_end_matches(',');
    if !t.starts_with('{') {
        return None;
    }
    let v: Value = match serde_json::from_str(t) {
        Ok(v) => v,
        Err(_) => return Some(Err("not json".into())),
    };
    Some(parse_op(&v))
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::to_string)
}

pub fn parse_op(v: &Value) -> Result<Op, String> {
    let obj = v.as_object().ok_or("not an object")?;
    if obj.get("skip").is_some() {
        return Ok(Op::Skip);
    }
    if obj.get("end") == Some(&Value::Bool(true)) {
        return Ok(Op::End);
    }
    if obj.get("elsewhere") == Some(&Value::Bool(true)) {
        return Ok(Op::Elsewhere);
    }
    if let Some(n) = obj.get("node").or_else(|| obj.get("add")).or_else(|| obj.get("update")) {
        let id = clean_id(&s(n, "id").ok_or("node without id")?)?;
        let label = s(n, "label").and_then(|l| clean_label(&l));
        let kind = match n.get("kind").or_else(|| n.get("shape")) {
            Some(Value::String(k)) => Some(Kind::parse(k).unwrap_or(Kind::Box)),
            _ => None,
        };
        let group = match n.get("group") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(g)) if g.trim().is_empty() => Some(None),
            Some(Value::String(g)) => Some(Some(clean_id(g)?)),
            Some(_) => return Err("bad group".into()),
        };
        return Ok(Op::Node { id, label, kind, group });
    }
    if let Some(d) = obj.get("del").or_else(|| obj.get("remove")) {
        let id = match d {
            Value::String(x) => x.clone(),
            _ => s(d, "id").ok_or("del without id")?,
        };
        return Ok(Op::Del { id: clean_id(&id)? });
    }
    if let Some(e) = obj.get("edge").or_else(|| obj.get("link")) {
        let from = clean_id(&s(e, "from").ok_or("edge without from")?)?;
        let to = clean_id(&s(e, "to").ok_or("edge without to")?)?;
        return Ok(Op::Edge { from, to, label: s(e, "label").and_then(|l| clean_label(&l)) });
    }
    if let Some(e) = obj.get("unedge").or_else(|| obj.get("unlink")) {
        let from = clean_id(&s(e, "from").ok_or("unedge without from")?)?;
        let to = clean_id(&s(e, "to").ok_or("unedge without to")?)?;
        return Ok(Op::Unedge { from, to });
    }
    if let Some(h) = obj.get("highlight") {
        let raw: Vec<&Value> = match h {
            Value::Array(a) => a.iter().collect(),
            Value::String(_) => vec![h],
            Value::Null => vec![],
            _ => return Err("bad highlight".into()),
        };
        // A bad id is skipped, not the whole op. Past MAX_HIGHLIGHT the rest are dropped.
        let mut ids = Vec::new();
        for id in raw.into_iter().filter_map(|v| v.as_str().and_then(|x| clean_id(x).ok())) {
            if !ids.contains(&id) && ids.len() < MAX_HIGHLIGHT {
                ids.push(id);
            }
        }
        if ids.is_empty() && !matches!(h, Value::Null) && !h.as_array().is_some_and(Vec::is_empty) {
            return Err("bad highlight".into());
        }
        return Ok(Op::Highlight { ids });
    }
    if let Some(t) = obj.get("title") {
        let raw = match t {
            Value::String(x) => x.clone(),
            _ => s(t, "label").ok_or("title without label")?,
        };
        let label = clean_label(&raw).filter(|l| l.chars().any(char::is_alphanumeric)); // "…" is the example, copied
        return Ok(Op::Title { label: label.ok_or("empty title")? });
    }
    if let Some(g) = obj.get("group") {
        let id = clean_id(&s(g, "id").ok_or("group without id")?)?;
        let label = s(g, "label").and_then(|l| clean_label(&l)).unwrap_or_else(|| title(&id));
        return Ok(Op::Group { id, label });
    }
    Err("unknown op".into())
}

/// Ids: lowercase ASCII letters, digits, `_` and `-`. Anything else becomes `_`.
pub fn clean_id(raw: &str) -> Result<String, String> {
    let mut out = String::new();
    for c in raw.trim().chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= MAX_ID {
            break;
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        Err("empty id".into())
    } else {
        Ok(out)
    }
}

/// Labels: one line, collapsed whitespace, at most MAX_LABEL characters. Empty labels are dropped.
pub fn clean_label(raw: &str) -> Option<String> {
    let l: String = raw.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(MAX_LABEL).collect();
    (!l.is_empty()).then_some(l)
}

fn title(id: &str) -> String {
    id.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Words that only say what sort of thing something is. "Redis" and "Redis Cache" name the same thing.
const GENERIC: &[&str] = &[
    "service", "server", "database", "store", "storage", "cache", "bucket", "app", "system", "platform", "component", "module",
];
const STOP: &[&str] = &["the", "a", "an", "of", "and", "for"];

pub(super) fn label_words(label: &str) -> Vec<String> {
    label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let w = w.to_lowercase();
            let w = match w.as_str() {
                "db" | "dbs" => "database".to_string(),
                "svc" => "service".to_string(),
                "application" | "apps" => "app".to_string(),
                _ => w,
            };
            // Plurals: "photos" -> "photo", but not "postgres" vs "postgre" mismatches (both sides get the same).
            if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
                w[..w.len() - 1].to_string()
            } else {
                w
            }
        })
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect()
}

/// The same words, whatever their order and spelling variants.
pub(super) fn same_words(a: &str, b: &str) -> bool {
    let set = |l: &str| label_words(l).into_iter().collect::<HashSet<_>>();
    set(a) == set(b)
}

/// True when two labels name the same thing: the same words, or one adds only generic words to the other.
pub fn same_thing(a: &str, b: &str) -> bool {
    let (wa, wb) = (label_words(a), label_words(b));
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    let (sa, sb): (HashSet<&str>, HashSet<&str>) = (wa.iter().map(String::as_str).collect(), wb.iter().map(String::as_str).collect());
    if sa == sb {
        return true;
    }
    let (small, big) = if sa.len() < sb.len() { (&sa, &sb) } else { (&sb, &sa) };
    small.is_subset(big) && small.iter().any(|w| !GENERIC.contains(w)) && big.difference(small).all(|w| GENERIC.contains(w))
}

/// A label without its generic words.
fn own_words(label: &str) -> Vec<String> {
    label_words(label).into_iter().filter(|w| !GENERIC.contains(&w.as_str())).collect()
}

/// True when a longer title names the thing of `label`: "Checkout Service" under "Shop Checkout Service", "Shop Checkout"
/// or "Checkout Service for the Shop". Not when the title is about something of it ("Lake House" and "Lake House Trip"),
/// nor for a single word: "Kiosk" says too little under "Entrance Kiosk".
fn heads_title(label: &str, title: &str) -> bool {
    let title = title.to_lowercase();
    let (thing, whole) = (own_words(label), own_words(title.split(" for ").next().unwrap_or(&title)));
    label_words(label).len() > 1 && !thing.is_empty() && whole.ends_with(&thing)
}

/// The words that tell the box `label` from others: a generic one only when there is no other.
pub(super) fn telling_words(label: &str) -> Vec<String> {
    let own = own_words(label);
    if own.is_empty() { label_words(label) } else { own }
}

/// `text` names the box `label`: all of its name is in it, but for the generic words.
pub fn names(text: &str, label: &str) -> bool {
    let (said, name) = (label_words(text), telling_words(label));
    !name.is_empty() && name.iter().all(|w| said.contains(w))
}

/// A change the user made to one of Robin's shapes on the board.
#[derive(Debug, Clone, PartialEq)]
pub enum UserEdit {
    Moved { id: String, x: f64, y: f64 },
    Renamed { id: String, label: String },
    Deleted { id: String },
    /// The user undid the deletion of the shape.
    Restored { id: String },
    EdgeDeleted { from: String, to: String },
    /// The user undid the deletion of the arrow.
    EdgeRestored { from: String, to: String },
    /// `None`: the label was removed.
    EdgeLabelled { from: String, to: String, label: Option<String> },
    Titled { label: String },
    TitleDeleted,
    TitleRestored,
    /// The name on the frame of a group. `None`: it was removed.
    GroupLabelled { id: String, label: Option<String> },
    GroupDeleted { id: String },
    GroupRestored { id: String },
}

/// What the user did by hand to an arrow.
#[derive(Debug, Clone)]
enum HandEdge {
    /// The model's labels no longer apply.
    Labelled,
    /// The model may not bring it back. Kept as it was, for an undo.
    Deleted { label: Option<String>, labelled: bool },
}

/// A shape the user deleted, for an undo: as it was, with its arrows and its other names.
#[derive(Debug, Clone)]
struct Gone {
    node: Node,
    edges: Vec<Edge>,
    names: HashMap<String, (String, String)>,
}

#[derive(Debug, Default, Clone)]
pub struct Graph {
    /// What is on the board, in the order it came.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub groups: Vec<Group>,
    pub title: Option<String>,
    /// Edges whose ends do not exist yet. Added when both ends appear.
    waiting: Vec<Edge>,
    /// Nodes that only name the subject: the title says it, so they are not on the board. One comes onto it when it gets
    /// an arrow, a highlight or company in a group, when somebody asks for its box, or when the title no longer names it.
    held: Vec<Node>,
    /// The orders for a box ("add a checkout box") in the turn that runs: what they name is shown. With
    /// the names of which they asked for one more, and have it.
    asked: Vec<(String, Vec<String>)>,
    /// The boxes that were taken off the board, by id: an undo shows them again as they were.
    removed: HashMap<String, Node>,
    /// How many nodes came so far.
    came: u64,
    /// Ids the model used for something already drawn -> the id it is drawn under, and the label it had then.
    alias: HashMap<String, (String, String)>,
    /// Nodes the user deleted on the board: the model may not bring them back, under whatever id.
    user_deleted: HashMap<String, Gone>,
    /// Arrows (from, to) the user deleted or relabelled on the board.
    user_edges: HashMap<(String, String), HandEdge>,
    /// The user edited the title on the board: the model's titles no longer apply.
    user_title: bool,
    /// The user deleted the title on the board. It still tells what the subject is. `Some`: `user_title` before that.
    title_gone: Option<bool>,
    /// The frames the user deleted on the board, by id, with their place among the groups. The model may not bring them back.
    groups_gone: HashMap<String, (usize, Group)>,
    /// Increases on every change.
    pub rev: u64,
}

impl Graph {
    /// The id a node is drawn under.
    fn resolve(&self, id: &str) -> String {
        self.alias.get(id).map_or_else(|| id.to_string(), |(to, _)| to.clone())
    }

    /// Every node the model drew, on the board or held.
    fn all(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().chain(&self.held)
    }

    fn all_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.nodes.iter_mut().chain(&mut self.held)
    }

    fn known(&self, id: &str) -> bool {
        self.all().any(|n| n.id == id)
    }

    fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }
    /// "Robin, clear the board": nothing is left, and anything may be drawn again.
    pub fn clear(&mut self) {
        let rev = self.rev + 1;
        *self = Graph { rev, ..Graph::default() };
    }

    /// The user asked Robin for this change: it may undo what they did by hand on the board.
    pub fn allow(&mut self, op: &Op) {
        match op {
            Op::Node { id, label, .. } => {
                let id = self.resolve(id);
                let l = label.clone().unwrap_or_else(|| title(&id));
                self.user_deleted.retain(|i, g| *i != id && !same_thing(&g.node.label, &l));
            }
            Op::Group { id, .. } => {
                self.groups_gone.remove(id);
            }
            Op::Edge { from, to, .. } => {
                self.user_edges.remove(&(self.resolve(from), self.resolve(to)));
            }
            Op::Title { .. } => self.user_title = false,
            _ => {}
        }
    }

    /// The words said to Robin ask for the name or the group in `op`: the one the user gave by hand goes. Other orders
    /// leave it, as the model often sends an old name along. Then this returns a note for the model.
    pub fn allow_said<'a>(&mut self, op: &Op, said: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
        let renamed = |now: &str, older: &[String], new: &str| said.clone().any(|t| phrase::renames(t, now, older, new));
        let kept = |id: &str, now: &str| Some(format!("The user named {id} \"{now}\" by hand, so it keeps that name. It changes only when they ask for another one."));
        match op {
            Op::Node { id, label, group, .. } => {
                let id = self.resolve(id);
                if let (Some(n), Some(l)) = (self.all_mut().find(|n| n.id == id), label) {
                    n.user_label &= !renamed(&n.label, &n.older, l);
                    if n.user_label && !same_words(&n.label, l) {
                        return kept(&n.id, &n.label);
                    }
                }
                if let Some(Some(g)) = group {
                    if self.groups_gone.get(g).is_some_and(|(_, x)| said.clone().any(|t| names(t, &x.label))) {
                        self.groups_gone.remove(g);
                    }
                }
            }
            Op::Group { id, label } => {
                if let Some(g) = self.groups.iter_mut().find(|g| g.id == *id) {
                    g.user_label &= !renamed(&g.label, &g.older, label);
                    if g.user_label && !same_words(&g.label, label) {
                        return kept(&g.id, &g.label);
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Nothing is drawn yet, and nothing is known.
    pub fn is_blank(&self) -> bool {
        self.title.is_none() && self.all().next().is_none()
    }

    /// A new turn of the model begins. `orders`: the words in it that ask for a box. That box is shown now, or once the
    /// model sends it in this turn, also when the title names it. True when one came onto the board (and `rev` went up).
    pub fn begin_turn<'a>(&mut self, orders: impl IntoIterator<Item = &'a str>) -> bool {
        for n in &mut self.held {
            n.subject = true;
        }
        self.asked = orders.into_iter().map(|o| (o.to_string(), Vec::new())).collect();
        let changed = self.settle(false);
        self.rev += u64::from(changed);
        changed
    }

    /// Applies an op that answers words said to Robin. The box of the node is shown whatever the title says when they ask
    /// for it (`asks_for`, given its label), and when it was on the board before: an undo brings it back.
    pub fn apply_asked(&mut self, op: &Op, asks_for: impl Fn(&str) -> bool) -> Result<bool, String> {
        let lit = self.all().any(|n| n.highlight);
        let was = matches!(op, Op::Node { id, .. } if self.known(&self.resolve(id)));
        let changed = self.apply(op)?;
        let Op::Node { id, .. } = op else { return Ok(changed) };
        let id = self.resolve(id);
        // An undo of its removal: the highlight comes back with it, if there is no other by now.
        if !lit && !was && self.removed.get(&id).is_some_and(|n| n.highlight) {
            self.all_mut().filter(|n| n.id == id).for_each(|n| n.highlight = true);
        }
        let Some(label) = self.all().find(|n| n.id == id && !n.part).map(|n| n.label.clone()) else { return Ok(changed) };
        let was_there = self.removed.iter().any(|(i, n)| *i == id || same_words(&n.label, &label));
        if !was_there && !asks_for(&label) {
            return Ok(changed);
        }
        self.all_mut().filter(|n| n.id == id).for_each(|n| n.part = true);
        let shown = self.settle(false);
        self.rev += u64::from(shown);
        Ok(changed || shown)
    }

    /// Another node is in its group, or in a group that stands for it.
    fn has_company(&self, n: &Node) -> bool {
        let of_it = |g: &str| g == n.id || self.groups.iter().any(|x| x.id == g && same_thing(&x.label, &n.label));
        self.all().filter(|o| o.id != n.id).filter_map(|o| o.group.as_deref()).any(|g| n.group.as_deref() == Some(g) || of_it(g))
    }

    /// The ids of the nodes that only name the subject. A title that is longer than the label counts only while there is
    /// nothing else to draw: "Fraud Checker" is a new part under "Order Fraud Checker" once the talk is under way. A node
    /// that an earlier turn left held stays the subject as long as the title has its name in it.
    fn subjects(&self) -> HashSet<String> {
        let Some(title) = &self.title else { return HashSet::new() };
        let sure = |n: &Node| same_thing(&n.label, title) || n.subject && names(title, &n.label);
        let alone = |n: &Node| !n.part && !self.has_company(n);
        let named: Vec<(&Node, bool)> = self.all().map(|n| (n, sure(n))).filter(|(n, sure)| (*sure || heads_title(&n.label, title)) && alone(n)).collect();
        let only = named.len() == self.all().count();
        named.into_iter().filter(|(_, sure)| *sure || only).map(|(n, _)| n.id.clone()).collect()
    }

    /// Brings the held nodes that are more than the subject now onto the board, each in its place. `hide`: also takes
    /// the ones that only name the subject off it, which only a new title from the model does. What the orders of the turn
    /// name is a part from now on. True when the board changed.
    fn settle(&mut self, hide: bool) -> bool {
        for n in self.nodes.iter_mut().chain(&mut self.held) {
            n.part = n.part || self.asked.iter().any(|(order, _)| phrase::orders(order, &n.label));
        }
        if self.held.is_empty() && !hide {
            return false;
        }
        let subjects = self.subjects();
        let (keep, show): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held).into_iter().partition(|n| subjects.contains(&n.id));
        self.held = keep;
        let mut changed = !show.is_empty();
        if hide {
            let (gone, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut self.nodes).into_iter().partition(|n| subjects.contains(&n.id));
            changed |= !gone.is_empty();
            self.nodes = stay;
            self.held.extend(gone);
        }
        for mut n in show {
            n.subject = false;
            // Its group comes with it, if there is room for one more.
            n.group = n.group.filter(|g| self.ensure_group(g).is_ok());
            self.nodes.insert(self.nodes.partition_point(|x| x.seq < n.seq), n);
        }
        changed
    }

    /// Nodes and arrows on the board.
    pub fn shapes(&self) -> usize {
        self.nodes.len() + self.edges.len()
    }

    /// The node is on the board.
    pub fn has_node(&self, id: &str) -> bool {
        self.nodes.iter().any(|n| n.id == id)
    }

    fn ensure_group(&mut self, id: &str) -> Result<bool, String> {
        if self.groups.iter().any(|g| g.id == id) || self.groups_gone.contains_key(id) {
            return Ok(false);
        }
        if self.groups.len() >= MAX_GROUPS {
            return Err("too many groups".into());
        }
        self.groups.push(Group { id: id.into(), label: title(id), user_label: false, older: Vec::new() });
        Ok(true)
    }

    /// Applies one op. `Ok(true)` when the graph changed (and `rev` went up).
    pub fn apply(&mut self, op: &Op) -> Result<bool, String> {
        let changed = self.apply_inner(op)?;
        let changed = self.settle(changed && matches!(op, Op::Title { .. })) || changed;
        if changed {
            self.rev += 1;
        }
        Ok(changed)
    }

    fn apply_inner(&mut self, op: &Op) -> Result<bool, String> {
        match op {
            Op::End | Op::Elsewhere | Op::Skip => Ok(false),
            Op::Node { id, label, kind, group } => {
                if label.as_ref().is_some_and(|l| self.outlived(id, l)) {
                    self.alias.remove(id);
                }
                let mut id = self.resolve(id);
                if self.user_deleted.contains_key(&id) {
                    return Ok(false);
                }
                let mut label = label.as_ref();
                let mut folded = false;
                if !self.known(&id) {
                    let l = label.cloned().unwrap_or_else(|| title(&id));
                    // "User" (a person) and "User Service" (a box) are two things: a different kind folds only under
                    // the same name.
                    let same = |n: &&Node| same_thing(&n.label, &l) && (kind.is_none_or(|k| k == n.kind) || same_words(&n.label, &l));
                    let exact = |n: &&Node| same(n) && same_words(&n.label, &l);
                    let twin = self.all().find(exact).or_else(|| self.all().find(same)).map(|n| (n.id.clone(), n.label.clone()));
                    if let Some((to, name)) = twin {
                        let more = |(order, had): &(String, Vec<String>)| had.iter().filter(|h| same_words(h, &l)).count() < phrase::orders_more(order, &l, &name);
                        if let Some(at) = self.asked.iter().position(more).filter(|_| self.has_node(&to)) {
                            // "Add another box called Redis": one more, and one only.
                            self.asked[at].1.push(l);
                        } else {
                            // A second name for something already drawn: changes go to that node.
                            self.alias.insert(id, (to.clone(), name));
                            folded = true;
                            id = to;
                            label = None; // keep the name it was drawn with
                        }
                    } else if self.user_deleted.values().any(|g| same(&&g.node)) {
                        return Ok(false);
                    }
                }
                let id = &id;
                let shown = self.has_node(id);
                let mut changed = false;
                if let Some(Some(g)) = group {
                    if shown {
                        changed |= self.ensure_group(g)?;
                    } else if self.groups.len() >= MAX_GROUPS && !self.groups.iter().any(|x| x.id == *g) && !self.groups_gone.contains_key(g) {
                        return Err("too many groups".into());
                    }
                }
                let drawn = self.all_mut().find(|n| n.id == *id);
                if let Some(n) = drawn {
                    if let Some(l) = label.filter(|_| !n.user_label) {
                        changed |= n.label != *l;
                        n.label = l.clone();
                    }
                    if let Some(k) = kind {
                        changed |= n.kind != *k;
                        n.kind = *k;
                    }
                    if let Some(g) = group {
                        changed |= n.group != *g;
                        n.group = g.clone();
                    }
                    // An arrow may have come before it, under this name.
                    let connected = folded && self.release_waiting();
                    return Ok(changed && shown || connected);
                }
                if self.all().count() >= MAX_NODES {
                    return Err("too many nodes".into());
                }
                // `settle` brings it onto the board, unless it only names the subject.
                self.came += 1;
                // Back after it was taken off: in the place and with the name the user gave it.
                let was = self.removed.get(id).filter(|n| label.is_none_or(|l| same_words(l, &n.label)));
                let (pin, user_label, older) = was.map_or((None, false, Vec::new()), |n| (n.pin, n.user_label, n.older.clone()));
                let name = was.filter(|_| user_label || label.is_none()).map(|n| &n.label).or(label);
                self.held.push(Node {
                    id: id.clone(),
                    label: name.cloned().unwrap_or_else(|| title(id)),
                    kind: kind.unwrap_or(Kind::Box),
                    group: group.clone().flatten(),
                    pin,
                    user_label,
                    older,
                    highlight: false,
                    part: false,
                    subject: false,
                    seq: self.came,
                });
                self.release_waiting();
                Ok(false)
            }
            Op::Del { id } => {
                let id = &self.resolve(id);
                let Some(n) = self.all().find(|n| n.id == *id).cloned() else { return Ok(false) };
                let shown = self.has_node(id);
                if shown {
                    self.removed.insert(id.clone(), n);
                }
                self.alias.retain(|_, (to, _)| to != id);
                self.nodes.retain(|n| n.id != *id);
                self.held.retain(|n| n.id != *id);
                self.edges.retain(|e| e.from != *id && e.to != *id);
                self.waiting.retain(|e| e.from != *id && e.to != *id);
                Ok(shown)
            }
            Op::Edge { from, to, label } => {
                let (from, to) = (&self.resolve(from), &self.resolve(to));
                if from == to {
                    return Err("edge to itself".into());
                }
                let by_user = self.user_edges.get(&(from.clone(), to.clone()));
                if matches!(by_user, Some(HandEdge::Deleted { .. })) {
                    return Ok(false);
                }
                if let Some(e) = self.edges.iter_mut().find(|e| e.from == *from && e.to == *to) {
                    if label.is_some() && e.label != *label && by_user.is_none() {
                        e.label = label.clone();
                        return Ok(true);
                    }
                    return Ok(false);
                }
                let edge = Edge { from: from.clone(), to: to.clone(), label: label.clone() };
                if !self.known(from) || !self.known(to) {
                    self.waiting.retain(|e| !(e.from == *from && e.to == *to));
                    if self.waiting.len() < MAX_WAITING {
                        self.waiting.push(edge);
                    }
                    return Ok(false);
                }
                if self.edges.len() >= MAX_EDGES {
                    return Err("too many edges".into());
                }
                self.connect(edge);
                Ok(true)
            }
            Op::Unedge { from, to } => {
                let (from, to) = (&self.resolve(from), &self.resolve(to));
                self.waiting.retain(|e| !(e.from == *from && e.to == *to));
                let before = self.edges.len();
                self.edges.retain(|e| !(e.from == *from && e.to == *to));
                if self.edges.len() == before {
                    // The model sometimes names the ends the other way round.
                    self.edges.retain(|e| !(e.from == *to && e.to == *from));
                }
                Ok(self.edges.len() != before)
            }
            Op::Group { id, label } => {
                if self.groups_gone.contains_key(id) {
                    return Ok(false);
                }
                if let Some(g) = self.groups.iter_mut().find(|g| g.id == *id) {
                    if g.user_label || g.label == *label {
                        return Ok(false);
                    }
                    g.label = label.clone();
                    return Ok(true);
                }
                if self.groups.len() >= MAX_GROUPS {
                    return Err("too many groups".into());
                }
                self.groups.push(Group { id: id.clone(), label: label.clone(), user_label: false, older: Vec::new() });
                Ok(true)
            }
            Op::Highlight { ids } => {
                let want: HashSet<String> = ids.iter().map(|id| self.resolve(id)).filter(|id| self.known(id)).collect();
                if !ids.is_empty() && want.is_empty() {
                    // Only names of things not on the board: keep the highlight that is there.
                    return Ok(false);
                }
                let mut changed = false;
                for n in self.all_mut() {
                    let on = want.contains(&n.id);
                    changed |= n.highlight != on;
                    n.highlight = on;
                    n.part |= on;
                }
                Ok(changed)
            }
            Op::Title { label } => {
                if self.user_title {
                    return Ok(false);
                }
                let back = self.title_gone.take().is_some();
                if self.title.as_deref() == Some(label.as_str()) {
                    return Ok(back);
                }
                self.title = Some(label.clone());
                Ok(true)
            }
        }
    }

    /// The model used `id` for a second name of a node, which has another name by now: with the label `l` it is a new one.
    fn outlived(&self, id: &str, l: &str) -> bool {
        let Some((to, then)) = self.alias.get(id) else { return false };
        let other = |n: &Node| !same_thing(&n.label, l) && !same_thing(&n.label, then) && !(n.user_label && same_thing(then, l));
        self.all().any(|n| n.id == *to && other(n))
    }

    /// Applies a change the user made on the board. Returns a note for the model when it needs to know.
    pub fn user_edit(&mut self, e: &UserEdit) -> Option<String> {
        let note = match e {
            UserEdit::Moved { id, x, y } => {
                let n = self.node_mut(id)?;
                if !(x.is_finite() && y.is_finite()) || n.pin == Some([*x, *y]) {
                    return None;
                }
                n.pin = Some([*x, *y]);
                n.part = true;
                None
            }
            UserEdit::Renamed { id, label } => {
                let label = clean_label(label)?;
                let n = self.node_mut(id)?;
                if n.label == label {
                    return None;
                }
                n.older.push(std::mem::replace(&mut n.label, label.clone()));
                n.user_label = true;
                n.part = true;
                Some(format!("The user renamed {id} to \"{label}\" on the board."))
            }
            UserEdit::Deleted { id } => {
                let node = self.nodes.remove(self.nodes.iter().position(|n| n.id == *id)?);
                let (edges, stay) = std::mem::take(&mut self.edges).into_iter().partition(|e| e.from == *id || e.to == *id);
                self.edges = stay;
                let (names, others) = std::mem::take(&mut self.alias).into_iter().partition(|(_, (to, _))| to == id);
                self.alias = others;
                let label = node.label.clone();
                self.removed.insert(id.clone(), node.clone());
                self.user_deleted.insert(id.clone(), Gone { node, edges, names });
                Some(format!("The user deleted {id} (\"{label}\") from the board. Do not draw it again unless somebody asks you for it."))
            }
            UserEdit::Restored { id } => {
                if self.known(id) || self.all().count() >= MAX_NODES {
                    return None;
                }
                let Gone { mut node, edges, names } = self.user_deleted.remove(id)?;
                let label = node.label.clone();
                node.part = true;
                node.group = node.group.filter(|g| self.ensure_group(g).is_ok());
                self.nodes.insert(self.nodes.partition_point(|x| x.seq < node.seq), node);
                let free: Vec<_> = names.into_iter().filter(|(a, _)| !self.known(a)).collect();
                self.alias.extend(free);
                for e in edges {
                    let other = if e.from == *id { &e.to } else { &e.from };
                    if let Some(g) = self.user_deleted.get_mut(other) {
                        // Its other end is deleted too: the arrow comes back with that one.
                        g.edges.push(e);
                    } else if self.has_node(other) && self.edges.len() < MAX_EDGES && !self.edges.iter().any(|x| x.from == e.from && x.to == e.to) {
                        self.edges.push(e);
                    }
                }
                Some(format!("The user put {id} (\"{label}\") back on the board, with its arrows."))
            }
            UserEdit::EdgeDeleted { from, to } => {
                let at = self.edges.iter().position(|e| e.from == *from && e.to == *to)?;
                let label = self.edges.remove(at).label;
                let key = (from.clone(), to.clone());
                let labelled = matches!(self.user_edges.get(&key), Some(HandEdge::Labelled));
                self.user_edges.insert(key, HandEdge::Deleted { label, labelled });
                Some(format!("The user deleted the arrow from {from} to {to} on the board. Do not draw it again unless somebody asks you for it."))
            }
            UserEdit::EdgeRestored { from, to } => {
                let key = (from.clone(), to.clone());
                let Some(HandEdge::Deleted { label, labelled }) = self.user_edges.get(&key).cloned() else { return None };
                if !self.has_node(from) || !self.has_node(to) || self.edges.len() >= MAX_EDGES {
                    return None;
                }
                self.user_edges.remove(&key);
                if labelled {
                    self.user_edges.insert(key, HandEdge::Labelled);
                }
                self.edges.push(Edge { from: from.clone(), to: to.clone(), label });
                Some(format!("The user put the arrow from {from} to {to} back on the board."))
            }
            UserEdit::EdgeLabelled { from, to, label } => {
                let label = label.as_deref().and_then(clean_label);
                let e = self.edges.iter_mut().find(|e| e.from == *from && e.to == *to)?;
                if e.label == label {
                    return None;
                }
                e.label = label.clone();
                self.user_edges.insert((from.clone(), to.clone()), HandEdge::Labelled);
                Some(match label {
                    Some(l) => format!("The user labelled the arrow from {from} to {to} \"{l}\" on the board."),
                    None => format!("The user removed the label of the arrow from {from} to {to} on the board."),
                })
            }
            UserEdit::Titled { label } => {
                let label = clean_label(label)?;
                if self.title.as_ref() == Some(&label) && self.title_gone.is_none() {
                    return None;
                }
                self.title = Some(label.clone());
                self.title_gone = None;
                self.user_title = true;
                Some(format!("The user changed the title to \"{label}\" on the board."))
            }
            UserEdit::TitleDeleted => {
                if self.title.is_none() || self.title_gone.is_some() {
                    return None;
                }
                self.title_gone = Some(std::mem::replace(&mut self.user_title, true));
                Some("The user deleted the title from the board. Do not send one again unless somebody asks you for it.".into())
            }
            UserEdit::TitleRestored => {
                self.user_title = self.title_gone.take()?;
                Some("The user put the title back on the board.".into())
            }
            UserEdit::GroupLabelled { id, label } => {
                let label = label.as_deref().and_then(clean_label).unwrap_or_default();
                let g = self.groups.iter_mut().find(|g| g.id == *id)?;
                if g.label == label {
                    return None;
                }
                g.older.push(std::mem::replace(&mut g.label, label.clone()));
                g.user_label = true;
                Some(match label.is_empty() {
                    false => format!("The user renamed the group {id} to \"{label}\" on the board."),
                    true => format!("The user removed the name of the group {id} on the board."),
                })
            }
            UserEdit::GroupDeleted { id } => {
                let at = self.groups.iter().position(|g| g.id == *id)?;
                let g = self.groups.remove(at);
                self.groups_gone.insert(id.clone(), (at, g));
                Some(format!("The user deleted the frame of the group {id} from the board. Do not draw it again unless somebody asks you for it."))
            }
            UserEdit::GroupRestored { id } => {
                if self.groups.len() >= MAX_GROUPS {
                    return None;
                }
                let (at, g) = self.groups_gone.remove(id)?;
                self.groups.insert(at.min(self.groups.len()), g);
                Some(format!("The user put the frame of the group {id} back on the board."))
            }
        };
        self.rev += 1;
        note
    }

    /// Draws an arrow. Both its ends are parts of the drawing from now on.
    fn connect(&mut self, e: Edge) {
        for n in self.all_mut().filter(|n| n.id == e.from || n.id == e.to) {
            n.part = true;
        }
        self.edges.push(e);
    }

    /// Draws the arrows that waited for a node. True when one was drawn.
    fn release_waiting(&mut self) -> bool {
        let waiting: Vec<Edge> = std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|e| Edge { from: self.resolve(&e.from), to: self.resolve(&e.to), label: e.label })
            .filter(|e| e.from != e.to)
            .collect();
        let (ready, keep): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|e| self.known(&e.from) && self.known(&e.to));
        self.waiting = keep;
        let before = self.edges.len();
        for e in ready {
            let deleted = matches!(self.user_edges.get(&(e.from.clone(), e.to.clone())), Some(HandEdge::Deleted { .. }));
            if !deleted && self.edges.len() < MAX_EDGES && !self.edges.iter().any(|x| x.from == e.from && x.to == e.to) {
                self.connect(e);
            }
        }
        self.edges.len() > before
    }

    /// What the board draws and what a new model session is seeded with.
    pub fn to_json(&self) -> Value {
        let title = self.title.as_ref().filter(|_| self.title_gone.is_none());
        let mut nodes = json!(self.nodes);
        // Without its frame a group is not drawn, so its shapes stand by themselves.
        for (n, v) in self.nodes.iter().zip(nodes.as_array_mut().into_iter().flatten()) {
            if n.group.as_ref().is_some_and(|g| self.groups_gone.contains_key(g)) {
                if let Some(o) = v.as_object_mut() {
                    o.remove("group");
                }
            }
        }
        json!({ "title": title, "nodes": nodes, "edges": self.edges, "groups": self.groups })
    }

    /// The graph as the model sees it: no board positions.
    pub fn to_model_json(&self) -> Value {
        let mut v = self.to_json();
        if let Some(ns) = v.get_mut("nodes").and_then(Value::as_array_mut) {
            for n in ns {
                if let Some(o) = n.as_object_mut() {
                    o.remove("pin");
                }
            }
        }
        if v["title"].is_null() {
            if let Some(o) = v.as_object_mut() {
                o.remove("title");
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(s: &str) -> Op {
        parse_line(s).unwrap().unwrap()
    }

    #[test]
    fn parses_ops() {
        assert_eq!(
            op(r#"{"node":{"id":"API Server","label":"  API   server ","kind":"box","group":"backend"}}"#),
            Op::Node { id: "api_server".into(), label: Some("API server".into()), kind: Some(Kind::Box), group: Some(Some("backend".into())) }
        );
        assert_eq!(op(r#"{"node":{"id":"db","kind":"database"}}"#), Op::Node { id: "db".into(), label: None, kind: Some(Kind::Store), group: None });
        assert_eq!(op(r#"{"node":{"id":"db","group":null}}"#), Op::Node { id: "db".into(), label: None, kind: None, group: Some(None) });
        assert_eq!(op(r#"{"node":{"id":"x","kind":"blob"}}"#), Op::Node { id: "x".into(), label: None, kind: Some(Kind::Box), group: None });
        assert_eq!(op(r#"{"del":"db"}"#), Op::Del { id: "db".into() });
        assert_eq!(op(r#"{"del":{"id":"db"}}"#), Op::Del { id: "db".into() });
        assert_eq!(op(r#"{"edge":{"from":"a","to":"b","label":"reads"}}"#), Op::Edge { from: "a".into(), to: "b".into(), label: Some("reads".into()) });
        assert_eq!(op(r#"{"unedge":{"from":"a","to":"b"}}"#), Op::Unedge { from: "a".into(), to: "b".into() });
        assert_eq!(op(r#"{"group":{"id":"backend"}}"#), Op::Group { id: "backend".into(), label: "Backend".into() });
        assert_eq!(op(r#"{"highlight":["Pay ments","db","db"]}"#), Op::Highlight { ids: vec!["pay_ments".into(), "db".into()] });
        assert_eq!(op(r#"{"highlight":"db"}"#), Op::Highlight { ids: vec!["db".into()] });
        assert_eq!(op(r#"{"highlight":[]}"#), Op::Highlight { ids: vec![] });
        assert!(parse_op(&serde_json::json!({"highlight": 3})).is_err());
        assert_eq!(op(r#"{"highlight":["pay","",null,7]}"#), Op::Highlight { ids: vec!["pay".into()] });
        assert!(parse_op(&serde_json::json!({"highlight": [""]})).is_err());
        let Op::Highlight { ids } = op(r#"{"highlight":["a","b","c","d","e","f","g","h","i"]}"#) else { panic!() };
        assert_eq!(ids.len(), MAX_HIGHLIGHT);
        assert_eq!(op(r#"{"skip":true}"#), Op::Skip);
        assert_eq!(op(r#"```json {"skip":true}"#), Op::Skip);
        assert_eq!(op(r#"{"skip":true},"#), Op::Skip);
    }

    #[test]
    fn rejects_and_ignores() {
        assert!(parse_line("").is_none());
        assert!(parse_line("Sure, here is the diagram:").is_none());
        assert!(parse_line("```").is_none());
        assert!(parse_line(r#"{"node":{"label":"x"}}"#).unwrap().is_err());
        assert!(parse_line(r#"{"node":{"id":"!!!"}}"#).unwrap().is_err());
        assert!(parse_line(r#"{"wat":1}"#).unwrap().is_err());
        assert!(parse_line(r#"{"title":"…"}"#).unwrap().is_err());
        assert!(parse_line(r#"{"node": "#).unwrap().is_err());
        assert!(parse_line(r#"{"edge":{"from":"a"}}"#).unwrap().is_err());
    }

    #[test]
    fn clean() {
        assert_eq!(clean_id(" Load Balancer! ").unwrap(), "load_balancer");
        assert_eq!(clean_id(&"x".repeat(100)).unwrap().len(), 40);
        assert_eq!(clean_label(&"y".repeat(100)).unwrap().len(), 48);
        assert_eq!(clean_label(" \n "), None);
        assert_eq!(clean_label("a\u{7}b"), Some("ab".into()));
    }

    #[test]
    fn upsert_rename_regroup_remove() {
        let mut g = Graph::default();
        assert!(g.apply(&op(r#"{"node":{"id":"db","label":"Database","kind":"store"}}"#)).unwrap());
        assert_eq!(g.rev, 1);
        // same thing again: no change
        assert!(!g.apply(&op(r#"{"node":{"id":"db","label":"Database"}}"#)).unwrap());
        assert_eq!(g.rev, 1);
        // rename in place: same id, still one node, kind kept
        assert!(g.apply(&op(r#"{"node":{"id":"db","label":"Postgres"}}"#)).unwrap());
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.nodes[0].label, "Postgres");
        assert_eq!(g.nodes[0].kind, Kind::Store);
        // regroup creates the group
        assert!(g.apply(&op(r#"{"node":{"id":"db","group":"data"}}"#)).unwrap());
        assert_eq!(g.groups[0].label, "Data");
        assert!(g.apply(&op(r#"{"group":{"id":"data","label":"Data layer"}}"#)).unwrap());
        assert_eq!(g.groups.len(), 1);
        assert!(g.apply(&op(r#"{"node":{"id":"db","group":""}}"#)).unwrap());
        assert_eq!(g.nodes[0].group, None);
        // new node without a label gets one from its id
        g.apply(&op(r#"{"node":{"id":"web_app"}}"#)).unwrap();
        assert_eq!(g.nodes[1].label, "Web App");
        g.apply(&op(r#"{"edge":{"from":"web_app","to":"db"}}"#)).unwrap();
        assert!(g.apply(&op(r#"{"del":"db"}"#)).unwrap());
        assert!(g.edges.is_empty());
        assert!(!g.apply(&op(r#"{"del":"db"}"#)).unwrap());
    }

    #[test]
    fn edges() {
        let mut g = Graph::default();
        for id in ["web", "api", "db", "cache"] {
            g.apply(&Op::Node { id: id.into(), label: None, kind: None, group: None }).unwrap();
        }
        assert!(g.apply(&op(r#"{"edge":{"from":"api","to":"db"}}"#)).unwrap());
        assert!(!g.apply(&op(r#"{"edge":{"from":"api","to":"db"}}"#)).unwrap());
        assert!(g.apply(&op(r#"{"edge":{"from":"api","to":"db","label":"reads"}}"#)).unwrap());
        assert_eq!(g.edges.len(), 1);
        assert!(g.apply(&op(r#"{"edge":{"from":"api","to":"api"}}"#)).is_err());
        // correction: the cache sits in front of the API, not the DB
        g.apply(&op(r#"{"edge":{"from":"cache","to":"db"}}"#)).unwrap();
        assert!(g.apply(&op(r#"{"unedge":{"from":"cache","to":"db"}}"#)).unwrap());
        assert!(g.apply(&op(r#"{"edge":{"from":"cache","to":"api"}}"#)).unwrap());
        // reversed ends still remove the edge
        assert!(g.apply(&op(r#"{"unedge":{"from":"db","to":"api"}}"#)).unwrap());
        assert!(!g.apply(&op(r#"{"unedge":{"from":"db","to":"api"}}"#)).unwrap());
        assert_eq!(g.edges, vec![Edge { from: "cache".into(), to: "api".into(), label: None }]);
    }

    #[test]
    fn edge_waits_for_its_ends() {
        let mut g = Graph::default();
        assert!(!g.apply(&op(r#"{"edge":{"from":"a","to":"b"}}"#)).unwrap());
        assert_eq!(g.rev, 0);
        g.apply(&op(r#"{"node":{"id":"a"}}"#)).unwrap();
        assert!(g.edges.is_empty());
        g.apply(&op(r#"{"node":{"id":"b"}}"#)).unwrap();
        assert_eq!(g.edges.len(), 1);
        // the json the board gets has no dangling edges
        let j = g.to_json();
        assert_eq!(j["edges"].as_array().unwrap().len(), 1);
        assert_eq!(j["nodes"][0]["kind"], "box");
    }

    #[test]
    fn near_duplicates() {
        assert!(same_thing("Redis", "Redis Cache"));
        assert!(same_thing("Postgres DB", "Postgres Database"));
        assert!(same_thing("Upload Service", "upload"));
        assert!(same_thing("Thumbnails", "Thumbnail"));
        assert!(!same_thing("API", "API Gateway"));
        assert!(!same_thing("Thumbnail Worker", "Thumbnails Bucket"));
        assert!(!same_thing("Mobile App", "App"));
        assert!(!same_thing("Database", "Postgres Database"));

        let mut g = Graph::default();
        g.apply(&op(r#"{"node":{"id":"redis","label":"Redis Cache","kind":"store"}}"#)).unwrap();
        g.apply(&op(r#"{"node":{"id":"api","label":"API"}}"#)).unwrap();
        // the model names the cache again under a new id: folded into the existing node, arrows follow
        assert!(!g.apply(&op(r#"{"node":{"id":"cache","label":"Redis"}}"#)).unwrap());
        assert!(g.apply(&op(r#"{"edge":{"from":"cache","to":"api"}}"#)).unwrap());
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges[0].from, "redis");
    }

    const TITLE: &str = r#"{"title":"Checkout Service"}"#;
    const LONGER: &str = r#"{"title":"Shop Checkout Service"}"#;
    const CHECKOUT: &str = r#"{"node":{"id":"checkout","label":"Checkout Service"}}"#;
    const STRIPE: &str = r#"{"node":{"id":"stripe","label":"Stripe"}}"#;
    const CALLS: &str = r#"{"edge":{"from":"checkout","to":"stripe","label":"calls"}}"#;

    fn send(g: &mut Graph, lines: &[&str]) {
        for l in lines {
            let _ = g.apply(&op(l));
        }
    }

    fn after(lines: &[&str]) -> Graph {
        let mut g = Graph::default();
        send(&mut g, lines);
        g
    }

    /// What the page is sent: the title, the boxes and the arrows, sorted.
    fn board(g: &Graph) -> (String, Vec<String>, Vec<String>) {
        let j = g.to_json();
        let list = |k: &str, f: &dyn Fn(&Value) -> String| {
            let mut v: Vec<String> = j[k].as_array().unwrap().iter().map(f).collect();
            v.sort();
            v
        };
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        (text(&j["title"]), list("nodes", &|n| text(&n["label"])), list("edges", &|e| format!("{}>{}", text(&e["from"]), text(&e["to"]))))
    }

    fn boxes(g: &Graph) -> Vec<String> {
        board(g).1
    }

    #[test]
    fn an_opening_that_only_names_the_subject_shows_the_title_alone() {
        let lone = |title: &str, label: &str| {
            let (t, n) = (json!({"title": title}).to_string(), json!({"node": {"id": "x", "label": label}}).to_string());
            let first = boxes(&after(&[&t, &n]));
            assert_eq!(first, boxes(&after(&[&n, &t])), "{title} / {label}");
            first
        };
        for (title, label) in [
            ("Checkout Service", "Checkout Service"), ("Shop Checkout", "Shop Checkout Service"), ("Shop Checkout Service", "Checkout Service"),
            ("Shop Checkout", "Checkout Service"), ("Warehouse Message Queue", "Message Queue"), ("Checkout Service for the Shop", "Checkout Service"),
        ] {
            assert!(lone(title, label).is_empty(), "{title} / {label}");
        }
        // A first part that is not the subject is there at once.
        for (title, label) in [
            ("Shop Entrance", "Kiosk"), ("Entrance Kiosk", "Kiosk"), ("Lake House Trip", "Lake House"), ("Mobile App Architecture", "Mobile App"),
            ("Shop Checkout Service", "Payment Service"), ("Order Database", "Database Server"),
        ] {
            assert_eq!(lone(title, label), [label], "{title} / {label}");
        }
        assert_eq!(boxes(&after(&[r#"{"node":{"id":"kiosk"}}"#])), ["Kiosk"]);
    }

    #[test]
    fn what_the_talk_connects_is_on_the_board_in_any_order_of_the_ops() {
        fn orders<'a>(rest: &[&'a str], so_far: &mut Vec<&'a str>, out: &mut Vec<Vec<&'a str>>) {
            if rest.is_empty() {
                out.push(so_far.clone());
            }
            for i in 0..rest.len() {
                let mut left = rest.to_vec();
                so_far.push(left.remove(i));
                orders(&left, so_far, out);
                so_far.pop();
            }
        }
        // The model can use a second id for the box, as a session does that never saw it.
        const SECOND: &str = r#"{"node":{"id":"svc","label":"Checkout"}}"#;
        const ITS_CALL: &str = r#"{"edge":{"from":"svc","to":"stripe"}}"#;
        for title in [TITLE, LONGER] {
            let (mut all, mut two) = (Vec::new(), Vec::new());
            orders(&[title, CHECKOUT, STRIPE, CALLS], &mut Vec::new(), &mut all);
            orders(&[title, SECOND, STRIPE, ITS_CALL], &mut Vec::new(), &mut two);
            assert_eq!((all.len(), two.len()), (24, 24));
            all.extend(two.into_iter().map(|o| [&[CHECKOUT][..], &o[..]].concat()));
            for o in all {
                let (_, nodes, edges) = board(&after(&o));
                assert_eq!((nodes, edges), (vec!["Checkout Service".to_string(), "Stripe".into()], vec!["checkout>stripe".to_string()]), "{o:?}");
            }
            // The arrow comes in a later reply, and the page is told.
            let mut g = after(&[title, CHECKOUT]);
            send(&mut g, &[STRIPE]);
            let rev = g.rev;
            assert_eq!(g.apply(&op(CALLS)), Ok(true));
            assert!(g.rev > rev);
            assert_eq!(boxes(&g), ["Checkout Service", "Stripe"]);
            // It stands where it would have been without the title.
            assert_eq!(g.nodes[0].id, "checkout");
        }
        // The page is told of an arrow between boxes it has that waited for the second name.
        let mut g = after(&[CHECKOUT, STRIPE, ITS_CALL]);
        let rev = g.rev;
        assert_eq!((g.apply(&op(SECOND)), g.rev > rev), (Ok(true), true));
        assert_eq!(board(&g).2, ["checkout>stripe"]);
    }

    #[test]
    fn a_title_takes_only_a_box_that_stands_alone() {
        // The subject goes from beside other parts too, and so does a second name for it.
        assert_eq!(boxes(&after(&[CHECKOUT, STRIPE, TITLE])), ["Stripe"]);
        assert_eq!(boxes(&after(&[TITLE, STRIPE, CHECKOUT])), ["Stripe"]);
        // A connected one stays, also once its arrow or its neighbour is gone again.
        let mut g = after(&[CHECKOUT, STRIPE, CALLS, r#"{"title":"Shop"}"#, TITLE]);
        assert_eq!(boxes(&g), ["Checkout Service", "Stripe"]);
        send(&mut g, &[r#"{"unedge":{"from":"checkout","to":"stripe"}}"#, LONGER, r#"{"del":"stripe"}"#, TITLE]);
        assert_eq!(boxes(&g), ["Checkout Service"]);
        // A part that comes up while the talk is under way is no subject, though the new title ends with its name.
        const FRAUD: &str = r#"{"node":{"id":"fraud","label":"Fraud Checker"}}"#;
        const ORDERS: &str = r#"{"title":"Order Fraud Checker"}"#;
        for ops in [[STRIPE, FRAUD, ORDERS], [ORDERS, STRIPE, FRAUD]] {
            assert_eq!(boxes(&after(&ops)), ["Fraud Checker", "Stripe"]);
        }
        assert_eq!(boxes(&after(&[ORDERS, FRAUD, STRIPE])), ["Fraud Checker", "Stripe"]);
    }

    #[test]
    fn the_subject_of_an_opening_stays_off_the_board_while_the_talk_goes_on() {
        for title in [TITLE, LONGER] {
            let mut g = after(&[title, CHECKOUT]);
            // Other parts, with an arrow between them, and titles that still name it.
            for later in [STRIPE, r#"{"node":{"id":"bank"}}"#, r#"{"edge":{"from":"stripe","to":"bank"}}"#, r#"{"title":"Checkout Service Architecture"}"#, r#"{"title":"Checkout Flow"}"#] {
                assert!(!g.begin_turn([]));
                send(&mut g, &[later]);
                assert!(!boxes(&g).contains(&"Checkout Service".to_string()), "{title} {later}");
            }
            g.begin_turn([]);
            send(&mut g, &[CALLS]);
            assert_eq!(boxes(&g), ["Bank", "Checkout Service", "Stripe"]);
        }
    }

    #[test]
    fn a_box_in_a_group_with_others_is_on_the_board() {
        // Parts of the thing itself, by its id or by a group of its name.
        for g in [
            after(&[TITLE, CHECKOUT, r#"{"node":{"id":"cart","group":"checkout"}}"#]),
            after(&[TITLE, CHECKOUT, r#"{"group":{"id":"svc","label":"Checkout"}}"#, r#"{"node":{"id":"cart","group":"svc"}}"#]),
        ] {
            assert_eq!(boxes(&g), ["Cart", "Checkout Service"]);
        }
        const IN_SHOP: &str = r#"{"node":{"id":"checkout","label":"Checkout Service","group":"shop"}}"#;
        let mut g = after(&[TITLE, IN_SHOP]);
        assert_eq!(g.to_json()["groups"], json!([]), "alone in its group it still only names the subject");
        send(&mut g, &[r#"{"node":{"id":"stock","label":"Stock","group":"shop"}}"#]);
        assert_eq!(boxes(&g), ["Checkout Service", "Stock"]);
        assert_eq!(g.to_json()["groups"], json!([{"id": "shop", "label": "Shop"}]));
        // Its group comes with it when an arrow brings it.
        let g = after(&[TITLE, IN_SHOP, STRIPE, CALLS]);
        assert_eq!(g.to_json()["groups"], json!([{"id": "shop", "label": "Shop"}]));
        assert_eq!(g.to_json()["nodes"][0]["group"], "shop");
    }

    #[test]
    fn what_the_user_did_to_a_box_keeps_it() {
        let by_hand = |e: UserEdit| {
            let mut g = after(&[CHECKOUT]);
            g.user_edit(&e);
            send(&mut g, &[TITLE]);
            boxes(&g)
        };
        assert_eq!(by_hand(UserEdit::Moved { id: "checkout".into(), x: 1.0, y: 2.0 }), ["Checkout Service"]);
        assert_eq!(by_hand(UserEdit::Renamed { id: "checkout".into(), label: "Checkout".into() }), ["Checkout"]);
        // A highlight shows the box, and it stays when the highlight goes.
        let mut g = after(&[TITLE, CHECKOUT]);
        assert_eq!(g.apply(&op(r#"{"highlight":["checkout"]}"#)), Ok(true));
        assert_eq!(g.to_json()["nodes"][0]["highlight"], true);
        send(&mut g, &[r#"{"highlight":[]}"#, LONGER]);
        assert_eq!(boxes(&g), ["Checkout Service"]);
        // Deleted by hand it stays away, whatever connects it.
        g.user_edit(&UserEdit::Deleted { id: "checkout".into() });
        send(&mut g, &[CHECKOUT, STRIPE, CALLS]);
        assert_eq!(boxes(&g), ["Stripe"]);
    }

    #[test]
    fn a_box_somebody_asked_for_is_shown_though_the_title_names_it() {
        // Asked for before the model sends it, and after.
        let mut g = after(&[TITLE]);
        assert!(!g.begin_turn(["draw a box for the checkout service"]));
        send(&mut g, &[CHECKOUT]);
        assert_eq!(boxes(&g), ["Checkout Service"]);
        let mut g = after(&[LONGER, CHECKOUT]);
        let rev = g.rev;
        assert!(!g.begin_turn(["add a box called Service"]) && boxes(&g).is_empty(), "another box");
        assert!(g.begin_turn(["add a checkout box"]) && g.rev > rev);
        g.begin_turn([]);
        send(&mut g, &[TITLE]);
        assert_eq!(boxes(&g), ["Checkout Service"]);
        // Once it was taken away again the order is over: mere talk about it does not bring it back.
        send(&mut g, &[r#"{"del":"checkout"}"#, CHECKOUT]);
        assert!(boxes(&g).is_empty());
        // The order holds for a box that is there already, whatever goes and whatever title comes later.
        for ops in [[CHECKOUT, r#"{"node":{"id":"form","label":"Checkout Form"}}"#], [r#"{"node":{"id":"form","label":"Checkout Form"}}"#, CHECKOUT]] {
            let mut g = after(&ops);
            g.begin_turn(["draw a box for the checkout service"]);
            g.begin_turn([]);
            send(&mut g, &[r#"{"del":"form"}"#, TITLE]);
            assert_eq!(boxes(&g), ["Checkout Service"]);
        }
    }

    #[test]
    fn a_box_that_was_taken_away_comes_back_with_an_undo() {
        const DEL: &str = r#"{"del":"checkout"}"#;
        let by_hand = UserEdit::Deleted { id: "checkout".into() };
        for title_first in [true, false] {
            for hand in [true, false] {
                let mut g = Graph::default();
                if title_first {
                    send(&mut g, &[TITLE, CHECKOUT, r#"{"highlight":["checkout"]}"#]);
                } else {
                    send(&mut g, &[CHECKOUT]);
                }
                if hand {
                    g.user_edit(&by_hand);
                } else {
                    send(&mut g, &[DEL]);
                }
                send(&mut g, &[TITLE, STRIPE]);
                // "Undo that": the model sends the box again, and nothing in the words names it.
                let rev = g.rev;
                g.allow(&op(CHECKOUT));
                assert_eq!(g.apply_asked(&op(CHECKOUT), |_| false), Ok(true));
                assert!(g.rev > rev);
                assert_eq!(boxes(&g), ["Checkout Service", "Stripe"], "{title_first} {hand}");
            }
        }
        // One that was never on the board does not come with an undo of something else.
        let mut g = after(&[TITLE, CHECKOUT, STRIPE, r#"{"del":"stripe"}"#]);
        assert_eq!(g.apply_asked(&op(CHECKOUT), |_| false), Ok(false));
        assert_eq!(g.apply_asked(&op(STRIPE), |_| false), Ok(true));
        assert_eq!(boxes(&g), ["Stripe"]);
    }

    #[test]
    fn a_box_held_back_is_one_with_what_the_model_sends_later() {
        // Under another id, as from a session that never saw it.
        let g = after(&[TITLE, CHECKOUT, r#"{"node":{"id":"svc","label":"Checkout"}}"#, STRIPE, r#"{"edge":{"from":"svc","to":"stripe"}}"#]);
        assert_eq!(board(&g), ("Checkout Service".into(), vec!["Checkout Service".into(), "Stripe".into()], vec!["checkout>stripe".into()]));
        // Changes to it count, and show nothing by themselves.
        let mut g = after(&[TITLE, CHECKOUT]);
        assert_eq!(g.apply(&op(r#"{"node":{"id":"checkout","kind":"store"}}"#)), Ok(false));
        send(&mut g, &[STRIPE, CALLS]);
        assert_eq!(g.to_json()["nodes"][0]["kind"], "store");
        // Removed before anybody saw it: nothing changes, and no arrow brings it back.
        let mut g = after(&[TITLE, CHECKOUT, STRIPE]);
        assert_eq!(g.apply(&op(r#"{"del":"checkout"}"#)), Ok(false));
        assert_eq!(g.apply(&op(CALLS)), Ok(false));
        assert_eq!(boxes(&g), ["Stripe"]);
    }

    #[test]
    fn user_edits_win() {
        let mut g = Graph::default();
        g.apply(&op(r#"{"node":{"id":"api","label":"API"}}"#)).unwrap();
        g.apply(&op(r#"{"node":{"id":"db","label":"Database"}}"#)).unwrap();
        g.apply(&op(r#"{"edge":{"from":"api","to":"db"}}"#)).unwrap();
        let rev = g.rev;
        assert_eq!(g.user_edit(&UserEdit::Moved { id: "api".into(), x: 10.0, y: 20.0 }), None);
        assert_eq!(g.nodes[0].pin, Some([10.0, 20.0]));
        assert!(g.rev > rev);
        assert_eq!(g.to_json()["nodes"][0]["pin"][0], 10.0);
        assert!(g.to_model_json()["nodes"][0].get("pin").is_none());
        // renamed by the user: the model's label no longer applies, other changes still do
        let note = g.user_edit(&UserEdit::Renamed { id: "api".into(), label: "Gateway".into() }).unwrap();
        assert!(note.contains("\"Gateway\""));
        g.apply(&op(r#"{"node":{"id":"api","label":"API Server","kind":"store"}}"#)).unwrap();
        assert_eq!(g.nodes[0].label, "Gateway");
        assert_eq!(g.nodes[0].kind, Kind::Store);
        // deleted by the user: gone with its arrows, and the model cannot bring it back
        assert!(g.user_edit(&UserEdit::Deleted { id: "db".into() }).unwrap().contains("Do not draw it again"));
        assert!(g.edges.is_empty());
        assert!(!g.apply(&op(r#"{"node":{"id":"db","label":"Database"}}"#)).unwrap());
        assert!(!g.has_node("db"));
        // unless they ask Robin for it
        let again = op(r#"{"node":{"id":"db","label":"Database"}}"#);
        g.allow(&again);
        assert!(g.apply(&again).unwrap());
        // edits to unknown nodes do nothing
        assert_eq!(g.user_edit(&UserEdit::Deleted { id: "nope".into() }), None);
    }

    #[test]
    fn hand_edits_of_arrows_and_the_title_win_until_the_user_asks() {
        let mut g = Graph::default();
        for l in [r#"{"node":{"id":"a"}}"#, r#"{"node":{"id":"b"}}"#, r#"{"node":{"id":"c"}}"#, r#"{"edge":{"from":"a","to":"b","label":"reads"}}"#, r#"{"edge":{"from":"b","to":"c"}}"#, r#"{"title":"Old"}"#] {
            g.apply(&op(l)).unwrap();
        }
        let label = |g: &Graph| g.edges[0].label.clone();
        assert!(g.user_edit(&UserEdit::EdgeLabelled { from: "a".into(), to: "b".into(), label: Some("writes".into()) }).unwrap().contains("\"writes\""));
        assert!(!g.apply(&op(r#"{"edge":{"from":"a","to":"b","label":"reads"}}"#)).unwrap());
        assert_eq!(label(&g).as_deref(), Some("writes"));
        g.user_edit(&UserEdit::EdgeLabelled { from: "a".into(), to: "b".into(), label: None }).unwrap();
        assert_eq!(label(&g), None);
        assert!(g.user_edit(&UserEdit::EdgeDeleted { from: "b".into(), to: "c".into() }).is_some());
        let edge = op(r#"{"edge":{"from":"b","to":"c"}}"#);
        assert!(!g.apply(&edge).unwrap());
        g.user_edit(&UserEdit::Titled { label: "Mine".into() }).unwrap();
        let t = op(r#"{"title":"Old"}"#);
        assert!(!g.apply(&t).unwrap());
        assert_eq!(g.title.as_deref(), Some("Mine"));
        for o in [&edge, &t] {
            g.allow(o);
            assert!(g.apply(o).unwrap(), "{o:?}");
        }
    }

    /// The answer `ops` to `order`, which was said to Robin.
    fn asked(g: &mut Graph, order: &str, ops: &[&str]) {
        g.begin_turn([order]);
        for o in ops {
            g.allow(&op(o));
            g.allow_said(&op(o), std::iter::once(order));
            g.apply_asked(&op(o), |l| phrase::asks_for(order, false, true, l)).unwrap();
        }
    }
    const WEB: &str = r#"{"node":{"id":"web","label":"Web"}}"#;
    const LOGIN: &str = r#"{"node":{"id":"login","label":"Login"}}"#;

    #[test]
    fn an_order_for_another_box_leaves_the_one_that_only_repeats_the_title_out() {
        for (title, order, other, want) in [
            ("Payment Flow", "add a payment gateway box", "Payment Gateway", vec!["Payment Gateway", "Web"]),
            ("Order Flow", "add an order database", "Order Database", vec!["Order Database", "Web"]),
            ("Checkout Flow", "add a queue to this", "Queue", vec!["Queue", "Web"]),
            ("Checkout Flow", "draw a box for it", "Queue", vec!["Checkout Flow", "Queue", "Web"]),
            ("Checkout Flow", "add a checkout box", "Queue", vec!["Checkout Flow", "Queue", "Web"]),
        ] {
            let (title, node) = (format!(r#"{{"title":"{title}"}}"#), format!(r#"{{"node":{{"id":"t","label":"{title}"}}}}"#));
            let mut g = after(&[&title, &node, WEB]);
            asked(&mut g, order, &[&node, &format!(r#"{{"node":{{"id":"x","label":"{other}"}}}}"#)]);
            assert_eq!(boxes(&g), want, "{order}");
        }
    }

    #[test]
    fn an_order_that_names_the_held_box_shows_it_whatever_else_it_says() {
        let shown = |title: &str, order: &str| {
            let (title, node) = (format!(r#"{{"title":"{title}"}}"#), format!(r#"{{"node":{{"id":"t","label":"{title}"}}}}"#));
            let mut g = after(&[&title, &node, WEB]);
            asked(&mut g, order, &[&node]);
            boxes(&g).len() == 2
        };
        for order in [
            "add the checkout service underneath stripe", "add checkout service handling payments", "draw the checkout service pointing to Stripe",
            "add the checkout service directly under web", "add a checkout service hosted on aws", "add the checkout service beneath the web box",
        ] {
            assert!(shown("Checkout Service", order) && phrase::box_order(order, false) == phrase::BoxOrder::Yes, "{order}");
        }
        for order in [
            "add a green checkout box", "add a checkout box between cart and stripe", "add a box for checkout under the web box", "add checkout and connect it to web",
            "add a cart box under the web box and a checkout box", "add cart on the left and checkout on the right", "draw a big round checkout circle", "add a checkout step after the cart",
        ] {
            assert!(shown("Checkout Flow", order) && phrase::box_order(order, false) == phrase::BoxOrder::Yes, "{order}");
        }
        for order in [
            "add a checkout database", "add a guest checkout box", "add a cart box next to checkout", "add a queue for checkout", "add web and connect it to checkout",
            "add a checkout processing box", "add cart under web and checkout",
        ] {
            assert!(!shown("Checkout Flow", order), "{order}");
        }
        assert!(!shown("Checkout Service", "add a checkout gateway under stripe"));
    }

    #[test]
    fn a_name_given_by_hand_goes_only_when_the_words_give_another_one() {
        let named = |hand: &str, order: &str, sent: &str| {
            let mut g = after(&[WEB, LOGIN, r#"{"node":{"id":"redis","label":"Redis"}}"#]);
            g.user_edit(&UserEdit::Renamed { id: "login".into(), label: hand.into() });
            asked(&mut g, order, &[&format!(r#"{{"node":{{"id":"login","label":"{sent}"}}}}"#)]);
            g.nodes[1].label.clone()
        };
        for order in [
            "now connect the login page to redis", "make the login page red", "the login page should call redis", "make login red", "connect the login page to the box that says login",
            "change the connection from web to login", "the arrow from web to the login page should say login", "put login next to the login page", "rename web to shop",
        ] {
            assert_eq!(named("Login Page", order, "Login"), "Login Page", "{order}");
        }
        for order in ["connect login to redis", "rename web to login and connect sign in to it", "change web to login", "add a box and call it login", "sign in should be red", "the web box should be called login"] {
            assert_eq!(named("Sign in", order, "Login"), "Sign in", "{order}");
        }
        for order in [
            "rename sign in to welcome", "change login to welcome", "turn sign in into welcome", "update sign in to welcome", "use welcome for sign in", "give sign in the title welcome",
            "sign in must read welcome", "Robin, call it welcome", "it should be called welcome", "it's called welcome now", "make sign in say welcome", "change the name of sign in to welcome",
            "replace sign in with welcome", "write welcome in sign in", "change the left box to welcome", "connect web to redis. Then rename the sign in box to welcome",
        ] {
            assert_eq!(named("Sign in", order, "Welcome"), "Welcome", "{order}");
        }
        assert_eq!(named("Orders", "now connect the orders API to redis", "Orders API"), "Orders");
        assert_eq!(named("Login Page", "rename the login page to login", "Login"), "Login");
        assert_eq!(named("Sign in", "rename sign in back", "Login"), "Login");
        // As the model spells it.
        assert_eq!(named("Sign in", "rename sign in to 2 factor", "Two Factor"), "Two Factor");
        assert_eq!(named("Sign in", "rename sign in to pay pal checks", "PayPal Checks"), "PayPal Checks");
        assert_eq!(named("Sign in", "rename sign in to jon's page", "John's Page"), "John's Page");
        assert_eq!(named("Sign in", "rename web to jon's page", "John's Page"), "Sign in");
    }

    #[test]
    fn an_undone_deletion_brings_the_shape_back_with_its_arrows_and_talk_may_change_it_again() {
        let mut g = after(&[CHECKOUT, STRIPE, CALLS, WEB, r#"{"edge":{"from":"web","to":"checkout","label":"opens"}}"#]);
        let (nodes, was) = (g.nodes.clone(), g.edges.clone());
        g.user_edit(&UserEdit::Deleted { id: "checkout".into() });
        g.user_edit(&UserEdit::Deleted { id: "stripe".into() });
        assert!(g.edges.is_empty());
        for id in ["checkout", "stripe"] {
            assert!(g.user_edit(&UserEdit::Restored { id: id.into() }).is_some());
        }
        assert_eq!(boxes(&g), nodes.iter().map(|n| n.label.clone()).collect::<Vec<_>>());
        assert!(g.edges.len() == was.len() && was.iter().all(|e| g.edges.contains(e)), "{:?}", g.edges);
        assert!(g.user_edit(&UserEdit::Restored { id: "stripe".into() }).is_none(), "once");
        assert!(g.apply(&op(r#"{"node":{"id":"stripe","kind":"store"}}"#)).unwrap());
    }

    #[test]
    fn a_second_name_goes_with_the_box_it_was_for() {
        const REDIS: &str = r#"{"node":{"id":"redis","label":"Redis"}}"#;
        const CACHE: &str = r#"{"node":{"id":"cache","label":"Cache"}}"#;
        let folded = || {
            let g = after(&[WEB, REDIS, r#"{"node":{"id":"cache","label":"Redis Cache"}}"#]);
            assert_eq!(boxes(&g), ["Redis", "Web"]);
            g
        };
        let mut g = folded();
        send(&mut g, &[r#"{"del":"redis"}"#, CACHE, REDIS]);
        assert_eq!(boxes(&g), ["Cache", "Redis", "Web"]);
        // Renamed, or deleted by hand: the other id is free too.
        let mut g = folded();
        send(&mut g, &[r#"{"node":{"id":"redis","label":"Orders"}}"#, CACHE]);
        assert_eq!(boxes(&g), ["Cache", "Orders", "Web"]);
        let mut g = folded();
        g.user_edit(&UserEdit::Deleted { id: "redis".into() });
        send(&mut g, &[r#"{"node":{"id":"cache","label":"Page Store"}}"#]);
        assert_eq!(boxes(&g), ["Page Store", "Web"]);
    }

    #[test]
    fn an_order_for_one_more_box_of_a_name_adds_one() {
        for (there, order, new) in [
            ("Redis Cache", "add another box called redis", "Redis"), ("Redis Cache", "add a box called redis", "Redis"), ("Worker", "add a second worker box", "Worker"),
        ] {
            let node = |id: &str, l: &str| format!(r#"{{"node":{{"id":"{id}","label":"{l}"}}}}"#);
            let mut g = after(&[&node("a", there)]);
            asked(&mut g, order, &[&node("b", new), &node("c", new)]);
            assert_eq!(boxes(&g), [new, there], "{order}");
        }
        // As many as were asked for.
        for (order, want) in [
            ("connect the worker to the queue", 1), ("add more detail to the worker", 1), ("add two more workers", 3), ("add another two workers", 3), ("duplicate the worker", 2),
            ("add a copy of the worker", 2), ("add another box, a worker", 2), ("add a second worker and a third worker", 3), ("add another queue, and connect the worker to it", 1),
        ] {
            let mut g = after(&[r#"{"node":{"id":"a","label":"Worker"}}"#]);
            asked(&mut g, order, &["b", "c", "d"].map(|id| format!(r#"{{"node":{{"id":"{id}","label":"Worker"}}}}"#)).each_ref().map(String::as_str));
            assert_eq!(boxes(&g).len(), want, "{order}");
            assert!(want == 1 || phrase::box_order(order, false) == phrase::BoxOrder::Yes, "{order}");
        }
    }

    #[test]
    fn a_box_deleted_by_hand_stays_away_under_another_id() {
        const PAGE: &str = r#"{"node":{"id":"login_page","label":"Login"}}"#;
        let mut g = after(&[WEB, LOGIN]);
        g.user_edit(&UserEdit::Deleted { id: "login".into() });
        send(&mut g, &[PAGE]);
        assert_eq!(boxes(&g), ["Web"]);
        asked(&mut g, "bring the login box back", &[PAGE]);
        assert_eq!(boxes(&g), ["Login", "Web"]);
    }

    #[test]
    fn an_undone_removal_puts_the_box_back_as_the_user_had_it() {
        let mut g = after(&[WEB, LOGIN, r#"{"highlight":["login"]}"#]);
        g.user_edit(&UserEdit::Moved { id: "login".into(), x: 40.0, y: 700.0 });
        g.user_edit(&UserEdit::Renamed { id: "login".into(), label: "Sign in".into() });
        let was = g.nodes[1].clone();
        asked(&mut g, "remove sign in", &[r#"{"del":"login"}"#]);
        assert_eq!(boxes(&g), ["Web"]);
        asked(&mut g, "undo that", &[r#"{"node":{"id":"login","label":"Sign in"}}"#]);
        let n = &g.nodes[1];
        assert_eq!((&n.label, n.pin, n.highlight), (&was.label, was.pin, true));
        // Its name is still the user's.
        send(&mut g, &[LOGIN]);
        assert_eq!(boxes(&g), ["Sign in", "Web"]);
    }

    #[test]
    fn a_group_and_the_title_stay_as_the_user_left_them_until_robin_is_asked() {
        const IN: &str = r#"{"node":{"id":"api","label":"API","group":"be"}}"#;
        const GROUP: &str = r#"{"group":{"id":"be","label":"Backend"}}"#;
        const TITLE: &str = r#"{"title":"Shop"}"#;
        let seen = |g: &Graph| {
            let v = g.to_json();
            (v["title"].clone(), v["groups"].as_array().unwrap().iter().map(|g| g["label"].clone()).collect::<Vec<_>>(), v["nodes"][0]["group"].clone())
        };
        let all = |l: &str| (json!("Shop"), vec![json!(l)], json!("be"));
        let mut g = after(&[TITLE, GROUP, IN]);
        g.user_edit(&UserEdit::GroupLabelled { id: "be".into(), label: Some("Servers".into()) }).unwrap();
        send(&mut g, &[GROUP]);
        assert_eq!(seen(&g), all("Servers"));
        asked(&mut g, "rename servers to backend", &[GROUP]);
        assert_eq!(seen(&g), all("Backend"));
        // The name is taken off the frame.
        g.user_edit(&UserEdit::GroupLabelled { id: "be".into(), label: Some(String::new()) }).unwrap();
        send(&mut g, &[GROUP]);
        assert_eq!(seen(&g), all(""));
        // The frame and the title are deleted, and an undo brings them back.
        g.user_edit(&UserEdit::GroupDeleted { id: "be".into() }).unwrap();
        g.user_edit(&UserEdit::TitleDeleted).unwrap();
        send(&mut g, &[TITLE, GROUP, IN]);
        assert_eq!(seen(&g), (Value::Null, vec![], Value::Null));
        g.user_edit(&UserEdit::GroupRestored { id: "be".into() }).unwrap();
        g.user_edit(&UserEdit::TitleRestored).unwrap();
        assert_eq!(seen(&g), all(""));
        // Robin is asked for them.
        g.user_edit(&UserEdit::GroupDeleted { id: "be".into() }).unwrap();
        g.user_edit(&UserEdit::TitleDeleted).unwrap();
        asked(&mut g, "put the title and the backend group back", &[TITLE, GROUP]);
        assert_eq!(seen(&g), (json!("Shop"), vec![json!("Backend")], json!("be")));
    }

    #[test]
    fn an_arrow_deleted_by_hand_does_not_come_back_under_a_second_name() {
        let mut g = after(&[CHECKOUT, STRIPE, CALLS]);
        g.user_edit(&UserEdit::EdgeDeleted { from: "checkout".into(), to: "stripe".into() });
        send(&mut g, &[r#"{"edge":{"from":"svc","to":"stripe"}}"#, r#"{"node":{"id":"svc","label":"Checkout"}}"#]);
        assert!(g.edges.is_empty());
    }

    #[test]
    fn a_part_of_another_kind_is_not_folded_into_a_shorter_name() {
        let mut g = Graph::default();
        for l in [
            r#"{"node":{"id":"user","label":"User","kind":"actor"}}"#, r#"{"node":{"id":"user_svc","label":"User Service","kind":"box"}}"#,
            r#"{"node":{"id":"users_db","label":"Users Database","kind":"store"}}"#, r#"{"edge":{"from":"user","to":"user_svc"}}"#,
        ] {
            assert!(g.apply(&op(l)).unwrap(), "{l}");
        }
        assert_eq!(g.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(), vec![Kind::Actor, Kind::Box, Kind::Store]);
        // without a kind, the node with exactly that name is meant, not the first one like it
        g.apply(&op(r#"{"node":{"id":"user_service","label":"User Service"}}"#)).unwrap();
        g.apply(&op(r#"{"edge":{"from":"user_service","to":"users_db"}}"#)).unwrap();
        assert_eq!((g.nodes.len(), g.edges[1].from.as_str()), (3, "user_svc"));
        // the same name with another kind is the same thing
        g.apply(&op(r#"{"node":{"id":"u2","label":"Users","kind":"box"}}"#)).unwrap();
        assert_eq!(g.nodes.len(), 3);
    }

    #[test]
    fn a_box_comes_back_when_the_title_no_longer_names_it() {
        const FLOW: &str = r#"{"title":"Order Flow"}"#;
        let mut g = after(&[TITLE, CHECKOUT]);
        let mut by_hand = g.clone();
        g.begin_turn([]);
        send(&mut g, &[FLOW]);
        assert_eq!(boxes(&g), ["Checkout Service"]);
        // A title typed on the board changes the title and nothing else, so an undo is one too. The next drawing counts it.
        for title in ["Order Flow", "Checkout Service", "Order Flow"] {
            by_hand.user_edit(&UserEdit::Titled { label: title.into() }).unwrap();
            assert!(boxes(&by_hand).is_empty(), "{title}");
        }
        send(&mut by_hand, &[CHECKOUT]);
        assert_eq!(boxes(&by_hand), ["Checkout Service"]);
        by_hand.user_edit(&UserEdit::Titled { label: "Checkout Service".into() }).unwrap();
        assert_eq!(boxes(&by_hand), ["Checkout Service"]);
    }

    #[test]
    fn an_undone_arrow_deletion_puts_the_arrow_back_as_it_was() {
        let mut g = Graph::default();
        for l in [r#"{"node":{"id":"a"}}"#, r#"{"node":{"id":"b"}}"#, r#"{"edge":{"from":"a","to":"b","label":"reads"}}"#] {
            g.apply(&op(l)).unwrap();
        }
        let (from, to) = ("a".to_string(), "b".to_string());
        let deleted = UserEdit::EdgeDeleted { from: from.clone(), to: to.clone() };
        let restored = UserEdit::EdgeRestored { from: from.clone(), to: to.clone() };
        assert_eq!(g.user_edit(&restored), None); // nothing was deleted
        g.user_edit(&deleted).unwrap();
        assert!(g.user_edit(&restored).is_some());
        assert_eq!(g.edges, vec![Edge { from: from.clone(), to: to.clone(), label: Some("reads".into()) }]);
        // the model may change it again
        assert!(g.apply(&op(r#"{"edge":{"from":"a","to":"b","label":"writes"}}"#)).unwrap());
        // but not a label the user wrote before deleting it
        g.user_edit(&UserEdit::EdgeLabelled { from, to, label: Some("mine".into()) }).unwrap();
        g.user_edit(&deleted).unwrap();
        g.user_edit(&restored).unwrap();
        assert!(!g.apply(&op(r#"{"edge":{"from":"a","to":"b","label":"reads"}}"#)).unwrap());
        assert_eq!(g.edges[0].label.as_deref(), Some("mine"));
        // an arrow needs both its ends
        g.user_edit(&deleted).unwrap();
        g.user_edit(&UserEdit::Deleted { id: "b".into() }).unwrap();
        assert_eq!(g.user_edit(&restored), None);
        assert!(g.edges.is_empty());
    }

    #[test]
    fn limits() {
        let mut g = Graph::default();
        for i in 0..MAX_NODES {
            g.apply(&Op::Node { id: format!("n{i}"), label: None, kind: None, group: None }).unwrap();
        }
        // One that the title holds back has its place already: the board never has more.
        send(&mut g, &[r#"{"title":"N3"}"#]);
        assert_eq!(g.nodes.len(), MAX_NODES - 1);
        assert!(g.apply(&Op::Node { id: "one_more".into(), label: None, kind: None, group: None }).is_err());
        for i in 0..MAX_GROUPS {
            g.apply(&Op::Group { id: format!("g{i}"), label: "x".into() }).unwrap();
        }
        assert!(g.apply(&Op::Group { id: "g_more".into(), label: "x".into() }).is_err());
    }

    #[test]
    fn highlight_marks_exactly_the_named_nodes() {
        let mut g = Graph::default();
        for l in [r#"{"node":{"id":"pay","label":"Payments"}}"#, r#"{"node":{"id":"orders","label":"Orders"}}"#, r#"{"node":{"id":"db","label":"Database","kind":"store"}}"#] {
            g.apply(&op(l)).unwrap();
        }
        let lit = |g: &Graph| g.nodes.iter().filter(|n| n.highlight).map(|n| n.id.clone()).collect::<Vec<_>>();
        assert!(g.apply(&op(r#"{"highlight":["pay"]}"#)).unwrap());
        assert_eq!(lit(&g), vec!["pay"]);
        assert!(!g.apply(&op(r#"{"highlight":["pay"]}"#)).unwrap());
        // a new highlight replaces the old one
        assert!(g.apply(&op(r#"{"highlight":["orders","db"]}"#)).unwrap());
        assert_eq!(lit(&g), vec!["orders", "db"]);
        // names not on the board keep what is there
        assert!(!g.apply(&op(r#"{"highlight":["ledger"]}"#)).unwrap());
        assert_eq!(lit(&g), vec!["orders", "db"]);
        // a second name for a drawn node is followed
        g.apply(&op(r#"{"node":{"id":"database","label":"Database"}}"#)).unwrap();
        assert!(g.apply(&op(r#"{"highlight":["database"]}"#)).unwrap());
        assert_eq!(lit(&g), vec!["db"]);
        // shown to the board and the model, and only when on
        let j = g.to_json();
        assert_eq!(j["nodes"][2]["highlight"], true);
        assert!(j["nodes"][0].get("highlight").is_none());
        assert_eq!(g.to_model_json()["nodes"][2]["highlight"], true);
        assert!(g.apply(&op(r#"{"highlight":[]}"#)).unwrap());
        assert!(lit(&g).is_empty());
    }
}
