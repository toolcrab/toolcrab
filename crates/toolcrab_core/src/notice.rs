//! Small items a feature shows on the closed island: a timed `Notice` ("Copied", the volume)
//! and a persistent `Activity` (keep awake). Features post them to a `Notifier`; the app
//! connects the island to it. Nothing connected (island off) → items are dropped silently.
//! Pure and thread-safe: features post from their own threads.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// How long a notice shows when its feature has no reason to choose.
pub const DEFAULT_NOTICE_DURATION: Duration = Duration::from_millis(1500);

/// The small icons a notice or activity can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Clipboard,
    Speaker,
    SpeakerMuted,
    Coffee,
    Timer,
    Headphones,
    Bluetooth,
    Display,
    Lock,
    /// An agent (an MCP client) did something.
    Agent,
    /// A small square of the colour `0xRRGGBB`.
    Swatch(u32),
}

/// Ordering between notices (and between activities): a higher one wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

/// What a notice shows right of the notch (or after its text in a capsule).
#[derive(Debug, Clone, PartialEq)]
pub enum Detail {
    Text(String),
    /// A level from 0 to 1 (kept in that range by `Notice::meter`).
    Meter(f32),
}

/// A timed alert. A notice of the same `kind` that comes while one shows replaces it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    /// Stable name of what the notice is about, e.g. `"clipboard.copied"`.
    pub kind: &'static str,
    pub glyph: Glyph,
    /// Short; the island truncates it.
    pub text: String,
    pub detail: Option<Detail>,
    pub priority: Priority,
    pub duration: Duration,
}

impl Notice {
    /// A notice with normal priority and the default duration.
    pub fn new(kind: &'static str, glyph: Glyph, text: impl Into<String>) -> Self {
        Self {
            kind,
            glyph,
            text: text.into(),
            detail: None,
            priority: Priority::Normal,
            duration: DEFAULT_NOTICE_DURATION,
        }
    }

    pub fn detail(mut self, text: impl Into<String>) -> Self {
        self.detail = Some(Detail::Text(text.into()));
        self
    }

    /// A meter at `level`, clamped to 0…1 (NaN counts as 0).
    pub fn meter(mut self, level: f32) -> Self {
        let level = if level.is_nan() {
            0.0
        } else {
            level.clamp(0.0, 1.0)
        };
        self.detail = Some(Detail::Meter(level));
        self
    }
}

/// A persistent small item, set and cleared by its feature.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    /// Stable id, e.g. `"awake.keep"`; setting the same id again replaces the item.
    pub id: &'static str,
    pub glyph: Glyph,
    /// `None`: icon only.
    pub text: Option<String>,
    pub priority: Priority,
}

/// What travels from a `Notifier` to the island.
#[derive(Debug, Clone, PartialEq)]
pub enum Glance {
    Notice(Notice),
    SetActivity(Activity),
    ClearActivity(&'static str),
}

/// Receives every glance while connected. Called on the poster's thread: keep it short.
pub type Sink = Box<dyn Fn(Glance) + Send>;

#[derive(Default)]
struct Inner {
    sink: Option<Sink>,
    /// The activities set now, in the order they were first set.
    activities: Vec<Activity>,
}

/// Where features post notices and activities. Cheap to clone; clones share one connection.
/// It remembers the activities, so an island connected later still shows them.
#[derive(Clone, Default)]
pub struct Notifier {
    inner: Arc<Mutex<Inner>>,
}

impl Notifier {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Shows `notice` on a connected island; dropped when nothing is connected.
    pub fn notice(&self, notice: Notice) {
        let inner = self.lock();
        if let Some(sink) = &inner.sink {
            sink(Glance::Notice(notice));
        }
    }

    /// Sets (or replaces, keeping its place) the activity with `activity.id`.
    pub fn set_activity(&self, activity: Activity) {
        let mut inner = self.lock();
        match inner
            .activities
            .iter_mut()
            .find(|old| old.id == activity.id)
        {
            Some(old) => *old = activity.clone(),
            None => inner.activities.push(activity.clone()),
        }
        if let Some(sink) = &inner.sink {
            sink(Glance::SetActivity(activity));
        }
    }

    /// Clears the activity `id`; nothing happens when it is not set.
    pub fn clear_activity(&self, id: &'static str) {
        let mut inner = self.lock();
        let before = inner.activities.len();
        inner.activities.retain(|activity| activity.id != id);
        if inner.activities.len() == before {
            return;
        }
        if let Some(sink) = &inner.sink {
            sink(Glance::ClearActivity(id));
        }
    }

    /// Connects `sink` (replacing an earlier one) and hands it the activities set now.
    pub fn connect(&self, sink: Sink) {
        let mut inner = self.lock();
        for activity in &inner.activities {
            sink(Glance::SetActivity(activity.clone()));
        }
        inner.sink = Some(sink);
    }

    /// Disconnects the island; later glances are dropped (activities are still remembered).
    pub fn disconnect(&self) {
        self.lock().sink = None;
    }

    /// The activities set now, in the order they were first set.
    pub fn activities(&self) -> Vec<Activity> {
        self.lock().activities.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    fn connected() -> (Notifier, mpsc::Receiver<Glance>) {
        let notifier = Notifier::default();
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        notifier.connect(Box::new(move |glance| {
            let _ = sender.lock().unwrap().send(glance);
        }));
        (notifier, receiver)
    }

    fn coffee(id: &'static str) -> Activity {
        Activity {
            id,
            glyph: Glyph::Coffee,
            text: None,
            priority: Priority::Normal,
        }
    }

    #[test]
    fn without_a_connection_notices_are_dropped_and_nothing_panics() {
        let notifier = Notifier::default();
        notifier.notice(Notice::new("x", Glyph::Clipboard, "Copied"));
        notifier.clear_activity("never.set");
        assert!(notifier.activities().is_empty());
    }

    #[test]
    fn a_connected_sink_gets_every_glance_in_order() {
        let (notifier, glances) = connected();
        let notice = Notice::new("clipboard.copied", Glyph::Clipboard, "Copied").detail("Text");
        notifier.notice(notice.clone());
        notifier.set_activity(coffee("awake.keep"));
        notifier.clear_activity("awake.keep");
        let got: Vec<Glance> = glances.try_iter().collect();
        assert_eq!(
            got,
            [
                Glance::Notice(notice),
                Glance::SetActivity(coffee("awake.keep")),
                Glance::ClearActivity("awake.keep"),
            ]
        );
    }

    #[test]
    fn clearing_an_unset_activity_sends_nothing() {
        let (notifier, glances) = connected();
        notifier.clear_activity("awake.keep");
        assert_eq!(glances.try_iter().count(), 0);
    }

    #[test]
    fn activities_set_before_connecting_are_replayed_and_kept_after_disconnecting() {
        let notifier = Notifier::default();
        notifier.set_activity(coffee("a"));
        notifier.set_activity(coffee("b"));
        notifier.set_activity(Activity {
            text: Some("again".into()),
            ..coffee("a")
        });
        let (sender, glances) = mpsc::channel();
        let sender = Mutex::new(sender);
        notifier.connect(Box::new(move |glance| {
            let _ = sender.lock().unwrap().send(glance);
        }));
        let ids: Vec<&str> = glances
            .try_iter()
            .map(|glance| match glance {
                Glance::SetActivity(activity) => activity.id,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ids, ["a", "b"], "a replaced in place keeps its place");
        assert_eq!(notifier.activities()[0].text.as_deref(), Some("again"));
        notifier.disconnect();
        notifier.notice(Notice::new("x", Glyph::Clipboard, "dropped"));
        notifier.set_activity(coffee("c"));
        assert_eq!(glances.try_iter().count(), 0);
        assert_eq!(notifier.activities().len(), 3);
    }

    #[test]
    fn the_meter_is_clamped_to_its_range() {
        let level = |value: f32| match Notice::new("v", Glyph::Speaker, "").meter(value).detail {
            Some(Detail::Meter(level)) => level,
            other => panic!("{other:?}"),
        };
        assert_eq!(level(0.0), 0.0);
        assert_eq!(level(0.5), 0.5);
        assert_eq!(level(1.0), 1.0);
        assert_eq!(level(1.0001), 1.0);
        assert_eq!(level(-0.1), 0.0);
        assert_eq!(level(f32::NAN), 0.0);
    }

    #[test]
    fn defaults_are_normal_priority_and_the_named_duration() {
        let notice = Notice::new("x", Glyph::Clipboard, "Copied");
        assert_eq!(notice.priority, Priority::Normal);
        assert_eq!(notice.duration, DEFAULT_NOTICE_DURATION);
        assert_eq!(DEFAULT_NOTICE_DURATION, Duration::from_millis(1500));
        assert!(Priority::Low < Priority::Normal && Priority::Normal < Priority::High);
    }

    #[test]
    fn posting_from_many_threads_delivers_everything() {
        let (notifier, glances) = connected();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let notifier = notifier.clone();
                thread::spawn(move || {
                    for _ in 0..50 {
                        notifier.notice(Notice::new("x", Glyph::Speaker, "v"));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(glances.try_iter().count(), 400);
    }
}
