//! Text actions on a dictation through the service: runs, chains, cancels, undo, the partial
//! answer, the actions file.

use super::*;
use crate::actions::{AS_PROMPT, CLEAN_UP, SUMMARIZE, TRANSLATE};
use crate::rewrite::fake::{Answer, Step};
use crate::rewrite::message;
use toolcrab_llm::Options;

const ID: &str = "20261120T000000-0001";

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| id.to_string()).collect()
}

/// A rig with the Done dictation `ID` ("Kept.", English), the language model ready.
fn started(name: &str) -> (Rig, DictationHandle) {
    let rig = rig(name);
    saved(&rig.store(), ID, State::Done, None);
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start();
    (rig, handle)
}

fn answer(rig: &Rig, answer: Answer) {
    lock(&rig.rewrite.answers).push_back(answer);
}

fn blocked(end: Result<String, RewriteError>) -> Answer {
    Answer {
        steps: vec![Step::Until(60_000)],
        end,
    }
}

fn calls(rig: &Rig) -> Vec<(String, String)> {
    lock(&rig.rewrite.calls).clone()
}

fn finished(handle: &DictationHandle) -> Dictation {
    wait_for("the action to end", || handle.snapshot().action.is_none());
    find(handle, ID)
}

fn waiting(rig: &Rig) {
    wait_for("the model to wait", || {
        rig.rewrite.waiting.load(Ordering::SeqCst)
    });
}

#[test]
fn a_run_replaces_the_text_keeps_the_one_before_and_fills_in_the_language() {
    let (rig, handle) = started("action-run");
    answer(&rig, blocked(Ok("  Kept, cleaned. ".into())));
    assert_eq!(handle.action_run(ID, &ids(&[CLEAN_UP]), None, None), Ok(()));
    let running = handle.snapshot().action.expect("running at once");
    assert_eq!(
        (running.id.as_str(), running.action.as_str()),
        (ID, CLEAN_UP)
    );
    waiting(&rig);
    rig.clock.advance(60_000);
    let d = finished(&handle);
    assert_eq!(d.text, "Kept, cleaned.");
    assert!(
        d.edited_at.is_some(),
        "an action result reads as an edited text"
    );
    assert_eq!(texts(&d), ["Kept."], "the recognition stays");
    assert_eq!(d.versions.len(), 1);
    assert_eq!(d.versions[0].text, "Kept.");
    assert_eq!(d.versions[0].edited_at, None);
    assert_eq!(d.versions[0].action.as_deref(), Some(CLEAN_UP));
    let (system, user) = calls(&rig).remove(0);
    assert!(system.contains("The transcript is in English."), "{system}");
    assert!(!system.contains("{LANG}"));
    assert_eq!(user, message("Kept."));
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.action_failure, None);
    assert!(
        snapshot.replacements.is_empty(),
        "a result that fixes no name teaches nothing"
    );
}

#[test]
fn a_chain_runs_each_on_the_result_before_and_undo_steps_back_to_the_original() {
    let (rig, handle) = started("action-chain");
    answer(&rig, Answer::text("Step one."));
    answer(&rig, Answer::text("Step two."));
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE]), None, None)
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, "Step two.");
    assert_eq!(calls(&rig)[1].1, message("Step one."));
    let steps: Vec<_> = d.versions.iter().map(|v| v.action.as_deref()).collect();
    assert_eq!(steps, [Some(CLEAN_UP), Some(SUMMARIZE)]);
    assert_eq!(handle.undo(ID), Ok(()));
    assert_eq!(find(&handle, ID).text, "Step one.");
    assert_eq!(handle.undo(ID), Ok(()));
    let back = find(&handle, ID);
    assert_eq!((back.text.as_str(), back.edited_at), ("Kept.", None));
    assert!(back.versions.is_empty());
    assert_eq!(handle.undo(ID), Err(Error::Refused(Refusal::NothingToUndo)));
    assert_eq!(
        rig.store().load(ID).unwrap(),
        Some(back),
        "written each time"
    );
}

#[test]
fn the_text_given_is_saved_first_and_is_what_the_action_works_on() {
    let (rig, handle) = started("action-text");
    answer(&rig, Answer::text("Theirs."));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), Some("  Typed by me. "), None)
        .unwrap();
    let d = finished(&handle);
    assert_eq!(calls(&rig)[0].1, message("Typed by me."));
    assert_eq!(d.text, "Theirs.");
    assert_eq!(d.versions[0].text, "Typed by me.");
    assert!(
        d.versions[0].edited_at.is_some(),
        "the edit is a text of its own"
    );
    handle.undo(ID).unwrap();
    assert_eq!(find(&handle, ID).text, "Typed by me.");
    assert_eq!(
        handle.action_run(ID, &ids(&[CLEAN_UP]), Some(" \n "), None),
        Err(Error::Refused(Refusal::EmptyText))
    );
    assert_eq!(calls(&rig).len(), 1, "a refused text runs nothing");
}

#[test]
fn a_cut_answer_becomes_the_text_and_stops_the_chain_as_a_failure() {
    let (rig, handle) = started("action-cut");
    answer(
        &rig,
        Answer {
            steps: vec![Step::Piece("Step")],
            end: Err(RewriteError::Cut("Step one, cut".into())),
        },
    );
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE]), None, None)
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, "Step one, cut", "the part written is kept");
    assert_eq!(d.versions.len(), 1, "Undo brings the text back");
    assert_eq!(calls(&rig).len(), 1, "the chain stops");
    assert_eq!(
        rig.store().load(ID).unwrap().unwrap().text,
        "Step one, cut",
        "saved"
    );
    let failure = handle.snapshot().action_failure.unwrap();
    assert_eq!(
        (failure.action.as_str(), failure.error),
        (CLEAN_UP, RewriteError::Cut("Step one, cut".into()))
    );
}

#[test]
fn a_failure_in_a_chain_stops_it_and_keeps_the_steps_before() {
    let (rig, handle) = started("action-fails");
    answer(&rig, Answer::text("Step one."));
    answer(
        &rig,
        Answer {
            steps: vec![],
            end: Err(RewriteError::Failed("out of memory".into())),
        },
    );
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE, AS_PROMPT]), None, None)
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, "Step one.");
    assert_eq!(d.versions.len(), 1);
    assert_eq!(calls(&rig).len(), 2, "the third never ran");
    let failure = handle.snapshot().action_failure.unwrap();
    assert_eq!(
        (failure.id.as_str(), failure.action.as_str()),
        (ID, SUMMARIZE)
    );
    assert_eq!(failure.error, RewriteError::Failed("out of memory".into()));
    answer(&rig, blocked(Ok("   ".into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    assert_eq!(
        handle.snapshot().action_failure,
        None,
        "a new run clears it"
    );
    waiting(&rig);
    rig.clock.advance(60_000);
    finished(&handle);
    let empty = handle.snapshot().action_failure.unwrap();
    assert_eq!(empty.error, RewriteError::Empty, "no text is a failure");
    assert_eq!(find(&handle, ID).text, "Step one.");
}

#[test]
fn an_action_deleted_before_its_step_of_the_chain_fails_as_unknown() {
    let (rig, handle) = started("action-gone");
    let own = handle.action_add("Formal", "Make it formal.").unwrap();
    answer(&rig, blocked(Ok("Step one.".into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP, &own.id]), None, None)
        .unwrap();
    waiting(&rig);
    handle.action_remove(&own.id).unwrap();
    rig.clock.advance(60_000);
    wait_for("the failure", || handle.snapshot().action_failure.is_some());
    let failure = handle.snapshot().action_failure.unwrap();
    assert_eq!(failure.error, RewriteError::UnknownAction(own.id));
    assert_eq!(find(&handle, ID).text, "Step one.");
    assert_eq!(calls(&rig).len(), 1);
}

#[test]
fn a_cancel_drops_the_step_at_work_and_keeps_the_steps_before() {
    let (rig, handle) = started("action-cancel");
    assert_eq!(handle.action_cancel(), Ok(false), "nothing runs");
    answer(&rig, Answer::text("Step one."));
    answer(&rig, blocked(Ok("Never.".into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE]), None, None)
        .unwrap();
    waiting(&rig);
    let running = handle.snapshot().action.unwrap();
    assert_eq!(
        (running.action.as_str(), running.chain_left),
        (SUMMARIZE, 0)
    );
    assert_eq!(handle.action_cancel(), Ok(true));
    let d = finished(&handle);
    assert_eq!(d.text, "Step one.");
    assert_eq!(d.versions.len(), 1);
    assert_eq!(
        handle.snapshot().action_failure,
        None,
        "a cancel is no failure"
    );
    answer(&rig, blocked(Ok("Never.".into())));
    handle
        .action_run(ID, &ids(&[AS_PROMPT]), None, None)
        .unwrap();
    waiting(&rig);
    handle.action_cancel().unwrap();
    assert_eq!(
        finished(&handle).text,
        "Step one.",
        "the text stays as before"
    );
}

/// Notes the action the snapshot names at the start of each call.
#[derive(Default)]
struct Onlooker {
    handle: OnceLock<DictationHandle>,
    seen: Mutex<Vec<Option<String>>>,
}

impl Rewriter for Onlooker {
    fn rewrite(
        &self,
        _: &str,
        _: &str,
        _: &Options,
        _: &mut dyn FnMut(&str),
        _: &AtomicBool,
    ) -> Result<String, RewriteError> {
        let shown = self.handle.get().and_then(|h| h.snapshot().action);
        lock(&self.seen).push(shown.map(|running| running.action));
        Ok("Rewritten.".into())
    }

    /// Slow: every new snapshot asks this, so a call made before its step is shown comes first.
    fn ready(&self) -> RewriterState {
        if self.handle.get().is_some() {
            thread::sleep(Duration::from_millis(100));
        }
        RewriterState::Ready
    }
}

#[test]
fn each_step_is_shown_before_the_model_is_asked() {
    let rig = rig("action-shown-first");
    saved(&rig.store(), ID, State::Done, None);
    let onlooker = Arc::new(Onlooker::default());
    let deps = Deps {
        rewriter: onlooker.clone(),
        ..rig.deps()
    };
    let handle = DictationHandle::start(deps, settings()).unwrap();
    wait_for("the load", || handle.snapshot().loaded);
    onlooker.handle.set(handle.clone()).ok().unwrap();
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE]), None, None)
        .unwrap();
    finished(&handle);
    assert_eq!(
        *lock(&onlooker.seen),
        [Some(CLEAN_UP.to_string()), Some(SUMMARIZE.to_string())]
    );
    handle.shutdown();
}

#[test]
fn one_action_at_a_time_and_its_text_is_not_changed_meanwhile() {
    let rig = rig("action-one");
    let other = "20261120T000000-0002";
    saved(&rig.store(), ID, State::Done, None);
    saved(&rig.store(), other, State::Done, None);
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start();
    answer(&rig, blocked(Ok("Done.".into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    assert_eq!(
        handle.action_run(other, &ids(&[CLEAN_UP]), None, None),
        Err(Error::ActionRunning)
    );
    assert_eq!(handle.edit(ID, "Mine."), Err(Error::ActionRunning));
    assert_eq!(handle.undo(ID), Err(Error::ActionRunning));
    assert_eq!(handle.edit(other, "Other."), Ok(true), "another dictation");
    waiting(&rig);
    rig.clock.advance(60_000);
    assert_eq!(finished(&handle).text, "Done.");
    assert_eq!(calls(&rig).len(), 1);
}

#[test]
fn deleting_the_dictation_cancels_its_action() {
    let (rig, handle) = started("action-delete");
    answer(&rig, blocked(Ok("Never.".into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    waiting(&rig);
    handle.delete(ID).unwrap();
    wait_for("the action to end", || handle.snapshot().action.is_none());
    let snapshot = handle.snapshot();
    assert!(snapshot.dictations.is_empty());
    assert_eq!(snapshot.action_failure, None);
    assert_eq!(rig.store().load(ID).unwrap(), None, "not written back");
}

#[test]
fn runs_that_cannot_start_are_refused_and_start_nothing() {
    let rig = rig("action-refusals");
    let failed = "20261120T000000-0002";
    saved(&rig.store(), ID, State::Done, None);
    saved(&rig.store(), failed, State::Pending, None);
    let handle = rig.start();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.rewriter, RewriterState::Absent);
    assert_eq!(snapshot.actions.len(), 4, "the built-in ones are listed");
    let clean = ids(&[CLEAN_UP]);
    assert_eq!(
        handle.action_run(ID, &clean, None, None),
        Err(Error::NoRewriter)
    );
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    assert_eq!(
        handle.action_run(failed, &clean, None, None),
        Err(Error::Refused(Refusal::Wrong {
            action: dictation::Action::Rewrite,
            state: State::Failed,
        }))
    );
    assert_eq!(
        handle.action_run("20261120T000000-0009", &clean, None, None),
        Err(Error::Unknown("20261120T000000-0009".into()))
    );
    assert_eq!(
        handle.action_run(ID, &[], None, None),
        Err(Error::NoActionGiven)
    );
    assert_eq!(
        handle.action_run(ID, &ids(&[CLEAN_UP, "nope"]), None, None),
        Err(Error::Action(ActionError::Unknown("nope".into())))
    );
    assert_eq!(handle.undo(ID), Err(Error::Refused(Refusal::NothingToUndo)));
    assert!(calls(&rig).is_empty());
    assert_eq!(handle.snapshot().action, None);
    assert_eq!(find(&handle, ID).text, "Kept.");
}

#[test]
fn the_partial_answer_reaches_the_snapshot_at_most_every_hundred_ms() {
    let (rig, handle) = started("action-partial");
    answer(
        &rig,
        Answer {
            steps: vec![
                Step::Piece("Hel"),
                Step::Piece("lo"),
                Step::Until(PARTIAL_EVERY_MS - 1),
                Step::Piece(","),
                Step::Until(1_000),
            ],
            end: Ok("Hello, world.".into()),
        },
    );
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    let partial = || handle.snapshot().action.map(|r| r.partial);
    let pieces = |n: usize| {
        wait_for("the pieces", || {
            rig.rewrite.pieces.load(Ordering::SeqCst) == n
        });
        // Taken after the pieces: the controller has seen them.
        handle.dismiss_language_hint().unwrap();
    };
    wait_for("the first piece", || partial().as_deref() == Some("Hel"));
    pieces(2);
    assert_eq!(partial().as_deref(), Some("Hel"), "the second waits");
    rig.clock.advance(PARTIAL_EVERY_MS - 1);
    pieces(3);
    assert_eq!(partial().as_deref(), Some("Hel"), "99 ms is not yet");
    rig.clock.advance(1);
    wait_for("the pieces so far", || {
        partial().as_deref() == Some("Hello,")
    });
    rig.clock.advance(1_000);
    assert_eq!(finished(&handle).text, "Hello, world.");
}

#[test]
fn versions_outlive_a_restart_and_an_old_file_without_them_loads() {
    let (rig, handle) = started("action-restart");
    assert!(find(&handle, ID).versions.is_empty(), "a file from before");
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    assert_eq!(finished(&handle).text, "KEPT.");
    handle.shutdown();
    let handle = rig.start();
    assert_eq!(find(&handle, ID).versions.len(), 1);
    handle.undo(ID).unwrap();
    let d = find(&handle, ID);
    assert_eq!((d.text.as_str(), d.edited_at), ("Kept.", None));
}

#[test]
fn actions_are_added_changed_reset_removed_and_kept_across_a_restart() {
    let (rig, handle) = started("action-edit");
    let own = handle.action_add(" Formal ", "Make it formal.").unwrap();
    assert_eq!((own.name.as_str(), own.builtin), ("Formal", false));
    assert_eq!(
        handle.action_add("formal", "x"),
        Err(Error::Action(ActionError::NameTaken("Formal".into())))
    );
    assert_eq!(
        handle.action_remove(CLEAN_UP),
        Err(Error::Action(ActionError::Builtin))
    );
    let edited = handle
        .action_update(SUMMARIZE, None, Some("One line."))
        .unwrap();
    assert!(edited.edited);
    handle.action_update(&own.id, Some("Polite"), None).unwrap();
    handle.shutdown();
    let handle = rig.start();
    let actions = handle.actions();
    assert_eq!(actions.len(), 5);
    assert_eq!(actions[2].instruction, "One line.");
    assert_eq!(
        (actions[4].name.as_str(), actions[4].instruction.as_str()),
        ("Polite", "Make it formal.")
    );
    handle
        .action_run(ID, std::slice::from_ref(&own.id), None, None)
        .unwrap();
    finished(&handle);
    assert_eq!(calls(&rig)[0].0, "Make it formal.", "used as it is");
    assert!(!handle.action_reset(SUMMARIZE).unwrap().edited);
    assert_eq!(handle.action_remove(&own.id).unwrap().name, "Polite");
    assert_eq!(handle.actions().len(), 4);
    let saved = rig.store().load_actions().unwrap();
    assert_eq!(saved, SavedActions::default(), "written each time");
}

#[test]
fn a_broken_actions_file_leaves_the_built_in_actions() {
    let rig = rig("action-broken");
    fs::create_dir_all(rig.root()).unwrap();
    fs::write(rig.root().join("actions.json"), b"{").unwrap();
    let handle = rig.start();
    let actions = handle.actions();
    assert_eq!(actions.len(), 4);
    assert!(actions.iter().all(|a| a.builtin && !a.edited));
    assert!(rig.root().join("actions.json.broken").exists());
}

const SAID: &str = "вчера мне тулкраб помог с кодом";
const FIXED: &str = "Вчера мне Toolcrab помог с кодом.";

/// As `started`, with a speech model to dictate with.
fn started_with_speech(name: &str) -> (Rig, DictationHandle) {
    let rig = rig(name);
    rig.install();
    saved(&rig.store(), ID, State::Done, None);
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start();
    (rig, handle)
}

fn learned(d: &Dictation) -> Vec<(String, String)> {
    d.learned
        .iter()
        .map(|e| (e.heard.clone(), e.written.clone()))
        .collect()
}

fn fixed(rig: &Rig, handle: &DictationHandle, said: &str, result: &str) -> Dictation {
    answer(rig, Answer::text(result));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), Some(said), None)
        .unwrap();
    finished(handle)
}

#[test]
fn a_result_that_fixes_a_name_teaches_it_to_the_next_chunks() {
    let (rig, handle) = started_with_speech("action-learns");
    let d = fixed(&rig, &handle, SAID, FIXED);
    let pair = vec![("тулкраб".to_string(), "Toolcrab".to_string())];
    assert_eq!(learned(&d), pair);
    assert_eq!(pairs(&handle), pair);
    assert_eq!(rig.store().load(ID).unwrap().unwrap().learned, d.learned);
    assert_eq!(d.text, FIXED, "the result is as the model gave it");
    rig.say(&[(1, " Пишу в тулкраб.")]);
    let id = rig.dictate(&handle, &one(1));
    assert_eq!(
        wait_state(&handle, &id, State::Done).text,
        "Пишу в Toolcrab."
    );
    assert_eq!(handle.undo(ID), Ok(()));
    let back = find(&handle, ID);
    assert_eq!(back.text, SAID);
    assert_eq!(learned(&back), pair, "undo keeps what it taught");
    assert_eq!(pairs(&handle), pair, "and the pair");
    handle.shutdown();
}

#[test]
fn each_step_of_a_chain_is_compared_with_the_text_just_before_it() {
    let (rig, handle) = started("action-learns-chain");
    answer(&rig, Answer::text(FIXED));
    answer(
        &rig,
        Answer::text("Вчера мне Toolcrab помог с кодом на ГитХабе."),
    );
    handle
        .action_run(ID, &ids(&[CLEAN_UP, SUMMARIZE]), Some(SAID), None)
        .unwrap();
    let d = finished(&handle);
    assert_eq!(
        learned(&d),
        [("тулкраб".to_string(), "Toolcrab".to_string())],
        "the second step added words and changed no name"
    );
    handle.shutdown();
}

#[test]
fn a_known_heard_is_never_overridden() {
    let (rig, handle) = started("action-learns-known");
    handle.replacement_add("Тулкраб", "toolcrab app").unwrap();
    let d = fixed(&rig, &handle, SAID, FIXED);
    assert!(d.learned.is_empty());
    assert_eq!(
        pairs(&handle),
        [("Тулкраб".to_string(), "toolcrab app".to_string())],
        "the user's pair stays"
    );
    let said = "вчера мне гитхап помог с кодом";
    let result = "Вчера мне GitHub помог с кодом.";
    let d = fixed(&rig, &handle, said, result);
    assert!(d.learned.is_empty(), "a built-in pair that is on blocks it");
    assert_eq!(pairs(&handle).len(), 1);
    handle.replacement_builtin("гитхап", false).unwrap();
    let d = fixed(&rig, &handle, said, result);
    assert_eq!(
        learned(&d),
        [("гитхап".to_string(), "GitHub".to_string())],
        "one switched off does not"
    );
    handle.shutdown();
}

#[test]
fn a_failed_or_cancelled_action_and_an_edit_teach_nothing() {
    let (rig, handle) = started("action-learns-nothing");
    answer(
        &rig,
        Answer {
            steps: vec![],
            end: Err(RewriteError::Failed("out of memory".into())),
        },
    );
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), Some(SAID), None)
        .unwrap();
    assert!(finished(&handle).learned.is_empty());
    answer(&rig, blocked(Ok(FIXED.into())));
    handle
        .action_run(ID, &ids(&[CLEAN_UP]), None, None)
        .unwrap();
    waiting(&rig);
    handle.action_cancel().unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, SAID);
    assert!(d.learned.is_empty());
    assert_eq!(handle.edit(ID, FIXED), Ok(true));
    assert!(find(&handle, ID).learned.is_empty());
    assert!(pairs(&handle).is_empty());
    handle.shutdown();
}

/// As `started`, with the dictation `ID` said in `lang` as `text`.
fn started_in(name: &str, lang: &str, text: &str) -> (Rig, DictationHandle) {
    let rig = rig(name);
    let mut d = saved(&rig.store(), ID, State::Done, None);
    d.chunks[0].lang = lang.into();
    d.chunks[0].text = text.into();
    d.text = text.into();
    rig.store().save(&d).unwrap();
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start();
    (rig, handle)
}

#[test]
fn summarize_runs_a_long_text_with_its_long_form_and_a_short_one_with_the_shipped_one() {
    use crate::actions::{for_text, shipped};
    let shipped = shipped(SUMMARIZE).unwrap();
    let long = "The team met today. ".repeat(12);
    let cases = [
        ("summarize-long", long.trim(), true),
        ("summarize-short", "The team met today.", false),
    ];
    for (name, text, is_long) in cases {
        let (rig, handle) = started_in(name, "en", text);
        answer(&rig, Answer::text("Met."));
        handle
            .action_run(ID, &ids(&[SUMMARIZE]), None, None)
            .unwrap();
        finished(&handle);
        let want = for_text(SUMMARIZE, shipped, text);
        assert_eq!(want != shipped, is_long, "{name}");
        let (system, _) = calls(&rig).remove(0);
        assert_eq!(system, want.replace("{LANG}", "English"), "{name}");
    }
}

const RUSSIAN: &str = "Привет, как дела?";
const GERMAN: &str = "Hallo, wie geht es dir?";

#[test]
fn a_translation_names_both_languages_sets_the_language_of_the_text_and_undo_gives_it_back() {
    let (rig, handle) = started_in("translate-run", "ru", RUSSIAN);
    answer(&rig, Answer::text(GERMAN));
    handle
        .action_run(ID, &ids(&[TRANSLATE]), None, Some("de"))
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, GERMAN);
    assert_eq!(d.text_lang.as_deref(), Some("de"));
    assert_eq!(d.versions.len(), 1);
    assert_eq!(d.versions[0].lang, None);
    assert_eq!(d.versions[0].action.as_deref(), Some(TRANSLATE));
    let (system, user) = calls(&rig).remove(0);
    assert!(
        system.contains("Translate the text from Russian into German."),
        "{system}"
    );
    assert!(!system.contains("{TARGET}") && !system.contains("{LANG}"));
    assert_eq!(user, message(RUSSIAN));
    assert_eq!(
        rig.store().load(ID).unwrap().unwrap().text_lang,
        d.text_lang
    );
    assert_eq!(handle.undo(ID), Ok(()));
    let back = find(&handle, ID);
    assert_eq!(
        (back.text.as_str(), back.text_lang.clone()),
        (RUSSIAN, None)
    );
    handle.shutdown();
}

#[test]
fn a_text_that_is_not_surely_in_its_tagged_language_still_leaves_that_language_by_default() {
    let rig = rig("translate-unsure-source");
    let mut d = saved(&rig.store(), ID, State::Done, None);
    d.chunks[0].lang = "ru".into();
    d.text = "Deploy the staging build and run the smoke tests, потом ok".into();
    rig.store().save(&d).unwrap();
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start_with(DictationSettings {
        languages: vec!["ru".into(), "en".into()],
        translate_to: crate::AUTO.into(),
        ..settings()
    });
    answer(&rig, Answer::text("Развернуть."));
    handle
        .action_run(ID, &ids(&[TRANSLATE]), None, None)
        .unwrap();
    finished(&handle);
    let (system, _) = calls(&rig).remove(0);
    assert!(
        system.contains("Translate the text from the language of the text into English."),
        "{system}"
    );
    handle.shutdown();
}

#[test]
fn the_step_after_a_translation_works_in_the_language_it_wrote() {
    let (rig, handle) = started_in("translate-then-summarize", "ru", RUSSIAN);
    answer(&rig, Answer::text(GERMAN));
    answer(&rig, Answer::text("Kurz."));
    handle
        .action_run(ID, &ids(&[TRANSLATE, SUMMARIZE]), None, Some("de"))
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, "Kurz.");
    let (system, _) = calls(&rig).remove(1);
    assert!(
        system.contains("German") && !system.contains("Russian"),
        "{system}"
    );
    handle.shutdown();
}

#[test]
fn a_translation_into_the_language_the_text_is_in_is_skipped_and_the_chain_goes_on() {
    let (rig, handle) = started("translate-skipped");
    answer(&rig, Answer::text("Clean."));
    handle
        .action_run(ID, &ids(&[TRANSLATE, CLEAN_UP]), None, Some("en"))
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, "Clean.");
    assert_eq!(calls(&rig).len(), 1, "only clean up ran");
    assert_eq!(d.versions.len(), 1);
    assert_eq!(d.versions[0].action.as_deref(), Some(CLEAN_UP));
    assert_eq!(d.text_lang, None);
    handle
        .action_run(ID, &ids(&[TRANSLATE]), None, Some("en"))
        .unwrap();
    let again = finished(&handle);
    assert_eq!(again, d, "nothing ran, nothing was made");
    assert_eq!(handle.snapshot().action_failure, None);
    handle.shutdown();
}

#[test]
fn a_translation_with_no_language_to_write_is_refused_before_anything_runs() {
    let rig = rig("translate-no-target");
    saved(&rig.store(), ID, State::Done, None);
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start_with(DictationSettings {
        languages: vec!["en".into()],
        ..settings()
    });
    assert_eq!(
        handle.action_run(ID, &ids(&[CLEAN_UP, TRANSLATE]), None, None),
        Err(Error::NoTargetLanguage)
    );
    assert!(calls(&rig).is_empty());
    assert_eq!(handle.snapshot().action, None);
    answer(&rig, Answer::text("Kept, in German."));
    assert_eq!(
        handle.action_run(ID, &ids(&[TRANSLATE]), None, Some("de")),
        Ok(())
    );
    finished(&handle);
    handle.shutdown();
}

#[test]
fn a_translation_teaches_no_names_where_another_action_would() {
    let (rig, handle) = started_with_speech("translate-learns-nothing");
    answer(&rig, Answer::text(FIXED));
    handle
        .action_run(ID, &ids(&[TRANSLATE]), Some(SAID), Some("en"))
        .unwrap();
    let d = finished(&handle);
    assert_eq!(d.text, FIXED);
    assert!(d.learned.is_empty());
    assert!(pairs(&handle).is_empty());
    handle.shutdown();
    let (rig, handle) = started_with_speech("translate-control");
    let d = fixed(&rig, &handle, SAID, FIXED);
    assert_eq!(
        learned(&d).len(),
        1,
        "the same result from clean up teaches"
    );
    handle.shutdown();
}
