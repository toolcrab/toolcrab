//! Picks the files the user most likely wants to go on with: opened, changed or added lately.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::ops::RangeInclusive;
use std::path::Path;

use super::find::time_of;
use super::{BLOCK, Entry, FileIndex, RootFiles};

/// The most files [`recent`] gives.
pub const MAX_RECENT: usize = 5;

/// How long ago counts as lately, in seconds.
const LATELY: u32 = 30 * 24 * 60 * 60;

/// The most files of one part with a date in the same minute that a person makes; more come from
/// a program, such as an unpacked archive or a sync.
const MAX_BY_HAND: u8 = 20;

/// Why a file is among the recent ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// From the launcher.
    Opened,
    Changed,
    Added,
}

/// A file to go on with.
#[derive(Debug, Clone, Copy)]
pub struct Recent<'a> {
    pub entry: Entry<'a>,
    /// The latest thing that happened to it.
    pub reason: Reason,
    /// When that was, in Unix seconds; never after the `now` given to [`recent`].
    pub moment: i64,
}

/// At most [`MAX_RECENT`] entries that were opened, changed or added in the 30 days before `now`,
/// the newest first, those of the same second in the order of the index.
///
/// `opened` tells when each file was opened last. `now` and these times are Unix seconds. A folder
/// is given only if it was opened. A date of a file after `now` does not count, but its other date
/// still does. Files that changed in a mass, more than 20 of one part in one minute, are given
/// only if they were opened.
///
/// `keep` tells which entries count at all. `wanted` is asked again and again: once it says no,
/// the search stops and the answer is `None`.
pub fn recent<'a>(
    index: &'a FileIndex,
    opened: &HashMap<&Path, u64>,
    now: u64,
    keep: &dyn Fn(&Entry) -> bool,
    wanted: &dyn Fn() -> bool,
) -> Option<Vec<Recent<'a>>> {
    // Compared before the conversion, which makes all seconds past `i64::MAX` equal.
    let opened: HashMap<&Path, i64> = opened
        .iter()
        .filter(|(_, at)| **at >= now.saturating_sub(LATELY.into()))
        .map(|(path, at)| (*path, seconds((*at).min(now))))
        .collect();
    // Asked for every entry, so a path is put together only for a name that was opened.
    let opened_names: HashSet<&OsStr> = opened.keys().filter_map(|path| path.file_name()).collect();
    let now = seconds(now);
    let lately = now - i64::from(LATELY)..=now;

    let mut best: Vec<Recent> = Vec::with_capacity(MAX_RECENT + 1);
    for part in index.parts() {
        let minutes = Minutes::count(part, &lately, keep, wanted)?;
        for (number, entry) in part.entries().enumerate() {
            if number.is_multiple_of(BLOCK) && !wanted() {
                return None;
            }
            let changed = date_of(&entry, now)
                .filter(|time| lately.contains(time) && !entry.is_folder())
                .filter(|time| !minutes.is_mass(*time));
            let opened = opened_names
                .contains(entry.name())
                .then(|| opened.get(entry.path().as_path()).copied())
                .flatten();
            let Some(moment) = opened.max(changed) else {
                continue;
            };
            let is_full = best.len() == MAX_RECENT;
            if is_full && best.last().is_some_and(|last| last.moment >= moment) || !keep(&entry) {
                continue;
            }
            let reason = if opened == Some(moment) {
                Reason::Opened
            } else if entry.created() == Some(moment) {
                Reason::Added
            } else {
                Reason::Changed
            };
            let place = best.partition_point(|other| other.moment >= moment);
            best.insert(
                place,
                Recent {
                    entry,
                    reason,
                    moment,
                },
            );
            best.truncate(MAX_RECENT);
        }
    }
    Some(best)
}

/// The later of the dates of a file that are not after `now`.
fn date_of(entry: &Entry, now: i64) -> Option<i64> {
    let later = time_of(entry)?;
    if later <= now {
        return Some(later);
    }
    let earlier = entry.modified().min(entry.created());
    earlier.filter(|date| *date <= now)
}

fn seconds(unix: u64) -> i64 {
    i64::try_from(unix).unwrap_or(i64::MAX)
}

/// How many files of one part have their date in each minute of a time.
struct Minutes {
    first: i64,
    /// Up to 255: more changes nothing.
    counts: Vec<u8>,
}

impl Minutes {
    /// Counts the first and the last minute of `lately` whole, so that a mass at an end is not
    /// taken for a few files: a file without a date in `lately` counts by one just after it, too.
    /// `None` when no longer `wanted`.
    fn count(
        part: &RootFiles,
        lately: &RangeInclusive<i64>,
        keep: &dyn Fn(&Entry) -> bool,
        wanted: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let first = lately.start().div_euclid(60);
        let length = lately.end().div_euclid(60) - first + 1;
        let mut minutes = Self {
            first,
            counts: vec![0; length as usize],
        };
        for (number, entry) in part.entries().enumerate() {
            if number.is_multiple_of(BLOCK) && !wanted() {
                return None;
            }
            let place = date_of(&entry, *lately.end())
                .and_then(|date| minutes.place(date))
                .or_else(|| minutes.place(time_of(&entry)?));
            let Some(place) = place else {
                continue;
            };
            if !entry.is_folder() && keep(&entry) {
                let count = &mut minutes.counts[place];
                *count = count.saturating_add(1);
            }
        }
        Some(minutes)
    }

    fn place(&self, time: i64) -> Option<usize> {
        // Cannot overflow: a minute is far from the ends of `i64`.
        let place = usize::try_from(time.div_euclid(60) - self.first).ok()?;
        (place < self.counts.len()).then_some(place)
    }

    fn is_mass(&self, time: i64) -> bool {
        self.place(time)
            .is_some_and(|place| self.counts[place] > MAX_BY_HAND)
    }
}

#[cfg(test)]
mod tests;
