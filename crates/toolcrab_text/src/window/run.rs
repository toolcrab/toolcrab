//! What a click in the text window runs on a text, and what the window shows of that run.

use toolcrab_text_service::actions;
use toolcrab_text_service::job::Event;
use toolcrab_text_service::prompt::{self, RewriteError};
use toolcrab_ui::action_row::{self, AtWork, Named, Row, Translate};
use toolcrab_ui::i18n::primary_subtag;

/// What a click runs on a text. No `Debug`: `user` holds the text.
pub(super) enum Plan {
    /// The model call; the codes are for the log.
    Run {
        system: String,
        user: String,
        detected: Option<&'static str>,
        candidates: Vec<&'static str>,
        target: Option<&'static str>,
    },
    /// Translate without a language to translate into: nothing runs.
    NoTarget {
        detected: Option<&'static str>,
        candidates: Vec<&'static str>,
    },
}

/// The language Translate writes in; Summarize ignores it.
pub(super) enum Target<'a> {
    /// [`prompt::target`] of [`prompt::target_candidates`]: the language the user last translated
    /// into (`remembered`), then the OS's preferred languages (`languages`, OS tags, most
    /// preferred first), never the text's own.
    Rule {
        remembered: Option<&'a str>,
        languages: &'a [String],
    },
    /// Picked by the user: it runs, also when it is the text's own language.
    Picked(&'static str),
}

/// What the rule says of a text.
pub(super) struct Ruled {
    /// The text's language, when sure ([`toolcrab_tts::text_language`]).
    pub(super) detected: Option<&'static str>,
    /// The languages Translate may write in, most wanted first ([`prompt::target_candidates`]).
    pub(super) candidates: Vec<&'static str>,
    /// The one it writes in ([`prompt::target`]); `None`: no language to translate into.
    pub(super) target: Option<&'static str>,
}

/// The rule for `text` under `remembered` and the OS's `languages` ([`Target::Rule`]); the one
/// place a target by the rule is computed.
pub(super) fn by_rule(text: &str, remembered: Option<&str>, languages: &[String]) -> Ruled {
    let detected = toolcrab_tts::text_language(text);
    let subtags: Vec<String> = languages.iter().map(|tag| primary_subtag(tag)).collect();
    let candidates = prompt::target_candidates(remembered, &subtags);
    let target = prompt::target(&candidates, detected, text);
    Ruled {
        detected,
        candidates,
        target,
    }
}

/// What the rule needs besides the text, read once when the window is shown.
pub(super) struct Languages {
    /// The language the user last picked (`text.translate_to`), when offered.
    pub(super) remembered: Option<&'static str>,
    /// The OS's preferred languages, OS tags, most preferred first.
    pub(super) system: Vec<String>,
}

impl Languages {
    /// Translate by the rule under these languages.
    pub(super) fn rule(&self) -> Target<'_> {
        Target::Rule {
            remembered: self.remembered,
            languages: &self.system,
        }
    }

    /// The Translate button for `text`: the rule's target, the rule's candidates as the user's
    /// own languages, and every offered language in its menu (no source left out: the detector
    /// can be wrong on a short text, and a pick always runs), the menu flat.
    pub(super) fn button(&self, text: &str) -> Translate {
        let Ruled {
            candidates, target, ..
        } = by_rule(text, self.remembered, &self.system);
        let own: Vec<String> = candidates.into_iter().map(String::from).collect();
        action_row::translate(None, &own, target.map(String::from)).flat()
    }
}

/// The plan of built-in action `action` ([`actions::TRANSLATE`] or [`actions::SUMMARIZE`]) on
/// `text`, Translate writing in the language of `into`. The detected language of the text, when
/// sure and in its script, is named in the instruction.
pub(super) fn plan(action: &str, text: &str, into: Target) -> Plan {
    let shipped = actions::shipped(action).expect("a built-in action");
    let instruction = actions::for_text(action, shipped, text);
    let (detected, candidates, target) = match into {
        Target::Rule {
            remembered,
            languages,
        } if action == actions::TRANSLATE => {
            let Ruled {
                detected,
                candidates,
                target,
            } = by_rule(text, remembered, languages);
            let Some(target) = target else {
                return Plan::NoTarget {
                    detected,
                    candidates,
                };
            };
            (detected, candidates, Some(target))
        }
        Target::Picked(code) if action == actions::TRANSLATE => {
            (toolcrab_tts::text_language(text), Vec::new(), Some(code))
        }
        _ => (toolcrab_tts::text_language(text), Vec::new(), None),
    };
    let source = prompt::source_language(detected, text);
    Plan::Run {
        system: prompt::fill(instruction, source, target),
        user: prompt::message(text),
        detected,
        candidates,
        target,
    }
}

/// The action at work on the window's text.
pub(super) struct Running {
    pub(super) action: &'static str,
    /// Its answer so far.
    pub(super) answer: String,
    /// Cancelled; it ends soon, and its end, whatever it gives, keeps the text.
    pub(super) cancelling: bool,
}

/// A text a run replaced, and the action that replaced it.
struct Version {
    text: String,
    action: &'static str,
}

/// The window's text and the run on it. No `Debug`: it holds the text.
pub(super) struct Work {
    /// The text the window shows while nothing is at work: the selection, then each result.
    pub(super) text: String,
    /// The run at work; only its [`Event::End`] ends it, so one run at a time keeps the events of
    /// an ended run from reaching the next.
    pub(super) at_work: Option<Running>,
    /// Why the last run gave no text, or only a cut one ([`RewriteError::Cut`]).
    pub(super) failure: Option<RewriteError>,
    /// The texts Undo steps back to, oldest first.
    versions: Vec<Version>,
    /// The actions the row offers.
    pub(super) actions: Vec<Named>,
    /// Translate by the rule found no language to translate into: the user chooses one. Cleared
    /// by the next start and by an Undo.
    pub(super) choose: bool,
}

impl Work {
    /// `text` with `action` at work on it from the start, or nothing at work.
    pub(super) fn new(text: String, action: Option<&'static str>) -> Self {
        let mut work = Self {
            text,
            at_work: None,
            failure: None,
            versions: Vec::new(),
            actions: vec![Named {
                id: action_row::SUMMARIZE.into(),
                name: String::new(),
                builtin: true,
            }],
            choose: false,
        };
        if let Some(action) = action {
            work.start(action);
        }
        work
    }

    /// Puts `action` at work on the text and clears the failure and `choose`; false, changing
    /// nothing, while a run is at work.
    pub(super) fn start(&mut self, action: &'static str) -> bool {
        if self.at_work.is_some() {
            return false;
        }
        self.at_work = Some(Running {
            action,
            answer: String::new(),
            cancelling: false,
        });
        self.failure = None;
        self.choose = false;
        true
    }

    /// Marks the run at work cancelled; false with none at work.
    pub(super) fn cancel(&mut self) -> bool {
        let Some(running) = &mut self.at_work else {
            return false;
        };
        running.cancelling = true;
        true
    }

    /// Steps back to the text the newest version replaced and clears the failure and `choose`;
    /// false, changing nothing, without a version or while a run is at work.
    pub(super) fn undo(&mut self) -> bool {
        if self.at_work.is_some() {
            return false;
        }
        let Some(version) = self.versions.pop() else {
            return false;
        };
        self.text = version.text;
        self.failure = None;
        self.choose = false;
        true
    }

    /// How many versions Undo can step back to.
    pub(super) fn versions(&self) -> usize {
        self.versions.len()
    }

    /// Takes an event of the run at work: a piece grows its answer; its end makes the whole
    /// answer the text, keeping the text it replaced as a version; an answer cut at its bound
    /// ([`RewriteError::Cut`]) becomes the text the same way and stays as the failure, so the
    /// row says it is cut; any other failure but a cancel keeps the text and the failure. Any
    /// end of a cancelled run keeps the text and leaves no failure. An event with no run at
    /// work changes nothing.
    pub(super) fn apply(&mut self, event: Event) {
        match event {
            Event::Piece(piece) => {
                if let Some(running) = &mut self.at_work {
                    running.answer.push_str(&piece);
                }
            }
            Event::End(result) => {
                let Some(running) = self.at_work.take() else {
                    return;
                };
                let (answer, failure) = match result {
                    _ if running.cancelling => (None, None),
                    Ok(text) => (Some(text), None),
                    Err(RewriteError::Cut(partial)) => {
                        (Some(partial.clone()), Some(RewriteError::Cut(partial)))
                    }
                    Err(RewriteError::Cancelled) => (None, None),
                    Err(error) => (None, Some(error)),
                };
                if let Some(answer) = answer {
                    let text = std::mem::replace(&mut self.text, answer);
                    self.versions.push(Version {
                        text,
                        action: running.action,
                    });
                }
                self.failure = failure;
            }
        }
    }

    /// The row model of the window, `model` when the language model is there.
    pub(super) fn row(&self, model: bool) -> Row<'_> {
        Row {
            actions: &self.actions,
            translate: true,
            model,
            at_work: self.at_work.as_ref().map(|running| AtWork {
                action: running.action,
                answer: &running.answer,
                cancelling: running.cancelling,
            }),
            busy_elsewhere: false,
            undo: self.versions.last().map(|version| Some(version.action)),
        }
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_ui::action_row::{FieldShows, Line, field_shows, line};

    use super::*;

    const RUSSIAN: &str = "Вчера вечером мы долго гуляли по старому парку и разговаривали о \
        планах на лето. Потом мы зашли в маленькое кафе, где пили горячий чай с пирогами.";
    const ENGLISH: &str = "Yesterday evening we walked for a long time in the old park and \
        talked about our plans for the summer. Then we went to a small cafe for tea.";

    fn os(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    fn rule<'a>(remembered: Option<&'a str>, languages: &'a [String]) -> Target<'a> {
        Target::Rule {
            remembered,
            languages,
        }
    }

    /// A name, the action, the text, the remembered language, the OS's languages, what the
    /// system text holds.
    type PlanCase = (
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
        &'static str,
    );

    /// The system text of a planned run; panics on `NoTarget`.
    fn system(plan: Plan) -> String {
        match plan {
            Plan::Run { system, .. } => system,
            Plan::NoTarget { .. } => panic!("no target"),
        }
    }

    #[test]
    fn summarize_plans_a_long_text_with_its_long_form_and_a_short_one_with_the_shipped_one() {
        let shipped = actions::shipped(actions::SUMMARIZE).unwrap();
        let long = format!("{ENGLISH} ").repeat(6);
        for (text, is_long) in [(long.trim(), true), (ENGLISH, false)] {
            let want = actions::for_text(actions::SUMMARIZE, shipped, text);
            assert_eq!(want != shipped, is_long);
            assert_eq!(
                system(plan(actions::SUMMARIZE, text, Target::Picked("de"))),
                prompt::fill(want, Some("en"), None),
                "long: {is_long}"
            );
        }
    }

    #[test]
    fn the_plan_names_the_detected_language_and_the_target_of_the_rule() {
        let cases: [PlanCase; 6] = [
            (
                "remembered",
                actions::TRANSLATE,
                RUSSIAN,
                Some("en"),
                &[],
                "from Russian into English",
            ),
            (
                "the OS's first language",
                actions::TRANSLATE,
                ENGLISH,
                None,
                &["ru-RU", "en-US"],
                "from English into Russian",
            ),
            (
                "unsure: the first language not in the text's script",
                actions::TRANSLATE,
                "Hello there",
                None,
                &["en-US", "ru-RU"],
                "from the language of the text into Russian",
            ),
            (
                "summarize",
                actions::SUMMARIZE,
                RUSSIAN,
                None,
                &["en-US"],
                "Write the summary in Russian.",
            ),
            (
                "summarize, unsure",
                actions::SUMMARIZE,
                "12 345",
                None,
                &["en-US"],
                "Write the summary in the language of the text.",
            ),
            (
                "summarize ignores the target",
                actions::SUMMARIZE,
                ENGLISH,
                Some("de"),
                &["ru-RU"],
                "Write the summary in English.",
            ),
        ];
        for (name, action, text, remembered, tags, holds) in cases {
            let languages = os(tags);
            let into = Target::Rule {
                remembered,
                languages: &languages,
            };
            let system = system(plan(action, text, into));
            assert!(system.contains(holds), "{name}");
            assert!(
                !system.contains(prompt::LANG) && !system.contains(prompt::TARGET),
                "{name}"
            );
        }
    }

    #[test]
    fn the_plan_gives_the_message_and_the_codes_and_none_without_a_target() {
        let Plan::Run {
            user,
            detected,
            candidates,
            target,
            ..
        } = plan(
            actions::TRANSLATE,
            RUSSIAN,
            rule(Some("en"), &os(&["ru-RU", "de-DE"])),
        )
        else {
            panic!("a run");
        };
        assert_eq!(user, prompt::message(RUSSIAN));
        assert_eq!(
            (detected, candidates, target),
            (Some("ru"), vec!["en", "ru", "de"], Some("en"))
        );

        let Plan::NoTarget {
            detected,
            candidates,
        } = plan(actions::TRANSLATE, RUSSIAN, rule(None, &os(&["ru-RU"])))
        else {
            panic!("no target");
        };
        assert_eq!((detected, candidates), (Some("ru"), vec!["ru"]));
        assert!(matches!(
            plan(actions::TRANSLATE, RUSSIAN, rule(None, &[])),
            Plan::NoTarget { .. }
        ));
    }

    /// What the body and the line show of `work`, with the model there.
    fn shows(work: &Work) -> (FieldShows, Option<Line>) {
        let row = work.row(true);
        (field_shows(&row), line(&row, work.failure.as_ref()))
    }

    fn started() -> Work {
        Work::new("Selected".into(), Some(actions::TRANSLATE))
    }

    #[test]
    fn pieces_grow_the_answer_and_the_end_makes_the_whole_answer_the_text() {
        let mut work = started();
        assert_eq!(shows(&work), (FieldShows::Waiting, None));
        work.apply(Event::Piece("Hola".into()));
        work.apply(Event::Piece(" amigo".into()));
        assert_eq!(
            shows(&work),
            (FieldShows::Answer("Hola amigo".into()), None)
        );
        work.apply(Event::End(Ok("Hola, amigo".into())));
        assert_eq!(work.text, "Hola, amigo", "the run's whole answer");
        assert!(work.at_work.is_none());
        assert_eq!(shows(&work), (FieldShows::Field, None));
    }

    #[test]
    fn a_failure_keeps_the_text_and_shows_the_line_and_a_cancel_shows_none() {
        let mut work = started();
        work.apply(Event::End(Err(RewriteError::TooLong)));
        assert_eq!(work.text, "Selected");
        assert_eq!(
            shows(&work),
            (FieldShows::Field, Some(Line::Failed(RewriteError::TooLong)))
        );

        let mut work = started();
        work.apply(Event::Piece("Hola".into()));
        work.apply(Event::End(Err(RewriteError::Failed("broken".into()))));
        assert_eq!(work.text, "Selected", "the pieces are dropped");
        assert_eq!(
            shows(&work),
            (
                FieldShows::Field,
                Some(Line::Failed(RewriteError::Failed("broken".into())))
            )
        );

        let mut work = started();
        work.apply(Event::Piece("Hola".into()));
        work.apply(Event::End(Err(RewriteError::Cancelled)));
        assert_eq!(work.text, "Selected");
        assert!(work.at_work.is_none() && work.failure.is_none());
        assert_eq!(shows(&work), (FieldShows::Field, None));
    }

    #[test]
    fn a_cut_answer_becomes_the_text_and_says_it_is_cut_until_undone() {
        let mut work = started();
        work.apply(Event::Piece("Hola".into()));
        let cut = RewriteError::Cut("Hola amigo".into());
        work.apply(Event::End(Err(cut.clone())));
        assert_eq!(work.text, "Hola amigo", "the part written is kept");
        assert_eq!(work.versions(), 1);
        assert_eq!(shows(&work), (FieldShows::Field, Some(Line::Failed(cut))));
        assert!(work.undo());
        assert_eq!(work.text, "Selected");
        assert_eq!(shows(&work), (FieldShows::Field, None));

        let mut work = started();
        work.cancel();
        work.apply(Event::End(Err(RewriteError::Cut("Hola".into()))));
        assert_eq!(work.text, "Selected", "a cancelled run keeps nothing");
        assert_eq!(work.versions(), 0);
    }

    #[test]
    fn without_the_model_the_line_offers_it_once_nothing_is_at_work() {
        let mut work = started();
        assert_eq!(line(&work.row(false), None), None, "at work");
        work.apply(Event::End(Err(RewriteError::NoModel)));
        assert_eq!(
            line(&work.row(false), work.failure.as_ref()),
            Some(Line::GetModel)
        );
        let idle = Work::new("Selected".into(), None);
        assert_eq!(shows(&idle), (FieldShows::Field, None));
    }

    #[test]
    fn a_picked_language_runs_also_when_it_is_the_texts_own() {
        let Plan::Run {
            system,
            candidates,
            target,
            ..
        } = plan(actions::TRANSLATE, RUSSIAN, Target::Picked("ru"))
        else {
            panic!("a run");
        };
        assert!(system.contains("from Russian into Russian"));
        assert_eq!((candidates, target), (Vec::new(), Some("ru")));
    }

    /// What the work shows and keeps: the text, the action Undo takes back, whether at work.
    fn state(work: &Work) -> (&str, Option<Option<&str>>, bool) {
        let row = work.row(true);
        (work.text.as_str(), row.undo, row.at_work.is_some())
    }

    #[test]
    fn each_result_keeps_the_text_it_replaced_and_undo_steps_back_in_order() {
        let mut work = Work::new("Selected".into(), Some(actions::TRANSLATE));
        assert_eq!(state(&work), ("Selected", None, true));
        work.apply(Event::Piece("Hola".into()));
        work.apply(Event::End(Ok("Hola".into())));
        assert_eq!(
            state(&work),
            ("Hola", Some(Some(actions::TRANSLATE)), false)
        );

        assert!(work.start(actions::SUMMARIZE));
        work.apply(Event::End(Ok("Short".into())));
        assert_eq!(
            state(&work),
            ("Short", Some(Some(actions::SUMMARIZE)), false)
        );
        assert_eq!(work.versions(), 2);

        assert!(work.undo());
        assert_eq!(
            state(&work),
            ("Hola", Some(Some(actions::TRANSLATE)), false)
        );
        assert!(work.undo());
        assert_eq!(state(&work), ("Selected", None, false));
        assert!(!work.undo(), "down to the selected text");
        assert_eq!(state(&work), ("Selected", None, false));
    }

    /// A name, the events after a first result and a second start, the text, the line after.
    type EndCase = (&'static str, bool, Event, &'static str, Option<Line>);

    #[test]
    fn a_failure_and_a_cancel_push_no_version_and_keep_the_versions() {
        let cases: [EndCase; 5] = [
            (
                "a failure",
                false,
                Event::End(Err(RewriteError::TooLong)),
                "First",
                Some(Line::Failed(RewriteError::TooLong)),
            ),
            (
                "the run's own cancel",
                false,
                Event::End(Err(RewriteError::Cancelled)),
                "First",
                None,
            ),
            (
                "cancelled, then its cancel",
                true,
                Event::End(Err(RewriteError::Cancelled)),
                "First",
                None,
            ),
            (
                "cancelled, then a text already on its way",
                true,
                Event::End(Ok("Late".into())),
                "First",
                None,
            ),
            (
                "cancelled, then a failure",
                true,
                Event::End(Err(RewriteError::TooLong)),
                "First",
                None,
            ),
        ];
        for (name, cancelled, end, text, after) in cases {
            let mut work = started();
            work.apply(Event::End(Ok("First".into())));
            assert!(work.start(actions::SUMMARIZE), "{name}");
            work.apply(Event::Piece("Piece".into()));
            if cancelled {
                assert!(work.cancel(), "{name}");
                assert!(
                    work.at_work.as_ref().is_some_and(|r| r.cancelling),
                    "{name}"
                );
            }
            work.apply(end);
            assert_eq!(work.text, text, "{name}");
            assert_eq!(
                line(&work.row(true), work.failure.as_ref()),
                after,
                "{name}"
            );
            assert_eq!(work.versions(), 1, "{name}");
            assert_eq!(
                work.row(true).undo,
                Some(Some(actions::TRANSLATE)),
                "{name}"
            );
        }
    }

    #[test]
    fn no_run_starts_while_one_is_at_work_or_cancelling_and_a_start_or_undo_clears_the_failure() {
        let mut work = started();
        assert!(!work.start(actions::SUMMARIZE), "at work");
        assert!(work.cancel());
        assert!(!work.start(actions::SUMMARIZE), "cancelling");
        assert!(!work.undo(), "at work");
        assert_eq!(
            work.at_work.as_ref().map(|r| r.action),
            Some(actions::TRANSLATE)
        );
        work.apply(Event::End(Err(RewriteError::Cancelled)));
        assert!(!work.cancel(), "nothing at work");
        work.apply(Event::End(Ok("Stray".into())));
        assert_eq!(
            work.text, "Selected",
            "an end with no run at work changes nothing"
        );

        assert!(work.start(actions::SUMMARIZE));
        work.apply(Event::End(Ok("Short".into())));
        assert!(work.start(actions::SUMMARIZE));
        work.apply(Event::End(Err(RewriteError::TooLong)));
        assert!(work.failure.is_some());
        assert!(work.start(actions::SUMMARIZE));
        assert!(work.failure.is_none(), "a start clears the failure");
        work.apply(Event::End(Err(RewriteError::TooLong)));
        assert!(work.undo());
        assert!(work.failure.is_none(), "an undo clears the failure");
        assert_eq!(work.text, "Selected");
    }

    #[test]
    fn the_row_offers_summarize_as_its_one_action_and_translate() {
        let mut work = started();
        work.apply(Event::End(Ok("Hola".into())));
        let row = work.row(true);
        assert_eq!(
            row.actions,
            [Named {
                id: action_row::SUMMARIZE.into(),
                name: String::new(),
                builtin: true,
            }]
        );
        assert_eq!(
            row.named(action_row::SUMMARIZE),
            action_row::label(&row.actions[0])
        );
        assert!(row.translate && !row.busy_elsewhere);
        assert_eq!(row.undo, Some(Some(actions::TRANSLATE)));
        assert!(matches!(
            action_row::left(&row, true, 1),
            action_row::Left::Actions {
                shown: 1,
                enabled: true,
                translate: true,
                undo: Some(_),
                ..
            }
        ));
    }

    /// A name, the text, the remembered language, the OS's languages, then what the rule says:
    /// the detected language, the candidates, the target.
    type RuleCase = (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
        Option<&'static str>,
        &'static [&'static str],
        Option<&'static str>,
    );

    #[test]
    fn the_rule_gives_the_detected_language_the_candidates_and_the_target() {
        let cases: [RuleCase; 5] = [
            (
                "sure of the source",
                RUSSIAN,
                None,
                &["ru-RU", "en-US"],
                Some("ru"),
                &["ru", "en"],
                Some("en"),
            ),
            (
                "the remembered language first",
                ENGLISH,
                Some("de"),
                &["en-US", "ru-RU"],
                Some("en"),
                &["de", "en", "ru"],
                Some("de"),
            ),
            (
                "unsure: the first language not in the text's script",
                "Hello there",
                None,
                &["en-US", "ru-RU"],
                None,
                &["en", "ru"],
                Some("ru"),
            ),
            ("no candidates", RUSSIAN, None, &[], Some("ru"), &[], None),
            (
                "every candidate is the source",
                RUSSIAN,
                Some("ru"),
                &["ru-RU"],
                Some("ru"),
                &["ru"],
                None,
            ),
        ];
        for (name, text, remembered, tags, detected, candidates, target) in cases {
            let ruled = by_rule(text, remembered, &os(tags));
            assert_eq!(
                (ruled.detected, ruled.candidates.as_slice(), ruled.target),
                (detected, candidates, target),
                "{name}"
            );
        }
    }

    #[test]
    fn the_button_offers_the_rules_target_for_the_text_shown_and_the_candidates_first() {
        let languages = Languages {
            remembered: None,
            system: os(&["ru-RU", "en-US"]),
        };
        let own: Vec<String> = ["ru", "en"].map(String::from).into();
        for (text, target) in [(RUSSIAN, "en"), (ENGLISH, "ru")] {
            let button = languages.button(text);
            assert_eq!(button.target.as_deref(), Some(target), "{target}");
            assert_eq!(button.own, own, "{target}: the candidates");
            assert!(button.flat, "{target}");
            assert!(
                !button.other.iter().any(|code| own.contains(code)),
                "{target}"
            );
            assert_eq!(
                own.len() + button.other.len(),
                toolcrab_ui::i18n::SPEECH_LANGUAGE_NAMES.len(),
                "{target}: every language in the menu, the text's own too"
            );
        }
        let none = Languages {
            remembered: None,
            system: os(&["ru-RU"]),
        }
        .button(RUSSIAN);
        assert_eq!((none.target, none.own), (None, vec!["ru".to_owned()]));
    }

    #[test]
    fn choose_is_set_only_by_translate_without_a_target_and_cleared_by_a_start_and_an_undo() {
        let languages = Languages {
            remembered: None,
            system: Vec::new(),
        };
        assert!(matches!(
            plan(actions::SUMMARIZE, RUSSIAN, languages.rule()),
            Plan::Run { .. }
        ));
        assert!(!Work::new(RUSSIAN.into(), Some(actions::SUMMARIZE)).choose);
        assert!(matches!(
            plan(actions::TRANSLATE, RUSSIAN, languages.rule()),
            Plan::NoTarget { .. }
        ));

        let mut work = Work::new(RUSSIAN.into(), None);
        work.choose = true;
        assert!(work.start(actions::TRANSLATE));
        assert!(!work.choose, "a start clears it");
        work.apply(Event::End(Ok("Text".into())));
        work.choose = true;
        assert!(work.undo());
        assert!(!work.choose, "an undo clears it");
    }
}
