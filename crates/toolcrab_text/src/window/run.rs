//! What a click in the text window runs on a text, and what the window shows of that run.

use toolcrab_text_service::actions;
use toolcrab_text_service::job::Event;
use toolcrab_text_service::prompt::{self, RewriteError};
use toolcrab_ui::action_row::{AtWork, Row};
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

/// The plan of built-in action `action` (`actions::TRANSLATE` or `actions::SUMMARIZE`) on
/// `text`, with the language the user last translated into (`remembered`) and the OS's
/// preferred languages (`languages`, OS tags, most preferred first). The detected language of
/// the text, when sure and in its script, is named in the instruction; Translate's target is
/// `prompt::target` of `prompt::target_candidates`.
pub(super) fn plan(
    action: &str,
    text: &str,
    remembered: Option<&str>,
    languages: &[String],
) -> Plan {
    let instruction = actions::shipped(action).expect("a built-in action");
    let detected = toolcrab_tts::text_language(text);
    let source = prompt::source_language(detected, text);
    let (candidates, target) = if action == actions::TRANSLATE {
        let subtags: Vec<String> = languages.iter().map(|tag| primary_subtag(tag)).collect();
        let candidates = prompt::target_candidates(remembered, &subtags);
        let Some(target) = prompt::target(&candidates, detected, text) else {
            return Plan::NoTarget {
                detected,
                candidates,
            };
        };
        (candidates, Some(target))
    } else {
        (Vec::new(), None)
    };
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
    /// Cancelled; it ends soon and its answer is dropped.
    pub(super) cancelling: bool,
}

/// The window's text and the run on it. No `Debug`: it holds the text.
pub(super) struct Work {
    /// The text the window shows while nothing is at work: the selection, then each result.
    pub(super) text: String,
    pub(super) at_work: Option<Running>,
    /// Why the last run gave no text.
    pub(super) failure: Option<RewriteError>,
}

impl Work {
    /// `text` with `action` at work on it from the start, or nothing at work.
    pub(super) fn new(text: String, action: Option<&'static str>) -> Self {
        Self {
            text,
            at_work: action.map(|action| Running {
                action,
                answer: String::new(),
                cancelling: false,
            }),
            failure: None,
        }
    }

    /// Takes an event of the run at work: a piece grows its answer; its end makes the whole
    /// answer the text, or, for a failure other than a cancel, keeps the text and the failure.
    pub(super) fn apply(&mut self, event: Event) {
        match event {
            Event::Piece(piece) => {
                if let Some(running) = &mut self.at_work {
                    running.answer.push_str(&piece);
                }
            }
            Event::End(result) => {
                self.at_work = None;
                self.failure = match result {
                    Ok(text) => {
                        self.text = text;
                        None
                    }
                    Err(RewriteError::Cancelled) => None,
                    Err(error) => Some(error),
                };
            }
        }
    }

    /// The row model of the window, `model` when the language model is there.
    pub(super) fn row(&self, model: bool) -> Row<'_> {
        Row {
            actions: &[],
            translate: false,
            model,
            at_work: self.at_work.as_ref().map(|running| AtWork {
                action: running.action,
                answer: &running.answer,
                cancelling: running.cancelling,
            }),
            busy_elsewhere: false,
            undo: None,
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
            let system = system(plan(action, text, remembered, &os(tags)));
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
            Some("en"),
            &os(&["ru-RU", "de-DE"]),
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
        } = plan(actions::TRANSLATE, RUSSIAN, None, &os(&["ru-RU"]))
        else {
            panic!("no target");
        };
        assert_eq!((detected, candidates), (Some("ru"), vec!["ru"]));
        assert!(matches!(
            plan(actions::TRANSLATE, RUSSIAN, None, &[]),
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
}
