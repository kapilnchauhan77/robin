//! The voice language through the public event flow of the engine (PK8b): transcripts, typed words, the app's `speech`
//! message, settings reloads and connections, against a table in which every language is checked. The shipped table
//! checks none, so what these tests show for a language is what a checked language would do, not what ships.
//! Nothing here says a language is right: no native speaker has read these rows.

use crate::apps::{AppEntry, AppIndex};
use crate::engine::{Engine, Out};
use crate::hands::{Hook as H, Mode};
use crate::ipc::{Action, Outgoing, Transcript};
use crate::tongues::{CardWords, Tables};
use std::sync::Arc;

const TABLE: &str = include_str!("tongues.json");
const Q: &str = "Do you mean the ones sent today, or the ones on hold today?";

fn checked() -> Arc<Tables> {
    let mut v: serde_json::Value = serde_json::from_str(TABLE).unwrap();
    for l in v["languages"].as_object_mut().unwrap().values_mut() {
        l["checked"] = true.into();
    }
    Arc::new(Tables::parse(&v.to_string()).unwrap())
}

fn base() -> Engine {
    Engine::new(AppIndex::from_entries(vec![
        AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
        AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
    ]))
}

/// A connection whose app runs `locale`, with the setting `locale`, on a table where every language is checked.
fn session(locale: &str) -> Engine {
    let mut e = base();
    e.set_tables(checked());
    e.on_hello();
    e.set_voice_language(Some(locale));
    e.on_speech(locale, locale);
    e
}

fn say(lang: Option<&str>, utt: i64, text: &str, fin: bool, at: f64) -> Transcript {
    Transcript { utterance: utt, text: text.into(), is_final: fin, t_speech_end: fin.then_some(at - 100.0), t_heard: at, speaking: false, lang: lang.map(Into::into) }
}

fn hooks(o: &[Out]) -> Vec<&H> {
    o.iter().filter_map(|x| if let Out::Hands(h) = x { Some(h) } else { None }).collect()
}

fn opened(o: &[Out]) -> Vec<String> {
    o.iter()
        .filter_map(|x| match x {
            Out::Send(Outgoing::Action { action: Action::OpenApp { path }, .. }) => Some(path.clone()),
            _ => None,
        })
        .collect()
}

fn cards(o: &[Out]) -> usize {
    o.iter().filter(|x| matches!(x, Out::Send(Outgoing::Card { .. }))).count()
}

fn asked(o: &[Out]) -> Option<String> {
    o.iter().find_map(|x| match x {
        Out::Look(crate::look::Hook::Ask { question, .. }) => question.clone(),
        _ => None,
    })
}

/// The card came up at 1000 ms. A sentence heard at 2000 ms began after the 500 ms the card needs.
fn card(e: &mut Engine) {
    e.set_hands(1000.0, Mode::Waiting);
}

fn at_card(e: &mut Engine, lang: Option<&str>, text: &str) -> Vec<Out> {
    e.on_transcript(2000.0, &say(lang, 1, text, true, 2000.0))
}

#[test]
fn a_german_yes_needs_the_name_or_a_whole_listed_phrase() {
    let go = |text: &str| {
        let mut e = session("de-DE");
        card(&mut e);
        let o = at_card(&mut e, Some("de-DE"), text);
        (hooks(&o).into_iter().cloned().collect::<Vec<_>>(), o)
    };
    assert_eq!(go("Robin, ja").0, vec![H::Approve]);
    assert_eq!(go("Ja, mach das").0, vec![H::Approve], "a listed phrase that needs no name");
    assert_eq!(go("Ja senden").0, vec![H::Approve]);
    assert!(go("Ja").0.is_empty(), "a bare ja is room talk");
    assert!(go("Ja, mach das mal später").0.is_empty(), "the whole sentence is the yes, not its start");
    // With the name, more words are an order for the task, never the approval.
    assert!(!go("Robin, ja, aber nicht an Dana").0.contains(&H::Approve), "a yes with more in it is not a yes");
    // W1: the English words are not a German yes, with the name or without it.
    assert!(!go("Robin, yes").0.contains(&H::Approve));
    assert!(go("Yes").0.is_empty());
}

#[test]
fn stop_no_wait_and_go_on_work_without_a_model_and_without_a_card_of_ours() {
    let mut e = session("de-DE");
    card(&mut e);
    let o = at_card(&mut e, Some("de-DE"), "nein");
    assert_eq!(hooks(&o), vec![&H::Deny]);
    assert!(!o.iter().any(|x| matches!(x, Out::Look(_))), "no model: {o:?}");

    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Running);
    let o = at_card(&mut e, Some("de-DE"), "Robin, stopp");
    assert_eq!(hooks(&o), vec![&H::Stop]);
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Running);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "Robin, warte")), vec![&H::Pause]);
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Paused);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "weiter")), vec![&H::Resume], "a paused task needs no name");
    // Running, a bare stopp is room talk: the name is needed.
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Running);
    assert!(hooks(&at_card(&mut e, Some("de-DE"), "stopp")).is_empty());
}

#[test]
fn a_no_with_more_words_changes_the_task_and_never_approves() {
    let mut e = session("de-DE");
    card(&mut e);
    let o = at_card(&mut e, Some("de-DE"), "Robin, nein, schick das nicht");
    let h = hooks(&o);
    assert!(!h.contains(&&H::Approve), "{h:?}");
    assert!(matches!(h.as_slice(), [H::Steer { text, .. }] if text.contains("schick das nicht")), "{h:?}");
}

#[test]
fn a_question_a_task_gets_a_german_answer_in_the_users_words() {
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Asking);
    assert!(matches!(hooks(&at_card(&mut e, Some("de-DE"), "nein")).as_slice(), [H::Answer { text, .. }] if text == "nein"));
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Asking);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "Robin, stopp")), vec![&H::Stop]);
}

/// Each way the language can differ from the one the card came up in. Only the last row approves.
#[test]
fn a_spoken_yes_needs_the_card_the_recogniser_and_the_setting_to_agree() {
    let yes = "Robin, ja";
    let verdict = |build: &dyn Fn() -> (Engine, Option<&'static str>)| {
        let (mut e, lang) = build();
        let o = at_card(&mut e, lang, yes);
        let approved = hooks(&o).contains(&&H::Approve);
        (approved, cards(&o))
    };
    // W4: English card, then the user switches to German while it is up.
    let (approved, shown) = verdict(&|| {
        let mut e = base();
        e.set_tables(checked());
        e.on_hello();
        e.on_speech("en-US", "en-US");
        card(&mut e);
        e.set_voice_language(Some("de-DE"));
        e.on_speech("de-DE", "de-DE");
        (e, Some("de-DE"))
    });
    assert!(!approved && shown == 1, "a card of another language");
    // W4: away and back while the card is up (the epoch, not the end state, counts).
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        card(&mut e);
        e.on_speech("en-US", "en-US");
        e.set_voice_language(None);
        e.on_speech("de-DE", "de-DE");
        e.set_voice_language(Some("de-DE"));
        (e, Some("de-DE"))
    });
    assert!(!approved, "switched away and back");
    // W6: a new connection says nothing about its recogniser before the card.
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        e.on_hello();
        card(&mut e);
        (e, Some("de-DE"))
    });
    assert!(!approved, "a fresh connection before `speech`");
    // The same, when the old connection ended instead.
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        e.on_disconnect(500.0);
        card(&mut e);
        (e, Some("de-DE"))
    });
    assert!(!approved, "a connection that ended");
    // W3: a sentence of another language than the card's.
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        card(&mut e);
        (e, Some("fr-FR"))
    });
    assert!(!approved, "a stale French sentence");
    // The recogniser fell back to English while German was wanted: its sentence is English.
    let (approved, _) = verdict(&|| {
        let mut e = base();
        e.set_tables(checked());
        e.on_hello();
        e.set_voice_language(Some("de-DE"));
        e.on_speech("en-US", "de-DE");
        card(&mut e);
        (e, Some("de-DE"))
    });
    assert!(!approved, "the recogniser is not in the wanted language");
    // A sentence with no language is English: not a German yes.
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        card(&mut e);
        (e, None)
    });
    assert!(!approved, "no `lang`");
    // Control: all three agree.
    let (approved, _) = verdict(&|| {
        let mut e = session("de-DE");
        card(&mut e);
        (e, Some("de-DE"))
    });
    assert!(approved);
}

#[test]
fn the_same_setting_sent_again_does_not_take_the_card_away() {
    let mut e = session("de-DE");
    card(&mut e);
    e.set_voice_language(Some("de-DE"));
    e.on_speech("de-DE", "de-DE");
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "Robin, ja")), vec![&H::Approve]);
}

#[test]
fn a_card_that_comes_up_after_the_reconnect_can_be_approved() {
    let mut e = session("de-DE");
    e.on_disconnect(500.0);
    e.on_hello();
    e.on_speech("de-DE", "de-DE");
    card(&mut e);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "Robin, ja")), vec![&H::Approve]);
}

#[test]
fn an_unchecked_language_never_approves_by_voice_or_by_a_settings_edit() {
    // The table that ships: no language is checked. The setting is a value Robin does not offer, so it counts as absent.
    let mut e = base();
    e.on_hello();
    e.set_voice_language(Some("de-DE"));
    e.on_speech("de-DE", "de-DE");
    card(&mut e);
    let o = at_card(&mut e, Some("de-DE"), "Robin, ja");
    assert!(hooks(&o).is_empty(), "{o:?}");
    // Short words still work: the user can stop and say no.
    let mut e = base();
    e.on_hello();
    e.on_speech("de-DE", "de-DE");
    card(&mut e);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "nein")), vec![&H::Deny]);
    // A table that is checked, but a setting that names a language the table lacks: it is English now, while the
    // recogniser still runs in German, so a spoken yes has no language to count in.
    let mut e = session("de-DE");
    e.set_voice_language(Some("xx-XX"));
    assert_eq!(e.card_words(), CardWords::ClickOnly);
}

#[test]
fn english_is_unchanged_by_default_with_an_old_app_and_with_a_british_recogniser() {
    // An app that never sends `speech`, English selected: the legacy case.
    let mut e = base();
    e.on_hello();
    card(&mut e);
    assert_eq!(e.card_words(), CardWords::English);
    assert_eq!(hooks(&at_card(&mut e, None, "Robin, yes")), vec![&H::Approve]);
    let mut e = base();
    e.on_hello();
    e.on_speech("en-GB", "en-GB");
    card(&mut e);
    assert_eq!(hooks(&at_card(&mut e, Some("en-GB"), "Robin, yes")), vec![&H::Approve]);
    // An English sentence when German is selected approves nothing.
    let mut e = session("de-DE");
    card(&mut e);
    assert!(hooks(&at_card(&mut e, Some("en-US"), "Robin, yes")).is_empty());
}

#[test]
fn an_old_app_with_a_german_setting_has_no_spoken_yes() {
    let mut e = base();
    e.set_tables(checked());
    e.on_hello();
    e.set_voice_language(Some("de-DE"));
    card(&mut e);
    assert_eq!(e.card_words(), CardWords::ClickOnly);
    assert!(hooks(&at_card(&mut e, Some("de-DE"), "Robin, ja")).is_empty());
}

#[test]
fn typed_words_follow_the_chosen_language_and_a_paste_never_approves() {
    let typed = |text: &str, pasted: &[(usize, usize)]| {
        let mut e = session("de-DE");
        card(&mut e);
        // Typed words need no 500 ms wait and no recogniser.
        let o = e.on_typed(1100.0, text, pasted);
        hooks(&o).into_iter().cloned().collect::<Vec<_>>()
    };
    assert_eq!(typed("ja", &[]), vec![H::Approve]);
    assert!(!typed("yes", &[]).contains(&H::Approve), "an English yes typed in a German session");
    // A paste during a task is data for that task, even when the user typed a yes beside it.
    let untrusted = |text: &str| H::Steer { text: text.into(), trust: crate::hands::Trust::Untrusted };
    assert_eq!(typed("ja", &[(0, 2)]), vec![untrusted("ja")]);
    for (locale, text, start) in [("de-DE", "ja x", 3), ("en-US", "yes x", 4)] {
        let mut e = session(locale);
        card(&mut e);
        let out = e.on_typed(1100.0, text, &[(start, start + 1)]);
        assert_eq!(hooks(&out), vec![&untrusted("x")], "{locale}");
        assert!(!out.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text == crate::engine::NO_SPOKEN_YES)),
            "a clipboard entry is not a spoken reply");
    }
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Running);
    assert_eq!(hooks(&e.on_typed(1100.0, "stopp", &[])), vec![&H::Stop]);
    // Typed words are not held to the recogniser: the app may have no speech engine at all.
    let mut e = base();
    e.set_tables(checked());
    e.on_hello();
    e.set_voice_language(Some("de-DE"));
    card(&mut e);
    assert_eq!(hooks(&e.on_typed(1100.0, "ja", &[])), vec![&H::Approve]);
}

#[test]
fn robins_own_german_and_japanese_speech_heard_again_approves_nothing() {
    let mut e = session("de-DE");
    card(&mut e);
    e.spoke(1500.0, "Wenn du sagst: ja mach das");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "ja mach das", true, 2000.0));
    assert!(hooks(&o).is_empty(), "{o:?}");

    let mut e = session("ja-JP");
    card(&mut e);
    e.spoke(1500.0, "確認です。はい送って");
    let o = e.on_transcript(2000.0, &say(Some("ja-JP"), 1, "はい送って", true, 2000.0));
    assert!(hooks(&o).is_empty(), "unspaced text is cut into characters for the echo check: {o:?}");
    // Control: the same words, when Robin said nothing, are a yes.
    let mut e = session("ja-JP");
    card(&mut e);
    assert_eq!(hooks(&e.on_transcript(2000.0, &say(Some("ja-JP"), 1, "はい送って", true, 2000.0))), vec![&H::Approve]);
}

#[test]
fn a_held_key_makes_a_bare_yes_addressed_to_robin() {
    let mut e = session("de-DE");
    card(&mut e);
    e.listen(1500.0, true);
    assert_eq!(hooks(&at_card(&mut e, Some("de-DE"), "ja")), vec![&H::Approve]);
}

#[test]
fn an_approval_begun_before_the_card_came_up_does_not_count_in_german_either() {
    let mut e = session("de-DE");
    card(&mut e);
    let early = Transcript { t_speech_end: Some(1100.0), ..say(Some("de-DE"), 1, "Robin, ja", true, 1700.0) };
    assert!(hooks(&e.on_transcript(1700.0, &early)).is_empty());
}

#[test]
fn a_partial_never_acts() {
    let mut e = session("de-DE");
    card(&mut e);
    for text in ["Robin, ja", "Robin, nein", "Robin, öffne Notes"] {
        let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, text, false, 2000.0));
        assert!(hooks(&o).is_empty() && opened(&o).is_empty() && asked(&o).is_none(), "{text}: {o:?}");
    }
}

#[test]
fn another_language_cancels_and_stops_with_no_task() {
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, stopp", true, 2000.0));
    assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::SpeakStop))), "{o:?}");
    assert!(hooks(&o).is_empty());
}

#[test]
fn an_app_is_opened_by_its_exact_name_on_a_final_text_only() {
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, öffne Notes", true, 2000.0));
    assert_eq!(opened(&o), vec!["/System/Applications/Notes.app".to_string()], "{o:?}");
    // An app that is nearly one is a task for the model, in the user's words.
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, öffne Nots", true, 2000.0));
    assert!(opened(&o).is_empty());
    assert!(matches!(hooks(&o).as_slice(), [H::Start { goal, .. }] if goal.to_lowercase().contains("nots")), "{o:?}");
    // A task that runs takes it as a steer.
    let mut e = session("de-DE");
    e.set_hands(1000.0, Mode::Running);
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, öffne Notes", true, 2000.0));
    assert!(opened(&o).is_empty() && matches!(hooks(&o).as_slice(), [H::Steer { .. }]), "{o:?}");
}

#[test]
fn an_order_keeps_the_users_own_words_and_a_question_goes_to_look() {
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, schreib Dana, dass ich später komme", true, 2000.0));
    assert!(matches!(hooks(&o).as_slice(), [H::Start { goal, .. }] if goal == "schreib Dana, dass ich später komme"), "{o:?}");
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, was steht auf dem Bildschirm", true, 2000.0));
    assert_eq!(asked(&o).as_deref(), Some("was steht auf dem Bildschirm"), "{o:?}");
    // No name, no order, whatever the words.
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Also, komm schon, schreib Dana", true, 2000.0));
    assert!(hooks(&o).is_empty() && asked(&o).is_none() && opened(&o).is_empty(), "{o:?}");
}

#[test]
fn english_words_in_a_german_session_are_a_task_not_an_app_to_open() {
    let mut e = session("de-DE");
    let o = e.on_transcript(2000.0, &say(Some("de-DE"), 1, "Robin, open Notes", true, 2000.0));
    assert!(opened(&o).is_empty(), "{o:?}");
    assert!(matches!(hooks(&o).as_slice(), [H::Start { goal, .. }] if goal == "open Notes"), "{o:?}");
}

#[test]
fn a_decomposed_accent_is_the_same_yes() {
    let mut e = session("es-ES");
    card(&mut e);
    assert_eq!(hooks(&at_card(&mut e, Some("es-ES"), "Robin, si\u{301}")), vec![&H::Approve]);
}

#[test]
fn the_english_readers_of_a_yes_stay_english_in_another_language() {
    use crate::agents::Hook as A;
    let reply = |o: &[Out]| o.iter().find_map(|x| if let Out::Agents(A::Reply(t)) = x { Some(t.clone()) } else { None });
    // Control: English, the job's question gets "yes do it".
    let mut e = base();
    e.set_job_question(Some((Q.into(), true)));
    let o = e.on_transcript(2000.0, &say(Some("en-US"), 1, "Robin, yes do it", true, 2000.0));
    assert!(reply(&o).is_some(), "{o:?}");
    // The same words in a German session do not answer it.
    let mut e = session("de-DE");
    e.set_job_question(Some((Q.into(), true)));
    let o = e.on_transcript(2000.0, &say(Some("en-US"), 1, "Robin, yes do it", true, 2000.0));
    assert!(reply(&o).is_none(), "{o:?}");
}

#[test]
fn only_a_german_sentence_is_taken_as_german_and_the_other_listeners_skip_it() {
    let e = session("de-DE");
    assert!(!e.is_english(&say(Some("de-DE"), 1, "Robin, ja", true, 0.0)));
    assert!(e.is_english(&say(Some("en-US"), 1, "Robin, yes", true, 0.0)));
    assert!(e.is_english(&say(None, 1, "Robin, yes", true, 0.0)));
}

#[test]
fn explicit_english_requires_the_selected_recogniser_and_a_matching_transcript() {
    for (selection, other) in [("en-GB", "en-US"), ("en-US", "en-GB")] {
        for (speech, lang, allowed) in [
            (Some((selection, selection)), None, true),
            (Some((selection, selection)), Some("EN"), true),
            (Some((selection, selection)), Some(selection), true),
            (Some((selection, selection)), Some(other), false),
            (Some((selection, selection)), Some("en-AU"), false),
            (Some((selection, selection)), Some("de-DE"), false),
            (Some((other, selection)), None, false),
            (Some((selection, other)), None, false),
            (Some((other, other)), None, false),
            (Some(("en", selection)), None, false),
            (Some(("", selection)), None, false),
            (None, None, false),
        ] {
            let mut e = base();
            e.on_hello();
            e.set_voice_language(Some(selection));
            if let Some((active, wanted)) = speech {
                e.on_speech(active, wanted);
            }
            card(&mut e);
            let out = at_card(&mut e, lang, "Robin, yes");
            assert_eq!(hooks(&out).contains(&&H::Approve), allowed, "{selection} {speech:?} {lang:?}");
            if lang.is_none() {
                assert_eq!(cards(&out), usize::from(!allowed));
            }
        }
    }
}

#[test]
fn explicit_english_stamps_survive_equivalent_settings_but_refuse_changes_and_reconnects() {
    let verdict = |change: fn(&mut Engine)| {
        let mut e = session("en-GB");
        card(&mut e);
        change(&mut e);
        hooks(&at_card(&mut e, None, "Robin, yes")).contains(&&H::Approve)
    };
    assert!(verdict(|e| {
        e.set_voice_language(Some("EN_gb"));
        e.on_speech("EN_gb", "en_GB");
    }));
    assert!(!verdict(|e| e.set_voice_language(Some("en-US"))));
    assert!(!verdict(|e| {
        // No recogniser update arrives while the selection is away.
        e.set_voice_language(Some("en-US"));
        e.set_voice_language(Some("en-GB"));
    }));
    assert!(!verdict(|e| {
        e.on_disconnect(1100.0);
        e.set_voice_language(None);
        e.set_voice_language(Some("en-GB"));
        e.on_hello();
        e.on_speech("en-GB", "en-GB");
    }));

    let mut e = base();
    e.on_hello();
    e.set_voice_language(Some("en-GB"));
    card(&mut e);
    e.on_speech("en-GB", "en-GB");
    assert!(!hooks(&at_card(&mut e, None, "Robin, yes")).contains(&&H::Approve));
    e.set_hands(2100.0, Mode::Running);
    e.set_hands(2200.0, Mode::Waiting);
    let out = e.on_transcript(3000.0, &say(Some("EN_gb"), 2, "Robin, yes", true, 3000.0));
    assert_eq!(hooks(&out), vec![&H::Approve]);
}
