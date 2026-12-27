use super::*;

const MOVE: &str = r#"{"kind":"move","el":"e7"}"#;
const DRAG: &str = r#"{"kind":"drag","from":{"el":"e3"},"to":{"el":"e9"}}"#;
const TRASH: &str = r#"{"kind":"drag","from":{"el":"e3"},"to":{"el":"e5"}}"#;

fn screen() -> Screen {
    let display = Rect { x: 100.0, y: 50.0, w: 640.0, h: 400.0 };
    let button = |id: &str, label: &str, x| Element {
        id: id.into(), role: "AXButton".into(), label: label.into(), enabled: true,
        frame: Rect { x, y: 70.0, w: 60.0, h: 20.0 }, ..Default::default()
    };
    Screen {
        image_b64: Some("QUJD".into()), width: 1000.0, height: 600.0, display: Some(display),
        crop: Some(Rect { x: 120.0, y: 60.0, w: 500.0, h: 300.0 }),
        window_frame: Some(Rect { x: 120.0, y: 60.0, w: 500.0, h: 300.0 }),
        front_app: Some("Notes".into()), window_title: Some("Test Window".into()), pid: Some(42),
        window: Some(11), snapshot: Some("s1".into()),
        elements: vec![
            button("e3", "Sample", 140.0), button("e7", "Preview", 230.0),
            button("e9", "Folder", 320.0), button("e5", "Trash", 410.0),
        ],
        ..Default::default()
    }
}

fn capture(out: &[Out]) -> String {
    out.iter().find_map(|o| match o {
        Out::Send(Outgoing::CaptureScreen { id, .. }) => Some(id.clone()),
        _ => None,
    }).expect("capture requested")
}

fn start(h: &mut Hands, trust: Trust, mut sc: Screen) -> Job {
    h.set_front_app(0.0, sc.front_app.clone());
    let out = h.on_hook(10.0, &Hook::Start { utt: 1, goal: "Organize the sample".into(), speech_end: None, trust });
    sc.id = capture(&out);
    h.on_screen(20.0, &sc);
    h.take_jobs().pop().expect("plan requested")
}

fn answer(h: &mut Hands, job: &Job, action: &str) -> Vec<Out> {
    h.on_model_done(30.0, &job.id, job.attempt, Ok(format!(r#"{{"action":{action},"done":true}}"#)))
}

fn acts(out: &[Out]) -> Vec<(&str, &Value, &crate::ipc::Expect)> {
    out.iter().filter_map(|o| match o {
        Out::Send(Outgoing::Act { id, action, expect, snapshot, .. }) => {
            assert_eq!(snapshot.as_deref(), Some("s1"));
            Some((id.as_str(), action, expect.as_deref().expect("live window check")))
        }
        _ => None,
    }).collect()
}

fn choice(out: &[Out]) -> bool {
    out.iter().any(|o| matches!(o, Out::Send(Outgoing::ChoiceCard { .. })))
}

#[test]
fn json_pointer_dispatches_one_gesture_bound_to_the_look() {
    for (action, expected, label) in [
        (MOVE, json!({"kind":"move","el":"e7"}), Some("Preview")),
        (DRAG, json!({"kind":"drag","from":{"el":"e3"},"to":{"el":"e9"}}), Some("Sample")),
        (r#"{"kind":"move","x":0,"y":0}"#, json!({"kind":"move","x":120.0,"y":60.0}), None),
        (r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":460,"y":40}}"#,
         json!({"kind":"drag","from":{"el":"e3"},"to":{"x":350.0,"y":80.0,"under":"e9"}}), Some("Sample")),
        (r#"{"kind":"drag","from":{"x":100.5,"y":40},"to":{"el":"e9"}}"#,
         json!({"kind":"drag","from":{"x":170.3,"y":80.0},"to":{"el":"e9"}}), Some("Sample")),
    ] {
        let mut h = Hands::new(AppIndex::from_entries(vec![]));
        let job = start(&mut h, Trust::User, screen());
        let out = answer(&mut h, &job, action);
        let dispatched = acts(&out);
        assert_eq!(dispatched.len(), 1, "one gesture for {action}");
        let (id, wire, expect) = dispatched[0];
        assert!(!choice(&out));
        assert_eq!(wire, &expected);
        assert_eq!((expect.pid, expect.window, expect.role.as_deref(), expect.label.as_deref(), expect.focus.is_none(), expect.default.is_none()),
                   (Some(42), Some(11), label.map(|_| "AXButton"), label, true, true));
        assert!(acts(&answer(&mut h, &job, action)).is_empty(), "late reply");
        let stop = h.on_hook(40.0, &Hook::Stop);
        assert!(stop.iter().any(|o| matches!(o, Out::Send(Outgoing::ActCancel { id: cancelled }) if cancelled == id)));
        assert!(h.on_act_result(50.0, id, false, Some("interrupted"), None).is_empty());
    }
}

#[test]
fn json_pointer_requires_an_ok_for_a_dangerous_or_untrusted_drag() {
    for (action, trust) in [
        (TRASH, Trust::User),
        (DRAG, Trust::Untrusted),
        (r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":800,"y":500}}"#, Trust::User),
    ] {
        for hook in [Hook::Approve, Hook::Deny] {
            let mut h = Hands::new(AppIndex::from_entries(vec![]));
            let job = start(&mut h, trust.clone(), screen());
            let out = answer(&mut h, &job, action);
            assert!(choice(&out) && acts(&out).is_empty(), "approval required for {action}");
            let dispatch = h.on_hook(40.0, &hook);
            let dispatched = acts(&dispatch);
            if hook == Hook::Approve {
                assert_eq!(dispatched.len(), 1);
                assert_eq!(dispatched[0].1["kind"], "drag");
                assert_eq!(dispatched[0].1["from"], json!({"el":"e3"}));
                assert_eq!(dispatched[0].1["to"], if action == TRASH { json!({"el":"e5"}) } else if action == DRAG { json!({"el":"e9"}) } else { json!({"x":520.0,"y":310.0}) });
            } else {
                assert!(dispatched.is_empty());
            }
            assert!(acts(&h.on_hook(50.0, &Hook::Approve)).is_empty(), "only one dispatch per approval");
        }
    }
}

#[test]
fn json_pointer_refuses_bad_targets_and_requests_another_plan() {
    for action in [
        r#"{"kind":"move"}"#,
        r#"{"kind":"move","el":" "}"#,
        r#"{"kind":"move","el":7,"x":100,"y":40}"#,
        r#"{"kind":"move","el":null,"x":100,"y":40}"#,
        r#"{"kind":"move","el":"e7","x":null}"#,
        r#"{"kind":"move","el":"e7","el":"e3"}"#,
        r#"{"kind":"move","x":100}"#,
        r#"{"kind":"move","x":"100","y":40}"#,
        r#"{"kind":"move","x":-1,"y":40}"#,
        r#"{"kind":"move","x":1000,"y":40}"#,
        r#"{"kind":"move","x":999.99,"y":40}"#,
        r#"{"kind":"move","x":100,"y":600}"#,
        r#"{"kind":"move","el":"e99"}"#,
        r#"{"kind":"drag","from":{"el":"e3"}}"#,
        r#"{"kind":"drag","from":"e3","to":{"el":"e9"}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"el":"e9","x":460,"y":40}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":460,"x":470,"y":40}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":true,"y":40}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":460,"y":-1}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"x":460,"y":40,"under":"e5"}}"#,
        r#"{"kind":"drag","from":{"el":"e99"},"to":{"el":"e9"}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"el":"e99"}}"#,
        r#"{"kind":"drag","from":{"el":"e3"},"to":{"el":"e9"},"el":"e5"}"#,
        r#"[{"kind":"move","el":"e7"},{"kind":"move","el":"e3"}]"#,
    ] {
        let mut h = Hands::new(AppIndex::from_entries(vec![]));
        let job = start(&mut h, Trust::User, screen());
        let out = answer(&mut h, &job, action);
        assert!(acts(&out).is_empty() && !choice(&out), "refuse {action}");
        assert_eq!(h.take_jobs().len(), 1, "replan after {action}");
    }
}

#[test]
fn json_pointer_planner_advertises_actions_it_accepts() {
    let prompt = system(Format::default());
    for kind in ["move", "drag"] {
        let prefix = format!(r#"- {{"kind":"{kind}""#);
        let line = prompt.lines().find(|line| line.starts_with(&prefix)).expect("gesture in the default prompt");
        let (action, _) = first_object(line).expect("valid JSON example");
        assert!(matches!(parse_answer(&json!({"action": action}).to_string()), Ok(Answer::Act { action, .. }) if action.kind() == kind));
    }
}

#[test]
fn json_pointer_replans_after_input_or_a_front_app_change() {
    for action in [MOVE, DRAG] {
        let mut h = Hands::new(AppIndex::from_entries(vec![]));
        let job = start(&mut h, Trust::User, screen());
        h.set_front_app(25.0, Some("Mail".into()));
        let out = answer(&mut h, &job, action);
        assert!(acts(&out).is_empty() && !choice(&out));
        capture(&out);

        let mut h = Hands::new(AppIndex::from_entries(vec![]));
        let job = start(&mut h, Trust::User, screen());
        h.on_user_input(25.0, "scroll", None);
        let held = answer(&mut h, &job, action);
        assert!(acts(&held).is_empty());
        let mut fresh = screen();
        fresh.id = capture(&h.tick(1000.0));
        fresh.snapshot = Some("s2".into());
        let out = h.on_screen(1010.0, &fresh);
        assert!(acts(&out).is_empty() && !choice(&out));
        assert_eq!(h.take_jobs().len(), 1, "an old pointer reply is discarded even when the controls match");
    }
}

#[test]
fn json_pointer_approval_rechecks_input_expiry_and_rules() {
    let home = tempfile::tempdir().unwrap();
    let rules = home.path().join("rules.md");
    std::fs::write(&rules, "").unwrap();
    for reason in ["scroll", "switch", "expired", "new rule"] {
        let mut h = Hands::new(AppIndex::from_entries(vec![]));
        h.watch(crate::rules::watch_rules(&rules));
        let job = start(&mut h, Trust::User, screen());
        let out = answer(&mut h, &job, TRASH);
        let id = out.iter().find_map(|o| match o {
            Out::Send(Outgoing::ChoiceCard { id, .. }) => Some(id),
            _ => None,
        }).expect("approval card");
        match reason {
            "scroll" => { h.on_user_input(35.0, "scroll", None); }
            "switch" => { h.set_front_app(35.0, Some("Mail".into())); }
            "new rule" => std::fs::write(&rules, "## Never\n- drag\n").unwrap(),
            _ => {}
        }
        let now = if reason == "expired" { 30.0 + APPROVAL_MS } else { 40.0 };
        let result = h.on_choice(now, id, true, None);
        assert!(acts(&result).is_empty(), "{reason}");
        if matches!(reason, "scroll" | "switch") {
            capture(&result);
        } else {
            assert_eq!(h.mode(), Mode::Idle);
        }
    }
}

#[test]
fn json_pointer_stops_an_in_flight_drag_when_the_user_takes_over() {
    let mut h = Hands::new(AppIndex::from_entries(vec![]));
    h.set_take_over(crate::settings::TakeOver::Off);
    let job = start(&mut h, Trust::User, screen());
    let out = answer(&mut h, &job, DRAG);
    let dispatch = acts(&out);
    let id = dispatch[0].0;
    let out = h.on_user_input(40.0, "key", None);
    assert!(out.iter().any(|o| matches!(o, Out::Send(Outgoing::ActCancel { id: cancelled }) if cancelled == id)));
    let out = h.on_act_result(50.0, id, false, Some("interrupted"), None);
    assert!(acts(&out).is_empty());
    assert_eq!(h.mode(), Mode::Paused);
    capture(&h.on_hook(60.0, &Hook::Resume));
}

#[test]
fn json_pointer_requires_pixels_to_have_been_available_to_the_planner() {
    let mut h = Hands::new(AppIndex::from_entries(vec![]));
    h.set_screenshots(crate::settings::Screenshots::Never);
    let job = start(&mut h, Trust::User, screen());
    let out = answer(&mut h, &job, r#"{"kind":"move","x":100,"y":40}"#);
    assert!(acts(&out).is_empty() && !choice(&out));
    let job = h.take_jobs().pop().expect("the planner can try an element id");
    assert_eq!(acts(&answer(&mut h, &job, MOVE))[0].1, &json!({"kind":"move","el":"e7"}));
}

#[test]
fn json_pointer_checks_drag_provenance_after_the_task_reads_dropped_text() {
    let mut h = Hands::new(AppIndex::from_entries(vec![]));
    h.set_subject(Some(Subject::Text("Move the sample".into())));
    let job = start(&mut h, Trust::User, screen());
    let out = answer(&mut h, &job, DRAG);
    assert!(acts(&out).is_empty() && choice(&out));
    assert!(acts(&h.on_hook(40.0, &Hook::Deny)).is_empty());
}
