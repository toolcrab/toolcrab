//! The user's own voice commands end to end: an insert in place of its phrase, a stop with its
//! own action and ending, the phrase rules across every kind and the file across restarts; and
//! the built-in stops with an ending, which take the same stop.

use super::*;
use crate::actions::{CLEAN_UP, SUMMARIZE};
use crate::review::{SEND_DELAY_MS, SEND_PREVIEW_MS};
use crate::rewrite::fake::Answer;

const SIGNATURE: &str = "Best regards,\nAlex";

fn term() -> AppId {
    AppId::bundle("com.apple.Terminal")
}

fn with(after: AfterStop, chain: &[&str]) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        auto_actions: chain.iter().map(|id| id.to_string()).collect(),
        ..settings()
    }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

fn insert(text: &str) -> Effect {
    Effect::Insert { text: text.into() }
}

fn stop(action: Option<&str>, ending: Ending) -> Effect {
    Effect::Stop(StopWith {
        action: action.map(str::to_string),
        ending,
    })
}

/// A rig with the terminal in front, pasting allowed and the text model `rewriter`, started
/// with `settings`.
fn started(
    name: &str,
    settings: DictationSettings,
    rewriter: RewriterState,
) -> (Rig, DictationHandle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = rewriter;
    let handle = rig.start_with(settings);
    (rig, handle)
}

/// Moves the clock by `ms` and waits for the controller to have looked at it.
fn tick(rig: &Rig, handle: &DictationHandle, settings: &DictationSettings, ms: u64) {
    rig.clock.advance(ms);
    handle.apply_settings(settings.clone()).unwrap();
}

/// Records pieces `ids` into a new dictation until a Stop said in them ends it; then waits
/// until it is done and its actions ended.
fn said_stop(rig: &Rig, handle: &DictationHandle, ids: &[u32]) -> Dictation {
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() >= 1);
    let speech = pieces(ids);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(handle, &id).state != State::Recording
    });
    assert_eq!(
        handle.stop(),
        Err(Error::NotRecording),
        "stopped by the phrase"
    );
    wait_state(handle, &id, State::Done);
    wait_for("the actions' end", || handle.snapshot().action.is_none());
    find(handle, &id)
}

fn review_state(handle: &DictationHandle) -> Option<ReviewState> {
    handle.snapshot().review.map(|r| r.state)
}

fn steps(d: &Dictation) -> Vec<Option<String>> {
    d.versions.iter().map(|v| v.action.clone()).collect()
}

#[test]
fn an_insert_takes_the_place_of_its_phrase_alone_at_a_sentence_end_and_mid_dictation() {
    let (rig, handle) = started("own-insert", settings(), RewriterState::Absent);
    rig.say(&[
        (2, " My signature."),
        (4, " Thanks for all. My signature!"),
        (6, " Please send it to, my address"),
        (7, " and call."),
    ]);
    handle
        .voice_command_add("Signature", &strings(&["my signature"]), insert(SIGNATURE))
        .unwrap();
    let address = insert("221B Baker Street");
    handle
        .voice_command_add("Address", &strings(&["my address"]), address)
        .unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4, 5, 6, 7]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        d.text,
        "w1. Best regards,\nAlex w3. Thanks for all. Best regards,\nAlex w5. Please send it to \
         221B Baker Street and call."
    );
    assert!(
        d.chunks.iter().all(|c| c.mark.is_none()),
        "words, not marks"
    );
    let saved = rig.store().load(&id).unwrap().unwrap();
    assert_eq!(
        (saved.joined(), &saved),
        (d.text.clone(), &d),
        "the chunks give it again"
    );
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping(d.text.clone())]);
    handle.shutdown();
}

#[test]
fn an_insert_is_no_replacement_and_delete_last_takes_it_out_like_words() {
    let (rig, handle) = started("own-insert-delete", settings(), RewriterState::Absent);
    rig.say(&[
        (2, " Okay, my signature."),
        (3, " Scratch that."),
        (4, " My signature."),
    ]);
    handle.replacement_add("alex", "Bob").unwrap();
    handle
        .voice_command_add("Signature", &strings(&["my signature"]), insert(SIGNATURE))
        .unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4, 5]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        d.text, "w1. Okay Best regards,\nAlex w5.",
        "the first insert went"
    );
    assert_eq!(
        marks(&d),
        [
            None,
            None,
            Some(Mark::Deleted),
            Some(Mark::Command(Command::DeleteLast)),
            None,
            None
        ]
    );
    handle.shutdown();
}

#[test]
fn with_voice_commands_off_an_own_phrase_is_written_as_words() {
    let off = DictationSettings {
        voice_commands: false,
        ..settings()
    };
    let (rig, handle) = started("own-off", off, RewriterState::Absent);
    rig.say(&[(2, " My signature.")]);
    handle
        .voice_command_add("Signature", &strings(&["my signature"]), insert(SIGNATURE))
        .unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2]));
    assert_eq!(
        wait_state(&handle, &id, State::Done).text,
        "w1. My signature."
    );
    handle.shutdown();
}

#[test]
fn a_stop_with_an_action_runs_it_after_the_automatic_ones_once_and_ends_as_it_says() {
    for set in [AfterStop::Paste, AfterStop::Review] {
        for ending in Ending::ALL {
            let name = format!("own-stop-{}-{}", set.as_config(), ending.key());
            let settings = DictationSettings {
                send_preview: true,
                ..with(set, &[CLEAN_UP])
            };
            let (rig, handle) = started(&name, settings.clone(), RewriterState::Ready);
            lock(&rig.rewrite.answers).push_back(Answer::text("Step one."));
            lock(&rig.rewrite.answers).push_back(Answer::text("Step two."));
            rig.say(&[(2, " Okay, ship it now.")]);
            let order = stop(Some(SUMMARIZE), ending);
            handle
                .voice_command_add("Ship", &strings(&["ship it now"]), order)
                .unwrap();
            let d = said_stop(&rig, &handle, &[1, 2, 3]);
            assert_eq!(d.text, "Step two.", "{name}");
            assert_eq!(
                d.versions[0].text, "w1. Okay w3.",
                "{name}: the phrase is no text"
            );
            assert_eq!(
                steps(&d),
                [Some(CLEAN_UP.into()), Some(SUMMARIZE.into())],
                "{name}"
            );
            let after = ending.after(set);
            let until_ms = rig.clock.now.load(Ordering::SeqCst) + SEND_PREVIEW_MS;
            match after {
                AfterStop::Paste => {
                    assert_eq!(review_state(&handle), None, "{name}");
                    tick(&rig, &handle, &settings, PASTE_DELAY_MS);
                    assert_eq!(
                        rig.outlet.calls(),
                        [Out::CopyKeeping("Step two.".into()), Out::Paste],
                        "{name}"
                    );
                }
                AfterStop::PasteAndSend => {
                    assert_eq!(
                        review_state(&handle),
                        Some(ReviewState::Sending { until_ms }),
                        "{name}: the preview"
                    );
                    tick(&rig, &handle, &settings, SEND_PREVIEW_MS);
                    tick(&rig, &handle, &settings, PASTE_DELAY_MS);
                    tick(&rig, &handle, &settings, SEND_DELAY_MS);
                    assert_eq!(
                        rig.outlet.calls(),
                        [Out::CopyKeeping("Step two.".into()), Out::Paste, Out::Enter],
                        "{name}"
                    );
                }
                AfterStop::Review => {
                    assert_eq!(review_state(&handle), Some(ReviewState::Open), "{name}");
                    tick(&rig, &handle, &settings, PASTE_DELAY_MS + SEND_PREVIEW_MS);
                    assert!(rig.outlet.calls().is_empty(), "{name}");
                }
            }
            assert_eq!(lock(&rig.rewrite.calls).len(), 2, "{name}");
            handle.shutdown();
        }
    }
}

#[test]
fn an_action_among_the_automatic_ones_runs_once_and_none_runs_only_those() {
    let settings = with(AfterStop::Review, &[SUMMARIZE]);
    let (rig, handle) = started("own-stop-once", settings, RewriterState::Ready);
    rig.say(&[(2, " Ship it now."), (4, " Just stop now.")]);
    let order = stop(Some(SUMMARIZE), Ending::AsSet);
    handle
        .voice_command_add("Ship", &strings(&["ship it now"]), order)
        .unwrap();
    let plain = stop(None, Ending::AsSet);
    handle
        .voice_command_add("Plain", &strings(&["just stop now"]), plain)
        .unwrap();
    let d = said_stop(&rig, &handle, &[1, 2, 3]);
    assert_eq!(steps(&d), [Some(SUMMARIZE.into())], "not twice");
    let kept = StopWith {
        action: Some(SUMMARIZE.into()),
        ending: Ending::Review,
    };
    assert_eq!(d.stopped_by, Some(kept), "with the ending set at the stop");
    handle.review_close(&d.id, None).unwrap();
    let d = said_stop(&rig, &handle, &[3, 4, 5]);
    assert_eq!(
        steps(&d),
        [Some(SUMMARIZE.into())],
        "the automatic one alone"
    );
    assert_eq!(
        d.stopped_by,
        Some(StopWith::default().pinned(AfterStop::Review)),
        "the same as the built-in Stop: only the ending is kept"
    );
    assert_eq!(lock(&rig.rewrite.calls).len(), 2);
    handle.shutdown();
}

#[test]
fn without_a_paste_target_a_stop_that_pastes_stays_in_review_with_copy_only() {
    for ending in [Ending::Paste, Ending::PasteAndSend] {
        let name = format!("own-stop-home-{}", ending.key());
        let settings = with(AfterStop::Paste, &[]);
        let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
        *lock(&rig.outlet.frontmost) = Some(AppId::bundle("dev.toolcrab"));
        *lock(&rig.outlet.toolcrab_active) = true;
        rig.say(&[(2, " Ship it now.")]);
        handle
            .voice_command_add("Ship", &strings(&["ship it now"]), stop(None, ending))
            .unwrap();
        let d = said_stop(&rig, &handle, &[1, 2, 3]);
        assert_eq!(d.text, "w1. w3.");
        let review = handle.snapshot().review.expect("kept in review");
        assert_eq!(
            (review.can_paste, review.state),
            (false, ReviewState::Open),
            "{name}"
        );
        tick(
            &rig,
            &handle,
            &settings,
            PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS,
        );
        assert!(rig.outlet.calls().is_empty(), "{name}: nothing pasted");
        handle.shutdown();
    }
}

#[test]
fn without_the_send_preview_a_stop_that_sends_sends_at_once() {
    let settings = DictationSettings {
        send_preview: false,
        ..with(AfterStop::Review, &[])
    };
    let (rig, handle) = started(
        "own-stop-no-preview",
        settings.clone(),
        RewriterState::Ready,
    );
    lock(&rig.rewrite.answers).push_back(Answer::text("Step one."));
    rig.say(&[(2, " Ship it now.")]);
    let order = stop(Some(SUMMARIZE), Ending::PasteAndSend);
    handle
        .voice_command_add("Ship", &strings(&["ship it now"]), order)
        .unwrap();
    let d = said_stop(&rig, &handle, &[1, 2, 3]);
    assert_eq!(d.text, "Step one.");
    assert_eq!(review_state(&handle), None, "no preview");
    tick(&rig, &handle, &settings, PASTE_DELAY_MS);
    tick(&rig, &handle, &settings, SEND_DELAY_MS);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("Step one.".into()), Out::Paste, Out::Enter]
    );
    handle.shutdown();
}

#[test]
fn without_the_text_model_or_with_its_action_deleted_a_stop_skips_the_action_and_still_ends() {
    for deleted in [false, true] {
        let name = format!("own-stop-skipped-{deleted}");
        let settings = with(AfterStop::Review, &[]);
        let rewriter = if deleted {
            RewriterState::Ready
        } else {
            RewriterState::Absent
        };
        let (rig, handle) = started(&name, settings.clone(), rewriter);
        rig.say(&[(2, " Ship it now.")]);
        let mine = handle.action_add("Mine", "Do it.").unwrap().id;
        let order = stop(Some(&mine), Ending::Paste);
        let added = handle
            .voice_command_add("Ship", &strings(&["ship it now"]), order.clone())
            .unwrap();
        if deleted {
            handle.action_remove(&mine).unwrap();
        }
        let rows = handle.voice_commands();
        assert_eq!(
            rows[0].command, added,
            "{name}: the command stays as it was"
        );
        assert_eq!(rows[0].action_missing, deleted, "{name}");
        let d = said_stop(&rig, &handle, &[1, 2, 3]);
        assert_eq!(
            (d.text.as_str(), d.versions.len()),
            ("w1. w3.", 0),
            "{name}"
        );
        assert_eq!(
            review_state(&handle),
            None,
            "{name}: the ending still applies"
        );
        tick(&rig, &handle, &settings, PASTE_DELAY_MS);
        assert_eq!(
            rig.outlet.calls(),
            [Out::CopyKeeping("w1. w3.".into()), Out::Paste],
            "{name}"
        );
        assert!(lock(&rig.rewrite.calls).is_empty(), "{name}");
        assert_eq!(
            handle.snapshot().action_failure,
            None,
            "{name}: no failure either"
        );
        handle.shutdown();
    }
}

#[test]
fn inside_a_continuation_a_stop_only_stops_and_the_review_waits_again() {
    let settings = with(AfterStop::Review, &[]);
    let (rig, handle) = started("own-stop-continued", settings.clone(), RewriterState::Ready);
    rig.say(&[(3, " Ship it now.")]);
    let order = stop(Some(SUMMARIZE), Ending::PasteAndSend);
    handle
        .voice_command_add("Ship", &strings(&["ship it now"]), order.clone())
        .unwrap();
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    let before = wav::sample_count(&rig.store().audio_path(&id).unwrap()).unwrap() as usize;
    handle.review_continue(&id, None, None).unwrap();
    let speech = pieces(&[2, 3, 4]);
    rig.record(&id, &speech, before + speech.len());
    wait_for("the stop", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).state != State::Recording
    });
    wait_for("the merge", || {
        review_state(&handle) == Some(ReviewState::Open)
    });
    let d = find(&handle, &id);
    let Effect::Stop(with) = order else {
        unreachable!("a stop")
    };
    assert_eq!(
        (d.text.as_str(), d.stopped_by.as_ref()),
        ("w1. w2. w4.", Some(&with)),
        "the last stop is noted; the review holds the text"
    );
    assert_eq!(steps(&d), [None], "the merge only, no action");
    tick(
        &rig,
        &handle,
        &settings,
        PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS,
    );
    assert!(rig.outlet.calls().is_empty(), "nothing pasted or sent");
    assert!(lock(&rig.rewrite.calls).is_empty());
    handle.shutdown();
}

#[test]
fn two_own_commands_in_one_dictation_insert_and_then_stop() {
    let settings = with(AfterStop::Paste, &[]);
    let (rig, handle) = started("own-two", settings.clone(), RewriterState::Absent);
    rig.say(&[(2, " Thanks, my signature."), (3, " Ship it now.")]);
    handle
        .voice_command_add("Signature", &strings(&["my signature"]), insert(SIGNATURE))
        .unwrap();
    handle
        .voice_command_add(
            "Ship",
            &strings(&["ship it now"]),
            stop(None, Ending::Review),
        )
        .unwrap();
    let d = said_stop(&rig, &handle, &[1, 2, 3, 4]);
    assert_eq!(d.text, "w1. Thanks Best regards,\nAlex w4.");
    assert_eq!(
        review_state(&handle),
        Some(ReviewState::Open),
        "its ending, not the setting"
    );
    tick(&rig, &handle, &settings, PASTE_DELAY_MS);
    assert!(rig.outlet.calls().is_empty());
    handle.shutdown();
}

#[test]
fn bad_own_commands_are_refused_and_nothing_is_written() {
    let (rig, handle) = started("own-refused", settings(), RewriterState::Absent);
    let file = rig.root().join("voice_commands.json");
    handle
        .voice_phrase_add(Command::Stop, "that will do")
        .unwrap();
    let refused =
        |said: &str, effect: Effect| handle.voice_command_add("Mine", &strings(&[said]), effect);
    let phrase = |said: &str, error| {
        Err(Error::VoiceCommand(CommandError::Phrase(
            said.into(),
            error,
        )))
    };
    assert_eq!(
        refused("New line", insert("x")),
        phrase("New line", PhraseError::Taken(Command::NewLine)),
        "a built-in phrase"
    );
    assert_eq!(
        refused("That will do!", insert("x")),
        phrase("That will do!", PhraseError::Taken(Command::Stop)),
        "an own phrase of a built-in command"
    );
    assert_eq!(
        refused("fine words", stop(Some("no_such"), Ending::AsSet)),
        Err(Error::Action(crate::actions::ActionError::Unknown(
            "no_such".into()
        )))
    );
    assert_eq!(
        refused("fine words", insert("  ")),
        Err(Error::VoiceCommand(CommandError::EmptyText))
    );
    assert!(!file.exists(), "nothing written");
    let made = handle
        .voice_command_add("Mine", &strings(&["fine words"]), insert("x"))
        .unwrap();
    assert_eq!(
        handle.voice_phrase_add(Command::NewLine, "Fine words."),
        Err(Error::VoicePhrase(PhraseError::TakenByOwn("Mine".into()))),
        "the own phrases of the built-in commands see the own commands"
    );
    assert_eq!(
        refused("FINE words", insert("y")),
        phrase("FINE words", PhraseError::TakenByOwn("Mine".into()))
    );
    let change = |id: &str, effect| CommandChange {
        id: id.into(),
        effect: Some(effect),
        ..CommandChange::default()
    };
    assert_eq!(
        handle.voice_command_update(change("v0000", insert("z"))),
        Err(Error::VoiceCommand(CommandError::Unknown("v0000".into())))
    );
    assert_eq!(
        handle.voice_command_update(change(&made.id, stop(Some("no_such"), Ending::Paste))),
        Err(Error::Action(crate::actions::ActionError::Unknown(
            "no_such".into()
        )))
    );
    let rows: Vec<OwnCommand> = handle
        .voice_commands()
        .into_iter()
        .map(|r| r.command)
        .collect();
    assert_eq!(
        rows,
        std::slice::from_ref(&made),
        "refused changes change nothing"
    );
    assert_eq!(handle.voice_command_remove("v0000"), Ok(None));
    assert_eq!(handle.voice_command_remove(&made.id), Ok(Some(made)));
    assert!(handle.voice_commands().is_empty());
    handle.shutdown();
}

#[test]
fn own_commands_survive_a_restart_and_a_broken_or_hand_made_file_keeps_the_phrases() {
    let (rig, handle) = started("own-store", settings(), RewriterState::Absent);
    handle
        .voice_phrase_add(Command::Stop, "that will do")
        .unwrap();
    let sig = handle
        .voice_command_add("Signature", &strings(&["my signature"]), insert(SIGNATURE))
        .unwrap();
    let ship = handle
        .voice_command_add(
            "Ship",
            &strings(&["ship it now", "send it off"]),
            stop(Some(SUMMARIZE), Ending::PasteAndSend),
        )
        .unwrap();
    assert_ne!(sig.id, ship.id);
    rig.say(&[(2, " Hello there.")]);
    let id = rig.dictate(&handle, &pieces(&[1, 2]));
    wait_state(&handle, &id, State::Done);
    handle.shutdown();
    let file = rig.root().join("voice_commands.json");
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        !text.contains("Hello") && !text.contains("w1"),
        "no dictated text: {text}"
    );

    let handle = rig.start();
    let rows: Vec<OwnCommand> = handle
        .voice_commands()
        .into_iter()
        .map(|r| r.command)
        .collect();
    assert_eq!(rows, [sig.clone(), ship.clone()], "across a restart");
    assert_eq!(handle.voice_phrases().len(), 1);
    handle.shutdown();

    let hand_made = r#"{"version":1,"commands":[
        {"id":"v1","name":"A","phrases":["new line","that will do","my address"],
         "effect":{"kind":"insert","text":"x"}},
        {"id":"v2","name":"B","phrases":["MY ADDRESS"],"effect":{"kind":"stop"}}]}"#;
    fs::write(&file, hand_made).unwrap();
    let handle = rig.start();
    let rows = handle.voice_commands();
    let kept: Vec<(&str, Vec<String>)> = rows
        .iter()
        .map(|r| (r.command.id.as_str(), r.command.phrases.clone()))
        .collect();
    assert_eq!(
        kept,
        [("v1", strings(&["my address"])), ("v2", Vec::new())],
        "taken phrases go, the commands stay"
    );
    assert_eq!(rows[1].command.effect, stop(None, Ending::AsSet));
    assert_eq!(handle.voice_phrases().len(), 1, "the own phrases stay");
    handle.shutdown();

    for broken in [
        "not json",
        r#"{"version":9,"commands":[]}"#,
        r#"{"version":1,"commands":[{"id":"v1","name":"A","phrases":[],"effect":{"kind":"later"}}]}"#,
    ] {
        fs::write(&file, broken).unwrap();
        let handle = rig.start();
        assert!(
            handle.voice_commands().is_empty(),
            "{broken}: starts without them"
        );
        assert_eq!(
            handle.voice_phrases(),
            [UserPhrase {
                command: Command::Stop,
                phrase: "that will do".into()
            }],
            "{broken}: the phrases stay"
        );
        let said = super::super::voice::command("new line", &[], &[]).map(|s| s.does);
        assert_eq!(
            said,
            Some(Does::Command(Command::NewLine)),
            "the built-in ones too"
        );
        handle.shutdown();
    }
    assert!(rig.root().join("voice_commands.json.broken").exists());
    assert!(!file.exists(), "moved aside, not rewritten");
    let handle = rig.start();
    assert!(
        handle.voice_commands().is_empty(),
        "an old data folder: no file, none"
    );
    assert_eq!(handle.voice_phrases().len(), 1);
    handle.shutdown();
}

#[test]
fn an_own_stop_phrase_the_draft_heard_leaves_the_text_though_the_final_decode_mishears_it() {
    let drafts = DictationSettings {
        live_draft: true,
        ..with(AfterStop::Review, &[])
    };
    let (rig, handle) = started("own-draft-misheard", drafts, RewriterState::Absent);
    rig.say(&[(2, " Send the report, finish and paste.")]);
    rig.decode_again(&[(2, " Send the report. Finish and pace.")]);
    handle
        .voice_command_add(
            "Ship",
            &strings(&["finish and paste"]),
            stop(None, Ending::Paste),
        )
        .unwrap();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = said_then_paused(2);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || find(&handle, &id).state != State::Recording);
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Send the report.");
    assert_eq!(d.stopped_by.map(|with| with.ending), Some(Ending::Paste));
    handle.shutdown();
}

#[test]
fn a_draft_that_ends_with_an_own_phrase_closes_its_insert_or_stops_with_its_ending() {
    let drafts = DictationSettings {
        live_draft: true,
        ..with(AfterStop::Paste, &[])
    };
    let (rig, handle) = started("own-draft", drafts, RewriterState::Absent);
    rig.say(&[
        (2, " Вот и всё, отправь как есть."),
        (3, " Привет, моя подпись."),
    ]);
    handle
        .voice_command_add(
            "Ship",
            &strings(&["отправь как есть"]),
            stop(None, Ending::Review),
        )
        .unwrap();
    handle
        .voice_command_add("Signature", &strings(&["моя подпись"]), insert(SIGNATURE))
        .unwrap();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = said_then_paused(3);
    rig.record(&id, &first, first.len());
    wait_for("the cut", || find(&handle, &id).chunks.len() == 2);
    let live = find(&handle, &id);
    assert_eq!(live.state, State::Recording, "an insert goes on");
    assert_eq!(live.text, "Привет Best regards,\nAlex");
    let speech = said_then_paused(2);
    rig.record(&id, &speech, first.len() + speech.len());
    wait_for("the stop", || find(&handle, &id).state != State::Recording);
    assert_eq!(
        review_state(&handle),
        Some(ReviewState::Open),
        "opened at the stop"
    );
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Привет Best regards,\nAlex Вот и всё");
    let kept = d.stopped_by.clone().expect("kept for the delivery");
    assert_eq!(kept.ending, Ending::Review);
    assert!(rig.outlet.calls().is_empty(), "kept in review, not pasted");
    handle.shutdown();
}

#[test]
fn a_built_in_stop_and_paste_or_send_ends_as_it_says_whatever_after_stop_says() {
    for set in AfterStop::ALL {
        for (said, ending) in [
            (" Okay, stop and paste.", Ending::Paste),
            (" Okay, закончи запись и отправь!", Ending::PasteAndSend),
        ] {
            let name = format!("built-in-stop-{}-{}", set.as_config(), ending.key());
            let settings = with(set, &[]);
            let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
            rig.say(&[(2, said)]);
            let d = said_stop(&rig, &handle, &[1, 2, 3]);
            assert_eq!(d.text, "w1. Okay w3.", "{name}: the phrase is no text");
            let with = StopWith {
                action: None,
                ending,
            };
            assert_eq!(d.stopped_by, Some(with), "{name}");
            assert_eq!(review_state(&handle), None, "{name}: no review, no preview");
            tick(&rig, &handle, &settings, PASTE_DELAY_MS);
            tick(&rig, &handle, &settings, SEND_DELAY_MS);
            let mut want = vec![Out::CopyKeeping("w1. Okay w3.".into()), Out::Paste];
            if ending == Ending::PasteAndSend {
                want.push(Out::Enter);
            }
            assert_eq!(rig.outlet.calls(), want, "{name}");
            handle.shutdown();
        }
    }
}

#[test]
fn without_a_paste_target_a_built_in_stop_and_paste_or_send_stays_in_review_as_an_own_one() {
    for (i, said) in [
        " Stop and paste.",
        " Stop recording and send.",
        " Stop recordings and send.",
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("built-in-stop-home-{i}");
        let settings = with(AfterStop::Paste, &[]);
        let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
        *lock(&rig.outlet.frontmost) = Some(AppId::bundle("dev.toolcrab"));
        *lock(&rig.outlet.toolcrab_active) = true;
        rig.say(&[(2, said)]);
        let d = said_stop(&rig, &handle, &[1, 2, 3]);
        assert_eq!(d.text, "w1. w3.", "{name}");
        let review = handle.snapshot().review.expect("kept in review");
        assert_eq!(
            (review.can_paste, review.state),
            (false, ReviewState::Open),
            "{name}"
        );
        tick(
            &rig,
            &handle,
            &settings,
            PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS,
        );
        assert!(rig.outlet.calls().is_empty(), "{name}: nothing pasted");
        handle.shutdown();
    }
}

#[test]
fn a_stop_to_an_ending_ends_as_it_says_and_as_set_is_the_plain_stop() {
    for (ending, set) in [
        (Ending::Review, AfterStop::Paste),
        (Ending::Paste, AfterStop::Review),
        (Ending::AsSet, AfterStop::Review),
    ] {
        let name = format!("stop-to-{}", ending.key());
        let settings = with(set, &[]);
        let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
        let id = handle.start_recording().unwrap();
        wait_for("the preload", || rig.loads() >= 1);
        let speech = pieces(&[1, 2]);
        rig.record(&id, &speech, speech.len());
        assert_eq!(handle.stop_to(ending, false), Ok(id.clone()), "{name}");
        wait_state(&handle, &id, State::Done);
        let d = find(&handle, &id);
        let want = StopWith::default().pinned(ending.after(set));
        assert_eq!(d.stopped_by, Some(want), "{name}");
        tick(&rig, &handle, &settings, PASTE_DELAY_MS);
        if ending.after(set) == AfterStop::Review {
            assert_eq!(review_state(&handle), Some(ReviewState::Open), "{name}");
            assert!(rig.outlet.calls().is_empty(), "{name}");
        } else {
            assert_eq!(review_state(&handle), None, "{name}");
            assert_eq!(
                rig.outlet.calls(),
                [Out::CopyKeeping(d.text.clone()), Out::Paste],
                "{name}"
            );
        }
        assert_eq!(
            handle.stop_to(ending, false),
            Err(Error::NotRecording),
            "{name}"
        );
        handle.shutdown();
    }
}

/// What an agent's stop or retry with `ending` under the setting `set` is pinned to.
fn agents(ending: Ending, set: AfterStop) -> Ending {
    match ending.after(set) {
        AfterStop::Review => Ending::Review,
        AfterStop::Paste | AfterStop::PasteAndSend => Ending::Paste,
    }
}

#[test]
fn an_agents_stop_never_presses_enter_whatever_its_ending_or_the_setting() {
    for set in AfterStop::ALL {
        for ending in Ending::ALL {
            let name = format!("agent-stop-{}-{}", set.as_config(), ending.key());
            let settings = with(set, &[]);
            let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
            let id = handle.start_recording().unwrap();
            wait_for("the preload", || rig.loads() >= 1);
            let speech = pieces(&[1, 2]);
            rig.record(&id, &speech, speech.len());
            assert_eq!(handle.stop_to(ending, true), Ok(id.clone()), "{name}");
            let d = wait_state(&handle, &id, State::Done);
            let pinned = agents(ending, set);
            let want = StopWith {
                action: None,
                ending: pinned,
            };
            assert_eq!(d.stopped_by, Some(want), "{name}: pinned at the stop");
            tick(
                &rig,
                &handle,
                &settings,
                PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS,
            );
            if pinned == Ending::Review {
                assert_eq!(review_state(&handle), Some(ReviewState::Open), "{name}");
                assert!(rig.outlet.calls().is_empty(), "{name}");
            } else {
                assert_eq!(review_state(&handle), None, "{name}");
                assert_eq!(
                    rig.outlet.calls(),
                    [Out::CopyKeeping(d.text.clone()), Out::Paste],
                    "{name}: pasted, never sent"
                );
            }
            handle.shutdown();
        }
    }
}

#[test]
fn a_setting_changed_to_paste_and_send_after_a_stop_sends_neither_an_agents_nor_the_users() {
    for agent in [false, true] {
        let name = format!("agent-stop-then-set-{agent}");
        let rig = rig(&name);
        *lock(&rig.outlet.frontmost) = Some(term());
        *lock(&rig.outlet.can_paste) = true;
        let handle = rig.start_with(with(AfterStop::Paste, &[]));
        let id = handle.start_recording().unwrap();
        let speech = pieces(&[1, 2]);
        rig.record(&id, &speech, speech.len());
        assert_eq!(handle.stop_to(Ending::AsSet, agent), Ok(id.clone()));
        assert_eq!(find(&handle, &id).waiting, Some(Waiting::NoModel), "{name}");
        rig.install();
        let sending = with(AfterStop::PasteAndSend, &[]);
        handle.apply_settings(sending.clone()).unwrap();
        let d = wait_state(&handle, &id, State::Done);
        tick(&rig, &handle, &sending, PASTE_DELAY_MS);
        tick(&rig, &handle, &sending, SEND_DELAY_MS);
        let want = [Out::CopyKeeping(d.text.clone()), Out::Paste];
        assert_eq!(rig.outlet.calls(), want, "{name}");
        handle.shutdown();
    }
}

#[test]
fn an_agents_retry_never_presses_enter_and_the_users_ends_as_the_stop_said() {
    let send = Some(StopWith {
        action: None,
        ending: Ending::PasteAndSend,
    });
    for (stopped_by, set) in [
        (None, AfterStop::PasteAndSend),
        (send.clone(), AfterStop::Paste),
        (None, AfterStop::Paste),
    ] {
        for (agent, all) in [(false, false), (true, false), (true, true)] {
            let name = format!(
                "agent-retry-{}-{}-{agent}-{all}",
                stopped_by.is_some(),
                set.as_config()
            );
            let settings = with(set, &[]);
            let (rig, handle) = started(&name, settings.clone(), RewriterState::Absent);
            *lock(&rig.engines.fail) = Some(4);
            let id = handle.start_recording().unwrap();
            wait_for("the preload", || rig.loads() >= 1);
            let speech = one(4);
            rig.record(&id, &speech, speech.len());
            let ending = stopped_by
                .as_ref()
                .map_or(Ending::AsSet, |with| with.ending);
            handle.stop_to(ending, false).unwrap();
            wait_state(&handle, &id, State::Failed);
            *lock(&rig.engines.fail) = None;
            if all {
                assert_eq!(handle.retry_failed(agent), Ok(1), "{name}");
            } else {
                handle.retry(&id, agent).unwrap();
            }
            let d = wait_state(&handle, &id, State::Done);
            tick(&rig, &handle, &settings, PASTE_DELAY_MS);
            tick(&rig, &handle, &settings, SEND_DELAY_MS);
            let sent = stopped_by
                .as_ref()
                .map_or(Ending::AsSet, |with| with.ending)
                .after(set)
                == AfterStop::PasteAndSend;
            let mut want = vec![Out::CopyKeeping(d.text.clone()), Out::Paste];
            if sent && !agent {
                want.push(Out::Enter);
            }
            assert_eq!(rig.outlet.calls(), want, "{name}");
            if agent {
                let pinned = StopWith {
                    action: None,
                    ending: Ending::Paste,
                };
                assert_eq!(d.stopped_by, Some(pinned), "{name}");
            } else {
                let kept = StopWith::default().pinned(ending.after(set));
                assert_eq!(
                    d.stopped_by,
                    Some(kept),
                    "{name}: the user's retry keeps it"
                );
            }
            handle.shutdown();
        }
    }
}

#[test]
fn saved_phrases_now_taken_by_stop_and_paste_or_send_go_on_load_and_their_command_stays() {
    let (rig, handle) = started("built-in-stop-taken", settings(), RewriterState::Absent);
    handle.shutdown();
    fs::create_dir_all(rig.root()).unwrap();
    let phrases = r#"{"version":1,"phrases":[{"command":"stop","phrase":"Stop and paste"},
        {"command":"new_line","phrase":"go on now"},
        {"command":"stop","phrase":"закончи запись и вставь"}]}"#;
    fs::write(rig.root().join("voice_phrases.json"), phrases).unwrap();
    let commands = r#"{"version":1,"commands":[
        {"id":"v1","name":"Ship","phrases":["stop recording and send","ship it now"],
         "effect":{"kind":"stop","ending":"paste_and_send"}},
        {"id":"v2","name":"Paste","phrases":["STOP AND PASTE"],"effect":{"kind":"stop"}}]}"#;
    fs::write(rig.root().join("voice_commands.json"), commands).unwrap();
    let handle = rig.start();
    assert_eq!(
        handle.voice_phrases(),
        [UserPhrase {
            command: Command::NewLine,
            phrase: "go on now".into()
        }],
        "the built-in phrase wins; the others stay"
    );
    let kept: Vec<(String, Vec<String>)> = handle
        .voice_commands()
        .into_iter()
        .map(|r| (r.command.id, r.command.phrases))
        .collect();
    assert_eq!(
        kept,
        [
            ("v1".into(), strings(&["ship it now"])),
            ("v2".into(), Vec::new())
        ],
        "taken phrases go, the commands stay"
    );
    assert_eq!(
        handle.voice_phrase_add(Command::Stop, "stop and send"),
        Err(Error::VoicePhrase(PhraseError::Taken(Command::StopAndSend)))
    );
    handle.shutdown();
}
