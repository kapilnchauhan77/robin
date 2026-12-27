//! Offline listing body sizes and raster areas for a synthetic Mail draft.
use robind::listing::{self, Px};
use robind::look::{Element, Rect, Screen};
use serde_json::json;

pub fn run() {
    let screens = mail_frames();
    let mut prior = None;
    let mut since_full = 0;
    let (mut full_bytes, mut lines_bytes, mut display_pixels, mut window_pixels) = (0, 0, 0, 0);

    for (index, screen) in screens.iter().enumerate() {
        // Compare UTF-8 listing bodies for an image-free Lines turn. The crop is a separate geometry measurement.
        let full = listing::full(screen, None);
        let delta = prior.and_then(|old| listing::changes(old, screen, None, since_full));
        let sent = delta.as_ref().unwrap_or(&full);
        let display = Px { width: screen.width, height: screen.height, frame: screen.display.unwrap() };
        let window = display.rect(screen.window_frame.unwrap());
        let display_area = display.width as u64 * display.height as u64;
        let window_area = window.w as u64 * window.h as u64;

        super::print(&json!({
            "kind": "frame", "mode": "synthetic_offline", "step": index + 1,
            "lines_listing": if delta.is_some() { "changes" } else { "full" },
            "full_listing_bytes": full.len(), "lines_listing_bytes": sent.len(),
            "display_pixels": display_area, "window_pixels": window_area,
        }));
        full_bytes += full.len();
        lines_bytes += sent.len();
        display_pixels += display_area;
        window_pixels += window_area;
        prior = Some(screen);
        since_full = if delta.is_some() { since_full + 1 } else { 0 };
    }

    super::print(&json!({
        "kind": "frame_total", "mode": "synthetic_offline", "steps": screens.len(),
        "full_listing_bytes": full_bytes, "lines_listing_bytes": lines_bytes,
        "display_pixels": display_pixels, "window_pixels": window_pixels,
    }));
}

fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect { x, y, w, h }
}

fn element(id: &str, role: &str, label: &str, frame: [f64; 4]) -> Element {
    Element { id: id.into(), role: role.into(), label: label.into(), frame: rect(frame), enabled: true, ..Element::default() }
}

fn mail_frames() -> [Screen; 7] {
    let inbox = Screen {
        task: Some("offline-draft".into()),
        pid: Some(1001),
        window: Some(1),
        front_app: Some("Mail".into()),
        window_title: Some("Inbox".into()),
        width: 2880.0,
        height: 1800.0,
        display: Some(rect([0.0, 0.0, 1440.0, 900.0])),
        window_frame: Some(rect([160.0, 90.0, 1120.0, 720.0])),
        elements: vec![
            element("e1", "AXButton", "New Message", [220.0, 110.0, 32.0, 28.0]),
            element("e2", "AXSearchField", "Search", [950.0, 110.0, 260.0, 28.0]),
            element("e3", "AXRow", "Inbox", [185.0, 155.0, 170.0, 30.0]),
            element("e4", "AXRow", "Drafts", [185.0, 185.0, 170.0, 30.0]),
            element("e5", "AXRow", "Sent", [185.0, 215.0, 170.0, 30.0]),
            element("e6", "AXRow", "Workshop schedule", [365.0, 155.0, 280.0, 56.0]),
            element("e7", "AXRow", "Room booking", [365.0, 211.0, 280.0, 56.0]),
            element("e8", "AXRow", "Supply request", [365.0, 267.0, 280.0, 56.0]),
        ],
        ..Screen::default()
    };
    let mut selected = inbox.clone();
    selected.elements[5].selected = true;
    selected.elements.push(element("e9", "AXButton", "Reply", [675.0, 110.0, 32.0, 28.0]));

    // Open the inline editor, then detach it. It keeps the title and list on the detach transition.
    let mut reply = selected.clone();
    let mut body = element("e10", "AXTextArea", "Reply body", [685.0, 330.0, 475.0, 275.0]);
    body.focused = true;
    reply.elements.push(body);

    let mut detached = reply.clone();
    detached.window = Some(2);
    detached.window_frame = Some(rect([180.0, 100.0, 1060.0, 650.0]));

    let mut typed = detached.clone();
    typed.elements.last_mut().unwrap().value = Some("Café at noon works for me.".into());

    let mut attached = typed.clone();
    attached.elements.push(element("e11", "AXButton", "Schedule.pdf", [685.0, 610.0, 160.0, 30.0]));

    let mut saved = attached.clone();
    saved.elements.push(element("e12", "AXStaticText", "Draft saved", [685.0, 645.0, 160.0, 30.0]));

    [inbox, selected, reply, detached, typed, attached, saved]
}
