//! The built-in replacements in the running service: applied with the user's, switched one by
//! one and all at once, and kept across a restart.

use super::*;

const SPOKEN: &str = " Пишу в клод кот на гитхап.";

fn text_of(rig: &Rig, handle: &DictationHandle) -> String {
    let id = rig.dictate(handle, &one(1));
    wait_state(handle, &id, State::Done).text
}

#[test]
fn a_switch_add_or_remove_applies_from_the_next_chunk() {
    let rig = rig("builtin-switch");
    rig.install();
    rig.say(&[(1, SPOKEN)]);
    let handle = rig.start();
    assert_eq!(text_of(&rig, &handle), "Пишу в Claude Code на GitHub.");
    let pair = handle.replacement_builtin(" КЛОД  кот ", false).unwrap();
    assert_eq!(
        (pair.heard.as_str(), pair.written.as_str()),
        ("клод кот", "Claude Code")
    );
    assert_eq!(handle.snapshot().builtin_off, ["клод кот"]);
    assert_eq!(
        text_of(&rig, &handle),
        "Пишу в клод кот на GitHub.",
        "switched off"
    );
    handle.replacement_builtin("клод кот", false).unwrap();
    assert_eq!(handle.snapshot().builtin_off, ["клод кот"], "twice is once");
    handle.replacement_add("Клод Кот", "a cat").unwrap();
    assert_eq!(text_of(&rig, &handle), "Пишу в a cat на GitHub.");
    handle.replacement_builtin("клод кот", true).unwrap();
    assert!(handle.snapshot().builtin_off.is_empty());
    assert_eq!(
        text_of(&rig, &handle),
        "Пишу в a cat на GitHub.",
        "the user's pair wins over the built-in one"
    );
    handle.replacement_add("ГИТХАП", "GitLab?").unwrap();
    assert_eq!(
        text_of(&rig, &handle),
        "Пишу в a cat на GitLab?.",
        "in another case too"
    );
    handle.replacement_remove("клод кот").unwrap();
    handle.replacement_remove("гитхап").unwrap();
    assert_eq!(
        text_of(&rig, &handle),
        "Пишу в Claude Code на GitHub.",
        "removed: the built-in pairs again"
    );
    handle.shutdown();
}

#[test]
fn an_unknown_built_in_is_refused_and_changes_nothing() {
    let rig = rig("builtin-unknown");
    let handle = rig.start();
    for heard in ["клод", "", "клод кот код"] {
        assert_eq!(
            handle.replacement_builtin(heard, false),
            Err(Error::UnknownBuiltin(heard.into()))
        );
    }
    assert!(handle.snapshot().builtin_off.is_empty());
    assert!(
        !rig.root().join("replacements.json").exists(),
        "nothing written"
    );
    handle.shutdown();
}

#[test]
fn a_name_switches_every_form_at_once_and_a_partly_off_one_completes() {
    let rig = rig("builtin-name");
    rig.install();
    rig.say(&[(1, " Пишу в клод кот и в клод код.")]);
    let handle = rig.start();
    handle.replacement_builtin("клод кот", false).unwrap();
    let forms = handle
        .replacement_builtin_name("claude code", false)
        .unwrap();
    assert_eq!(
        forms.len(),
        crate::service::builtin::named("Claude Code").len()
    );
    let off = handle.snapshot().builtin_off;
    assert_eq!(
        off.len(),
        forms.len(),
        "the one already off is not added twice"
    );
    assert_eq!(off[0], "клод кот");
    assert_eq!(text_of(&rig, &handle), "Пишу в клод кот и в клод код.");
    handle
        .replacement_builtin_name("Claude Code", true)
        .unwrap();
    assert!(handle.snapshot().builtin_off.is_empty());
    assert_eq!(
        text_of(&rig, &handle),
        "Пишу в Claude Code и в Claude Code."
    );
    assert_eq!(
        handle.replacement_builtin_name("Claude", false),
        Err(Error::UnknownBuiltin("Claude".into()))
    );
    assert!(handle.snapshot().builtin_off.is_empty());
    handle.shutdown();
}

#[test]
fn with_the_setting_off_only_the_users_pairs_apply() {
    let rig = rig("builtin-master");
    rig.install();
    rig.say(&[(1, SPOKEN)]);
    let handle = rig.start_with(DictationSettings {
        builtin_replacements: false,
        ..settings()
    });
    assert!(!handle.snapshot().builtin_on);
    handle.replacement_add("пишу", "Write").unwrap();
    assert_eq!(text_of(&rig, &handle), "Write в клод кот на гитхап.");
    handle.apply_settings(settings()).unwrap();
    assert!(handle.snapshot().builtin_on);
    assert_eq!(
        text_of(&rig, &handle),
        "Write в Claude Code на GitHub.",
        "turned on: rebuilt at once"
    );
    handle.shutdown();
}

#[test]
fn a_switched_off_built_in_stays_off_after_a_restart() {
    let rig = rig("builtin-restart");
    rig.install();
    rig.say(&[(1, SPOKEN)]);
    let handle = rig.start();
    handle.replacement_builtin("гитхап", false).unwrap();
    handle.shutdown();
    let saved = rig.store().load_replacements().unwrap();
    assert_eq!(saved.builtin_off, ["гитхап"]);
    let file = rig.root().join("replacements.json");
    let text = fs::read_to_string(&file).unwrap();
    let edited = text.replace("\"гитхап\"", "\"ГИТХАП\", \"no such pair\"");
    fs::write(&file, edited).unwrap();
    let handle = rig.start();
    assert_eq!(
        handle.snapshot().builtin_off,
        ["гитхап"],
        "folded, without an unknown one"
    );
    assert_eq!(text_of(&rig, &handle), "Пишу в Claude Code на гитхап.");
    handle.shutdown();
}
