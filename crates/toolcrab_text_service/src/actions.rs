//! Text actions: an instruction the text model follows to rewrite a text (a dictation's, for
//! one). Four are built in (`CLEAN_UP`, `AS_PROMPT`, `SUMMARIZE`, `TRANSLATE`), the user adds
//! their own and may change a built-in one's instruction. Pure: names and instructions are
//! checked here, dictation's controller writes `actions.json`.

use serde::{Deserialize, Serialize};
use toolcrab_llm::{ModelKind, Options};

pub const CLEAN_UP: &str = "clean_up";
pub const AS_PROMPT: &str = "as_prompt";
pub const SUMMARIZE: &str = "summarize";
pub const TRANSLATE: &str = "translate";

/// The longest name, in characters after `clean_name`.
pub const MAX_NAME_CHARS: usize = 40;
/// The longest instruction, in characters after trimming.
pub const MAX_INSTRUCTION_CHARS: usize = 4_000;
/// The most actions of the user's own.
pub const MAX_OWN: usize = 20;

struct Builtin {
    id: &'static str,
    name: &'static str,
    instruction: &'static str,
}

/// In the order offered.
const BUILTINS: [Builtin; 4] = [
    Builtin {
        id: CLEAN_UP,
        name: "Clean up",
        instruction: include_str!("clean_up.txt"),
    },
    Builtin {
        id: AS_PROMPT,
        name: "As a prompt",
        instruction: include_str!("as_prompt.txt"),
    },
    Builtin {
        id: SUMMARIZE,
        name: "Summarize",
        instruction: concat!(
            include_str!("summarize/head.txt"),
            include_str!("summarize/short.txt"),
            " ",
            include_str!("summarize/rules.txt"),
            include_str!("summarize/short_size.txt"),
            include_str!("summarize/answer.txt"),
        ),
    },
    Builtin {
        id: TRANSLATE,
        name: "Translate",
        instruction: include_str!("translate.txt"),
    },
];

/// An action as offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// A built-in id (`CLEAN_UP`, …) or the id of one of the user's (`new_id`); never changes.
    pub id: String,
    /// The user's name; for a built-in one its English name, which the UI shows translated by
    /// `id`.
    pub name: String,
    /// What the model is told; may hold `prompt::LANG`.
    pub instruction: String,
    pub builtin: bool,
    /// A built-in action whose instruction the user changed; `reset` gives the shipped one back.
    pub edited: bool,
}

/// One of the user's actions, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnAction {
    pub id: String,
    pub name: String,
    pub instruction: String,
}

/// The user's instruction for a built-in action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Override {
    /// A built-in id.
    pub id: String,
    pub instruction: String,
}

/// What `actions.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedActions {
    /// The user's, in the order added.
    #[serde(default)]
    pub own: Vec<OwnAction>,
    #[serde(default)]
    pub overrides: Vec<Override>,
}

/// Why a change of the actions is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    /// The name is nothing but whitespace.
    EmptyName,
    /// Longer than `MAX_NAME_CHARS`.
    NameTooLong,
    /// Another action, built in or own, has this name ignoring case; its spelling.
    NameTaken(String),
    EmptyInstruction,
    /// Longer than `MAX_INSTRUCTION_CHARS`.
    InstructionTooLong,
    /// `MAX_OWN` actions of the user's exist.
    TooMany,
    /// A rename or delete of a built-in action.
    Builtin,
    /// A reset of an action of the user's.
    NotBuiltin,
    /// No action has this id.
    Unknown(String),
    /// The chosen text model cannot do this action well (`runs_on`); the action's id.
    TooSmallModel(String),
}

/// An id for an action of the user's from a random part, such as `a7f3a`. Built-in ids are
/// words, never `a` and four hex digits, so it never takes one.
pub fn new_id(random: u16) -> String {
    format!("a{random:04x}")
}

/// `name` trimmed with each run of whitespace inside made one space, or why it is refused.
pub fn clean_name(name: &str) -> Result<String, ActionError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        Err(ActionError::EmptyName)
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err(ActionError::NameTooLong)
    } else {
        Ok(name)
    }
}

/// `instruction` trimmed, or why it is refused.
pub fn clean_instruction(instruction: &str) -> Result<String, ActionError> {
    let instruction = instruction.trim();
    if instruction.is_empty() {
        Err(ActionError::EmptyInstruction)
    } else if instruction.chars().count() > MAX_INSTRUCTION_CHARS {
        Err(ActionError::InstructionTooLong)
    } else {
        Ok(instruction.to_string())
    }
}

fn builtin(id: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.id == id)
}

/// Whether `id` is a built-in action's.
pub fn is_builtin(id: &str) -> bool {
    builtin(id).is_some()
}

/// The engine options of a run of action `id`: Clean up and Translate restate the whole text
/// (`Options::restates`).
pub fn options(id: &str) -> Options {
    Options {
        restates: matches!(id, CLEAN_UP | TRANSLATE),
        ..Options::default()
    }
}

/// The shipped instruction of built-in action `id`, trimmed.
pub fn shipped(id: &str) -> Option<&'static str> {
    builtin(id).map(|b| b.instruction.trim())
}

/// The shipped Summarize for a long text (`prompt::is_long`): its main points.
const SUMMARIZE_LONG: &str = concat!(
    include_str!("summarize/head.txt"),
    include_str!("summarize/long.txt"),
    " ",
    include_str!("summarize/rules.txt"),
    include_str!("summarize/answer.txt"),
);

/// The instruction a run of action `id` on `text` uses: for the shipped Summarize on a long text
/// (`prompt::is_long`) its long form, else `instruction` as it is. An edited instruction wins
/// for every length.
pub fn for_text<'a>(id: &str, instruction: &'a str, text: &str) -> &'a str {
    if id == SUMMARIZE && shipped(id) == Some(instruction) && crate::prompt::is_long(text) {
        SUMMARIZE_LONG.trim()
    } else {
        instruction
    }
}

/// Refuses `name` (cleaned) when another action than `except` has it, ignoring case.
fn free(saved: &SavedActions, name: &str, except: Option<&str>) -> Result<(), ActionError> {
    let key = name.to_lowercase();
    let builtins = BUILTINS.iter().map(|b| (b.id, b.name));
    let own = saved.own.iter().map(|a| (a.id.as_str(), a.name.as_str()));
    match builtins
        .chain(own)
        .find(|(id, other)| Some(*id) != except && other.to_lowercase() == key)
    {
        Some((_, other)) => Err(ActionError::NameTaken(other.to_string())),
        None => Ok(()),
    }
}

/// Every action: the built-in ones, then the user's in order.
pub fn list(saved: &SavedActions) -> Vec<Action> {
    let builtins = BUILTINS.iter().map(|b| {
        let edited = saved.overrides.iter().find(|o| o.id == b.id);
        Action {
            id: b.id.into(),
            name: b.name.into(),
            instruction: edited
                .map_or(b.instruction.trim(), |o| o.instruction.as_str())
                .into(),
            builtin: true,
            edited: edited.is_some(),
        }
    });
    let own = saved.own.iter().map(|a| Action {
        id: a.id.clone(),
        name: a.name.clone(),
        instruction: a.instruction.clone(),
        builtin: false,
        edited: false,
    });
    builtins.chain(own).collect()
}

/// Whether text model `kind` is offered action `id`: `AS_PROMPT` asks too much of
/// `ModelKind::Gemma4E2b`; every other action runs on every model.
pub fn runs_on(id: &str, kind: ModelKind) -> bool {
    !(id == AS_PROMPT && kind == ModelKind::Gemma4E2b)
}

/// `list` without the actions `kind` is not offered (`runs_on`).
pub fn offered(saved: &SavedActions, kind: ModelKind) -> Vec<Action> {
    list(saved)
        .into_iter()
        .filter(|a| runs_on(&a.id, kind))
        .collect()
}

/// The action `id`.
pub fn find(saved: &SavedActions, id: &str) -> Result<Action, ActionError> {
    list(saved)
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ActionError::Unknown(id.into()))
}

/// Adds an action of the user's with id `id` (free, from `new_id`) at the end; the action.
pub fn add(
    saved: &mut SavedActions,
    id: String,
    name: &str,
    instruction: &str,
) -> Result<Action, ActionError> {
    let name = clean_name(name)?;
    free(saved, &name, None)?;
    let instruction = clean_instruction(instruction)?;
    if saved.own.len() >= MAX_OWN {
        return Err(ActionError::TooMany);
    }
    saved.own.push(OwnAction {
        id: id.clone(),
        name,
        instruction,
    });
    find(saved, &id)
}

/// Gives action `id` the name and the instruction given; a built-in one takes only an
/// instruction, and its shipped one removes the override. The action.
pub fn update(
    saved: &mut SavedActions,
    id: &str,
    name: Option<&str>,
    instruction: Option<&str>,
) -> Result<Action, ActionError> {
    let instruction = instruction.map(clean_instruction).transpose()?;
    if let Some(shipped) = shipped(id) {
        if name.is_some() {
            return Err(ActionError::Builtin);
        }
        if let Some(instruction) = instruction {
            saved.overrides.retain(|o| o.id != id);
            if instruction != shipped {
                saved.overrides.push(Override {
                    id: id.into(),
                    instruction,
                });
            }
        }
        return find(saved, id);
    }
    let name = name.map(clean_name).transpose()?;
    if let Some(name) = &name {
        free(saved, name, Some(id))?;
    }
    let own = saved
        .own
        .iter_mut()
        .find(|a| a.id == id)
        .ok_or_else(|| ActionError::Unknown(id.into()))?;
    if let Some(name) = name {
        own.name = name;
    }
    if let Some(instruction) = instruction {
        own.instruction = instruction;
    }
    find(saved, id)
}

/// Gives built-in action `id` its shipped instruction back; the action.
pub fn reset(saved: &mut SavedActions, id: &str) -> Result<Action, ActionError> {
    if !is_builtin(id) {
        find(saved, id)?;
        return Err(ActionError::NotBuiltin);
    }
    saved.overrides.retain(|o| o.id != id);
    find(saved, id)
}

/// Removes the action `id` of the user's; the one removed.
pub fn remove(saved: &mut SavedActions, id: &str) -> Result<Action, ActionError> {
    if is_builtin(id) {
        return Err(ActionError::Builtin);
    }
    let action = find(saved, id)?;
    saved.own.retain(|a| a.id != id);
    Ok(action)
}

/// What a file edited by hand may keep: the own actions `add` takes (ids once) and the
/// overrides of known built-in actions with an instruction `update` takes, in order; an own
/// action whose name is taken stays under the first free `"{name} 2"`, `"{name} 3"`, ….
pub fn checked(file: SavedActions) -> SavedActions {
    let mut saved = SavedActions::default();
    for a in file.own {
        if is_builtin(&a.id) || saved.own.iter().any(|o| o.id == a.id) {
            continue;
        }
        let Ok(base) = clean_name(&a.name) else {
            continue;
        };
        let mut name = base.clone();
        let mut n = 1;
        while let Err(ActionError::NameTaken(_)) =
            add(&mut saved, a.id.clone(), &name, &a.instruction)
        {
            n += 1;
            let suffix = format!(" {n}");
            let keep = MAX_NAME_CHARS - suffix.chars().count();
            let cut: String = base.chars().take(keep).collect();
            name = format!("{}{suffix}", cut.trim_end());
        }
    }
    for o in file.overrides {
        if is_builtin(&o.id) {
            let _ = update(&mut saved, &o.id, None, Some(&o.instruction));
        }
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_own(n: usize) -> SavedActions {
        let mut saved = SavedActions::default();
        for i in 0..n {
            add(&mut saved, new_id(i as u16), &format!("Mine {i}"), "Do it.").unwrap();
        }
        saved
    }

    #[test]
    fn only_the_smallest_model_goes_without_as_a_prompt_and_own_actions_stay() {
        let saved = with_own(1);
        let ids =
            |kind| -> Vec<String> { offered(&saved, kind).into_iter().map(|a| a.id).collect() };
        let all: Vec<String> = list(&saved).into_iter().map(|a| a.id).collect();
        assert_eq!(ids(ModelKind::Gemma4E4b), all);
        assert_eq!(ids(ModelKind::Gemma4_12b), all);
        assert_eq!(
            ids(ModelKind::Gemma4E2b),
            [CLEAN_UP, SUMMARIZE, TRANSLATE, "a0000"]
        );
        for kind in ModelKind::ALL {
            assert!(
                runs_on(CLEAN_UP, kind)
                    && runs_on(SUMMARIZE, kind)
                    && runs_on(TRANSLATE, kind)
                    && runs_on("a0000", kind)
            );
            assert_eq!(
                runs_on(AS_PROMPT, kind),
                kind != ModelKind::Gemma4E2b,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_built_in_actions_come_first_with_their_shipped_instruction() {
        let saved = with_own(1);
        let all = list(&saved);
        let ids: Vec<&str> = all.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, [CLEAN_UP, AS_PROMPT, SUMMARIZE, TRANSLATE, "a0000"]);
        assert!(all[..4].iter().all(|a| a.builtin && !a.edited));
        assert!(!all[4].builtin);
        for a in &all[..4] {
            assert!(a.instruction.contains(crate::prompt::LANG), "{}", a.id);
            assert_eq!(a.instruction, a.instruction.trim());
        }
        assert!(all[1].instruction.contains("Відкриті питання"));
    }

    #[test]
    fn a_long_text_gets_the_long_summarize_only_when_its_instruction_is_the_shipped_one() {
        let long = "A short one here. ".repeat(crate::prompt::LONG_SENTENCES + 1);
        let short = "A short one here.";
        let summarize = shipped(SUMMARIZE).unwrap();
        assert_eq!(for_text(SUMMARIZE, summarize, &long), SUMMARIZE_LONG.trim());
        assert_eq!(for_text(SUMMARIZE, summarize, short), summarize);
        assert_ne!(SUMMARIZE_LONG.trim(), summarize);
        let clean_up = shipped(CLEAN_UP).unwrap();
        for (id, instruction) in [
            (SUMMARIZE, "One line in {LANG}."),
            (CLEAN_UP, clean_up),
            ("a0000", summarize),
        ] {
            assert_eq!(for_text(id, instruction, &long), instruction, "{id}");
        }
    }

    #[test]
    fn both_forms_of_summarize_hold_the_same_language_paragraph_and_are_trimmed() {
        let paragraph = |form: &'static str| {
            form.split("\n\n")
                .find(|p| p.contains(crate::prompt::LANG))
                .unwrap()
        };
        let (short, long) = (shipped(SUMMARIZE).unwrap(), SUMMARIZE_LONG.trim());
        assert_eq!(
            paragraph(short),
            "Write the summary in {LANG}. A text that is not in English gets a summary that is \
             not in English. English technical terms stay in English."
        );
        assert_eq!(paragraph(long), paragraph(short));
        let run = for_text(SUMMARIZE, short, &"A short one here. ".repeat(11));
        assert_eq!(run, long);
        assert_eq!(run, run.trim());
    }

    #[test]
    fn names_are_refused_empty_over_forty_characters_or_taken_in_any_case() {
        let mut saved = SavedActions::default();
        for empty in ["", "  ", "\n\t"] {
            assert_eq!(
                add(&mut saved, new_id(1), empty, "x"),
                Err(ActionError::EmptyName)
            );
        }
        let forty = "я".repeat(MAX_NAME_CHARS);
        let added = add(&mut saved, new_id(1), &format!("  {forty} "), "x").unwrap();
        assert_eq!(added.name, forty, "40 characters, not bytes");
        let over = "я".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            add(&mut saved, new_id(2), &over, "x"),
            Err(ActionError::NameTooLong)
        );
        assert_eq!(
            add(&mut saved, new_id(2), "CLEAN   up", "x"),
            Err(ActionError::NameTaken("Clean up".into())),
            "a built-in name, any case and spacing"
        );
        assert_eq!(
            add(&mut saved, new_id(2), &forty.to_uppercase(), "x"),
            Err(ActionError::NameTaken(forty.clone()))
        );
        assert_eq!(saved.own.len(), 1, "a refusal adds nothing");
        let named = add(&mut saved, new_id(2), "  Formal   tone ", "x").unwrap();
        assert_eq!(named.name, "Formal tone");
    }

    #[test]
    fn instructions_are_refused_empty_or_over_four_thousand_characters() {
        let mut saved = SavedActions::default();
        assert_eq!(
            add(&mut saved, new_id(1), "A", " \n "),
            Err(ActionError::EmptyInstruction)
        );
        let most = "ї".repeat(MAX_INSTRUCTION_CHARS);
        let added = add(&mut saved, new_id(1), "A", &format!("\n{most}\n")).unwrap();
        assert_eq!(added.instruction, most);
        let over = "ї".repeat(MAX_INSTRUCTION_CHARS + 1);
        assert_eq!(
            add(&mut saved, new_id(2), "B", &over),
            Err(ActionError::InstructionTooLong)
        );
        assert_eq!(
            update(&mut saved, "a0001", None, Some(&over)),
            Err(ActionError::InstructionTooLong)
        );
        assert_eq!(
            update(&mut saved, CLEAN_UP, None, Some("")),
            Err(ActionError::EmptyInstruction)
        );
        assert_eq!(saved.own[0].instruction, most, "unchanged");
    }

    #[test]
    fn twenty_own_actions_at_most() {
        let mut saved = with_own(MAX_OWN - 1);
        add(&mut saved, new_id(100), "Twentieth", "x").unwrap();
        assert_eq!(saved.own.len(), MAX_OWN);
        assert_eq!(
            add(&mut saved, new_id(101), "Twenty-first", "x"),
            Err(ActionError::TooMany)
        );
        remove(&mut saved, &new_id(100)).unwrap();
        add(&mut saved, new_id(101), "Twenty-first", "x").unwrap();
        assert_eq!(list(&saved).len(), 4 + MAX_OWN);
    }

    #[test]
    fn a_built_in_action_takes_an_instruction_only_and_reset_gives_the_shipped_one_back() {
        let mut saved = SavedActions::default();
        assert_eq!(
            update(&mut saved, SUMMARIZE, Some("Short"), None),
            Err(ActionError::Builtin)
        );
        assert_eq!(remove(&mut saved, SUMMARIZE), Err(ActionError::Builtin));
        let edited = update(&mut saved, SUMMARIZE, None, Some(" One line in {LANG}. ")).unwrap();
        assert_eq!(
            (edited.instruction.as_str(), edited.edited),
            ("One line in {LANG}.", true)
        );
        let shipped = shipped(SUMMARIZE).unwrap().to_string();
        let back = update(&mut saved, SUMMARIZE, None, Some(&shipped)).unwrap();
        assert!(!back.edited, "the shipped text is no override");
        assert!(saved.overrides.is_empty());
        update(&mut saved, SUMMARIZE, None, Some("Mine.")).unwrap();
        let reset_one = reset(&mut saved, SUMMARIZE).unwrap();
        assert_eq!((reset_one.instruction, reset_one.edited), (shipped, false));
        assert_eq!(reset(&mut saved, SUMMARIZE).map(|a| a.edited), Ok(false));
        let own = add(&mut saved, new_id(1), "Mine", "x").unwrap();
        assert_eq!(reset(&mut saved, &own.id), Err(ActionError::NotBuiltin));
        assert_eq!(
            reset(&mut saved, "a9999"),
            Err(ActionError::Unknown("a9999".into()))
        );
    }

    #[test]
    fn an_own_action_is_renamed_edited_and_removed_by_id() {
        let mut saved = with_own(2);
        let renamed = update(&mut saved, "a0000", Some(" mine 0 "), None).unwrap();
        assert_eq!(renamed.name, "mine 0", "its own name in another case");
        assert_eq!(
            update(&mut saved, "a0000", Some("MINE 1"), None),
            Err(ActionError::NameTaken("Mine 1".into()))
        );
        assert_eq!(
            update(&mut saved, "a0000", Some("Summarize"), Some("y")),
            Err(ActionError::NameTaken("Summarize".into()))
        );
        assert_eq!(
            saved.own[0].instruction, "Do it.",
            "a refusal changes nothing"
        );
        let both = update(&mut saved, "a0000", Some("New"), Some("New text.")).unwrap();
        assert_eq!(
            (both.name.as_str(), both.instruction.as_str()),
            ("New", "New text.")
        );
        assert_eq!(
            update(&mut saved, "nope", None, Some("x")),
            Err(ActionError::Unknown("nope".into()))
        );
        assert_eq!(remove(&mut saved, "a0001").unwrap().name, "Mine 1");
        assert_eq!(
            remove(&mut saved, "a0001"),
            Err(ActionError::Unknown("a0001".into()))
        );
        assert_eq!(saved.own.len(), 1);
    }

    #[test]
    fn a_file_edited_by_hand_keeps_only_what_the_calls_take() {
        let own = |id: &str, name: &str, instruction: &str| OwnAction {
            id: id.into(),
            name: name.into(),
            instruction: instruction.into(),
        };
        let file = SavedActions {
            own: vec![
                own("a0001", "Good", "x"),
                own("a0001", "Same id", "x"),
                own(CLEAN_UP, "Takes a built-in id", "x"),
                own("a0002", "good", "x"),
                own("a0003", "", "x"),
                own("a0004", "No text", " "),
            ],
            overrides: vec![
                Override {
                    id: "nope".into(),
                    instruction: "x".into(),
                },
                Override {
                    id: AS_PROMPT.into(),
                    instruction: "Mine.".into(),
                },
            ],
        };
        let saved = checked(file);
        assert_eq!(
            saved.own,
            [own("a0001", "Good", "x"), own("a0002", "good 2", "x")]
        );
        assert_eq!(
            saved.overrides,
            [Override {
                id: AS_PROMPT.into(),
                instruction: "Mine.".into()
            }]
        );
    }

    #[test]
    fn the_shipped_translate_and_summarize_instructions_name_no_speech_and_read_without_a_source() {
        use crate::prompt::fill;
        let summary = (
            None,
            "Write the summary in the language of the text.",
            "Write the summary in Russian.",
        );
        let cases = [
            (
                TRANSLATE,
                shipped(TRANSLATE).unwrap(),
                Some("en"),
                "Translate the text from the language of the text into English.",
                "Translate the text from Russian into English.",
            ),
            (
                SUMMARIZE,
                shipped(SUMMARIZE).unwrap(),
                summary.0,
                summary.1,
                summary.2,
            ),
            (
                "summarize long",
                SUMMARIZE_LONG.trim(),
                summary.0,
                summary.1,
                summary.2,
            ),
        ];
        for (id, instruction, target, unknown, russian) in cases {
            let filled = fill(instruction, None, target);
            assert!(
                !filled.contains("{LANG}") && !filled.contains("{TARGET}"),
                "{id}"
            );
            let lower = filled.to_lowercase();
            // "the speaker", not "speaker": a native speaker of the target language is the reader.
            for speech in ["dictat", "transcript", "speech", "the speaker"] {
                assert!(!lower.contains(speech), "{id} names {speech}");
            }
            assert!(filled.contains(unknown), "{id}: {filled}");
            assert!(
                fill(instruction, Some("ru"), target).contains(russian),
                "{id}"
            );
        }
    }

    #[test]
    fn an_own_action_with_a_taken_name_loads_under_the_first_free_numbered_name() {
        let own = |id: &str, name: &str, instruction: &str| OwnAction {
            id: id.into(),
            name: name.into(),
            instruction: instruction.into(),
        };
        let forty = "я".repeat(MAX_NAME_CHARS);
        let file = SavedActions {
            own: vec![
                own("a0001", "Translate", "One."),
                own("a0002", "translate", "Two."),
                own("a0003", &forty, "Three."),
                own("a0004", &forty, "Four."),
            ],
            overrides: vec![],
        };
        let saved = checked(file);
        let cut = "я".repeat(MAX_NAME_CHARS - 2);
        assert_eq!(
            saved.own,
            [
                own("a0001", "Translate 2", "One."),
                own("a0002", "translate 3", "Two."),
                own("a0003", &forty, "Three."),
                own("a0004", &format!("{cut} 2"), "Four."),
            ]
        );
    }

    #[test]
    fn only_the_actions_that_restate_the_text_take_the_room_of_the_window() {
        for (id, restates) in [
            (CLEAN_UP, true),
            (TRANSLATE, true),
            (SUMMARIZE, false),
            (AS_PROMPT, false),
            ("a0001", false),
        ] {
            assert_eq!(options(id).restates, restates, "{id}");
            assert_eq!(options(id).max_tokens, None, "{id}");
        }
    }
}
