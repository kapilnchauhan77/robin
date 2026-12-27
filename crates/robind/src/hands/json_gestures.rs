//! The default one-action JSON reply and the gestures it can name: button, count, modifiers and an exact scroll in lines.
//! Every case goes in through `on_model_done` with a fake planner and a simulated window, and is read off what the app
//! would be sent. No application, model or keyboard is involved.
use super::*;

fn hands() -> Hands {
    Hands::new(AppIndex::from_entries(vec![AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes"))]))
}

fn el(id: &str, role: &str, label: &str, x: f64, y: f64) -> Element {
    Element { id: id.into(), role: role.into(), label: label.into(), frame: Rect { x, y, w: 60.0, h: 20.0 }, enabled: true, ..Default::default() }
}

/// A 1280x800 picture of a 640x400-point display at (100, 0): 2 pixels per point.
fn screen(id: &str, els: Vec<Element>) -> Screen {
    Screen {
        id: id.into(), image_b64: Some("QUJD".into()), width: 1280.0, height: 800.0,
        display: Some(Rect { x: 100.0, y: 0.0, w: 640.0, h: 400.0 }), scale: 2.0, front_app: Some("Mail".into()),
        elements: els, snapshot: Some("s1".into()), window_title: Some("New Message".into()), ..Default::default()
    }
}

/// Send at (110,10), Bold at (200,10), Delete at (300,10), the body and a search field. Bold's middle is pixel (260,40).
fn els() -> Vec<Element> {
    let mut body = el("e3", "AXTextArea", "Body", 100.0, 100.0);
    body.focused = true;
    vec![el("e1", "AXButton", "Send", 110.0, 10.0), el("e2", "AXButton", "Bold", 200.0, 10.0), body, el("e4", "AXSearchField", "Search", 400.0, 10.0), el("e5", "AXButton", "Delete", 300.0, 10.0)]
}

fn sends(o: &[Out]) -> Vec<&Outgoing> {
    o.iter().filter_map(|x| if let Out::Send(m) = x { Some(m) } else { None }).collect()
}

fn capture(o: &[Out]) -> String {
    sends(o).iter().find_map(|m| if let Outgoing::CaptureScreen { id, ax: true, .. } = m { Some(id.clone()) } else { None }).expect("capture")
}

/// What the app was sent to do.
fn act(o: &[Out]) -> Option<Value> {
    sends(o).iter().find_map(|m| if let Outgoing::Act { action, .. } = m { Some(action.clone()) } else { None })
}

fn card(o: &[Out]) -> Option<String> {
    sends(o).iter().find_map(|m| if let Outgoing::ChoiceCard { text, .. } = m { Some(text.clone()) } else { None })
}

/// A task on a fresh look, answered with `answer`.
fn reply(answer: &str) -> (Hands, Vec<Out>) {
    reply_on(els(), answer)
}

fn reply_on(els: Vec<Element>, answer: &str) -> (Hands, Vec<Out>) {
    let mut h = hands();
    let o = h.on_hook(0.0, &Hook::Start { utt: 1, goal: "type hello".into(), speech_end: None, trust: Default::default() });
    h.on_screen(10.0, &screen(&capture(&o), els));
    let j = h.take_jobs().pop().expect("a plan job");
    let o = h.on_model_done(20.0, &j.id, j.attempt, Ok(answer.into()));
    (h, o)
}

fn click(extra: &str) -> String {
    format!(r#"{{"action":{{"kind":"click","x":260,"y":40,"el":"e2"{extra}}}}}"#)
}

/// What the app gets for an answer that goes through without a card.
fn sent(answer: &str) -> Value {
    let (_, o) = reply(answer);
    assert!(card(&o).is_none(), "no card for {answer}");
    act(&o).unwrap_or_else(|| panic!("nothing was sent for {answer}"))
}

/// The answer asks first. Returns what the app is sent after the user says yes.
fn sent_after_ok(answer: &str) -> Value {
    let (mut h, o) = reply(answer);
    assert!(act(&o).is_none() && card(&o).is_some(), "nothing runs before the OK: {answer}");
    act(&h.on_hook(30.0, &Hook::Approve)).expect("the approved action")
}

/// An answer that is not one action: nothing reaches the app, no card is shown and the planner is asked again.
fn is_refused(answer: &str) {
    assert!(parse_answer(answer).is_err(), "parsed: {answer}");
    let (mut h, o) = reply(answer);
    assert!(act(&o).is_none() && card(&o).is_none(), "something went out for {answer}");
    assert!(!h.take_jobs().is_empty(), "the planner is asked again after {answer}");
}

#[test]
fn a_named_click_keeps_its_button_count_and_modifiers() {
    for (extra, button, count, mods) in [
        (r#","button":"right""#, "right", 1, vec![]),
        (r#","button":"middle""#, "middle", 1, vec![]),
        (r#","count":2"#, "left", 2, vec![]),
        (r#","count":3,"button":"left""#, "left", 3, vec![]),
        (r#","mods":["cmd"]"#, "left", 1, vec!["cmd"]),
        (r#","mods":["Command","SHIFT","cmd"]"#, "left", 1, vec!["cmd", "shift"]),
        (r#","button":"right","mods":["alt","ctrl","fn"]"#, "right", 1, vec!["alt", "ctrl", "fn"]),
        (r#","count":2,"mods":["cmd"]"#, "left", 2, vec!["cmd"]),
    ] {
        let a = sent(&click(extra));
        assert_eq!(
            (a["kind"].as_str(), a["button"].as_str(), a["count"].as_u64(), &a["mods"], a["el"].as_str()),
            (Some("click"), Some(button), Some(count), &json!(mods), Some("e2")),
            "{extra}"
        );
        assert_eq!((a["x"].as_f64(), a["y"].as_f64()), (Some(230.0), Some(20.0)), "the point is where the model put it: {extra}");
    }
}

#[test]
fn an_element_alone_can_be_right_clicked_and_a_missing_target_is_never_a_corner() {
    let a = sent(r#"{"action":{"kind":"click","el":"e2","button":"right"}}"#);
    assert_eq!((a["kind"].as_str(), a["button"].as_str(), a["el"].as_str()), (Some("click"), Some("right"), Some("e2")));
    assert!(a["x"].is_null() && a["y"].is_null(), "no coordinates were made up");
    for bad in [
        r#"{"action":{"kind":"click","button":"right"}}"#,
        r#"{"action":{"kind":"click","count":2}}"#,
        r#"{"action":{"kind":"click","el":"e2"}}"#,
        r#"{"action":{"kind":"click","x":260,"button":"right"}}"#,
        r#"{"action":{"kind":"click","y":40,"mods":["cmd"]}}"#,
    ] {
        is_refused(bad);
    }
}

#[test]
fn a_plain_click_is_what_it_was() {
    for extra in ["", r#","button":"left","count":1,"mods":[]"#, r#","button":null,"count":null,"mods":null"#] {
        let a = sent(&click(extra));
        assert_eq!(a["kind"], "click", "{extra}");
        assert!(a.get("button").is_none() && a.get("count").is_none() && a.get("mods").is_none(), "the old wire: {extra}");
        assert_eq!((a["x"].as_f64(), a["y"].as_f64(), a["el"].as_str()), (Some(230.0), Some(20.0), Some("e2")));
    }
    let press = sent(r#"{"action":{"kind":"press","el":"e2"}}"#);
    assert_eq!((press["kind"].as_str(), press["el"].as_str()), (Some("press"), Some("e2")));
}

#[test]
fn a_right_click_asks_when_it_names_no_element_and_keeps_its_gesture_through_the_ok() {
    // (900, 500) px is (550, 250) points: nothing is listed there.
    let a = sent_after_ok(r#"{"action":{"kind":"click","x":900,"y":500,"button":"right"}}"#);
    assert_eq!((a["button"].as_str(), a["count"].as_u64()), (Some("right"), Some(1)));
    assert_eq!((a["x"].as_f64(), a["y"].as_f64()), (Some(550.0), Some(250.0)));
    assert!(a["el"].is_null(), "it stays a click at that point");
    // Over Bold (260, 40) px by the point alone: a plain click needs no OK there, a right click that opens its menu does.
    sent(r#"{"action":{"kind":"click","x":260,"y":40}}"#);
    let a = sent_after_ok(r#"{"action":{"kind":"click","x":260,"y":40,"button":"right"}}"#);
    assert_eq!((a["button"].as_str(), a["under"].as_str(), a["el"].is_null()), (Some("right"), Some("e2"), true));
    assert_eq!((a["x"].as_f64(), a["y"].as_f64()), (Some(230.0), Some(20.0)));
}

#[test]
fn a_gesture_on_send_or_delete_waits_for_the_ok_and_arrives_as_judged() {
    for (id, mods, count) in [("e1", r#","mods":["cmd"]"#, 1), ("e1", r#","count":2"#, 2), ("e5", r#","button":"right""#, 1), ("e5", r#","count":2,"mods":["alt"]"#, 2)] {
        let answer = format!(r#"{{"action":{{"kind":"click","el":"{id}"{mods}}}}}"#);
        let (mut h, o) = reply(&answer);
        let text = card(&o).unwrap_or_else(|| panic!("no card for {answer}"));
        assert!(act(&o).is_none(), "nothing runs before the OK: {answer}");
        assert!(text.starts_with(if id == "e1" { "Press Send" } else { "Press Delete" }), "{text}");
        let a = act(&h.on_hook(30.0, &Hook::Approve)).expect("approved");
        assert_eq!((a["el"].as_str(), a["count"].as_u64()), (Some(id), Some(count)), "{answer}");
        assert!(a["mods"].is_array() && a["button"].is_string(), "{answer}");
        // A no sends nothing.
        let (mut h, _) = reply(&answer);
        assert!(act(&h.on_hook(30.0, &Hook::Deny)).is_none());
    }
}

#[test]
fn a_right_click_asks_when_the_target_has_no_name() {
    let mut nameless = els();
    nameless.push(el("e6", "AXButton", "", 500.0, 100.0));
    let (mut h, o) = reply_on(nameless, r#"{"action":{"kind":"click","el":"e6","button":"right"}}"#);
    assert!(act(&o).is_none() && card(&o).is_some());
    let a = act(&h.on_hook(30.0, &Hook::Approve)).unwrap();
    assert_eq!((a["el"].as_str(), a["button"].as_str()), (Some("e6"), Some("right")));
}

#[test]
fn an_approved_scroll_keeps_its_lines() {
    // rules.md may ask first even for a scroll: the OK is for those lines, not for a scroll of the old kind.
    let mut h = hands();
    h.set_context(Arc::new(Rules::parse("## Ask first\n- scroll\n")), Arc::new(Me::default()));
    let o = h.on_hook(0.0, &Hook::Start { utt: 1, goal: "type hello".into(), speech_end: None, trust: Default::default() });
    h.on_screen(10.0, &screen(&capture(&o), els()));
    let j = h.take_jobs().pop().unwrap();
    let o = h.on_model_done(20.0, &j.id, j.attempt, Ok(r#"{"action":{"kind":"scroll","dir":"down","lines":7}}"#.into()));
    assert!(act(&o).is_none() && card(&o).is_some(), "the rule asks first");
    let a = act(&h.on_hook(30.0, &Hook::Approve)).expect("approved");
    assert_eq!((a["lines"].as_u64(), a["amount"].as_u64(), a["dir"].as_str()), (Some(7), Some(7), Some("down")));
}

#[test]
fn a_stale_target_is_refused_with_its_gesture() {
    let (mut h, o) = reply(r#"{"action":{"kind":"click","el":"e99","count":2}}"#);
    assert!(act(&o).is_none() && card(&o).is_none());
    assert!(!h.take_jobs().is_empty(), "asked again on a new look");
}

#[test]
fn a_click_variant_that_is_not_understood_is_never_a_plain_click() {
    for extra in [
        r#","button":"rigth""#, r#","button":"""#, r#","button":" ""#, r#","button":1"#, r#","button":true"#, r#","button":["right"]"#, r#","button":"primary""#,
        r#","count":0"#, r#","count":4"#, r#","count":-1"#, r#","count":2.5"#, r#","count":"2""#, r#","count":true"#, r#","count":[2]"#,
        r#","mods":"cmd""#, r#","mods":["hyper"]"#, r#","mods":[""]"#, r#","mods":[1]"#, r#","mods":["cmd",null]"#, r#","mods":{"cmd":true}"#, r#","mods":true"#,
        r#","button":"right","count":2"#, r#","button":"middle","count":3"#,
        r#","clicks":2"#, r#","click_count":2"#, r#","modifiers":["cmd"]"#, r#","modifier":"cmd""#, r#","double":true"#, r#","right":true"#,
    ] {
        is_refused(&click(extra));
    }
}

#[test]
fn a_gesture_on_another_action_does_not_become_that_action() {
    for answer in [
        r#"{"action":{"kind":"press","el":"e2","button":"right"}}"#,
        r#"{"action":{"kind":"press","el":"e2","count":2}}"#,
        r#"{"action":{"kind":"press","el":"e2","mods":["cmd"]}}"#,
        r#"{"action":{"kind":"press","el":"e1","clicks":2}}"#,
        r#"{"action":{"kind":"focus","el":"e3","count":2}}"#,
        r#"{"action":{"kind":"type","text":"hi","src":"user","mods":["cmd"]}}"#,
        r#"{"action":{"kind":"set_value","el":"e4","text":"hi","src":"user","button":"right"}}"#,
        r#"{"action":{"kind":"scroll","dir":"down","button":"right"}}"#,
        r#"{"action":{"kind":"scroll","dir":"down","count":2}}"#,
        r#"{"action":{"kind":"scroll","dir":"down","mods":["cmd"]}}"#,
        r#"{"action":{"kind":"open_app","name":"Notes","count":2}}"#,
    ] {
        is_refused(answer);
    }
}

#[test]
fn several_keys_in_one_action_are_not_one_key() {
    assert_eq!(sent(r#"{"action":{"kind":"key","keys":"tab"}}"#)["keys"], "tab");
    for answer in [
        r#"{"action":{"kind":"key","keys":"tab","count":3}}"#,
        r#"{"action":{"kind":"key","keys":"tab","times":3}}"#,
        r#"{"action":{"kind":"key","keys":"tab","repeat":3}}"#,
        r#"{"action":{"kind":"key","keys":"tab","repeat":true}}"#,
        r#"{"action":{"kind":"key","keys":"tab tab tab"}}"#,
        r#"{"action":{"kind":"key","keys":"tab*3"}}"#,
    ] {
        is_refused(answer);
    }
}

#[test]
fn scroll_lines_are_exact_and_amount_keeps_its_old_meaning() {
    for (extra, lines) in [(r#","lines":5"#, 5), (r#","lines":1"#, 1), (r#","lines":100"#, 100), (r#","lines":12.0"#, 12)] {
        let a = sent(&format!(r#"{{"action":{{"kind":"scroll","dir":"down"{extra}}}}}"#));
        assert_eq!((a["kind"].as_str(), a["dir"].as_str(), a["lines"].as_u64(), a["amount"].as_u64()), (Some("scroll"), Some("down"), Some(lines), Some(lines)), "{extra}");
    }
    // `amount` is counted in steps of three lines by the app: no `lines` goes out with it.
    for (extra, amount) in [("", 3), (r#","amount":2"#, 2), (r#","amount":50"#, 10), (r#","amount":0"#, 1), (r#","amount":4.7"#, 4)] {
        let a = sent(&format!(r#"{{"action":{{"kind":"scroll","dir":"up"{extra}}}}}"#));
        assert_eq!((a["amount"].as_u64(), a.get("lines")), (Some(amount), None), "{extra}");
    }
    let a = sent(r#"{"action":{"kind":"scroll","dir":"down","lines":7,"el":"e3"}}"#);
    assert_eq!((a["el"].as_str(), a["lines"].as_u64()), (Some("e3"), Some(7)));
}

#[test]
fn a_scroll_that_is_not_understood_is_never_a_default_scroll() {
    for extra in [
        r#","lines":0"#, r#","lines":101"#, r#","lines":-3"#, r#","lines":2.5"#, r#","lines":"5""#, r#","lines":true"#, r#","lines":[5]"#, r#","lines":null,"amount":"a lot""#,
        r#","amount":"5""#, r#","amount":true"#, r#","amount":[2]"#, r#","amount":{"n":2}"#,
        r#","lines":5,"amount":2"#, r#","lines":5,"amount":5"#,
        r#","dir":5"#, r#","dir":"""#, r#","dir":"sideways""#, r#","dir":"left""#,
    ] {
        let answer = if extra.contains(r#""dir""#) { format!(r#"{{"action":{{"kind":"scroll"{extra}}}}}"#) } else { format!(r#"{{"action":{{"kind":"scroll","dir":"down"{extra}}}}}"#) };
        is_refused(&answer);
    }
}

#[test]
fn a_held_answer_keeps_its_gesture_for_the_new_look() {
    // The user moved the pointer while the model planned: the answer waits for a new look and then acts on it.
    let mut h = hands();
    let o = h.on_hook(0.0, &Hook::Start { utt: 1, goal: "type hello".into(), speech_end: None, trust: Default::default() });
    h.on_user_input(50.0, "scroll", None);
    h.on_screen(100.0, &screen(&capture(&o), els()));
    let j = h.take_jobs().pop().unwrap();
    assert!(h.on_model_done(2000.0, &j.id, j.attempt, Ok(click(r#","button":"right","mods":["shift"]"#))).is_empty());
    let look = Screen { snapshot: Some("s2".into()), ..screen(&capture(&h.tick(2000.0)), els()) };
    let a = act(&h.on_screen(2100.0, &look)).expect("it acts on the new look");
    assert_eq!((a["button"].as_str(), a["mods"].clone(), a["el"].as_str()), (Some("right"), json!(["shift"]), Some("e2")));
}

#[test]
fn a_click_after_a_double_click_on_the_same_place_is_not_a_repeat() {
    let mut h = hands();
    let o = h.on_hook(0.0, &Hook::Start { utt: 1, goal: "type hello".into(), speech_end: None, trust: Default::default() });
    h.on_screen(10.0, &screen(&capture(&o), els()));
    let mut now = 20.0;
    let mut kinds = vec![];
    for extra in ["", r#","count":2"#, r#","count":3"#, r#","button":"right""#] {
        let j = h.take_jobs().pop().expect("a plan job");
        let mut o = h.on_model_done(now, &j.id, j.attempt, Ok(click(extra)));
        let Some(a) = act(&o) else { panic!("stopped before {extra}: the same place with another gesture counted as a loop") };
        kinds.push(a["count"].as_u64().unwrap_or(1));
        let id = sends(&o).iter().find_map(|m| if let Outgoing::Act { id, .. } = m { Some(id.clone()) } else { None }).unwrap();
        o.extend(h.on_act_result(now + 100.0, &id, true, None, None));
        let t = h.tick(now + 100.0 + STEP_WAIT_MS);
        h.on_screen(now + 900.0, &screen(&capture(&t), els()));
        now += 2000.0;
    }
    assert_eq!(kinds, [1, 2, 3, 1]);
}

#[test]
fn a_target_of_the_wrong_type_is_not_dropped() {
    for answer in [
        r#"{"action":{"kind":"click","x":260,"y":40,"el":5,"button":"right"}}"#,
        r#"{"action":{"kind":"click","x":260,"y":40,"el":["e2"]}}"#,
        r#"{"action":{"kind":"scroll","dir":"down","lines":5,"el":7}}"#,
        r#"{"action":{"kind":"scroll","dir":"down","el":false}}"#,
    ] {
        is_refused(answer);
    }
    // An empty name is no name, as before.
    assert_eq!(sent(r#"{"action":{"kind":"click","x":260,"y":40,"el":""}}"#)["kind"], "click");
}
