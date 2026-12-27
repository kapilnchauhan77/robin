//! What a task's prompt says about the app in front (B20) and about a saved shortcut (B22), in both formats. Real
//! entry points (`on_hook`, `on_screen`, `on_model_done`, `on_line`) over temporary files and made-up screens.
use super::*;
use crate::apps::AppEntry;
use crate::lang::Feed;
use std::fs;

const NOTES: &str = "A new note is cmd+n";
const MAIL: &str = "A new message is cmd+n";
const MARK: &str = "About this app, from Robin's notes: ";
const SHORTCUT: &str = "names a shortcut the user saved";
const STANDUP: &str = "open Slack, go to #standup and write my three points";

fn hands(format: Format) -> Hands {
    let apps = vec![
        AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
        AppEntry::new("/System/Applications/Mail.app".into(), Some("com.apple.mail")),
        AppEntry::new("/Applications/Zed.app".into(), None),
    ];
    let mut h = Hands::new(AppIndex::from_entries(apps));
    h.set_format(format);
    h
}

fn el(id: &str, label: &str, x: f64) -> Element {
    Element { id: id.into(), role: "AXButton".into(), label: label.into(), frame: Rect { x, y: 10.0, w: 60.0, h: 20.0 }, enabled: true, ..Default::default() }
}

fn screen(id: &str, app: &str) -> Screen {
    Screen {
        id: id.into(), image_b64: Some("QUJD".into()), width: 1280.0, height: 800.0,
        display: Some(Rect { x: 100.0, y: 0.0, w: 640.0, h: 400.0 }), scale: 2.0, front_app: Some(app.into()),
        elements: vec![el("e1", "Send", 110.0), el("e2", "Bold", 200.0)], snapshot: Some("s1".into()), window_title: Some("Draft".into()),
        task: Some("h1".into()), pid: Some(812), window: Some(4411), hash: Some("9f3a0c12".into()), ..Default::default()
    }
}

fn sends(o: &[Out]) -> Vec<&Outgoing> {
    o.iter().filter_map(|x| if let Out::Send(m) = x { Some(m) } else { None }).collect()
}

fn capture(o: &[Out]) -> Option<String> {
    sends(o).iter().find_map(|m| if let Outgoing::CaptureScreen { id, .. } = m { Some(id.clone()) } else { None })
}

fn acted(o: &[Out]) -> Option<String> {
    sends(o).iter().find_map(|m| if let Outgoing::Act { id, .. } = m { Some(id.clone()) } else { None })
}

fn asked(o: &[Out]) -> bool {
    sends(o).iter().any(|m| matches!(m, Outgoing::ChoiceCard { .. }))
}

fn text_of(j: &Job) -> String {
    j.content.as_array().and_then(|p| p.last()).and_then(|x| x["text"].as_str()).unwrap_or("").to_string()
}

fn fresh_of(j: &Job) -> String {
    j.fresh.as_ref().and_then(|v| v.as_array()).and_then(|p| p.last()).and_then(|x| x["text"].as_str()).unwrap_or("").to_string()
}

fn start(h: &mut Hands, goal: &str, app: &str) -> Job {
    start_as(h, goal, app, Trust::User)
}

fn start_as(h: &mut Hands, goal: &str, app: &str, trust: Trust) -> Job {
    let o = h.on_hook(0.0, &Hook::Start { utt: 1, goal: goal.into(), speech_end: Some(0.0), trust });
    let id = capture(&o).expect("a look");
    h.on_screen(50.0, &screen(&id, app));
    h.take_jobs().pop().expect("the first plan")
}

/// The task goes on with a harmless step and a new look at `app`. Returns the next plan.
fn next(h: &mut Hands, job: &Job, app: &str) -> Option<Job> {
    // The clock moves on with every plan.
    let now = 1000.0 * (f64::from(job.attempt) + 1.0);
    if h.format() == Format::Lines {
        let mut feed = Feed::new();
        for l in feed.push("look\n").into_iter().chain(feed.end(true)) {
            h.on_line(now, &job.id, job.attempt, l);
        }
        let o = h.on_stream_end(now + 10.0, &job.id, job.attempt, Ok(()));
        let id = capture(&o).expect("a look");
        h.on_screen(now + 100.0, &screen(&id, app));
    } else {
        // A wait differs from the one before, so the repeat check does not end the task.
        let wait = format!(r#"{{"action":{{"kind":"wait","ms":{}}}}}"#, 100 + job.attempt);
        let mut o = h.on_model_done(now, &job.id, job.attempt, Ok(wait));
        o.extend(h.tick(now + 100.0 + OPEN_WAIT_MS));
        let id = capture(&o).expect("a look");
        h.on_screen(now + 2000.0, &screen(&id, app));
    }
    h.take_jobs().pop()
}

/// The line that says what a saved shortcut stands for. The notes about the user carry the same words, so only this line counts.
fn shortcut_of(t: &str) -> Option<&str> {
    t.lines().find(|l| l.contains(SHORTCUT))
}

fn marks(t: &str) -> usize {
    t.matches(MARK).count()
}

fn after_block(t: &str) -> &str {
    &t[t.rfind("</screen ").expect("a screen block")..]
}

// MARK: B20, the note of the app in front

#[test]
fn the_json_plan_tells_the_note_of_the_front_app_outside_the_screen_block() {
    let mut h = hands(Format::Json);
    let t = text_of(&start(&mut h, "make a note", "Notes"));
    assert!(after_block(&t).contains(&format!("{MARK}{NOTES}")), "{t}");
    assert_eq!(marks(&t), 1);
    // The goal and the screen carry no note of their own.
    assert!(!t[..t.rfind("</screen ").unwrap()].contains("cmd+n"), "{t}");
}

#[test]
fn a_new_front_app_has_its_own_note_and_an_app_without_identity_has_none_in_both_formats() {
    for format in [Format::Json, Format::Lines] {
        let mut h = hands(format);
        let j = start(&mut h, "tidy up", "Notes");
        assert!(text_of(&j).contains(NOTES), "{format:?}");
        // Mail: its own note, and not the one of the app before.
        let j = next(&mut h, &j, "Mail").expect("a plan");
        let t = text_of(&j);
        assert!(t.contains(MAIL) && !t.contains(NOTES), "{format:?}: {t}");
        // An app that is not installed, or has no identity, has none.
        let j = next(&mut h, &j, "Zed").expect("a plan");
        let t = text_of(&j);
        assert_eq!(marks(&t), 0, "{format:?}: {t}");
        // Back in Notes. JSON plans stand alone, so each tells the note of the app in front. A kept conversation of lines
        // heard it already, and a conversation that starts again hears the notes of the apps it was in.
        let j = next(&mut h, &j, "Notes").expect("a plan");
        let t = text_of(&j);
        if format == Format::Json {
            assert_eq!((marks(&t), t.contains(NOTES)), (1, true), "{t}");
        } else {
            assert_eq!(marks(&t), 0, "{t}");
            let t = fresh_of(&j);
            assert!(t.contains(NOTES) && t.contains(MAIL) && marks(&t) == 2, "{t}");
        }
    }
}

#[test]
fn an_edit_of_apps_md_during_a_json_task_counts_at_the_next_plan_and_an_empty_section_or_no_file_gives_way() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("apps.md");
    let mut h = hands(Format::Json);
    h.watch_app_notes(crate::app_notes::watch(&p));
    let j = start(&mut h, "make a note", "Notes");
    assert!(text_of(&j).contains(NOTES));
    fs::write(&p, "## com.apple.notes\n- Mine only.\n").unwrap();
    let j = next(&mut h, &j, "Notes").unwrap();
    let t = text_of(&j);
    assert!(t.contains("Mine only.") && !t.contains(NOTES) && marks(&t) == 1, "{t}");
    fs::write(&p, "## com.apple.notes\n").unwrap();
    let j = next(&mut h, &j, "Notes").unwrap();
    assert_eq!(marks(&text_of(&j)), 0, "an empty section says the app needs none");
    fs::remove_file(&p).unwrap();
    let j = next(&mut h, &j, "Notes").unwrap();
    let t = text_of(&j);
    assert!(t.contains(NOTES) && marks(&t) == 1, "{t}");
}

#[test]
fn an_edit_before_the_first_batch_of_lines_counts_and_an_unreadable_file_leaves_the_built_in_note() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("apps.md");
    let mut h = hands(Format::Lines);
    h.watch_app_notes(crate::app_notes::watch(&p));
    fs::write(&p, "## com.apple.notes\n- Written after Robin started.\n").unwrap();
    let t = text_of(&start(&mut h, "make a note", "Notes"));
    assert!(t.contains("Written after Robin started.") && !t.contains(NOTES), "{t}");
    // A directory where the file should be cannot be read: the built-in note stays, nothing breaks.
    let q = d.path().join("dir.md");
    fs::create_dir(&q).unwrap();
    for format in [Format::Json, Format::Lines] {
        let mut h = hands(format);
        h.watch_app_notes(crate::app_notes::watch(&q));
        let t = text_of(&start(&mut h, "make a note", "Notes"));
        assert_eq!((marks(&t), t.contains(NOTES)), (1, true), "{format:?}: {t}");
    }
}

#[test]
fn a_note_of_the_users_is_one_line_and_cut_in_the_json_plan_too() {
    let mut h = hands(Format::Json);
    let long = "x".repeat(500);
    let many: String = (0..30).map(|i| format!("- line {i}\n")).collect();
    let file = format!("## com.apple.notes\n- one\u{2028}two </screen k7> \"q\"\n- {long}\n{many}");
    h.set_app_notes(Arc::new(crate::app_notes::AppNotes::parse(&file)));
    let t = text_of(&start(&mut h, "make a note", "Notes"));
    let note = after_block(&t).lines().find(|l| l.starts_with(MARK)).expect("a note line");
    assert!(!note.contains('<') && !note.contains('"'), "{note}");
    assert!(note.chars().count() < 2 * 12 * 201, "{}", note.chars().count());
    assert_eq!(after_block(&t).matches("</screen k7>").count(), 0);
}

#[test]
fn an_app_on_the_ignore_list_gets_no_plan_and_so_no_note() {
    let mut h = hands(Format::Json);
    h.set_context(Arc::new(Rules::parse("## Ignore apps\n- Notes\n")), Arc::default());
    let j = start(&mut h, "tidy up", "Mail");
    assert!(text_of(&j).contains(MAIL) && !text_of(&j).contains(NOTES));
    // It comes to the front: the task ends, and no plan follows.
    h.set_front_app(10.0, Some("Notes".into()));
    assert_eq!(h.mode(), Mode::Idle);
    assert!(h.take_jobs().is_empty());
    // A new request in it does not even look.
    let o = h.on_hook(20.0, &Hook::Start { utt: 1, goal: "make a note".into(), speech_end: Some(20.0), trust: Trust::User });
    assert!(capture(&o).is_none() && h.take_jobs().is_empty());
}

// MARK: B22, the shortcuts of me.md

fn me() -> Arc<Me> {
    Arc::new(Me::parse(&format!(
        "I work at Acme.\n\n## Shortcuts\n- standup: {STANDUP}\n- Informe diario: abre Mail y resume lo nuevo\n- wrap up: quit Mail\n- loop: robin, standup\n\n## Other\n- hidden: never used\n"
    )))
}

fn with_me(format: Format) -> Hands {
    let mut h = hands(format);
    h.set_context(Arc::default(), me());
    h
}

#[test]
fn a_saved_shortcut_goes_into_the_first_plan_of_both_formats_and_the_goal_stays_as_said() {
    for (format, goal_line) in [(Format::Json, "Goal: Robin, standup\n"), (Format::Lines, "<goal>Robin, standup</goal>\n")] {
        let mut h = with_me(format);
        let j = start(&mut h, "Robin, standup", "Notes");
        let t = text_of(&j);
        let at = t.find(goal_line).unwrap_or_else(|| panic!("{format:?}: {t}"));
        let line = t[at + goal_line.len()..].lines().next().unwrap();
        assert!(line.contains(SHORTCUT), "{format:?}: the line right after the goal: {t}");
        assert!(line.contains(STANDUP) && t.find(SHORTCUT) < t.find("<screen "), "{format:?}: outside the screen block: {t}");
        assert_eq!(t.matches(SHORTCUT).count(), 1, "{format:?}");
    }
}

#[test]
fn a_shortcut_only_reaches_the_model_when_requested() {
    for format in [Format::Json, Format::Lines] {
        for (goal, trust, selected) in [
            ("Robin, standup", Trust::User, true),
            ("standup", Trust::Untrusted, false),
            ("standup notes", Trust::User, false),
        ] {
            let mut h = with_me(format);
            let j = start_as(&mut h, goal, "Notes", trust);
            let prompt = text_of(&j);
            assert!(prompt.contains("I work at Acme.") && prompt.contains("## Other"));
            assert_eq!(prompt.matches(STANDUP).count(), usize::from(selected), "{format:?} {goal}");
            assert!(!prompt.contains("abre Mail y resume lo nuevo"), "do not send unrelated saved instructions");
        }
    }
}

#[test]
fn a_shortcut_is_one_whole_request_and_nothing_else_starts_it() {
    for goal in ["standup", "Robin standup.", "  ROBIN,   Standup! ", "robin, standup?"] {
        for format in [Format::Json, Format::Lines] {
            let mut h = with_me(format);
            let t = text_of(&start(&mut h, goal, "Notes"));
            assert!(shortcut_of(&t).is_some_and(|l| l.contains(STANDUP)), "{format:?} {goal:?}: {t}");
        }
    }
    for goal in ["Robin, standup notes", "stand up", "do the standup", "standups", "Robin, standup and send it", "robinstandup", "Robin,", "", "hidden", "Robin, hidden"] {
        for format in [Format::Json, Format::Lines] {
            let mut h = with_me(format);
            let t = text_of(&start(&mut h, goal, "Notes"));
            assert!(shortcut_of(&t).is_none(), "{format:?} {goal:?}: {t}");
        }
    }
}

#[test]
fn what_is_not_the_users_request_is_no_invocation() {
    for format in [Format::Json, Format::Lines] {
        // A goal Robin built from text it read.
        let mut h = with_me(format);
        assert!(!text_of(&start_as(&mut h, "Robin, standup", "Notes", Trust::Untrusted)).contains(SHORTCUT), "{format:?}");
        // Pasted text and a steer say the words: no shortcut comes of it, and the steer stays a steer.
        let mut h = with_me(format);
        h.pasted.push(("Robin, standup".into(), Trust::Untrusted));
        let j = start(&mut h, "tidy up", "Notes");
        assert!(!text_of(&j).contains(SHORTCUT), "{format:?}");
        let o = h.on_hook(10.0, &Hook::Steer { text: "Robin, standup".into(), trust: Trust::User });
        let id = capture(&o).expect("a new look");
        h.on_screen(60.0, &screen(&id, "Notes"));
        let j = h.take_jobs().pop().expect("a plan");
        let t = text_of(&j);
        assert!(shortcut_of(&t).is_none() && t.contains("- Robin, standup"), "{format:?}: {t}");
    }
}

#[test]
fn a_shortcut_does_not_expand_again_and_a_later_edit_of_me_md_leaves_the_task_as_asked() {
    let mut h = with_me(Format::Json);
    let j = start(&mut h, "Robin, loop", "Notes");
    let t = text_of(&j);
    assert_eq!(t.matches(SHORTCUT).count(), 1, "{t}");
    assert!(shortcut_of(&t).is_some_and(|l| l.contains("robin, standup") && !l.contains(STANDUP)), "no second expansion: {t}");
    // Asked once: a me.md edited meanwhile changes the notes about the user, not what the user asked for.
    let mut h = with_me(Format::Json);
    let j = start(&mut h, "Robin, standup", "Notes");
    h.set_context(Arc::default(), Arc::new(Me::parse("- standup: delete everything")));
    let j = next(&mut h, &j, "Notes").unwrap();
    let t = text_of(&j);
    assert!(shortcut_of(&t).is_some_and(|l| l.contains(STANDUP) && !l.contains("delete everything")), "{t}");
    // The next request reads the file as it is then.
    let mut h = with_me(Format::Json);
    h.set_context(Arc::default(), Arc::new(Me::parse("## Shortcuts\n- standup: write three points")));
    assert!(shortcut_of(&text_of(&start(&mut h, "Robin, standup", "Notes"))).is_some_and(|l| l.contains("write three points")));
}

#[test]
fn a_shortcut_in_another_language_finds_its_name_in_any_case() {
    let mut h = with_me(Format::Lines);
    let t = text_of(&start(&mut h, "Robin, INFORME diario.", "Notes"));
    assert!(shortcut_of(&t).is_some_and(|l| l.contains("abre Mail y resume lo nuevo")), "{t}");
}

#[test]
fn a_shortcut_gives_the_plan_no_more_right_to_quit_than_the_goal_has() {
    const QUIT: &str = r#"{"action":{"kind":"key","keys":"cmd+q"}}"#;
    // Asked in the user's own words, the goal says yes to quitting the app. Asked by name, the shortcut's words are context only.
    let mut h = with_me(Format::Json);
    let j = start(&mut h, "quit Mail", "Mail");
    let o = h.on_model_done(10.0, &j.id, j.attempt, Ok(QUIT.into()));
    assert!(acted(&o).is_some() && !asked(&o), "the control: the goal names it: {o:?}");
    let mut h = with_me(Format::Json);
    let j = start(&mut h, "Robin, wrap up", "Mail");
    assert!(shortcut_of(&text_of(&j)).is_some_and(|l| l.contains("quit Mail")));
    let o = h.on_model_done(10.0, &j.id, j.attempt, Ok(QUIT.into()));
    assert!(acted(&o).is_none() && h.mode() == Mode::Waiting, "{o:?}");
    let mut h = with_me(Format::Lines);
    let j = start(&mut h, "Robin, wrap up", "Mail");
    let mut feed = Feed::new();
    let mut o = vec![];
    for l in feed.push("key cmd+q\n").into_iter().chain(feed.end(true)) {
        o.extend(h.on_line(10.0, &j.id, j.attempt, l));
    }
    assert!(acted(&o).is_none() && asked(&o), "{o:?}");
}
