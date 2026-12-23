//! The diagram as a graph, and the operations the model sends to change it. No coordinates: the board lays it out.
//!
//! Op lines (one JSON object per line):
//! `{"node":{"id":"api","label":"API","kind":"box","group":"backend"}}` add a node, or change the given fields of one
//! `{"del":"api"}` remove a node and its edges
//! `{"edge":{"from":"web","to":"api","label":"calls"}}` add an edge, or change its label
//! `{"unedge":{"from":"web","to":"api"}}` remove an edge
//! `{"group":{"id":"backend","label":"Backend"}}` add or rename a group
//! `{"highlight":["api","db"]}` highlight exactly these nodes (`[]` removes the highlight)
//! `{"title":"Photo Sharing App"}` the name of the whole system (drawn as the board's title, never as a node)
//! `{"skip":true}` nothing to draw
//!
//! The graph also keeps the diagram clean whatever the model sends: a new node that names the same thing as an
//! existing one (or as the title) is folded into it, and changes the user made on the board win over the model's.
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
    /// Asked for ("Robin, highlight Payments"): drawn in a highlight colour until another highlight replaces it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub highlight: bool,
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
    pub label: String,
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

fn label_words(label: &str) -> Vec<String> {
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
fn same_words(a: &str, b: &str) -> bool {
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

/// True when a node label names the whole subject: the title itself, give or take generic words ("Photo Sharing" for
/// "Photo Sharing App"). Parts whose names the title repeats stay nodes: "Lake House" in "Lake House Trip", "Mobile
/// App" in "Mobile App Architecture".
pub fn names_title(label: &str, title: &str) -> bool {
    same_thing(label, title)
}

/// A change the user made to one of Robin's shapes on the board.
#[derive(Debug, Clone, PartialEq)]
pub enum UserEdit {
    Moved { id: String, x: f64, y: f64 },
    Renamed { id: String, label: String },
    Deleted { id: String },
    EdgeDeleted { from: String, to: String },
    /// The user undid the deletion of the arrow.
    EdgeRestored { from: String, to: String },
    /// `None`: the label was removed.
    EdgeLabelled { from: String, to: String, label: Option<String> },
    Titled { label: String },
}

/// What the user did by hand to an arrow.
#[derive(Debug, Clone)]
enum HandEdge {
    /// The model's labels no longer apply.
    Labelled,
    /// The model may not bring it back. Kept as it was, for an undo.
    Deleted { label: Option<String>, labelled: bool },
}

#[derive(Debug, Default, Clone)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub groups: Vec<Group>,
    pub title: Option<String>,
    /// Edges whose ends do not exist yet. Added when both ends appear.
    waiting: Vec<Edge>,
    /// Ids the model used for something already drawn -> the id it is drawn under. "" means the title.
    alias: HashMap<String, String>,
    /// Nodes the user deleted on the board: the model may not bring them back.
    user_deleted: HashSet<String>,
    /// Arrows (from, to) the user deleted or relabelled on the board.
    user_edges: HashMap<(String, String), HandEdge>,
    /// The user edited the title on the board: the model's titles no longer apply.
    user_title: bool,
    /// Increases on every change.
    pub rev: u64,
}

impl Graph {
    /// The id a node is drawn under, or `None` if the model's id stands for the title (not a node).
    fn resolve(&self, id: &str) -> Option<String> {
        match self.alias.get(id) {
            Some(a) if a.is_empty() => None,
            Some(a) => Some(a.clone()),
            None => Some(id.to_string()),
        }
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
            Op::Node { id, .. } => {
                if let Some(id) = self.resolve(id) {
                    self.user_deleted.remove(&id);
                }
            }
            Op::Edge { from, to, .. } => {
                if let (Some(from), Some(to)) = (self.resolve(from), self.resolve(to)) {
                    self.user_edges.remove(&(from, to));
                }
            }
            Op::Title { .. } => self.user_title = false,
            _ => {}
        }
    }

    pub fn has_node(&self, id: &str) -> bool {
        self.nodes.iter().any(|n| n.id == id)
    }

    fn ensure_group(&mut self, id: &str) -> Result<bool, String> {
        if self.groups.iter().any(|g| g.id == id) {
            return Ok(false);
        }
        if self.groups.len() >= MAX_GROUPS {
            return Err("too many groups".into());
        }
        self.groups.push(Group { id: id.into(), label: title(id) });
        Ok(true)
    }

    /// Applies one op. `Ok(true)` when the graph changed (and `rev` went up).
    pub fn apply(&mut self, op: &Op) -> Result<bool, String> {
        let changed = self.apply_inner(op)?;
        if changed {
            self.rev += 1;
        }
        Ok(changed)
    }

    fn apply_inner(&mut self, op: &Op) -> Result<bool, String> {
        match op {
            Op::End | Op::Elsewhere | Op::Skip => Ok(false),
            Op::Node { id, label, kind, group } => {
                let Some(mut id) = self.resolve(id) else { return Ok(false) };
                if self.user_deleted.contains(&id) {
                    return Ok(false);
                }
                let mut label = label.as_ref();
                if !self.has_node(&id) {
                    let l = label.cloned().unwrap_or_else(|| title(&id));
                    if self.title.as_deref().is_some_and(|t| names_title(&l, t)) {
                        // The system as a whole is the title, not a node.
                        self.alias.insert(id, String::new());
                        return Ok(false);
                    }
                    // "User" (a person) and "User Service" (a box) are two things: a different kind folds only under
                    // the same name.
                    let same = |n: &&Node| same_thing(&n.label, &l) && (kind.is_none_or(|k| k == n.kind) || same_words(&n.label, &l));
                    let exact = |n: &&Node| same(n) && same_words(&n.label, &l);
                    if let Some(n) = self.nodes.iter().find(exact).or_else(|| self.nodes.iter().find(same)) {
                        // A second name for something already drawn: changes go to that node.
                        let to = n.id.clone();
                        self.alias.insert(id, to.clone());
                        id = to;
                        label = None; // keep the name it was drawn with
                    }
                }
                let id = &id;
                let mut changed = false;
                if let Some(Some(g)) = group {
                    changed |= self.ensure_group(g)?;
                }
                if let Some(n) = self.node_mut(id) {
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
                    return Ok(changed);
                }
                if self.nodes.len() >= MAX_NODES {
                    return Err("too many nodes".into());
                }
                self.nodes.push(Node {
                    id: id.clone(),
                    label: label.cloned().unwrap_or_else(|| title(id)),
                    kind: kind.unwrap_or(Kind::Box),
                    group: group.clone().flatten(),
                    pin: None,
                    user_label: false,
                    highlight: false,
                });
                self.release_waiting();
                Ok(true)
            }
            Op::Del { id } => {
                let Some(id) = self.resolve(id) else { return Ok(false) };
                let id = &id;
                let before = self.nodes.len();
                self.nodes.retain(|n| n.id != *id);
                if self.nodes.len() == before {
                    return Ok(false);
                }
                self.edges.retain(|e| e.from != *id && e.to != *id);
                self.waiting.retain(|e| e.from != *id && e.to != *id);
                Ok(true)
            }
            Op::Edge { from, to, label } => {
                let (Some(from), Some(to)) = (self.resolve(from), self.resolve(to)) else { return Ok(false) };
                let (from, to) = (&from, &to);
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
                if !self.has_node(from) || !self.has_node(to) {
                    self.waiting.retain(|e| !(e.from == *from && e.to == *to));
                    if self.waiting.len() < MAX_WAITING {
                        self.waiting.push(edge);
                    }
                    return Ok(false);
                }
                if self.edges.len() >= MAX_EDGES {
                    return Err("too many edges".into());
                }
                self.edges.push(edge);
                Ok(true)
            }
            Op::Unedge { from, to } => {
                let (Some(from), Some(to)) = (self.resolve(from), self.resolve(to)) else { return Ok(false) };
                let (from, to) = (&from, &to);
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
                if let Some(g) = self.groups.iter_mut().find(|g| g.id == *id) {
                    if g.label == *label {
                        return Ok(false);
                    }
                    g.label = label.clone();
                    return Ok(true);
                }
                if self.groups.len() >= MAX_GROUPS {
                    return Err("too many groups".into());
                }
                self.groups.push(Group { id: id.clone(), label: label.clone() });
                Ok(true)
            }
            Op::Highlight { ids } => {
                let want: HashSet<String> = ids.iter().filter_map(|id| self.resolve(id)).filter(|id| self.has_node(id)).collect();
                if !ids.is_empty() && want.is_empty() {
                    // Only names of things not on the board: keep the highlight that is there.
                    return Ok(false);
                }
                let mut changed = false;
                for n in &mut self.nodes {
                    let on = want.contains(&n.id);
                    changed |= n.highlight != on;
                    n.highlight = on;
                }
                Ok(changed)
            }
            Op::Title { label } => {
                if self.user_title || self.title.as_deref() == Some(label.as_str()) {
                    return Ok(false);
                }
                self.set_title(label);
                // A node drawn earlier for the whole system goes: the title names it now.
                let gone: Vec<String> = self.nodes.iter().filter(|n| !n.user_label && names_title(&n.label, label)).map(|n| n.id.clone()).collect();
                for id in gone {
                    self.nodes.retain(|n| n.id != id);
                    self.edges.retain(|e| e.from != id && e.to != id);
                    self.alias.insert(id, String::new());
                }
                Ok(true)
            }
        }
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
                None
            }
            UserEdit::Renamed { id, label } => {
                let label = clean_label(label)?;
                let n = self.node_mut(id)?;
                if n.label == label {
                    return None;
                }
                n.label = label.clone();
                n.user_label = true;
                Some(format!("The user renamed {id} to \"{label}\" on the board."))
            }
            UserEdit::Deleted { id } => {
                let label = self.nodes.iter().find(|n| n.id == *id)?.label.clone();
                self.nodes.retain(|n| n.id != *id);
                self.edges.retain(|e| e.from != *id && e.to != *id);
                self.user_deleted.insert(id.clone());
                Some(format!("The user deleted {id} (\"{label}\") from the board. Do not draw it again unless somebody asks you for it."))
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
                if self.title.as_ref() == Some(&label) {
                    return None;
                }
                self.set_title(&label);
                self.user_title = true;
                Some(format!("The user changed the title to \"{label}\" on the board."))
            }
        };
        self.rev += 1;
        note
    }

    fn set_title(&mut self, label: &str) {
        self.title = Some(label.to_string());
        // What stood for the old title is a part like any other now.
        self.alias.retain(|_, to| !to.is_empty());
    }

    fn release_waiting(&mut self) {
        let waiting: Vec<Edge> = std::mem::take(&mut self.waiting)
            .into_iter()
            .filter_map(|e| Some(Edge { from: self.resolve(&e.from)?, to: self.resolve(&e.to)?, label: e.label }))
            .filter(|e| e.from != e.to)
            .collect();
        let (ready, keep): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|e| self.has_node(&e.from) && self.has_node(&e.to));
        self.waiting = keep;
        for e in ready {
            if self.edges.len() < MAX_EDGES && !self.edges.iter().any(|x| x.from == e.from && x.to == e.to) {
                self.edges.push(e);
            }
        }
    }

    /// What the board draws and what a new model session is seeded with.
    pub fn to_json(&self) -> Value {
        json!({ "title": self.title, "nodes": self.nodes, "edges": self.edges, "groups": self.groups })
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
        if self.title.is_none() {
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
    fn near_duplicates_and_title() {
        assert!(same_thing("Redis", "Redis Cache"));
        assert!(same_thing("Postgres DB", "Postgres Database"));
        assert!(same_thing("Upload Service", "upload"));
        assert!(same_thing("Thumbnails", "Thumbnail"));
        assert!(!same_thing("API", "API Gateway"));
        assert!(!same_thing("Thumbnail Worker", "Thumbnails Bucket"));
        assert!(!same_thing("Mobile App", "App"));
        assert!(!same_thing("Database", "Postgres Database"));
        assert!(names_title("Shop Checkout", "Shop Checkout Service"));
        assert!(!names_title("Checkout Service", "Shop Checkout Service"));
        assert!(!names_title("Lake House", "Lake House Trip"));
        assert!(!names_title("Mobile App", "Mobile App Architecture"));
        assert!(!names_title("Checkout", "Shop Checkout Service"));
        assert!(!names_title("Payment Service", "Shop Checkout Service"));

        let mut g = Graph::default();
        g.apply(&op(r#"{"node":{"id":"app","label":"Photo Sharing App"}}"#)).unwrap();
        g.apply(&op(r#"{"node":{"id":"redis","label":"Redis Cache","kind":"store"}}"#)).unwrap();
        g.apply(&op(r#"{"node":{"id":"api","label":"API"}}"#)).unwrap();
        // the model names the cache again under a new id: folded into the existing node, arrows follow
        assert!(!g.apply(&op(r#"{"node":{"id":"cache","label":"Redis"}}"#)).unwrap());
        assert!(g.apply(&op(r#"{"edge":{"from":"cache","to":"api"}}"#)).unwrap());
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.edges[0].from, "redis");
        // the title replaces the node drawn for the whole system, and the model cannot draw it again
        g.apply(&op(r#"{"edge":{"from":"app","to":"api"}}"#)).unwrap();
        assert!(g.apply(&op(r#"{"title":"Photo Sharing App"}"#)).unwrap());
        assert!(!g.has_node("app"));
        assert_eq!(g.edges.len(), 1);
        assert!(!g.apply(&op(r#"{"node":{"id":"app","label":"Photo Sharing App"}}"#)).unwrap());
        assert!(!g.apply(&op(r#"{"edge":{"from":"user","to":"app"}}"#)).unwrap());
        assert_eq!(g.to_json()["title"], "Photo Sharing App");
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
    fn a_node_hidden_as_the_title_can_be_drawn_after_a_rename() {
        let mut g = Graph::default();
        g.apply(&op(r#"{"title":"Checkout"}"#)).unwrap();
        let n = op(r#"{"node":{"id":"checkout","label":"Checkout Service"}}"#);
        assert!(!g.apply(&n).unwrap());
        let mut by_hand = g.clone();
        g.apply(&op(r#"{"title":"Order Flow"}"#)).unwrap();
        assert!(g.apply(&n).unwrap());
        by_hand.user_edit(&UserEdit::Titled { label: "Order Flow".into() }).unwrap();
        assert!(by_hand.apply(&n).unwrap());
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