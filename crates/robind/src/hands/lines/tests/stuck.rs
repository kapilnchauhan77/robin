//! B18: a task ends after three failed action turns that made no progress. Every case goes through the public hooks of
//! `Hands` with the app and the model played by the test (fixtures, not a live Mac).

use super::*;

const NO_HASH: Option<&str> = None;

fn shot(id: &str, hash: Option<&str>) -> Screen {
    let mut s = screen(id, "Notes", notes_els());
    s.hash = hash.map(Into::into);
    s
}

/// One model turn. The model writes `text`, its first line fails with `error`, and the look that follows has `hash`.
fn failing_turn(h: &mut Hands, now: &mut f64, job: &Job, text: &str, error: &str, hash: Option<&str>) -> (Vec<Out>, Option<Job>) {
    let o = write(h, *now, job, text, 100);
    *now += 100.0;
    let (id, _) = acts(&o).remove(0);
    let o = h.on_act_done(*now, &id, false, Some(error), None, Some(&after("Notes", "All iCloud")));
    *now += 100.0;
    let (cid, _) = cap(&o).expect("a failed line is followed by a look");
    let o = h.on_screen(*now, &shot(&cid, hash));
    *now += 100.0;
    (o, h.take_jobs().pop())
}

/// One model turn whose line works. The look that follows has `hash`.
fn working_turn(h: &mut Hands, now: &mut f64, job: &Job, text: &str, hash: Option<&str>) -> (Vec<Out>, Option<Job>) {
    let o = write(h, *now, job, text, 100);
    *now += 100.0;
    let (id, _) = acts(&o).remove(0);
    result(h, *now, &id, Some(after("Notes", "All iCloud")));
    *now += 100.0;
    let o = end_stream(h, *now, job);
    let (cid, _) = cap(&o).expect("a batch that acted is followed by a look");
    let o = h.on_screen(*now + 100.0, &shot(&cid, hash));
    *now += 200.0;
    (o, h.take_jobs().pop())
}

/// Different command and error pairs keep the repeated-batch guard out of these tests.
const FAILS: [(&str, &str); 6] = [
    ("click e4\n", "changed"),
    ("focus e9\n", "disabled"),
    ("scroll down 3\n", "covered"),
    ("click e4\n", "covered"),
    ("focus e9\n", "changed"),
    ("scroll down 3\n", "disabled"),
];

fn ended_as_loop(o: &[Out]) -> bool {
    card(o).as_deref() == Some(ERR_LOOP) && audits(o).iter().any(|a| a["kind"] == "task" && a["ended"] == "failed")
}

#[test]
fn three_different_failures_on_an_unchanged_screen_end_the_task_with_the_loop_card() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    for (i, (text, err)) in FAILS.iter().take(2).enumerate() {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, Some("9f3a0c12"));
        assert!(!task_ended(&o), "turn {} is not the third", i + 1);
        job = next.expect("the model is asked again");
    }
    let (o, next) = failing_turn(&mut h, &mut now, &job, FAILS[2].0, FAILS[2].1, Some("9f3a0c12"));
    assert!(ended_as_loop(&o), "{o:?}");
    assert!(next.is_none() && h.mode() == Mode::Idle, "no fourth turn is asked");
}

#[test]
fn a_changed_screen_with_a_different_failure_each_time_is_not_stuck() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    for (i, (text, err)) in FAILS.iter().enumerate() {
        let hash = format!("screen-{i}");
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, Some(&hash));
        assert!(!task_ended(&o), "turn {} moved the screen on", i + 1);
        job = next.expect("the model is asked again");
    }
}

#[test]
fn different_commands_that_fail_with_the_same_error_on_a_moving_screen_are_not_stuck() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let lines = ["click e4\n", "focus e9\n", "click e9\n", "click e4\n", "scroll down 3\n", "scroll up 2\n", "scroll down 1\n", "scroll up 5\n"];
    for (i, text) in lines.iter().enumerate() {
        let hash = format!("moving-{i}");
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, "changed", Some(&hash));
        assert!(!task_ended(&o), "turn {}: another command is another failure", i + 1);
        job = next.expect("the model is asked again");
    }
}

#[test]
fn a_failure_is_the_same_only_for_the_same_line_and_the_same_error() {
    assert_eq!(fail_key("click|e4|", "changed"), fail_key("click|e4|", "changed"));
    assert_ne!(fail_key("click|e4|", "changed"), fail_key("click|e4|", "covered"));
    assert_ne!(fail_key("click|e4|", "changed"), fail_key("click|e8|", "changed"));
}

#[test]
fn a_different_failure_on_a_changed_screen_clears_the_count() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let same = Some("9f3a0c12");
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, same).1.unwrap();
    }
    // The third failure changes the screen: the count starts again.
    job = failing_turn(&mut h, &mut now, &job, FAILS[2].0, FAILS[2].1, Some("moved")).1.unwrap();
    // Two more on that screen are the first two of a new count.
    for (text, err) in &FAILS[3..5] {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, Some("moved"));
        assert!(!task_ended(&o));
        job = next.unwrap();
    }
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[5].0, FAILS[5].1, Some("moved"));
    assert!(ended_as_loop(&o), "the new count reaches three on its own: {o:?}");
}

#[test]
fn a_turn_whose_action_worked_clears_the_count() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let same = Some("9f3a0c12");
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, same).1.unwrap();
    }
    job = working_turn(&mut h, &mut now, &job, "click e4\n", same).1.unwrap();
    for (text, err) in &FAILS[2..4] {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, same);
        assert!(!task_ended(&o), "two failures after a working turn are only two");
        job = next.unwrap();
    }
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[4].0, FAILS[4].1, same);
    assert!(ended_as_loop(&o), "{o:?}");
}

#[test]
fn a_screen_that_cannot_be_compared_counts_as_no_progress() {
    let mut h = hands();
    let mut now = 1000.0;
    // The first look and every later one carry no hash.
    let o = h.on_hook(now, &Hook::Start { utt: 1, goal: "tidy up".into(), speech_end: Some(now), trust: Default::default() });
    h.on_screen(now + 50.0, &shot(&cap(&o).unwrap().0, NO_HASH));
    let mut job = h.take_jobs().pop().unwrap();
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, NO_HASH).1.unwrap();
    }
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[2].0, FAILS[2].1, NO_HASH);
    assert!(ended_as_loop(&o), "{o:?}");
}

#[test]
fn a_user_takeover_and_a_result_that_may_have_happened_are_not_failed_turns() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    // A takeover is no failure of the model's line, and an unknown result is told to the model and never repeated.
    let unsure = "the app did not answer: it may have happened";
    let turns = [
        ("click e4\n", unsure),
        ("click e9\n", unsure),
        ("focus e9\n", "interrupted"),
        ("click e4\n", unsure),
        ("scroll down 3\n", "interrupted"),
        ("scroll up 2\n", "interrupted"),
    ];
    for (text, err) in turns {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, Some("9f3a0c12"));
        assert!(!task_ended(&o), "{o:?}");
        job = next.expect("the model is asked again");
    }
}

#[test]
fn a_turn_that_only_got_an_answer_back_is_not_progress() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let same = Some("9f3a0c12");
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, same).1.unwrap();
    }
    // The line works and returns data: a read, not a change of the screen.
    let o = write(&mut h, now, &job, "click e4\n", 100);
    let (id, _) = acts(&o).remove(0);
    let o = h.on_act_done(now + 100.0, &id, true, None, Some(&json!({"text": "an answer"})), Some(&after("Notes", "All iCloud")));
    let (cid, _) = cap(&o).expect("an answer ends the batch with a look");
    h.on_screen(now + 200.0, &shot(&cid, same));
    now += 300.0;
    job = h.take_jobs().pop().expect("the model is asked again");
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[2].0, FAILS[2].1, same);
    assert!(ended_as_loop(&o), "{o:?}");
}

#[test]
fn the_same_failure_twice_in_a_row_counts_once_even_when_the_screen_moved() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    for (i, hash) in ["moved-a", "moved-b"].iter().enumerate() {
        let (o, next) = failing_turn(&mut h, &mut now, &job, "click e4\n", "changed", Some(hash));
        assert!(!task_ended(&o));
        assert_eq!(h.task.as_ref().map(|t| t.ln.stuck), Some(i as u32), "after failure {}", i + 1);
        job = next.unwrap();
    }
}

#[test]
fn what_the_user_adds_in_the_middle_starts_a_new_count() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let same = Some("9f3a0c12");
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, same).1.unwrap();
    }
    let o = h.on_hook(now, &Hook::Steer { text: "start with the sidebar".into(), trust: Trust::User });
    let (cid, _) = cap(&o).expect("a steer looks again");
    h.on_screen(now + 50.0, &shot(&cid, same));
    now += 100.0;
    job = h.take_jobs().pop().expect("the model is asked with the new words");
    for (text, err) in &FAILS[2..4] {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, same);
        assert!(!task_ended(&o), "the failures before the steer are not counted with these");
        job = next.unwrap();
    }
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[4].0, FAILS[4].1, same);
    assert!(ended_as_loop(&o), "{o:?}");
}

#[test]
fn a_new_task_starts_with_no_failures() {
    let mut h = hands();
    let mut now = 1000.0;
    let mut job = start(&mut h, "tidy up", now);
    let same = Some("9f3a0c12");
    for (text, err) in &FAILS[..2] {
        job = failing_turn(&mut h, &mut now, &job, text, err, same).1.unwrap();
    }
    assert!(task_ended(&h.on_hook(now, &Hook::Stop)));
    now += 1000.0;
    let o = h.on_hook(now, &Hook::Start { utt: 2, goal: "make a note".into(), speech_end: Some(now), trust: Default::default() });
    h.on_screen(now + 50.0, &shot(&cap(&o).expect("a look").0, same));
    let mut job = h.take_jobs().pop().expect("the first batch of the new task");
    for (text, err) in &FAILS[2..4] {
        let (o, next) = failing_turn(&mut h, &mut now, &job, text, err, same);
        assert!(!task_ended(&o), "two failures of the new task are only two");
        job = next.unwrap();
    }
    let (o, _) = failing_turn(&mut h, &mut now, &job, FAILS[4].0, FAILS[4].1, same);
    assert!(ended_as_loop(&o), "{o:?}");
}

#[test]
fn the_count_grows_for_a_repeated_failure_or_a_screen_that_did_not_move_and_starts_again_otherwise() {
    // The same failure as last time counts even when the screen moved.
    assert_eq!(stuck_after(1, Some(7), 7, Some("a"), Some("b"), false), 2);
    // A different failure on the look the action used.
    assert_eq!(stuck_after(1, Some(7), 8, Some("a"), Some("a"), false), 2);
    // The app waited for a change and saw none.
    assert_eq!(stuck_after(0, None, 8, Some("a"), Some("b"), true), 1);
    // A look that cannot be compared, on either side.
    assert_eq!(stuck_after(2, Some(7), 8, None, Some("b"), false), 3);
    assert_eq!(stuck_after(2, Some(7), 8, Some("a"), None, false), 3);
    // A different failure on a screen that moved starts again, also for the first failure of a task.
    assert_eq!(stuck_after(2, Some(7), 8, Some("a"), Some("b"), false), 0);
    assert_eq!(stuck_after(0, None, 8, Some("a"), Some("b"), false), 0);
}
