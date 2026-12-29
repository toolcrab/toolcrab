//! The pure decisions of the user's own voice commands on the settings page (drawn in
//! [`super::voice_phrases`]): the line that says what a command does, the choices of its form,
//! whether Save can be pressed, and what Save and the phrase chips send. The form checks with the
//! service's own rules ([`voice::command_add`], [`voice::command_update`]) on a copy of the lists,
//! so a refusal shows under its field before anything is sent.

use serde_json::{Value, json};
use toolcrab_core::Command;
use toolcrab_ui::i18n::text_in;
use toolcrab_ui::key;

use super::panel::after_stop_choices;
use super::text_actions::{builtin_label, shown_name};
use crate::commands::{
    VOICE_COMMAND_ADD, VOICE_COMMAND_UPDATE, voice_command_refusal, voice_phrase_refusal,
};
use crate::service::voice::{self, CommandError, Effect, Ending, OwnCommand, StopWith};
use crate::service::{Action, AfterStop, OwnCommandRow, RewriterState, UserPhrase};

/// The characters of an inserted text the row shows before "…".
pub const SHOWN_TEXT_CHARS: usize = 40;

/// What the form's two-choice control picks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Insert,
    Stop,
}

/// What the command form holds; `text` counts for [`Kind::Insert`], `action` and `ending` for
/// [`Kind::Stop`], `phrase` for a new command only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    pub name: String,
    pub kind: Kind,
    pub text: String,
    pub action: Option<String>,
    pub ending: Ending,
    pub phrase: String,
}

impl Fields {
    /// The form of `row` filled in. An action that is not there any more is left out, as the
    /// service refuses a Stop that names one.
    pub fn of(row: &OwnCommandRow) -> Fields {
        let name = row.command.name.clone();
        match &row.command.effect {
            Effect::Insert { text } => Fields {
                name,
                kind: Kind::Insert,
                text: text.clone(),
                ..Fields::default()
            },
            Effect::Stop(with) => Fields {
                name,
                kind: Kind::Stop,
                action: with.action.clone().filter(|_| !row.action_missing),
                ending: with.ending,
                ..Fields::default()
            },
        }
    }

    fn effect(&self) -> Effect {
        match self.kind {
            Kind::Insert => Effect::Insert {
                text: self.text.clone(),
            },
            Kind::Stop => Effect::Stop(StopWith {
                action: self.action.clone(),
                ending: self.ending,
            }),
        }
    }
}

/// Where a refusal of the form shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Text,
    Phrase,
    /// Under the buttons: not about one field.
    Form,
}

/// Whether Save can be pressed: a name, an effect that needs nothing more or a text to insert,
/// and for a `new` command its first phrase. Too long or taken shows at the press.
pub fn ready(fields: &Fields, new: bool) -> bool {
    let filled = |text: &str| !text.trim().is_empty();
    filled(&fields.name)
        && (fields.kind == Kind::Stop || filled(&fields.text))
        && (!new || filled(&fields.phrase))
}

/// What Save sends, each part cleaned as the service keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    Add {
        name: String,
        phrase: String,
        effect: Effect,
    },
    /// Only what changed; the phrases are changed by their chips.
    Update {
        id: String,
        name: Option<String>,
        effect: Option<Effect>,
    },
    Unchanged,
}

fn field_of(error: &CommandError) -> Field {
    match error {
        CommandError::EmptyName | CommandError::NameTooLong => Field::Name,
        CommandError::EmptyText | CommandError::TextTooLong => Field::Text,
        CommandError::NoPhrase | CommandError::Phrase(..) => Field::Phrase,
        CommandError::Unknown(_) => Field::Form,
    }
}

/// The refusal of `error` in `locale` and where it shows; a phrase's without the phrase, as it
/// shows under it.
fn refusal(locale: &str, error: &CommandError) -> (Field, String) {
    let text = match error {
        CommandError::Phrase(_, why) => voice_phrase_refusal(locale, why),
        other => voice_command_refusal(locale, other),
    };
    (field_of(error), text)
}

/// What Save of the form of `editing` (`None`: a new command) with `fields` sends beside the
/// user's phrases `own` and own `commands`, or the refusal in `locale` and its field.
pub fn to_save(
    locale: &str,
    own: &[UserPhrase],
    commands: &[OwnCommand],
    editing: Option<&OwnCommand>,
    fields: &Fields,
) -> Result<Save, (Field, String)> {
    let refuse = |error: CommandError| refusal(locale, &error);
    let Some(old) = editing else {
        let phrases = [fields.phrase.clone()];
        // Real ids are never empty, so this one clashes with none of `commands`.
        let made = voice::command_add(
            &mut commands.to_vec(),
            own,
            String::new(),
            &fields.name,
            &phrases,
            fields.effect(),
        )
        .map_err(refuse)?;
        let phrase = made.phrases.into_iter().next().unwrap_or_default();
        return Ok(Save::Add {
            name: made.name,
            phrase,
            effect: made.effect,
        });
    };
    let made = voice::command_update(
        &mut commands.to_vec(),
        own,
        &old.id,
        Some(&fields.name),
        None,
        Some(fields.effect()),
    )
    .map_err(refuse)?;
    let name = (made.name != old.name).then_some(made.name);
    let effect = (made.effect != old.effect).then_some(made.effect);
    Ok(match (name, effect) {
        (None, None) => Save::Unchanged,
        (name, effect) => Save::Update {
            id: old.id.clone(),
            name,
            effect,
        },
    })
}

/// The arguments `effect` is sent by.
fn effect_args(effect: &Effect) -> Value {
    match effect {
        Effect::Insert { text } => json!({ "effect": "insert", "text": text }),
        Effect::Stop(with) => {
            let mut args = json!({ "effect": "stop", "ending": with.ending.key() });
            if let Some(action) = &with.action {
                args["action"] = json!(action);
            }
            args
        }
    }
}

/// The command `save` dispatches; none for [`Save::Unchanged`].
pub fn save_command(save: Save) -> Option<Command> {
    match save {
        Save::Add {
            name,
            phrase,
            effect,
        } => {
            let mut args = effect_args(&effect);
            args["name"] = json!(name);
            args["phrases"] = json!([phrase]);
            Some(Command::new(VOICE_COMMAND_ADD, args))
        }
        Save::Update { id, name, effect } => {
            let mut args = effect.as_ref().map_or_else(|| json!({}), effect_args);
            args["id"] = json!(id);
            if let Some(name) = name {
                args["name"] = json!(name);
            }
            Some(Command::new(VOICE_COMMAND_UPDATE, args))
        }
        Save::Unchanged => None,
    }
}

/// The command that gives own command `id` exactly `phrases`.
pub fn phrases_command(id: &str, phrases: &[String]) -> Command {
    Command::new(
        VOICE_COMMAND_UPDATE,
        json!({ "id": id, "phrases": phrases }),
    )
}

/// The phrases of own command `id` with `phrase` added, cleaned, beside `own` and `commands`;
/// or the refusal in `locale`.
pub fn phrase_to_add(
    locale: &str,
    own: &[UserPhrase],
    commands: &[OwnCommand],
    id: &str,
    phrase: &str,
) -> Result<Vec<String>, String> {
    let mut phrases = commands
        .iter()
        .find(|c| c.id == id)
        .map(|c| c.phrases.clone())
        .unwrap_or_default();
    phrases.push(phrase.into());
    voice::command_update(&mut commands.to_vec(), own, id, None, Some(&phrases), None)
        .map(|made| made.phrases)
        .map_err(|error| refusal(locale, &error).1)
}

/// The refusal in `locale` of `phrase` as the first phrase of a new command, if any.
pub fn first_phrase_refusal(
    locale: &str,
    own: &[UserPhrase],
    commands: &[OwnCommand],
    phrase: &str,
) -> Option<String> {
    let phrases = [phrase.to_string()];
    let stop = Effect::Stop(StopWith::default());
    match voice::command_add(
        &mut commands.to_vec(),
        own,
        String::new(),
        "-",
        &phrases,
        stop,
    ) {
        Err(error @ (CommandError::Phrase(..) | CommandError::NoPhrase)) => {
            Some(refusal(locale, &error).1)
        }
        _ => None,
    }
}

/// The phrases of `command` without `phrase`; `None` for its last one, which a command keeps.
pub fn without_phrase(command: &OwnCommand, phrase: &str) -> Option<Vec<String>> {
    let rest: Vec<String> = command
        .phrases
        .iter()
        .filter(|p| *p != phrase)
        .cloned()
        .collect();
    (!rest.is_empty()).then_some(rest)
}

/// The "And then" choices: as set, then the endings "After stopping" offers where the session
/// `sends` ([`after_stop_choices`]); the review only where the `panel` shows.
pub fn ending_choices(sends: bool, panel: bool) -> Vec<Ending> {
    let endings = after_stop_choices(sends)
        .into_iter()
        .filter(|after| after.with_panel(panel) == *after)
        .map(|after| match after {
            AfterStop::Review => Ending::Review,
            AfterStop::Paste => Ending::Paste,
            AfterStop::PasteAndSend => Ending::PasteAndSend,
        });
    std::iter::once(Ending::AsSet).chain(endings).collect()
}

/// The words of `ending` in `locale`, those of "After stopping".
pub fn ending_label(locale: &str, ending: Ending) -> String {
    match ending {
        Ending::AsSet => {
            let setting = text_in(
                locale,
                key!("settings.specs.dictation.after_stop.label"),
                &[],
            );
            text_in(
                locale,
                key!("settings.dictation.voice_command_as_set"),
                &[("setting", &setting)],
            )
        }
        Ending::Review => text_in(locale, key!("settings.dictation.after_stop_review"), &[]),
        Ending::Paste => text_in(locale, key!("settings.dictation.after_stop_paste"), &[]),
        Ending::PasteAndSend => text_in(
            locale,
            key!("settings.dictation.after_stop_paste_and_send"),
            &[],
        ),
    }
}

/// The name of text action `id` in `locale`: as `offered` shows it, else a built-in one's label
/// (one the chosen text model is not offered) or the id.
pub fn action_name(locale: &str, offered: &[Action], id: &str) -> String {
    offered
        .iter()
        .find(|a| a.id == id)
        .map_or_else(|| builtin_label(locale, id), |a| shown_name(locale, a))
}

/// The "Then run" choices as (id, name in `locale`): none, so the control is hidden, where
/// text actions cannot run (`rewriter` absent) or none is `offered`.
pub fn action_choices(
    locale: &str,
    rewriter: RewriterState,
    offered: &[Action],
) -> Vec<(String, String)> {
    if rewriter == RewriterState::Absent {
        return Vec::new();
    }
    offered
        .iter()
        .map(|a| (a.id.clone(), shown_name(locale, a)))
        .collect()
}

/// The muted line under an own command: what it does, in `locale`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoesLine {
    pub text: String,
    /// Its Stop names a text action that is not there any more.
    pub warning: bool,
}

/// `text` on one line, its whitespace joined, cut after [`SHOWN_TEXT_CHARS`] characters.
fn shown_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(SHOWN_TEXT_CHARS) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// What `row` does, in `locale`, its action named as `offered` names it: "Inserts: “…”", or
/// "Stops the recording → Clean up → Paste and send" without the parts left as set.
pub fn does_line(locale: &str, row: &OwnCommandRow, offered: &[Action]) -> DoesLine {
    match &row.command.effect {
        Effect::Insert { text } => DoesLine {
            text: text_in(
                locale,
                key!("settings.dictation.voice_command_inserts"),
                &[("text", &shown_text(text))],
            ),
            warning: false,
        },
        Effect::Stop(with) => {
            let mut parts = vec![text_in(
                locale,
                key!("settings.dictation.voice_command_stops"),
                &[],
            )];
            if let Some(id) = &with.action {
                parts.push(match row.action_missing {
                    true => text_in(
                        locale,
                        key!("settings.dictation.voice_command_action_missing"),
                        &[],
                    ),
                    false => action_name(locale, offered, id),
                });
            }
            if with.ending != Ending::AsSet {
                parts.push(ending_label(locale, with.ending));
            }
            DoesLine {
                text: parts.join(" → "),
                warning: row.action_missing,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::actions::{CLEAN_UP, SUMMARIZE, TRANSLATE};
    use voice::Command as C;

    fn action(id: &str, name: &str, builtin: bool) -> Action {
        Action {
            id: id.into(),
            name: name.into(),
            instruction: "x".into(),
            builtin,
            edited: false,
        }
    }

    fn offered() -> Vec<Action> {
        vec![
            action(CLEAN_UP, "Clean up", true),
            action(SUMMARIZE, "Summarize", true),
            action(TRANSLATE, "Translate", true),
            action("a0001", "Tidy", false),
        ]
    }

    fn insert(id: &str, name: &str, phrases: &[&str], text: &str) -> OwnCommand {
        OwnCommand {
            id: id.into(),
            name: name.into(),
            phrases: phrases.iter().map(|p| p.to_string()).collect(),
            effect: Effect::Insert { text: text.into() },
        }
    }

    fn stop(id: &str, action: Option<&str>, ending: Ending) -> OwnCommand {
        OwnCommand {
            id: id.into(),
            name: "Ship it".into(),
            phrases: vec!["ship it now".into()],
            effect: Effect::Stop(StopWith {
                action: action.map(str::to_string),
                ending,
            }),
        }
    }

    fn row(command: OwnCommand, action_missing: bool) -> OwnCommandRow {
        OwnCommandRow {
            command,
            action_missing,
        }
    }

    fn line(command: OwnCommand, missing: bool) -> DoesLine {
        does_line("en", &row(command, missing), &offered())
    }

    #[test]
    fn an_inserted_text_shows_on_one_line_cut_after_forty_characters() {
        let text = |t: &str| line(insert("v1", "N", &["p q"], t), false).text;
        assert_eq!(text("Best regards"), "Inserts: “Best regards”");
        let forty = "a".repeat(SHOWN_TEXT_CHARS);
        assert_eq!(
            text(&forty),
            format!("Inserts: “{forty}”"),
            "at the limit: whole"
        );
        assert_eq!(
            text(&format!("{forty}b")),
            format!("Inserts: “{forty}…”"),
            "one more: cut"
        );
        assert_eq!(
            text("Kind regards,\n\n  Sasha"),
            "Inserts: “Kind regards, Sasha”",
            "line breaks and runs of spaces read as one space"
        );
        let cyrillic = "ж".repeat(SHOWN_TEXT_CHARS + 5);
        assert_eq!(
            text(&cyrillic),
            format!("Inserts: “{}…”", "ж".repeat(SHOWN_TEXT_CHARS)),
            "characters, not bytes"
        );
        let emoji = "👍".repeat(SHOWN_TEXT_CHARS + 1);
        assert_eq!(
            text(&emoji),
            format!("Inserts: “{}…”", "👍".repeat(SHOWN_TEXT_CHARS))
        );
        let mixed = format!("{}é👍", "x".repeat(SHOWN_TEXT_CHARS - 1));
        assert_eq!(
            text(&mixed),
            format!("Inserts: “{}é…”", "x".repeat(SHOWN_TEXT_CHARS - 1)),
            "cut between a two-byte and a four-byte character"
        );
        assert!(
            does_line("uk", &row(insert("v1", "N", &[], "Привіт"), false), &[])
                .text
                .contains("«Привіт»"),
            "translated"
        );
    }

    #[test]
    fn a_stop_names_its_action_and_ending_and_leaves_out_what_is_as_set() {
        let text = |action: Option<&str>, ending| line(stop("v1", action, ending), false);
        let plain = text(None, Ending::AsSet);
        assert_eq!(plain.text, "Stops the recording");
        assert!(!plain.warning);
        assert_eq!(
            text(Some(CLEAN_UP), Ending::PasteAndSend).text,
            "Stops the recording → Clean up → Paste and send"
        );
        assert_eq!(
            text(Some("a0001"), Ending::AsSet).text,
            "Stops the recording → Tidy",
            "the user's action by its name"
        );
        assert_eq!(
            text(None, Ending::Review).text,
            "Stops the recording → Show the text first"
        );
        assert_eq!(
            text(Some("as_prompt"), Ending::Paste).text,
            "Stops the recording → As a prompt → Paste at once",
            "a built-in one the model is not offered, by its label"
        );
        assert_eq!(
            does_line(
                "uk",
                &row(stop("v1", Some(CLEAN_UP), Ending::AsSet), false),
                &offered()
            )
            .text,
            "Зупиняє запис → Почистити"
        );
    }

    #[test]
    fn a_stop_whose_action_is_gone_says_so_as_a_warning() {
        let gone = line(stop("v1", Some("a0bad"), Ending::Paste), true);
        assert!(gone.warning);
        assert_eq!(
            gone.text,
            "Stops the recording → the text action was deleted → Paste at once"
        );
        assert!(!line(stop("v1", Some(CLEAN_UP), Ending::AsSet), false).warning);
        assert!(!line(insert("v1", "N", &[], "x"), false).warning);
    }

    #[test]
    fn save_waits_for_a_name_an_effect_and_the_first_phrase_of_a_new_command() {
        let full = Fields {
            name: "Sign".into(),
            text: "Best".into(),
            phrase: "sign it off".into(),
            ..Fields::default()
        };
        assert!(ready(&full, true));
        assert!(
            !ready(
                &Fields {
                    name: "  ".into(),
                    ..full.clone()
                },
                true
            ),
            "no name"
        );
        assert!(
            !ready(
                &Fields {
                    text: "\n ".into(),
                    ..full.clone()
                },
                true
            ),
            "no text"
        );
        assert!(
            !ready(
                &Fields {
                    phrase: " ".into(),
                    ..full.clone()
                },
                true
            ),
            "no phrase"
        );
        assert!(
            ready(
                &Fields {
                    phrase: String::new(),
                    ..full.clone()
                },
                false
            ),
            "an edit has none"
        );
        let stopping = Fields {
            kind: Kind::Stop,
            text: String::new(),
            ..full.clone()
        };
        assert!(ready(&stopping, true), "a stop needs nothing more");
        assert!(!ready(&Fields::default(), true));
        assert!(!ready(&Fields::default(), false));
    }

    #[test]
    fn the_endings_offer_sending_only_where_the_session_sends() {
        assert_eq!(
            ending_choices(true, true),
            [
                Ending::AsSet,
                Ending::Review,
                Ending::Paste,
                Ending::PasteAndSend
            ]
        );
        assert_eq!(
            ending_choices(false, true),
            [Ending::AsSet, Ending::Review, Ending::Paste]
        );
        assert_eq!(
            ending_choices(true, false),
            [Ending::AsSet, Ending::Paste, Ending::PasteAndSend],
            "no review without the panel"
        );
        assert_eq!(ending_choices(false, false), [Ending::AsSet, Ending::Paste]);
        assert_eq!(
            ending_label("en", Ending::AsSet),
            "As set in “After stopping”"
        );
        assert_eq!(ending_label("en", Ending::PasteAndSend), "Paste and send");
    }

    #[test]
    fn the_actions_to_run_are_hidden_where_text_actions_cannot_run() {
        assert!(action_choices("en", RewriterState::Absent, &offered()).is_empty());
        assert!(action_choices("en", RewriterState::Ready, &[]).is_empty());
        assert_eq!(
            action_choices("en", RewriterState::Ready, &offered()),
            [
                (CLEAN_UP.to_string(), "Clean up".to_string()),
                (SUMMARIZE.to_string(), "Summarize".to_string()),
                (TRANSLATE.to_string(), "Translate".to_string()),
                ("a0001".to_string(), "Tidy".to_string()),
            ]
        );
    }

    #[test]
    fn a_new_command_is_cleaned_and_sent_as_the_add_command_accepts_it() {
        let fields = Fields {
            name: "  Sign   off ".into(),
            text: "\n Best regards \n".into(),
            phrase: "  sign it  off ".into(),
            ..Fields::default()
        };
        let save = to_save("en", &[], &[], None, &fields).unwrap();
        assert_eq!(
            save,
            Save::Add {
                name: "Sign off".into(),
                phrase: "sign it off".into(),
                effect: Effect::Insert {
                    text: "Best regards".into()
                },
            }
        );
        let command = save_command(save).unwrap();
        assert_eq!(command.name, VOICE_COMMAND_ADD);
        assert_eq!(
            command.args,
            json!({ "name": "Sign off", "phrases": ["sign it off"], "effect": "insert", "text": "Best regards" })
        );
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        let stopping = Fields {
            kind: Kind::Stop,
            action: Some(CLEAN_UP.into()),
            ending: Ending::PasteAndSend,
            ..fields.clone()
        };
        let command = save_command(to_save("en", &[], &[], None, &stopping).unwrap()).unwrap();
        assert_eq!(
            command.args,
            json!({ "name": "Sign off", "phrases": ["sign it off"], "effect": "stop", "action": CLEAN_UP, "ending": "paste_and_send" })
        );
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        let none = Fields {
            action: None,
            ending: Ending::AsSet,
            ..stopping
        };
        let command = save_command(to_save("en", &[], &[], None, &none).unwrap()).unwrap();
        assert_eq!(command.args["ending"], "as_set");
        assert!(command.args.get("action").is_none(), "no action: none sent");
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        assert_eq!(
            crate::commands::voice_command_effect(&command.args),
            Ok(Some(Effect::Stop(StopWith::default()))),
            "read back as the service reads it"
        );
    }

    #[test]
    fn a_refused_command_says_why_under_its_field() {
        let mine = [insert("v0001", "Greet", &["say hello there"], "Hello")];
        let own = [UserPhrase {
            command: C::Stop,
            phrase: "that will do".into(),
        }];
        let fields = Fields {
            name: "Sign".into(),
            text: "Best".into(),
            phrase: "sign it off".into(),
            ..Fields::default()
        };
        let refused = |fields: Fields| to_save("en", &own, &mine, None, &fields).unwrap_err();
        assert_eq!(
            refused(Fields {
                name: " ".into(),
                ..fields.clone()
            }),
            (Field::Name, "A voice command needs a name.".into())
        );
        assert_eq!(
            refused(Fields {
                name: "n".repeat(voice::MAX_NAME_CHARS + 1),
                ..fields.clone()
            })
            .0,
            Field::Name
        );
        assert!(
            to_save(
                "en",
                &own,
                &mine,
                None,
                &Fields {
                    name: "ж".repeat(voice::MAX_NAME_CHARS),
                    ..fields.clone()
                }
            )
            .is_ok(),
            "at the limit, in characters"
        );
        assert_eq!(
            refused(Fields {
                text: " \n".into(),
                ..fields.clone()
            }),
            (Field::Text, "Type the text to insert.".into())
        );
        assert_eq!(
            refused(Fields {
                text: "t".repeat(voice::MAX_TEXT_CHARS + 1),
                ..fields.clone()
            })
            .0,
            Field::Text
        );
        assert_eq!(
            refused(Fields {
                phrase: "SAY hello, there!".into(),
                ..fields.clone()
            }),
            (Field::Phrase, "This phrase already does “Greet”.".into()),
            "taken by another own command"
        );
        assert_eq!(
            refused(Fields {
                phrase: "that will do".into(),
                ..fields.clone()
            }),
            (
                Field::Phrase,
                "This phrase already does “Stop recording”.".into()
            ),
            "taken by the user's phrase of a built-in command"
        );
        assert_eq!(
            refused(Fields {
                phrase: "new line".into(),
                ..fields.clone()
            })
            .0,
            Field::Phrase,
            "taken by a built-in phrase"
        );
        assert_eq!(
            refused(Fields {
                phrase: "pause".into(),
                ..fields.clone()
            })
            .0,
            Field::Phrase
        );
        let (field, text) = to_save(
            "ru",
            &own,
            &mine,
            None,
            &Fields {
                name: " ".into(),
                ..fields
            },
        )
        .unwrap_err();
        assert_eq!(field, Field::Name);
        assert_ne!(text, "A voice command needs a name.", "translated");
    }

    #[test]
    fn an_edit_sends_only_what_changed_and_never_the_phrases() {
        let ship = stop("v0002", Some(CLEAN_UP), Ending::Paste);
        let mine = [
            insert("v0001", "Greet", &["say hello there"], "Hello"),
            ship.clone(),
        ];
        let fields = Fields::of(&row(ship.clone(), false));
        assert_eq!(fields.kind, Kind::Stop);
        assert_eq!(fields.action.as_deref(), Some(CLEAN_UP));
        assert_eq!(fields.phrase, "", "phrases are changed by their chips");
        let save = |fields: &Fields| to_save("en", &[], &mine, Some(&ship), fields);
        assert_eq!(save(&fields), Ok(Save::Unchanged));
        assert_eq!(
            save(&Fields {
                name: " Ship   it ".into(),
                ..fields.clone()
            }),
            Ok(Save::Unchanged),
            "the same once cleaned"
        );
        let renamed = save(&Fields {
            name: "Send".into(),
            ..fields.clone()
        })
        .unwrap();
        assert_eq!(
            renamed,
            Save::Update {
                id: "v0002".into(),
                name: Some("Send".into()),
                effect: None
            }
        );
        let command = save_command(renamed).unwrap();
        assert_eq!(command.name, VOICE_COMMAND_UPDATE);
        assert_eq!(command.args, json!({ "id": "v0002", "name": "Send" }));
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        let to_insert = Fields {
            kind: Kind::Insert,
            text: "Shipped.".into(),
            ..fields.clone()
        };
        let command = save_command(save(&to_insert).unwrap()).unwrap();
        assert_eq!(
            command.args,
            json!({ "id": "v0002", "effect": "insert", "text": "Shipped." }),
            "the whole effect, as an update replaces it"
        );
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        let ending = save(&Fields {
            ending: Ending::AsSet,
            ..fields.clone()
        })
        .unwrap();
        assert_eq!(
            save_command(ending).unwrap().args,
            json!({ "id": "v0002", "effect": "stop", "action": CLEAN_UP, "ending": "as_set" })
        );
        assert!(
            save(&Fields {
                kind: Kind::Insert,
                ..fields.clone()
            })
            .is_err(),
            "no text"
        );
        let gone = to_save("en", &[], &[], Some(&ship), &fields).unwrap_err();
        assert_eq!(gone.0, Field::Form, "deleted meanwhile");
    }

    #[test]
    fn an_edit_of_a_command_whose_action_is_gone_drops_the_action() {
        let ship = stop("v0002", Some("a0bad"), Ending::Paste);
        let fields = Fields::of(&row(ship.clone(), true));
        assert_eq!(fields.action, None);
        assert_eq!(fields.ending, Ending::Paste, "the rest stays");
        let saved = to_save("en", &[], std::slice::from_ref(&ship), Some(&ship), &fields).unwrap();
        assert_eq!(
            saved,
            Save::Update {
                id: "v0002".into(),
                name: None,
                effect: Some(Effect::Stop(StopWith {
                    action: None,
                    ending: Ending::Paste
                })),
            }
        );
        let insert_row = Fields::of(&row(insert("v1", "Greet", &[], "Hi\nthere"), false));
        assert_eq!(
            (insert_row.kind, insert_row.text.as_str()),
            (Kind::Insert, "Hi\nthere")
        );
    }

    #[test]
    fn a_phrase_of_an_own_command_is_added_or_removed_through_the_update() {
        let mine = [
            insert("v0001", "Greet", &["say hello there"], "Hello"),
            stop("v0002", None, Ending::AsSet),
        ];
        let own = [UserPhrase {
            command: C::Stop,
            phrase: "that will do".into(),
        }];
        assert_eq!(
            phrase_to_add("en", &own, &mine, "v0001", "  hello  again "),
            Ok(vec![
                "say hello there".to_string(),
                "hello again".to_string()
            ])
        );
        assert_eq!(
            phrase_to_add("en", &own, &mine, "v0001", "ship it now"),
            Err("This phrase already does “Ship it”.".into())
        );
        assert_eq!(
            phrase_to_add("en", &own, &mine, "v0001", "Say hello there"),
            Err("This command has this phrase already.".into())
        );
        assert_eq!(
            phrase_to_add("en", &own, &mine, "v0001", "That will do"),
            Err("This phrase already does “Stop recording”.".into())
        );
        assert!(phrase_to_add("en", &own, &mine, "v0001", "pause").is_err());
        assert_eq!(
            phrase_to_add("uk", &own, &mine, "v9999", "hello again"),
            Err("Цієї голосової команди вже немає.".into()),
            "the command was deleted meanwhile"
        );
        let command = phrases_command("v0001", &["a b".into(), "c d".into()]);
        assert_eq!(
            command.args,
            json!({ "id": "v0001", "phrases": ["a b", "c d"] })
        );
        assert_eq!(crate::commands::accepts(&command), Ok(()));
        let two = insert(
            "v0001",
            "Greet",
            &["say hello there", "hello again"],
            "Hello",
        );
        assert_eq!(
            without_phrase(&two, "hello again"),
            Some(vec!["say hello there".into()])
        );
        assert_eq!(
            without_phrase(&mine[0], "say hello there"),
            None,
            "the last one stays"
        );
    }

    #[test]
    fn the_first_phrase_heard_is_checked_as_save_checks_it() {
        let mine = [insert("v0001", "Greet", &["say hello there"], "Hello")];
        assert_eq!(first_phrase_refusal("en", &[], &mine, "sign it off"), None);
        assert_eq!(
            first_phrase_refusal("en", &[], &mine, "say hello there"),
            Some("This phrase already does “Greet”.".into())
        );
        assert_eq!(
            first_phrase_refusal("en", &[], &mine, " "),
            Some("Type the phrase to say.".into())
        );
    }
}
