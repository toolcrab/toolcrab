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
    /// By guarded folder: since when its first listing is under way, `None` once that returned.
    since: Mutex<HashMap<PathBuf, Option<Instant>>>,
}

impl FirstListings {
    /// Runs `list` if this is the first listing of the guarded `folder`, which counts as under way
    /// from before the call until it returns.
    pub(super) fn first(&self, folder: PathBuf, list: impl FnOnce()) {
        {
            let mut since = self.lock();
            if since.contains_key(&folder) {
                return;
            }
            since.insert(folder.clone(), Some(Instant::now()));
        }
        list();
        self.lock().insert(folder, None);
    }

    /// Whether a first listing is under way at `now`, and for less than [`ASKED_FOR`].
    pub(super) fn is_under_way(&self, now: Instant) -> bool {
        let since = self.lock();
        let mut under_way = since.values().flatten();
        under_way.any(|since| now.saturating_duration_since(*since) < ASKED_FOR)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Option<Instant>>> {
        self.since.lock().unwrap_or_else(PoisonError::into_inner)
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
}
