//! Small items a feature shows on the closed island: a timed `Notice` ("Copied", the volume)
//! and a persistent `Activity` (keep awake). Features post them to a `Notifier`; the app
//! connects the island to it. Nothing connected (island off) → items are dropped silently.
//! A notice names the `[island]` switch that gates it, so the island knows no notice kinds.
//! Pure and thread-safe: features post from their own threads. A text is a `Label`: a UI text
//! key looked up in the user's language where the island draws it, or plain text.
//! Either can ask for the user's eye with an `Attention` (a notice with a `Tone`), and lead
//! somewhere with a `Target`, the place an attention item of the app leads to.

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
    /// Dictation: a recording, or what became of one.
    Dictation,
    /// The colour picker, when there is no colour to show.
    Pipette,
    /// A new version of the app.
    Update,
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

/// A text the island shows. `Key` is the key of a UI text, with its `%{name}` values and, for
/// a plural key, the count; the island looks it up when it draws it, so the text follows a
/// language change. `Plain` is shown as it is (a device name, a colour, a timer's label).
#[derive(Debug, Clone, PartialEq)]
pub enum Label {
    Key {
        key: &'static str,
        count: Option<u64>,
        args: Vec<(&'static str, String)>,
    },
    Plain(String),
}

impl Label {
    /// The UI text `key`.
    pub fn key(key: &'static str) -> Self {
        Self::Key {
            key,
            count: None,
            args: Vec::new(),
        }
    }

    /// The form of the plural UI text `key` for `count`.
    pub fn plural(key: &'static str, count: u64) -> Self {
        Self::Key {
            key,
            count: Some(count),
            args: Vec::new(),
        }
    }

    /// Adds the value of `%{name}`; nothing for plain text.
    pub fn arg(mut self, name: &'static str, value: impl Into<String>) -> Self {
        if let Self::Key { args, .. } = &mut self {
            args.push((name, value.into()));
        }
        self
    }

    /// True for empty plain text; a key always has a text.
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Plain(text) if text.is_empty())
    }
}

/// Plain text equal to `text`; a key never is.
impl PartialEq<&str> for Label {
    fn eq(&self, text: &&str) -> bool {
        matches!(self, Self::Plain(plain) if plain == text)
    }
}

impl From<String> for Label {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

impl From<&str> for Label {
    fn from(text: &str) -> Self {
        Self::Plain(text.to_string())
    }
}

/// What a notice shows right of the notch (or after its text in a capsule).
#[derive(Debug, Clone, PartialEq)]
pub enum Detail {
    Text(Label),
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
    pub text: Label,
    pub detail: Option<Detail>,
    pub priority: Priority,
    pub duration: Duration,
    /// The `[island]` switch (a boolean key, e.g. `"notify_copy"`) that must be on for the
    /// notice to show; `None`: it always shows.
    pub island_switch: Option<&'static str>,
    /// `None`: the usual look. Else the notice's glyph takes the tone's colour and breathes a
    /// few times; it shows only with a non-empty `text` (see `shown_tone`), and the open island
    /// keeps listing the notice until it was opened once.
    pub tone: Option<Tone>,
    /// Where a click on its row in the open island's list leads; `None`: the row is plain.
    pub target: Option<Target>,
}

impl Notice {
    /// A notice with normal priority, the default duration and no switch.
    pub fn new(kind: &'static str, glyph: Glyph, text: impl Into<Label>) -> Self {
        Self {
            kind,
            glyph,
            text: text.into(),
            detail: None,
            priority: Priority::Normal,
            duration: DEFAULT_NOTICE_DURATION,
            island_switch: None,
            tone: None,
            target: None,
        }
    }

    /// Leads a click on the notice's row in the open island's list to `target`.
    pub fn target(mut self, target: Target) -> Self {
        self.target = Some(target);
        self
    }

    /// Draws the notice's mark in `tone` (see `tone`).
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = Some(tone);
        self
    }

    /// The `tone` the island shows: none without a non-empty `text` to explain it.
    pub fn shown_tone(&self) -> Option<Tone> {
        self.tone.filter(|_| !self.text.is_empty())
    }

    /// Shows the notice only while `[island] key` is on.
    pub fn island_switch(mut self, key: &'static str) -> Self {
        self.island_switch = Some(key);
        self
    }

    pub fn detail(mut self, text: impl Into<Label>) -> Self {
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
    pub text: Option<Label>,
    pub priority: Priority,
    /// The part still to go, 0–1, of something that runs out (a timer); `None` for one that
    /// just holds (keep awake).
    pub left: Option<f32>,
    /// `None`: the activity's usual look. It shows only with a non-empty `text`, which the open
    /// island lists as the reason (see `shown_attention`).
    pub attention: Option<Attention>,
    /// Where a click on its row in the open island's list leads; `None`: the row is plain.
    pub target: Option<Target>,
}

impl Activity {
    /// The `attention` the island shows: none without a non-empty `text` to explain it.
    pub fn shown_attention(&self) -> Option<Attention> {
        self.attention
            .filter(|_| self.text.as_ref().is_some_and(|text| !text.is_empty()))
    }
}

/// A mark on the closed island that asks for the user's eye: its colour (`tone`) and how it
/// moves (`pulse`). The open island lists the item with its text, so the mark is explained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attention {
    pub tone: Tone,
    pub pulse: Pulse,
}

/// The colour of an attention, from the theme: information, a warning, an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tone {
    Info,
    Warning,
    Error,
}

/// How an attention moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulse {
    /// No motion: a lasting state (a paused recording nobody speaks into).
    Steady,
    /// A few breaths when it first shows, then `Steady`: something that just arrived.
    Once,
    /// Breathes until it is cleared: only while the user must act now. An `Error` never
    /// breathes for ever; the island draws it as `Once`.
    Continuous,
}

/// Where an attention item leads (an item of the app's attention list, or an activity's or a
/// notice's row in the open island's list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Opens a tool (a feature id): in the main window, or the island's tab of that id.
    Tool(&'static str),
    /// Shows the system's Accessibility prompt.
    RequestAccessibility,
    /// Asks for the app's permission with this id (`permissions::Need::id`): its prompt, else
    /// its settings.
    RequestPermission(&'static str),
    /// Shows the copy of the config file that failed to load in Finder; the item goes away.
    RevealConfigCopy,
    /// Shows the copy kept of the config file before a migration in Finder; the item goes away.
    RevealMigratedCopy,
    /// Opens the Settings page with this id (`window.open --page`), such as `agents`, where the
    /// user answers an agent's question.
    SettingsPage(&'static str),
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
            left: None,
            attention: None,
            target: None,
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
        assert_eq!(notifier.activities()[0].text, Some("again".into()));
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
    fn a_label_carries_its_key_count_and_values_and_plain_text_takes_no_values() {
        assert_eq!(
            Label::plural("clipboard.notice.files", 3).arg("app", "Mail"),
            Label::Key {
                key: "clipboard.notice.files",
                count: Some(3),
                args: vec![("app", "Mail".into())],
            }
        );
        assert_eq!(
            Label::key("a.b"),
            Label::Key {
                key: "a.b",
                count: None,
                args: vec![]
            }
        );
        assert_eq!(
            Label::from("Mail").arg("x", "y"),
            Label::Plain("Mail".into())
        );
        assert!(Label::from("").is_empty());
        assert!(!Label::from(" ").is_empty());
        assert!(!Label::key("").is_empty(), "a key is never empty text");
        assert_eq!(Label::from("Mail"), "Mail");
        assert_ne!(Label::key("Mail"), "Mail");
    }

    #[test]
    fn defaults_are_normal_priority_and_the_named_duration() {
        let notice = Notice::new("x", Glyph::Clipboard, "Copied");
        assert_eq!(notice.priority, Priority::Normal);
        assert_eq!(notice.duration, DEFAULT_NOTICE_DURATION);
        assert_eq!(
            notice.island_switch, None,
            "always shown unless a switch is named"
        );
        assert_eq!(
            notice.island_switch("notify_copy").island_switch,
            Some("notify_copy")
        );
        assert_eq!(DEFAULT_NOTICE_DURATION, Duration::from_millis(1500));
        assert!(Priority::Low < Priority::Normal && Priority::Normal < Priority::High);
    }

    #[test]
    fn an_attention_or_a_tone_shows_only_with_a_text_that_explains_it() {
        let warning = Attention {
            tone: Tone::Warning,
            pulse: Pulse::Continuous,
        };
        let with = |text: Option<Label>| Activity {
            text,
            attention: Some(warning),
            ..coffee("a")
        };
        assert_eq!(
            with(Some(Label::key("x.paused"))).shown_attention(),
            Some(warning)
        );
        assert_eq!(with(Some(" ".into())).shown_attention(), Some(warning));
        assert_eq!(with(Some("".into())).shown_attention(), None, "empty text");
        assert_eq!(with(None).shown_attention(), None, "icon only");
        assert_eq!(coffee("a").shown_attention(), None, "none raised");
        let notice = |text: &str| Notice::new("x", Glyph::Dictation, text);
        assert_eq!(notice("Failed").tone, None, "no tone by default");
        assert_eq!(
            notice("Failed").tone(Tone::Error).shown_tone(),
            Some(Tone::Error)
        );
        assert_eq!(notice("").tone(Tone::Error).shown_tone(), None);
        assert_eq!(notice("Failed").shown_tone(), None);
        assert!(Tone::Info < Tone::Warning && Tone::Warning < Tone::Error);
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
