//! Whether the system may be asking the user about a folder now. It asks at the first listing of a
//! folder it guards and holds that call until the user answered; later it answers at once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long one question counts as standing: enough to read and answer it, and short enough that a
/// folder which never answers does not hold a panel open for ever.
const ASKED_FOR: Duration = Duration::from_secs(2 * 60);

/// The first listing of each guarded folder in this run of the app.
#[derive(Default)]
pub(super) struct FirstListings {
    marks: Mutex<Marks>,
}

#[derive(Default)]
struct Marks {
    /// By guarded folder: since when its first listing is under way, `None` once that returned.
    since: HashMap<PathBuf, Option<Instant>>,
    /// When the last of the listings returned.
    returned: Option<Instant>,
}

impl FirstListings {
    /// Runs `list` if this is the first listing of the guarded `folder`, which counts as under way
    /// from before the call until it returns.
    pub(super) fn first(&self, folder: PathBuf, list: impl FnOnce()) {
        if self.begin(&folder, Instant::now()) {
            list();
            self.end(folder, Instant::now());
        }
    }

    /// False when `folder` was listed before or is being listed.
    fn begin(&self, folder: &Path, now: Instant) -> bool {
        let mut marks = self.lock();
        let is_first = !marks.since.contains_key(folder);
        if is_first {
            marks.since.insert(folder.to_path_buf(), Some(now));
        }
        is_first
    }

    fn end(&self, folder: PathBuf, now: Instant) {
        let mut marks = self.lock();
        marks.since.insert(folder, None);
        marks.returned = Some(now);
    }

    /// Whether a first listing is under way at `now`, and for less than [`ASKED_FOR`].
    pub(super) fn is_under_way(&self, now: Instant) -> bool {
        let marks = self.lock();
        let mut under_way = marks.since.values().flatten();
        under_way.any(|since| now.saturating_duration_since(*since) < ASKED_FOR)
    }

    /// Whether [`Self::is_under_way`] became false last, as of `now`, because a listing did not
    /// return within [`ASKED_FOR`], and not because one returned.
    pub(super) fn ended_by_age(&self, now: Instant) -> bool {
        let marks = self.lock();
        let ends = marks.since.values().flatten();
        let last = ends.map(|since| *since + ASKED_FOR).max();
        last.is_some_and(|end| end <= now && marks.returned.is_none_or(|at| at < end))
    }

    fn lock(&self) -> MutexGuard<'_, Marks> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The one of `guarded` that is `folder` or around it, by their real paths. Lists nothing.
pub(super) fn guard_of(folder: &Path, guarded: &[PathBuf]) -> Option<PathBuf> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if guarded.is_empty() {
        return None;
    }
    let folder = real(folder);
    let mut guarded = guarded.iter().map(|guarded| real(guarded));
    guarded.find(|guarded| folder.starts_with(guarded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_that_never_returns_counts_only_for_its_time() {
        let listings = FirstListings::default();
        listings.first("Desktop".into(), || {
            let now = Instant::now();
            assert!(listings.is_under_way(now));
            assert!(listings.is_under_way(now + ASKED_FOR - Duration::from_secs(5)));
            assert!(!listings.is_under_way(now + ASKED_FOR));
        });
        assert!(!listings.is_under_way(Instant::now()));
    }

    #[test]
    fn an_end_by_age_is_told_from_an_answer() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let limit = ASKED_FOR.as_secs();
        let listings = FirstListings::default();
        assert!(!listings.ended_by_age(start), "nothing was listed");

        assert!(listings.begin(Path::new("Desktop"), start));
        assert!(!listings.ended_by_age(at(limit - 1)), "it still counts");
        assert!(listings.ended_by_age(at(limit)));

        assert!(listings.begin(Path::new("Documents"), at(limit + 10)));
        assert!(!listings.ended_by_age(at(limit + 11)), "the next question");
        listings.end("Documents".into(), at(limit + 20));
        assert!(!listings.is_under_way(at(limit + 20)));
        assert!(
            !listings.ended_by_age(at(limit + 20)),
            "answered, though the first listing never returned"
        );
    }

    #[test]
    fn an_answer_before_the_age_of_another_question_does_not_hide_that_age() {
        let start = Instant::now();
        let listings = FirstListings::default();
        listings.begin(Path::new("Desktop"), start);
        listings.begin(Path::new("Documents"), start);
        listings.end("Documents".into(), start + Duration::from_secs(5));
        assert!(listings.ended_by_age(start + ASKED_FOR));
        listings.end("Desktop".into(), start + ASKED_FOR * 2);
        assert!(!listings.ended_by_age(start + ASKED_FOR * 2));
    }
}
