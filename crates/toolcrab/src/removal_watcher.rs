//! What the kept copy of Toolcrab does when the system starts it as `toolcrab watch-removal`:
//! [`run`] carries out the steps of [`toolcrab_platform::removal_watch`] until one of them ends the
//! process. [`this_system`] has the entry point and the real [`Outside`].

mod clean_up;
mod result_text;
mod this_system;
pub mod upkeep;
mod window;

use std::time::{Duration, Instant};

use anyhow::Result;
use log::Level;
use toolcrab_platform::removal_watch::{
    Answer, Facts, LOOK_WHILE_ASKING, Permit, Question, Removal, Step, Unanswered, Watching,
};

pub use this_system::{handles, watch};

/// Everything [`run`] needs from outside. Every method may block.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub trait Outside {
    /// The open question. Dropping it closes it.
    type OpenQuestion;
    /// The clean-up on the screen.
    type Progress;

    fn now(&mut self) -> Instant;

    fn wait(&mut self, how_long: Duration);

    fn read_facts(&mut self) -> Facts;

    /// Shows the question whether to remove what Toolcrab left. The error says why it cannot be
    /// shown.
    fn open_question(&mut self, removal: Removal) -> Result<Self::OpenQuestion, Unanswered>;

    /// Waits up to `how_long` for the end of the question: an answer, or why none will come.
    /// `None`: the time passed and the question is still open.
    fn wait_for_answer(
        &mut self,
        question: &mut Self::OpenQuestion,
        how_long: Duration,
    ) -> Option<Result<Answer, Unanswered>>;

    /// Says that the answer Remove removed nothing, and returns once the person has closed that.
    /// `question` is the one that was answered, still open.
    fn show_nothing_removed(&mut self, question: Self::OpenQuestion);

    /// Removes what Toolcrab left. `question` is the one that was answered, still open. The
    /// watcher itself stays.
    fn clean_up(
        &mut self,
        question: Self::OpenQuestion,
        permit: &Permit,
    ) -> (Self::Progress, Result<()>);

    /// Shows the result of the clean-up, `failed` when it gave an error, and returns once the
    /// person has closed it.
    fn show_result(&mut self, progress: Self::Progress, failed: bool);

    /// Deletes the watcher's files, so that no login starts it again. The process runs on.
    fn delete_watcher(&mut self) -> Result<()>;

    /// Removes the watcher from the system, with those of its files that are still there. The
    /// process may end inside this call.
    fn remove_watcher(&mut self) -> Result<()>;

    fn log(&mut self, level: Level, line: &str);
}

/// Watches from the first look to the end. When it returns, the process must end at once with the
/// exit code 0, whatever happened.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn run(outside: &mut impl Outside) {
    let mut step = look(outside, |facts, now| Watching::begin().look(facts, now));
    loop {
        step = match step {
            Step::LookAgainIn(how_long, watching) => {
                outside.wait(how_long);
                look(outside, |facts, now| watching.look(facts, now))
            }
            Step::LookOnceMore(last) | Step::CloseQuestion(last) => {
                look(outside, |facts, now| last.look(facts, now))
            }
            Step::Ask(removal, question) => ask(outside, removal, question),
            Step::KeepAsking(..) | Step::CleanUp(_) => {
                unreachable!("only an open question leads to this step, and `ask` carries it out")
            }
            Step::RemoveWatcher => {
                outside.log(Level::Info, "removal watcher: removing itself");
                if let Err(error) = outside.remove_watcher() {
                    let line = format!("removal watcher: cannot remove itself: {error:#}");
                    outside.log(Level::Error, &line);
                }
                return;
            }
            Step::Exit(reason) => {
                let line = format!("removal watcher: nothing was changed: {reason:?}");
                outside.log(Level::Info, &line);
                return;
            }
        };
    }
}

fn look(outside: &mut impl Outside, next: impl FnOnce(&Facts, Instant) -> Step) -> Step {
    let now = outside.now();
    next(&outside.read_facts(), now)
}

/// Shows the question until it ends, and cleans up when the answer permits it. An answer Remove
/// always ends with a result that the person closes. The question is closed when this returns.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
fn ask<O: Outside>(outside: &mut O, removal: Removal, mut question: Question) -> Step {
    outside.log(
        Level::Info,
        &format!("removal watcher: Toolcrab was removed ({removal:?}), asking"),
    );
    let mut open = match outside.open_question(removal) {
        Ok(open) => open,
        Err(why) => return question.unanswered(why),
    };
    let mut how_long = LOOK_WHILE_ASKING;
    loop {
        let step = match outside.wait_for_answer(&mut open, how_long) {
            None => question.look(&outside.read_facts()),
            Some(Ok(answer)) => {
                outside.log(Level::Info, &format!("removal watcher: answer {answer:?}"));
                let step = question.answered(answer, &outside.read_facts());
                if answer == Answer::Remove && !matches!(step, Step::CleanUp(_)) {
                    outside.show_nothing_removed(open);
                    return step;
                }
                step
            }
            Some(Err(why)) => question.unanswered(why),
        };
        match step {
            Step::KeepAsking(next, still_open) => {
                how_long = next;
                question = still_open;
            }
            Step::CleanUp(permit) => {
                let (progress, result) = outside.clean_up(open, &permit);
                match &result {
                    Ok(()) => outside.log(Level::Info, "removal watcher: cleaned up"),
                    Err(error) => {
                        let line = format!("removal watcher: the clean-up failed: {error:#}");
                        outside.log(Level::Error, &line);
                    }
                }
                if let Err(error) = outside.delete_watcher() {
                    let line = format!("removal watcher: cannot delete its files: {error:#}");
                    outside.log(Level::Error, &line);
                }
                outside.show_result(progress, result.is_err());
                return permit.cleaned_up();
            }
            step => return step,
        }
    }
}

#[cfg(test)]
mod tests;
