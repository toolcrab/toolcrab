//! Decides what the kept copy of Toolcrab does after the system reports that the program may have
//! been deleted by hand. Pure: the caller reads the [`Facts`] and the clock,
//! and carries out each [`Step`]. Every step holds the only value that can go on from it, so a
//! step cannot be skipped or taken twice.
//!
//! Start with [`Watching::begin`] and [`Watching::look`].
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

pub mod reader;
pub mod trigger;

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long the program must be missing, without a break, before its absence is judged.
pub const GONE_AFTER: Duration = Duration::from_secs(30);

/// The longest time between two looks while the program is missing and not yet judged.
pub const LOOK_WHILE_MISSING: Duration = Duration::from_secs(2);

/// The time between two looks while the question is open.
pub const LOOK_WHILE_ASKING: Duration = Duration::from_secs(5);

/// Whether the program file is at the path it was installed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Present,
    /// The system says that nothing is there.
    Missing,
    /// Any other answer, such as a refused permission.
    Unreadable,
}

/// Whether the volume that the program was installed on is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    Mounted,
    Away,
    Unreadable,
}

/// The result of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<T> {
    Found(T),
    /// The search was complete and found nothing.
    Nothing,
    /// The search could not be completed, so it proves nothing.
    Unreadable,
}

/// Where the installed file is when it is not at its own path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// In a Trash of any volume, also inside a folder there.
    Trash,
    At(PathBuf),
}

/// What one look at the system found. The kept copy itself is never reported in any field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub program: Presence,
    /// The file with the file id that the installed program had.
    pub same_file: Lookup<Place>,
    /// Any Toolcrab program at a place where one is normally installed, outside a Trash, or another
    /// Toolcrab AppImage in the folder where the installed AppImage was.
    pub app_at_known_place: Lookup<PathBuf>,
    /// The copy that an update of Toolcrab moved aside and did not put back.
    pub stranded: Lookup<PathBuf>,
    pub volume: Volume,
}

/// Why a missing program does not count as removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotRemoved {
    /// It is at its path.
    Back,
    /// Toolcrab is at this other path.
    Moved(PathBuf),
    /// An update left its copy at this path.
    Stranded(PathBuf),
    VolumeAway,
    /// A fact that is needed to be sure could not be read.
    Unknown,
}

/// How the program was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    InTrash,
    Gone,
}

/// What one set of facts says, without regard to how long the program is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    NotRemoved(NotRemoved),
    Removed(Removal),
}

/// Judges `facts`. [`Verdict::Removed`] needs a missing program, a mounted volume and every search
/// completed; a copy of Toolcrab that was found outweighs a fact that could not be read.
pub fn classify(facts: &Facts) -> Verdict {
    if facts.program == Presence::Present {
        return Verdict::NotRemoved(NotRemoved::Back);
    }
    if let Lookup::Found(path) = &facts.stranded {
        return Verdict::NotRemoved(NotRemoved::Stranded(path.clone()));
    }
    if let Lookup::Found(Place::At(path)) = &facts.same_file {
        return Verdict::NotRemoved(NotRemoved::Moved(path.clone()));
    }
    if let Lookup::Found(path) = &facts.app_at_known_place {
        return Verdict::NotRemoved(NotRemoved::Moved(path.clone()));
    }
    if facts.volume == Volume::Away {
        return Verdict::NotRemoved(NotRemoved::VolumeAway);
    }
    let unsure = facts.program == Presence::Unreadable
        || facts.volume == Volume::Unreadable
        || facts.app_at_known_place == Lookup::Unreadable
        || facts.stranded == Lookup::Unreadable;
    match facts.same_file {
        _ if unsure => Verdict::NotRemoved(NotRemoved::Unknown),
        Lookup::Unreadable => Verdict::NotRemoved(NotRemoved::Unknown),
        Lookup::Found(_) => Verdict::Removed(Removal::InTrash),
        Lookup::Nothing => Verdict::Removed(Removal::Gone),
    }
}

/// The person's answer to the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Remove,
    KeepEverything,
}

/// Why the question got no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// No window can be shown, such as without a display.
    NoWindow,
    /// The question went away without a click on an answer, such as at logout.
    NoAnswer,
}

/// Why the kept copy ends with nothing done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    NotRemoved(NotRemoved),
    Unanswered(Unanswered),
}

/// What the caller does next.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub enum Step {
    /// Wait this long, read the facts and call [`Watching::look`].
    LookAgainIn(Duration, Watching),
    /// Read the facts now, without a wait, and call [`LastLook::look`].
    LookOnceMore(LastLook),
    /// Show the question. Go on with [`Question::look`] after [`LOOK_WHILE_ASKING`], with
    /// [`Question::answered`] at a click, or with [`Question::unanswered`].
    Ask(Removal, Question),
    /// Leave the question open, wait this long and call [`Question::look`]; an answer may come
    /// first.
    KeepAsking(Duration, Question),
    /// Close the question, then do as for [`Step::LookOnceMore`].
    CloseQuestion(LastLook),
    /// Clean up, then call [`Permit::cleaned_up`].
    CleanUp(Permit),
    /// Remove the watcher from the system, as the very last action: the system may end the process
    /// at once.
    RemoveWatcher,
    /// End the process. Nothing was changed, and the watcher stays to look at the next login.
    Exit(ExitReason),
}

/// The program is watched and not yet judged.
#[derive(Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Watching {
    /// Since when no look has seen the program.
    unseen_since: Option<Instant>,
    /// Since when every look has found it missing.
    missing_since: Option<Instant>,
}

impl Watching {
    /// The state at the start of the process.
    pub fn begin() -> Self {
        Self::default()
    }

    /// Goes on with `facts` read at `now`. The program is judged once it was missing for
    /// [`GONE_AFTER`]. When it cannot be looked at, the same time leads to
    /// [`NotRemoved::Unknown`].
    pub fn look(mut self, facts: &Facts, now: Instant) -> Step {
        if facts.program == Presence::Present {
            return last_look(ExitReason::NotRemoved(NotRemoved::Back));
        }
        let unseen_since = *self.unseen_since.get_or_insert(now);
        let since = if facts.program == Presence::Missing {
            *self.missing_since.get_or_insert(now)
        } else {
            self.missing_since = None;
            unseen_since
        };
        let left = GONE_AFTER.saturating_sub(now.saturating_duration_since(since));
        if !left.is_zero() {
            return Step::LookAgainIn(left.min(LOOK_WHILE_MISSING), self);
        }
        match classify(facts) {
            Verdict::NotRemoved(reason) => last_look(ExitReason::NotRemoved(reason)),
            Verdict::Removed(removal) => Step::Ask(removal, Question(())),
        }
    }
}

/// There is nothing to do, and one more look is due before the process ends.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct LastLook(ExitReason);

fn last_look(reason: ExitReason) -> Step {
    Step::LookOnceMore(LastLook(reason))
}

impl LastLook {
    /// Ends the process, or starts a new full wait when these facts show a removal that was not
    /// seen before. After a question without an answer the same removal does not start one.
    pub fn look(self, facts: &Facts, now: Instant) -> Step {
        let was_there = self.0 == ExitReason::NotRemoved(NotRemoved::Back);
        if was_there && facts.program != Presence::Present {
            return Watching::begin().look(facts, now);
        }
        match (classify(facts), self.0) {
            (Verdict::NotRemoved(reason), _) => Step::Exit(ExitReason::NotRemoved(reason)),
            (Verdict::Removed(_), ExitReason::NotRemoved(_)) => Watching::begin().look(facts, now),
            (Verdict::Removed(_), unanswered) => Step::Exit(unanswered),
        }
    }
}

/// The question is open.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Question(());

impl Question {
    /// Goes on with `facts` read while the question is open. Facts that cannot be read leave it
    /// open.
    pub fn look(self, facts: &Facts) -> Step {
        match classify(facts) {
            Verdict::Removed(_) | Verdict::NotRemoved(NotRemoved::Unknown) => {
                Step::KeepAsking(LOOK_WHILE_ASKING, self)
            }
            Verdict::NotRemoved(reason) => {
                Step::CloseQuestion(LastLook(ExitReason::NotRemoved(reason)))
            }
        }
    }

    /// Goes on after a click, which also closes the question. `facts` are read after the click.
    pub fn answered(self, answer: Answer, facts: &Facts) -> Step {
        match (answer, classify(facts)) {
            (Answer::KeepEverything, _) => Step::RemoveWatcher,
            (Answer::Remove, Verdict::Removed(_)) => Step::CleanUp(Permit(())),
            (Answer::Remove, Verdict::NotRemoved(reason)) => {
                last_look(ExitReason::NotRemoved(reason))
            }
        }
    }

    /// Goes on when the question could not be shown or went away without an answer.
    pub fn unanswered(self, why: Unanswered) -> Step {
        last_look(ExitReason::Unanswered(why))
    }
}

/// Permits one clean-up. Only [`Question::answered`] makes one, from [`Answer::Remove`] and facts
/// that still show a removal. Code that cleans up takes it by reference.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Permit(());

impl Permit {
    /// Goes on after the clean-up ended and its result, also a failure, was reported.
    pub fn cleaned_up(self) -> Step {
        Step::RemoveWatcher
    }
}

#[cfg(test)]
mod tests;
