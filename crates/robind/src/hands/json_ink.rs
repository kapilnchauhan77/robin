//! JSON task annotations use the Lines renderer and never enter the app-action dispatcher.
use super::{first_object_with_tail, pointer_point, send, Hands, Out, Outgoing, Rect, StepRec, ERR_IGNORED, MAX_ACTIONS};
use super::lines::{color_hex, INK_POINT_LIMIT, INK_TEXT_LIMIT};
use crate::lang::{Area, At, Cmd, Color, Shape, Where};
use crate::look::Screen;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

const KINDS: &[&str] = &["circle", "arrow", "box", "highlight", "note", "draw", "clear"];
const INVALID: &str = "invalid screen annotation";
const NO_PICTURE: &str = "annotation coordinates need the current screenshot";
const OUTSIDE: &str = "annotation coordinates are outside the screenshot";

/// A command created only by the strict annotation parser.
#[derive(Debug, Clone, PartialEq)]
pub struct Ink(Cmd);

impl Ink {
    pub fn kind(&self) -> &'static str {
        self.0.name()
    }
}

/// Probe the raw fields before the compatibility parser can choose another effect. Walk every
/// occurrence of a field so a later duplicate cannot hide an annotation in the parsed Value.
fn has_field(text: &str, key: &str, matches: impl Fn(&str) -> bool) -> bool {
    struct Probe<'a, F> {
        key: &'a str,
        matches: F,
    }
    impl<'de, F: Fn(&str) -> bool> Visitor<'de> for Probe<'_, F> {
        type Value = bool;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<bool, M::Error> {
            let mut found = false;
            while let Some((key, value)) = map.next_entry::<String, &'de RawValue>()? {
                found |= key == self.key && (self.matches)(value.get());
            }
            Ok(found)
        }
    }

    serde_json::Deserializer::from_str(text).deserialize_map(Probe { key, matches }).unwrap_or(false)
}

pub(super) fn in_reply(first: &str, mut rest: &str) -> bool {
    // Keep the single Value parse for ordinary replies without annotation words or JSON escapes.
    let candidate = |raw: &str| raw.contains(r"\u") || KINDS.iter().any(|&kind| raw.contains(kind));
    let is_ink = |raw: &str| has_field(raw, "action", |action| {
        has_field(action, "kind", |kind| serde_json::from_str::<String>(kind).is_ok_and(|kind| KINDS.contains(&kind.trim())))
    });
    if candidate(first) && is_ink(first) {
        return true;
    }
    if !candidate(rest) {
        return false;
    }
    while let Some((_, raw, tail)) = first_object_with_tail(rest) {
        if candidate(raw) && is_ink(raw) {
            return true;
        }
        rest = tail;
    }
    false
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    action: Annotation,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Annotation {
    Circle(ElementMark),
    Arrow(ElementMark),
    Box(BoxMark),
    Highlight(ElementMark),
    Note { el: String, text: String, color: Option<String> },
    Draw { points: Vec<[u32; 2]>, color: Option<String> },
    Clear {},
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ElementMark {
    el: String,
    label: Option<String>,
    color: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum BoxMark {
    Element(ElementMark),
    Area { x: u32, y: u32, w: u32, h: u32, label: Option<String>, color: Option<String> },
}

fn element(id: String) -> Result<At, &'static str> {
    if id.is_empty() || id.len() > 32 {
        return Err(INVALID);
    }
    Ok(At::El(id))
}

fn ink_text(text: String) -> Result<String, &'static str> {
    if text.chars().count() > INK_TEXT_LIMIT || text.trim().is_empty() {
        return Err(INVALID);
    }
    Ok(text)
}

fn ink_color(color: Option<String>) -> Result<Option<Color>, &'static str> {
    let color = color.map(Color);
    if color.as_ref().is_some_and(|color| color.0.len() > 16 || color_hex(color).is_none()) {
        return Err(INVALID);
    }
    Ok(color)
}

fn mark(shape: Shape, at: Where, label: Option<String>, color: Option<String>) -> Result<Cmd, &'static str> {
    Ok(Cmd::Mark { shape, at, text: label.map(ink_text).transpose()?, n: None, color: ink_color(color)? })
}

impl ElementMark {
    fn mark(self, shape: Shape) -> Result<Cmd, &'static str> {
        mark(shape, Where::At(element(self.el)?), self.label, self.color)
    }
}

pub(super) fn parse(text: &str) -> Result<Ink, &'static str> {
    if !text.trim_start().starts_with('{') || text.len() > 8192 {
        return Err(INVALID);
    }
    let reply: Reply = serde_json::from_str(text).map_err(|_| INVALID)?;
    let cmd = match reply.action {
        Annotation::Circle(at) => at.mark(Shape::Circle)?,
        Annotation::Arrow(at) => at.mark(Shape::Arrow)?,
        Annotation::Box(BoxMark::Element(at)) => at.mark(Shape::Box)?,
        Annotation::Box(BoxMark::Area { x, y, w, h, label, color }) => {
            mark(Shape::Box, Where::Area(Area(x, y, w, h)), label, color)?
        }
        Annotation::Highlight(at) => at.mark(Shape::Highlight)?,
        Annotation::Note { el, text, color } => {
            Cmd::Note { text: ink_text(text)?, at: Some(element(el)?), color: ink_color(color)? }
        }
        Annotation::Draw { points, color } => {
            if !(2..=INK_POINT_LIMIT).contains(&points.len()) {
                return Err(INVALID);
            }
            Cmd::Draw { points: points.into_iter().map(|[x, y]| (x, y)).collect(), color: ink_color(color)? }
        }
        Annotation::Clear {} => Cmd::Clear { what: None },
    };
    Ok(Ink(cmd))
}

fn valid_frame(r: Rect) -> bool {
    [r.x, r.y, r.x + r.w, r.y + r.h].into_iter().all(f64::is_finite)
        && r.x + r.w > r.x && r.y + r.h > r.y
}

fn in_display(r: Rect, display: Rect) -> bool {
    r.x >= display.x && r.y >= display.y && r.x + r.w <= display.x + display.w && r.y + r.h <= display.y + display.h
}

fn picture(sc: &Screen) -> Result<Rect, &'static str> {
    let display = sc.display.filter(|r| valid_frame(*r)).ok_or(NO_PICTURE)?;
    let frame = sc.crop.unwrap_or(display);
    if sc.image_b64.as_deref().is_none_or(str::is_empty) || !sc.width.is_finite() || !sc.height.is_finite()
        || sc.width < 1.0 || sc.height < 1.0 || !valid_frame(frame) || !in_display(frame, display)
    {
        return Err(NO_PICTURE);
    }
    Ok(frame)
}

impl Hands {
    fn ink_output(&mut self, ink: &Ink) -> Result<Outgoing, &'static str> {
        let t = self.task.as_ref().unwrap();
        let sc = t.screen.as_ref().ok_or("there is no screen to draw on")?;
        let mut area_frame = None;
        match &ink.0 {
            Cmd::Mark { at: Where::At(At::El(el)), .. } | Cmd::Note { at: Some(At::El(el)), .. } => {
                let element = t.element(el).ok_or("the annotation target is missing")?;
                let d = sc.display.filter(|r| valid_frame(*r)).ok_or("there is no display to draw on")?;
                let r = element.frame;
                if !valid_frame(r) || r.x >= d.x + d.w || r.y >= d.y + d.h || r.x + r.w <= d.x || r.y + r.h <= d.y {
                    return Err("the annotation target is outside the display");
                }
            }
            Cmd::Mark { at: Where::Area(Area(x, y, w, h)), .. } => {
                let frame = picture(sc)?;
                let (x, y, w, h) = (f64::from(*x), f64::from(*y), f64::from(*w), f64::from(*h));
                if w <= 0.0 || h <= 0.0 || x + w > sc.width || y + h > sc.height {
                    return Err(OUTSIDE);
                }
                area_frame = Some(frame);
            }
            Cmd::Draw { points, .. } => {
                let frame = picture(sc)?;
                if points.iter().any(|&(x, y)| pointer_point(sc, frame, f64::from(x), f64::from(y)).is_none()) {
                    return Err(OUTSIDE);
                }
            }
            Cmd::Clear { what: None } => return Ok(Outgoing::ClearInk),
            _ => return Err(INVALID),
        }
        let marks = self.ink_marks(&ink.0)?;
        if let Some(frame) = area_frame {
            let m = &marks[0];
            let r = Rect { x: m.x, y: m.y, w: m.w, h: m.h };
            if !valid_frame(r) || !in_display(r, frame) {
                return Err(OUTSIDE);
            }
        }
        Ok(self.ink_message(marks))
    }

    pub(super) fn on_ink(&mut self, now: f64, ink: Ink, out: &mut Vec<Out>) {
        let t = self.task.as_ref().unwrap();
        if t.ln.on {
            return;
        }
        if now >= t.deadline.min(t.budget_end) {
            out.extend(self.tick(now));
            return;
        }
        let seen = t.screen.as_ref().and_then(|sc| sc.front_app.as_deref());
        if self.ignored(self.front_app.as_deref()) || self.ignored(seen) {
            return self.end(now, "stopped", "ignored_app", Some((ERR_IGNORED, false)), out);
        }
        if t.front_moved || matches!((seen, self.front_app.as_deref()), (Some(a), Some(b)) if a != b) {
            return self.look(now, out);
        }
        if t.actions >= MAX_ACTIONS {
            let text = format!("I couldn’t finish in {MAX_ACTIONS} steps.");
            return self.end(now, "failed", "limit", Some((&text, true)), out);
        }
        let message = match self.ink_output(&ink) {
            Ok(message) => message,
            Err(reason) => return self.bad_answer(now, reason, out),
        };
        let t = self.task.as_mut().unwrap();
        t.bad = 0;
        t.actions += 1;
        t.nudges = 0;
        t.first_action.get_or_insert(now);
        t.steps.push(StepRec {
            kind: ink.kind(), label: String::new(), text: None, body_edit: None, ok: true,
            unknown: false, harmless: true, error: None, delivers: false,
        });
        send(out, message);
        self.look(now, out);
    }
}
