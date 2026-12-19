//! The diagram as a graph, and the operations the model sends to change it. No coordinates: the board lays it out.
//!
//! Op lines (one JSON object per line):
//! `{"node":{"id":"api","label":"API","kind":"box","group":"backend"}}` add a node, or change the given fields of one
//! `{"del":"api"}` remove a node and its edges
//! `{"edge":{"from":"web","to":"api","label":"calls"}}` add an edge, or change its label
//! `{"unedge":{"from":"web","to":"api"}}` remove an edge
//! `{"group":{"id":"backend","label":"Backend"}}` add or rename a group
//! `{"skip":true}` nothing to draw
use serde::Serialize;
use serde_json::{json, Value};

pub const MAX_NODES: usize = 80;
pub const MAX_EDGES: usize = 160;
pub const MAX_GROUPS: usize = 16;
const MAX_ID: usize = 40;
const MAX_LABEL: usize = 48;
const MAX_WAITING: usize = 30;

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

#[derive(Debug, Default, Clone)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub groups: Vec<Group>,
    /// Edges whose ends do not exist yet. Added when both ends appear.
    waiting: Vec<Edge>,
    /// Increases on every change.
    pub rev: u64,
}

impl Graph {
    fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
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
            Op::Skip => Ok(false),
            Op::Node { id, label, kind, group } => {
                let mut changed = false;
                if let Some(Some(g)) = group {
                    changed |= self.ensure_group(g)?;
                }
                if let Some(n) = self.node_mut(id) {
                    if let Some(l) = label {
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
                    label: label.clone().unwrap_or_else(|| title(id)),
                    kind: kind.unwrap_or(Kind::Box),
                    group: group.clone().flatten(),
                });
                self.release_waiting();
                Ok(true)
            }
            Op::Del { id } => {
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
                if from == to {
                    return Err("edge to itself".into());
                }
                if let Some(e) = self.edges.iter_mut().find(|e| e.from == *from && e.to == *to) {
                    if label.is_some() && e.label != *label {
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
        }
    }

    fn release_waiting(&mut self) {
        let (ready, keep): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.waiting).into_iter().partition(|e| self.has_node(&e.from) && self.has_node(&e.to));
        self.waiting = keep;
        for e in ready {
            if self.edges.len() < MAX_EDGES && !self.edges.iter().any(|x| x.from == e.from && x.to == e.to) {
                self.edges.push(e);
            }
        }
    }

    /// What the board draws and what a new model session is seeded with.
    pub fn to_json(&self) -> Value {
        json!({ "nodes": self.nodes, "edges": self.edges, "groups": self.groups })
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
}
