//! What one feature hears play and another acts on (the mixer's apps for the media controls),
//! so neither crate names the other: the feature that hears installs a `Playback`, the other
//! reads it.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, Global, Subscription};

/// An app with audio as the source sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayingApp {
    pub name: String,
    /// Holds an output stream open.
    pub playing: bool,
    /// Measured sound, when known.
    pub audible: Option<bool>,
}

/// The apps that play, read by the media controls.
pub trait PlaybackSource {
    /// Whether the source runs (its state is unknown otherwise).
    fn running(&self, cx: &App) -> bool;
    fn apps(&self, cx: &App) -> Vec<PlayingApp>;
    /// The last moment an app was seen playing.
    fn played_at(&self, cx: &App) -> Option<Instant>;
    /// Re-reads the apps now.
    fn refresh(&self, cx: &mut App);
    /// Keeps the sound measured for every open stream for a while (renewed while drawn).
    fn keep_metering(&self, cx: &App);
    /// How often a view that shows the measured sound re-reads it.
    fn refresh_every(&self) -> Duration;
    /// Whether a view drawn `since` ago still counts as on screen.
    fn on_screen(&self, since: Duration) -> bool;
    /// How long ago a view must have been drawn to count as off screen.
    fn shown_within(&self) -> Duration;
    /// Calls `on_change` when the apps change.
    fn observe(&self, on_change: Rc<dyn Fn(&mut App)>, cx: &mut App) -> Option<Subscription>;
}

/// The app's playback source, installed by the feature that hears the apps.
pub struct Playback(pub Rc<dyn PlaybackSource>);

impl Global for Playback {}

/// The installed source; `None` while no feature installed one.
pub fn source(cx: &App) -> Option<Rc<dyn PlaybackSource>> {
    cx.try_global::<Playback>()
        .map(|playback| playback.0.clone())
}
