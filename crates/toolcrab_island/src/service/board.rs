//! What the closed island shows: at most one timed notice, else all compact activities.
//! Pure; the caller passes the clock.
//!
//! Rules:
//! - No queue. A notice of the kind that shows now replaces it in place and restarts its
//!   timer. A notice of another kind replaces it only with an equal or higher priority;
//!   a lower one is dropped.
//! - A notice shows until exactly `posted + duration`.
//! - A notice that comes while the island is open is dropped; opening the island drops the
//!   notice that shows.
//! - Activities stay until their feature clears them. All show, the highest priority nearest
//!   the notch (last); among equals, the one set first is nearest. A notice covers them; they
//!   return afterwards.
//! - A notice with a tone is also kept for the open island's list, even when it was dropped,
//!   until the island was opened and closed again or the user dismissed it.
//! - An attention or a tone without a text to explain it is not shown (logged once per item).

use std::time::Instant;

use toolcrab_core::notice::{Activity, Notice};

/// What `post` did with a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posted {
    /// It shows now (nothing, or another kind, showed before).
    Shown,
    /// It replaced the notice of its kind in place.
    Updated,
    /// It was dropped.
    Dropped,
}

/// The item the closed island shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Item<'a> {
    Notice(&'a Notice),
    /// Left to right, the highest priority last (see `Board::shown_activities`).
    Activities(Vec<&'a Activity>),
}

impl Item<'_> {
    /// Stays the same while one notice kind or the activities show, whatever their number or
    /// state (for in-place updates).
    pub fn key(&self) -> &'static str {
        match self {
            Item::Notice(notice) => notice.kind,
            Item::Activities(_) => "activities",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Board {
    notice: Option<(Notice, Instant)>,
    /// In the order first set.
    activities: Vec<Activity>,
    show_activities: bool,
    /// Whether the ears show the activities (`[island] activities_in`); a strip always does.
    in_ears: bool,
    /// The notices with a tone the open island lists, in the order posted, one per kind.
    kept: Vec<Notice>,
    /// The activity ids and notice kinds already logged for an attention without a text.
    warned: Vec<&'static str>,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            notice: None,
            activities: Vec::new(),
            show_activities: true,
            in_ears: true,
            kept: Vec::new(),
            warned: Vec::new(),
        }
    }
}

impl Board {
    /// Offers `notice` at `now`; `open` says whether the island is open.
    pub fn post(&mut self, notice: Notice, now: Instant, open: bool) -> Posted {
        if notice.shown_tone().is_some() {
            self.kept.retain(|kept| kept.kind != notice.kind);
            self.kept.push(notice.clone());
        } else if notice.tone.is_some() {
            self.warn_unexplained(notice.kind);
        }
        if open {
            return Posted::Dropped;
        }
        self.expire(now);
        let posted = match &self.notice {
            Some((shown, _)) if shown.kind == notice.kind => Posted::Updated,
            Some((shown, _)) if notice.priority < shown.priority => return Posted::Dropped,
            _ => Posted::Shown,
        };
        let until = now + notice.duration;
        self.notice = Some((notice, until));
        posted
    }

    /// Sets the activity `activity.id`, or replaces it keeping its place.
    pub fn set_activity(&mut self, activity: Activity) {
        if activity.attention.is_some() && activity.shown_attention().is_none() {
            self.warn_unexplained(activity.id);
        }
        match self.activities.iter_mut().find(|old| old.id == activity.id) {
            Some(old) => *old = activity,
            None => self.activities.push(activity),
        }
    }

    pub fn clear_activity(&mut self, id: &str) {
        self.activities.retain(|activity| activity.id != id);
    }

    /// `[island] show_activities`: off hides the activities (they are still kept).
    pub fn set_show_activities(&mut self, on: bool) {
        self.show_activities = on;
    }

    /// `[island] activities_in`: false keeps the activities off the ears; the strip still has them.
    pub fn set_activities_in_ears(&mut self, on: bool) {
        self.in_ears = on;
    }

    /// Drops the notice that shows (the island opened).
    pub fn dismiss(&mut self) {
        self.notice = None;
    }

    /// Drops the notice once its time is over. True when one went.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.notice.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.notice = None;
            return true;
        }
        false
    }

    /// The notice that shows at `now`.
    pub fn notice(&self, now: Instant) -> Option<&Notice> {
        self.notice
            .as_ref()
            .filter(|(_, until)| now < *until)
            .map(|(notice, _)| notice)
    }

    /// The activities that show when no notice covers them, from the one furthest from the
    /// notch to the nearest: ascending priority, and among equals the one set first last.
    /// Empty when they are hidden or shown elsewhere.
    pub fn shown_activities(&self) -> Vec<&Activity> {
        if !self.show_activities || !self.in_ears {
            return Vec::new();
        }
        let mut row: Vec<&Activity> = self.activities.iter().rev().collect();
        row.sort_by_key(|activity| activity.priority);
        row
    }

    /// What the closed island shows at `now`.
    pub fn current(&self, now: Instant) -> Option<Item<'_>> {
        self.notice(now).map(Item::Notice).or_else(|| {
            Some(self.shown_activities())
                .filter(|row| !row.is_empty())
                .map(Item::Activities)
        })
    }

    /// What the closed island's item shows at `now`: `current`, or on a `strip`, which shows the
    /// activities itself (`strip_activities`), only the notice.
    pub fn ears(&self, now: Instant, strip: bool) -> Option<Item<'_>> {
        if strip {
            self.notice(now).map(Item::Notice)
        } else {
            self.current(now)
        }
    }

    /// The activities as a strip shows them: those that just hold, in the order set, and the
    /// part left of the highest one that runs out (the first set among equals).
    pub fn strip_activities(&self) -> (Vec<&Activity>, Option<f32>) {
        if !self.show_activities {
            return (Vec::new(), None);
        }
        let held = self
            .activities
            .iter()
            .filter(|activity| activity.left.is_none())
            .collect();
        let left = self
            .activities
            .iter()
            .rev()
            .filter_map(|activity| activity.left.map(|left| (activity.priority, left)))
            .max_by_key(|(priority, _)| *priority)
            .map(|(_, left)| left);
        (held, left)
    }

    /// Logs once per `id` that its attention is not shown for want of a text.
    fn warn_unexplained(&mut self, id: &'static str) {
        if !self.warned.contains(&id) {
            self.warned.push(id);
            log::warn!("{id}: an attention without a text to explain it is not shown");
        }
    }

    /// Every activity set, in the order first set, whether shown or hidden.
    pub fn activities(&self) -> &[Activity] {
        &self.activities
    }

    /// The notices with a tone kept for the open island, in the order posted.
    pub fn kept(&self) -> &[Notice] {
        &self.kept
    }

    /// Forgets the kept notices: the island was open, so the user saw them.
    pub fn forget_kept(&mut self) {
        self.kept.clear();
    }

    /// Forgets the kept notice of `kind` (the user dismissed it).
    pub fn dismiss_kept(&mut self, kind: &str) {
        self.kept.retain(|kept| kept.kind != kind);
    }

    /// When the notice that shows ends.
    pub fn deadline(&self) -> Option<Instant> {
        self.notice.as_ref().map(|(_, until)| *until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use toolcrab_core::notice::{Attention, Glyph, Priority, Pulse, Tone};

    const MS: Duration = Duration::from_millis(1);

    fn notice(kind: &'static str, priority: Priority) -> Notice {
        Notice {
            priority,
            ..Notice::new(kind, Glyph::Clipboard, kind)
        }
    }

    fn activity(id: &'static str, priority: Priority) -> Activity {
        Activity {
            id,
            glyph: Glyph::Coffee,
            text: None,
            priority,
            left: None,
            attention: None,
            target: None,
        }
    }

    fn key(board: &Board, now: Instant) -> Option<&'static str> {
        board.current(now).map(|item| item.key())
    }

    /// The ids of the activities shown at `now`, in the order of the row.
    fn row(board: &Board, now: Instant) -> Vec<&'static str> {
        match board.current(now) {
            Some(Item::Activities(row)) => row.iter().map(|activity| activity.id).collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn an_empty_board_shows_nothing_and_has_no_deadline() {
        let board = Board::default();
        assert_eq!(board.current(Instant::now()), None);
        assert_eq!(board.deadline(), None);
    }

    #[test]
    fn a_notice_shows_until_exactly_its_duration() {
        let start = Instant::now();
        let mut board = Board::default();
        let posted = notice("copy", Priority::Normal);
        let duration = posted.duration;
        assert_eq!(board.post(posted, start, false), Posted::Shown);
        assert_eq!(board.deadline(), Some(start + duration));
        assert_eq!(key(&board, start), Some("copy"));
        assert_eq!(
            key(&board, start + duration - MS),
            Some("copy"),
            "1 ms before"
        );
        assert!(!board.expire(start + duration - MS));
        assert_eq!(key(&board, start + duration), None, "at the exact end");
        assert!(board.expire(start + duration));
        assert_eq!(board.deadline(), None);
        assert!(!board.expire(start + duration), "only once");
    }

    #[test]
    fn a_zero_duration_notice_never_shows() {
        let start = Instant::now();
        let mut board = Board::default();
        let mut zero = notice("copy", Priority::Normal);
        zero.duration = Duration::ZERO;
        board.post(zero, start, false);
        assert_eq!(key(&board, start), None);
    }

    #[test]
    fn priorities_lower_is_dropped_equal_and_higher_replace() {
        let start = Instant::now();
        let mut board = Board::default();
        board.post(notice("volume", Priority::Normal), start, false);
        assert_eq!(
            board.post(notice("copy", Priority::Low), start + MS, false),
            Posted::Dropped
        );
        assert_eq!(key(&board, start + MS), Some("volume"));
        assert_eq!(
            board.post(notice("copy", Priority::Normal), start + MS, false),
            Posted::Shown,
            "equal replaces"
        );
        assert_eq!(key(&board, start + MS), Some("copy"));
        assert_eq!(
            board.post(notice("alarm", Priority::High), start + 2 * MS, false),
            Posted::Shown
        );
        assert_eq!(
            board.post(notice("copy", Priority::Normal), start + 3 * MS, false),
            Posted::Dropped,
            "lower than the high one"
        );
        assert_eq!(key(&board, start + 3 * MS), Some("alarm"));
    }

    #[test]
    fn a_lower_notice_shows_once_the_higher_one_expired() {
        let start = Instant::now();
        let mut board = Board::default();
        let high = notice("alarm", Priority::High);
        let end = start + high.duration;
        board.post(high, start, false);
        assert_eq!(
            board.post(notice("copy", Priority::Low), end - MS, false),
            Posted::Dropped
        );
        assert_eq!(
            board.post(notice("copy", Priority::Low), end, false),
            Posted::Shown
        );
    }

    #[test]
    fn the_same_kind_updates_in_place_and_restarts_the_timer() {
        let start = Instant::now();
        let mut board = Board::default();
        let first = notice("volume", Priority::Normal).meter(0.2);
        let duration = first.duration;
        board.post(first, start, false);
        let later = start + duration - MS;
        let mut second = notice("volume", Priority::Low).meter(0.6);
        second.text = "louder".into();
        assert_eq!(
            board.post(second, later, false),
            Posted::Updated,
            "even with a lower priority: it is the same thing"
        );
        let Some(Item::Notice(shown)) = board.current(later) else {
            panic!("no notice");
        };
        assert_eq!(shown.text, "louder");
        assert_eq!(board.deadline(), Some(later + duration));
        assert_eq!(
            key(&board, start + duration),
            Some("volume"),
            "timer restarted"
        );
        assert_eq!(key(&board, later + duration), None);
    }

    #[test]
    fn the_same_kind_after_expiry_is_shown_again_not_updated() {
        let start = Instant::now();
        let mut board = Board::default();
        let first = notice("copy", Priority::Normal);
        let end = start + first.duration;
        board.post(first, start, false);
        assert_eq!(
            board.post(notice("copy", Priority::Normal), end, false),
            Posted::Shown
        );
    }

    #[test]
    fn a_notice_covers_the_activity_and_the_activity_returns() {
        let start = Instant::now();
        let mut board = Board::default();
        board.set_activity(activity("awake.keep", Priority::Normal));
        assert_eq!(row(&board, start), ["awake.keep"]);
        assert_eq!(board.deadline(), None, "an activity has no timer");
        let copy = notice("copy", Priority::Low);
        let end = start + copy.duration;
        board.post(copy, start, false);
        assert_eq!(
            key(&board, start),
            Some("copy"),
            "even a low notice covers it"
        );
        assert_eq!(key(&board, end - MS), Some("copy"));
        assert_eq!(row(&board, end), ["awake.keep"]);
    }

    #[test]
    fn all_activities_show_the_highest_last_and_equals_the_first_set_last() {
        let mut board = Board::default();
        let now = Instant::now();
        board.set_activity(activity("a", Priority::Normal));
        board.set_activity(activity("b", Priority::Normal));
        assert_eq!(row(&board, now), ["b", "a"], "first set nearest the notch");
        board.set_activity(activity("c", Priority::High));
        board.set_activity(activity("d", Priority::Low));
        assert_eq!(row(&board, now), ["d", "b", "a", "c"]);
        assert_eq!(key(&board, now), Some("activities"), "one key for the row");
        board.clear_activity("c");
        assert_eq!(row(&board, now), ["d", "b", "a"]);
        board.set_activity(activity("a", Priority::Normal));
        assert_eq!(
            row(&board, now),
            ["d", "b", "a"],
            "replacing keeps the place"
        );
        board.clear_activity("a");
        board.clear_activity("b");
        board.clear_activity("unknown");
        assert_eq!(row(&board, now), ["d"]);
        board.clear_activity("d");
        assert_eq!(key(&board, now), None);
        assert_eq!(board.current(now), None);
    }

    #[test]
    fn hidden_activities_are_kept_and_come_back() {
        let mut board = Board::default();
        let now = Instant::now();
        board.set_activity(activity("awake.keep", Priority::Normal));
        board.set_show_activities(false);
        assert!(board.shown_activities().is_empty());
        assert_eq!(key(&board, now), None);
        board.post(notice("copy", Priority::Normal), now, false);
        assert_eq!(key(&board, now), Some("copy"), "notices still show");
        board.dismiss();
        board.set_show_activities(true);
        assert_eq!(row(&board, now), ["awake.keep"]);
    }

    #[test]
    fn activities_in_the_tray_leave_the_ears_but_not_the_strip_or_the_notices() {
        let start = Instant::now();
        let mut board = Board::default();
        board.set_activity(activity("awake.keep", Priority::Normal));
        board.set_activity(timer("timer.running", Priority::High, 0.5));
        board.set_activities_in_ears(false);
        assert_eq!(board.ears(start, false), None, "nothing beside the notch");
        assert!(board.shown_activities().is_empty());
        assert_eq!(
            held_ids(&board),
            ["awake.keep"],
            "the strip still holds them"
        );
        assert_eq!(board.strip_activities().1, Some(0.5));
        board.post(notice("copy", Priority::Normal), start, false);
        assert_eq!(
            board.ears(start, false).map(|item| item.key()),
            Some("copy"),
            "notices still show"
        );
        board.dismiss();
        board.set_activities_in_ears(true);
        assert_eq!(
            board.ears(start, false).map(|item| item.key()),
            Some("activities")
        );
    }

    fn timer(id: &'static str, priority: Priority, left: f32) -> Activity {
        Activity {
            left: Some(left),
            ..activity(id, priority)
        }
    }

    fn held_ids(board: &Board) -> Vec<&'static str> {
        board
            .strip_activities()
            .0
            .iter()
            .map(|activity| activity.id)
            .collect()
    }

    #[test]
    fn a_strip_keeps_activities_off_the_ears_and_shows_only_notices_there() {
        let start = Instant::now();
        let mut board = Board::default();
        board.set_activity(activity("awake.keep", Priority::Normal));
        board.set_activity(timer("timer.running", Priority::High, 0.5));
        assert_eq!(board.ears(start, true), None, "both live on the strip");
        assert_eq!(
            board.ears(start, false).map(|item| item.key()),
            Some("activities"),
            "elsewhere they show together"
        );
        assert_eq!(
            row(&board, start),
            ["awake.keep", "timer.running"],
            "the timer, the higher one, nearest the notch"
        );
        let copy = notice("copy", Priority::Low);
        let end = start + copy.duration;
        board.post(copy, start, false);
        assert_eq!(board.ears(start, true).map(|item| item.key()), Some("copy"));
        assert_eq!(
            board.ears(end - MS, true).map(|item| item.key()),
            Some("copy")
        );
        assert_eq!(board.ears(end, true), None, "back to the bare strip");
        assert_eq!(held_ids(&board), ["awake.keep"], "the strip still shows it");
    }

    #[test]
    fn the_strip_splits_holding_activities_from_the_one_running_out() {
        let mut board = Board::default();
        assert_eq!(board.strip_activities(), (Vec::new(), None));
        board.set_activity(activity("awake.keep", Priority::Normal));
        assert_eq!(held_ids(&board), ["awake.keep"]);
        assert_eq!(board.strip_activities().1, None, "nothing runs out");
        board.set_activity(timer("a", Priority::Normal, 0.0));
        board.set_activity(timer("b", Priority::Normal, 0.4));
        assert_eq!(held_ids(&board), ["awake.keep"], "timers are not segments");
        assert_eq!(
            board.strip_activities().1,
            Some(0.0),
            "first set wins a tie"
        );
        board.set_activity(timer("c", Priority::High, 1.0));
        assert_eq!(board.strip_activities().1, Some(1.0), "the higher one");
        board.clear_activity("c");
        board.clear_activity("a");
        assert_eq!(board.strip_activities().1, Some(0.4));
        board.set_activity(activity("other", Priority::Low));
        assert_eq!(
            held_ids(&board),
            ["awake.keep", "other"],
            "in the order set"
        );
        board.set_show_activities(false);
        assert_eq!(board.strip_activities(), (Vec::new(), None), "hidden");
    }

    #[test]
    fn a_notice_while_open_is_dropped_and_opening_drops_the_shown_one() {
        let start = Instant::now();
        let mut board = Board::default();
        assert_eq!(
            board.post(notice("copy", Priority::High), start, true),
            Posted::Dropped
        );
        assert_eq!(key(&board, start), None, "not shown after closing either");
        board.post(notice("copy", Priority::Normal), start, false);
        board.set_activity(activity("awake.keep", Priority::Normal));
        board.dismiss();
        assert_eq!(row(&board, start + MS), ["awake.keep"]);
        assert_eq!(board.deadline(), None);
    }

    fn kinds(notices: &[Notice]) -> Vec<&'static str> {
        notices.iter().map(|notice| notice.kind).collect()
    }

    #[test]
    fn a_notice_with_a_tone_stays_listed_after_it_expires_until_the_island_was_opened() {
        let start = Instant::now();
        let mut board = Board::default();
        let failed = notice("dictation", Priority::Normal).tone(Tone::Error);
        let end = start + failed.duration;
        board.post(failed, start, false);
        board.post(notice("copy", Priority::Normal), start + MS, false);
        assert_eq!(
            kinds(board.kept()),
            ["dictation"],
            "a plain notice is not kept"
        );
        assert!(board.expire(end + MS));
        assert_eq!(
            board.current(end + MS),
            None,
            "it leaves the closed island as usual"
        );
        assert_eq!(kinds(board.kept()), ["dictation"], "but stays listed");
        board.dismiss();
        assert_eq!(kinds(board.kept()), ["dictation"], "opening alone keeps it");
        board.forget_kept();
        assert!(
            board.kept().is_empty(),
            "gone once the opened island closed"
        );
    }

    #[test]
    fn a_kept_notice_goes_when_dismissed_and_a_newer_one_of_its_kind_replaces_it() {
        let start = Instant::now();
        let mut board = Board::default();
        board.post(
            notice("a", Priority::Normal).tone(Tone::Warning),
            start,
            false,
        );
        board.post(notice("b", Priority::Normal).tone(Tone::Info), start, false);
        let mut again = notice("a", Priority::Normal).tone(Tone::Error);
        again.text = "again".into();
        board.post(again, start + MS, false);
        assert_eq!(kinds(board.kept()), ["b", "a"], "the newer one, last");
        assert_eq!(board.kept()[1].tone, Some(Tone::Error));
        assert_eq!(board.kept()[1].text, "again");
        board.dismiss_kept("a");
        board.dismiss_kept("unknown");
        assert_eq!(kinds(board.kept()), ["b"]);
    }

    #[test]
    fn a_notice_with_a_tone_dropped_while_open_or_by_priority_is_still_kept() {
        let start = Instant::now();
        let mut board = Board::default();
        assert_eq!(
            board.post(notice("open", Priority::Low).tone(Tone::Error), start, true),
            Posted::Dropped
        );
        board.post(notice("alarm", Priority::High), start, false);
        assert_eq!(
            board.post(
                notice("low", Priority::Low).tone(Tone::Warning),
                start,
                false
            ),
            Posted::Dropped
        );
        assert_eq!(kinds(board.kept()), ["open", "low"]);
    }

    #[test]
    fn an_attention_without_a_text_is_set_but_neither_kept_nor_shown() {
        let start = Instant::now();
        let mut board = Board::default();
        let mut silent = notice("silent", Priority::Normal).tone(Tone::Error);
        silent.text = "".into();
        board.post(silent.clone(), start, false);
        board.post(silent, start, false);
        assert!(board.kept().is_empty());
        assert_eq!(
            key(&board, start),
            Some("silent"),
            "it shows as a plain notice"
        );
        let raised = Activity {
            attention: Some(Attention {
                tone: Tone::Warning,
                pulse: Pulse::Continuous,
            }),
            ..activity("a", Priority::Normal)
        };
        board.set_activity(raised.clone());
        board.set_activity(raised);
        assert_eq!(board.activities()[0].shown_attention(), None);
        assert_eq!(board.warned, ["silent", "a"], "each logged once");
    }
}
